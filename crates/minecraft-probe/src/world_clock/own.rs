//! Data from one normal connection. No server observer types or inputs.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub ms: u64,
    pub utc_ms: i64,
}
impl Stamp {
    pub fn now() -> eyre::Result<Self> {
        let ms = crate::lifecycle_clock::millis()?;
        let utc_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis()
            .try_into()?;
        Ok(Self { ms, utc_ms })
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rx {
    pub seq: u64,
    pub batch: u64,
    pub index: u64,
    pub ecs: String,
    pub at: Stamp,
    pub packet: Packet,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Packet {
    Login {
        entity: i32,
        dimension: String,
        survival: bool,
    },
    Time {
        game_time: u64,
        updates: Vec<(String, u64, f32, f32)>,
    },
    Health {
        hp: f32,
        metadata: bool,
    },
    Position([f64; 3]),
    Spawn(String, [i32; 3]),
    Abilities([bool; 4]),
    Permission(u8),
    Content {
        empty: Vec<bool>,
        carried_empty: bool,
    },
    Slot {
        index: u16,
        empty: bool,
    },
    Invalid,
    Other,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    pub index: u64,
    pub begin: Stamp,
    pub end: Stamp,
    pub watermark: u64,
    pub processed: u64,
    pub batch: u64,
    pub login: u64,
    pub time: u64,
    pub game_time: u64,
    pub position_seq: u64,
    pub hp: (u64, f32),
    pub ecs_hp: f32,
    pub permission: u8,
    pub abilities: [bool; 4],
    pub profile: String,
    pub uuid: String,
    pub entity_uuid: String,
    pub entity: i32,
    pub ecs: String,
    pub survival: bool,
    pub world: String,
    pub position: [f64; 3],
    pub on_ground: bool,
    pub menu: bool,
    pub slots: Vec<(u64, bool)>,
    pub ecs_empty: Vec<bool>,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub pid: u32,
    pub spawned: Stamp,
    pub records: Vec<Rx>,
    pub cut: Option<Cut>,
    pub sent: u64,
    pub invalid: bool,
    pub archived: Stamp,
}

// Shared invariants use only ordinary decoded receipts. The player, live
// parent and offline reader each build their own state from the beginning.
use eyre::{Result, bail, ensure, eyre};
const SAFE: u64 = 9_007_199_254_740_991;
const DIM: &str = "minecraft:overworld";
pub fn elapsed(first: Stamp, last: Stamp, limit: u64) -> Result<()> {
    ensure!(
        first.ms <= last.ms
            && last.ms <= SAFE
            && first.utc_ms > 0
            && last.utc_ms >= first.utc_ms
            && last.utc_ms <= SAFE as i64,
        "stamp regression or overflow"
    );
    let delta = last.ms - first.ms;
    let utc = (last.utc_ms - first.utc_ms) as u64;
    ensure!(
        delta <= limit && delta.abs_diff(utc) <= 20 + delta / 1000,
        "elapsed bound or UTC disagreement"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Time {
    pub seq: u64,
    pub received: Stamp,
    pub age: u64,
    pub day: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Guard {
    pub seq: u64,
    pub batch: u64,
    index: u64,
    pub previous: Option<Stamp>,
    ecs: Option<String>,
    pub login: Option<(u64, i32, Stamp)>,
    pub times: Vec<Time>,
    individual: Option<u64>,
    periodic: Option<u64>,
    auth: bool,
    abilities: bool,
    spawn: bool,
    hp: Option<(u64, f32)>,
    pos: Option<u64>,
    slots: Vec<(u64, bool)>,
}

impl Guard {
    fn time(&mut self, row: &Rx, g: u64, updates: &[(String, u64, f32, f32)]) -> Result<()> {
        ensure!(g <= 8192 && updates.len() <= 1, "SetTime payload");
        let day = if let Some((key, day, part, rate)) = updates.first() {
            ensure!(
                self.individual.is_none()
                    && key == DIM
                    && *day <= SAFE
                    && part.to_bits() == 0
                    && *rate == 1.0,
                "individual clock update"
            );
            if let Some(period) = self.periodic {
                ensure!(
                    g.checked_sub(period).is_some_and(|d| d <= 20),
                    "individual SetTime inconsistent with preceding period"
                );
            }
            self.individual = Some(g);
            Some(*day)
        } else {
            ensure!(g % 20 == 19, "SetTime origin: nonperiodic game_time {g}");
            if let Some(prev) = self.periodic {
                match g.checked_sub(prev) {
                    None => bail!("periodic SetTime regression {prev} to {g}"),
                    Some(0) => bail!("latest fresh periodic SetTime repeated {g}"),
                    Some(20) => {}
                    _ => bail!("missing periodic SetTime between {prev} and {g}"),
                }
            } else if let Some(first) = self.individual {
                ensure!(
                    g.checked_sub(first).is_some_and(|d| d <= 20),
                    "first periodic SetTime after individual {first} to {g}"
                );
            }
            if let Some(last) = self.individual {
                ensure!(last <= g, "period before individual SetTime");
            }
            self.periodic = Some(g);
            None
        };
        self.times.push(Time {
            seq: row.seq,
            received: row.at,
            age: g,
            day,
        });
        Ok(())
    }

    pub fn receive(&mut self, row: &Rx) -> Result<()> {
        if let Some(previous) = self.previous {
            elapsed(previous, row.at, 18000)?;
        }
        ensure!(
            row.seq <= 4096
                && row.seq == self.seq + 1
                && self.ecs.as_ref().is_none_or(|s| s == &row.ecs)
                && row.batch >= self.batch
                && (1..=SAFE).contains(&row.batch)
                && row.index
                    == if row.batch == self.batch {
                        self.index + 1
                    } else {
                        1
                    },
            "packet sequence or receipt unit"
        );
        if self.ecs.is_none() {
            ensure!(
                row.ecs.parse::<u64>()?.to_string() == row.ecs,
                "entity generation"
            );
        }
        if !matches!(row.packet, Packet::Other | Packet::Login { .. }) {
            ensure!(self.login.is_some(), "field before login");
        }
        match &row.packet {
            Packet::Login {
                entity,
                dimension,
                survival,
            } => {
                ensure!(
                    self.login.is_none() && dimension == DIM && *survival,
                    "invalid login"
                );
                self.login = Some((row.seq, *entity, row.at));
            }
            Packet::Time { game_time, updates } => self.time(row, *game_time, updates)?,
            Packet::Position(q) => {
                ensure!(*q == [8.5, 200., 8.5], "position receipt");
                self.pos = Some(row.seq);
            }
            Packet::Spawn(d, q) => {
                ensure!(d == DIM && *q == [8, 200, 8], "spawn receipt");
                self.spawn = true;
            }
            Packet::Health { hp, .. } => {
                ensure!(*hp == 20., "health receipt");
                self.hp = Some((row.seq, *hp));
            }
            Packet::Abilities(p) => {
                ensure!(*p == [false; 4], "elevated abilities receipt");
                self.abilities = true;
            }
            Packet::Permission(n) => {
                ensure!(*n == 0, "elevated permission receipt");
                self.auth = true;
            }
            Packet::Content {
                empty,
                carried_empty,
            } => {
                ensure!(
                    *carried_empty && empty == &[true; 46],
                    "nonempty or foreign content"
                );
                self.slots = vec![(row.seq, true); 46];
            }
            Packet::Slot { index, empty } => {
                ensure!(
                    *empty && usize::from(*index) < self.slots.len(),
                    "missing absolute slot source"
                );
                self.slots[usize::from(*index)] = (row.seq, true);
            }
            Packet::Invalid => bail!("invalid player packet"),
            Packet::Other => {}
        }
        self.ecs.get_or_insert_with(|| row.ecs.clone());
        self.seq = row.seq;
        self.batch = row.batch;
        self.index = row.index;
        self.previous = Some(row.at);
        Ok(())
    }

    pub fn cut(&self, c: &Cut, spawned: Stamp, expected: u64, prior: u64) -> Result<Time> {
        use emo_minecraft_probe::hud::ACTOR;
        let (login, entity, at) = self.login.ok_or_else(|| eyre!("no login"))?;
        elapsed(at, spawned, 18000)?;
        elapsed(
            self.previous.ok_or_else(|| eyre!("no packets"))?,
            c.begin,
            18000,
        )?;
        elapsed(c.begin, c.end, 18000)?;
        ensure!(
            self.seq == c.watermark
                && self.seq == c.processed
                && (self.batch..=SAFE).contains(&c.batch)
                && c.index == expected
                && self.ecs.as_ref() == Some(&c.ecs)
                && login == c.login
                && entity == c.entity,
            "ECS watermark or login"
        );
        ensure!(
            c.profile == ACTOR
                && c.uuid == azalea::account::Account::offline(ACTOR).uuid().to_string()
                && c.entity_uuid == c.uuid
                && c.world == DIM
                && c.survival
                && c.permission == 0
                && self.auth
                && self.abilities
                && c.abilities == [false; 4],
            "body authority"
        );
        ensure!(
            self.spawn
                && self.pos == Some(c.position_seq)
                && c.position == [8.5, 200., 8.5]
                && c.on_ground
                && self.hp == Some(c.hp)
                && c.ecs_hp == 20.,
            "body receipts or position"
        );
        ensure!(
            c.menu && self.slots.len() == 46 && c.slots == self.slots && c.ecs_empty == [true; 46],
            "slot provenance"
        );
        let t = self
            .times
            .last()
            .ok_or_else(|| eyre!("missing time receipt"))?;
        ensure!(
            self.individual.is_some()
                && t.day.is_none()
                && c.time == t.seq
                && t.age == c.game_time
                && t.seq > prior
                && t.received.ms.saturating_sub(spawned.ms) >= 1250,
            "latest fresh periodic SetTime"
        );
        Ok(*t)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aborted {
    pub pid: u32,
    pub at: Stamp,
    pub cause: String,
    pub through: u64,
    pub processed: Option<u64>,
    pub spawned: Option<Stamp>,
    pub published: u64,
    pub rejected_cut: Option<Cut>,
}
