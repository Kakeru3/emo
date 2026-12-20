//! Fixed metadata can be inspected without allocating a world or an RNG.
use super::{
    CONFIG, DATA_SEED, Entry, GENERATION, Result, Rule, SOFTWARE, WEIGHT_SEED, decode, encode,
    hash, sha,
};
use emo_training_data::{Action, Kind, Scene, Split};
use serde::{Deserialize, Serialize};

const PROFILE: &str = "sha256:8a22bf65a184af0f24cb1b8fac409aaaab0ee7310666536530c6cbd9abbfabf3";
const LAYOUT: &str = "sha256:ee6348d265e8c57a457a68f2521ad0a1fe5db0443b0a4a5d68e38e5b72a05740";
pub(super) const PAIRS: [[Action; 2]; 8] = {
    use Action::*;
    [
        [Work, Cooperate],
        [Ask, Explore],
        [Rest, Eat],
        [Explore, Work],
        [Eat, Ask],
        [Rest, Work],
        [Ask, Cooperate],
        [Eat, Explore],
    ]
};
fn short_scene(index: u32) -> Scene {
    match index {
        0..35 => Scene::Work,
        35..60 => Scene::Shared,
        60..80 => Scene::Uncertain,
        80..90 => Scene::Explore,
        _ => Scene::Recovery,
    }
}
fn entry(kind: Kind, history: u32) -> Result<Entry> {
    let (family, scene, ticks) = match kind {
        Kind::Short if history < 1000 => {
            let family = history / 25;
            (family, short_scene(4 * (history % 25) + family % 4), 1200)
        }
        Kind::Long if history < 40 => (history, Scene::Work, 216000),
        _ => return Err("history out of range".into()),
    };
    let (split, rule) = match family {
        0..32 => (
            Split::Train,
            Some(Rule {
                pair: PAIRS[(family / 4) as usize],
                condition: (family % 4) as u8,
            }),
        ),
        32..36 => (Split::Validation, None),
        _ => (Split::Test, None),
    };
    let name = match kind {
        Kind::Short => "short",
        Kind::Long => "long",
    };
    Ok(Entry {
        id: format!("{name}-{history}"),
        kind,
        history,
        family,
        ticks,
        split,
        rule,
        generation: GENERATION.to_owned(),
        scene,
        seed: DATA_SEED,
    })
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Roster {
    generation: String,
    scope: String,
    profile: String,
    input_schema_digest: String,
    weight_seed: u64,
    entries: Vec<Entry>,
}
impl Roster {
    fn canonical() -> Result<Self> {
        if sha(CONFIG) != PROFILE || sha(cycle_encoder::PROFILE) != LAYOUT {
            return Err("cohort configuration".into());
        }
        let entries = (0..1000)
            .map(|h| entry(Kind::Short, h))
            .chain((0..40).map(|h| entry(Kind::Long, h)))
            .collect::<Result<Vec<_>>>()?;
        let input_schema_digest = hash(&(
            GENERATION,
            SOFTWARE,
            LAYOUT,
            PROFILE,
            "cohort.evidence.v1",
            "simulated-train-observer",
        ))?;
        Ok(Self {
            generation: GENERATION.into(),
            scope: SOFTWARE.into(),
            profile: PROFILE.into(),
            input_schema_digest,
            weight_seed: WEIGHT_SEED,
            entries,
        })
    }
}

/// A checked roster bound to the externally held digest. Keep that value
/// apart from snapshots and the roster itself.
pub struct Registry {
    roster: Roster,
    pin: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Purpose {
    Survey,
    Observe,
    Fit,
    Forecast,
    Replay,
}
impl Purpose {
    fn limit(self, id: &Entry) -> Result<u64> {
        match self {
            Self::Survey | Self::Observe => Ok(id.ticks),
            Self::Fit if id.kind == Kind::Long && id.history == 0 => Ok(200),
            Self::Forecast | Self::Replay if id.kind == Kind::Long && id.history == 5 => Ok(1212),
            _ => Err("unauthorized training or forecast history".into()),
        }
    }
    pub(super) fn labeled(self) -> bool {
        matches!(self, Self::Survey | Self::Fit)
    }
}

/// The simulator's only capability. The metadata supplied to issue() is
/// compared in full and the entry is taken from the authorized table.
#[derive(Serialize)]
pub(super) struct Ticket {
    id: Entry,
    purpose: Purpose,
    registry: String,
    limit: u64,
}
impl Ticket {
    pub(super) fn id(&self) -> &Entry {
        &self.id
    }
    pub(super) fn purpose(&self) -> Purpose {
        self.purpose
    }
    pub(super) fn limit(&self) -> u64 {
        self.limit
    }
    pub(super) fn pin(&self) -> &str {
        &self.registry
    }
}

impl Registry {
    /// A canonical manifest and its SHA-256. This has no simulation effects.
    pub fn manifest() -> Result<(Vec<u8>, String)> {
        let bytes = encode(&Roster::canonical()?)?;
        let pin = sha(&bytes);
        Ok((bytes, pin))
    }
    pub fn open(bytes: &[u8], expected: &str) -> Result<Self> {
        super::bounded(bytes)?;
        if sha(bytes) != expected {
            return Err("roster digest".into());
        }
        let roster: Roster = decode(bytes)?;
        if roster != Roster::canonical()? {
            return Err("allocation changed".into());
        }
        Ok(Self {
            roster,
            pin: expected.to_owned(),
        })
    }
    pub fn entries(&self) -> &[Entry] {
        &self.roster.entries
    }
    pub fn entry(&self, kind: Kind, history: u32) -> Result<&Entry> {
        let index = match kind {
            Kind::Short if history < 1000 => history,
            Kind::Long if history < 40 => 1000 + history,
            _ => return Err("history out of range".into()),
        };
        Ok(&self.roster.entries[index as usize])
    }
    pub fn digest(&self) -> &str {
        &self.pin
    }
    pub fn input_schema_digest(&self) -> &str {
        &self.roster.input_schema_digest
    }

    pub(super) fn issue(&self, requested: &Entry, purpose: Purpose) -> Result<Ticket> {
        let id = self.entry(requested.kind, requested.history)?;
        if id != requested || id.split != Split::Train || id.rule.is_none() {
            return Err("unassigned or changed Train entry".into());
        }
        Ok(Ticket {
            id: id.clone(),
            purpose,
            registry: self.pin.clone(),
            limit: purpose.limit(id)?,
        })
    }
    pub(super) fn check_reservations(&self) -> Result<usize> {
        let before = super::stream::usage();
        let mut checks = 0;
        for id in self.entries().iter().filter(|id| id.split != Split::Train) {
            for p in [
                Purpose::Survey,
                Purpose::Observe,
                Purpose::Fit,
                Purpose::Forecast,
                Purpose::Replay,
            ] {
                if self.issue(id, p).is_ok() {
                    return Err("reserved grant".into());
                }
                checks += 1;
            }
        }
        if checks != 1040 || super::stream::usage() != before {
            return Err("reservation effects".into());
        }
        Ok(checks)
    }
}
