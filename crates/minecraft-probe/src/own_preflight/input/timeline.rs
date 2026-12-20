//! One pass over the accepted event stream. Replay starts empty and uses the
//! same reducer with persisted samples, never a supplied Hud or Reading.
use super::*;
use body::Body;
use decoded::Packet;

const SAFE: u64 = 9_007_199_254_740_991;

#[derive(Default)]
pub(super) struct Timeline {
    pub cfg: Value,
    pub phase: u64,
    pub seq: u64,
    order: u64,
    ns: u64,
    batch: u64,
    closed_batch: u64,
    index: u64,
    login: Option<u64>,
    state: bool,
    step: bool,
    individual: Option<u64>,
    periodic: Option<(u64, u64)>,
    source: u64,
    body: Body,
    frozen: Option<((u64, u64), Value)>,
    rows: Vec<Value>,
}

impl Timeline {
    pub(super) fn new(cfg: &Value) -> Result<Self> {
        let b = &cfg["binding"];
        for key in [
            "agent",
            "branch",
            "run",
            "gateway",
            "receiver",
            "connection",
            "login",
            "reservation",
            "body",
            "clock",
        ] {
            text(&b[key])?;
        }
        let mut ids = std::collections::BTreeSet::new();
        for key in ["goal", "inventory", "f", "u", "j"] {
            ensure!(ids.insert(text(&cfg[key])?), "duplicate input reference");
        }
        text(&b["world"][0])?;
        text(&b["world"][2])?;
        for name in ["own", "coordinator"] {
            text(&cfg[name][0])?;
            text(&cfg[name][1])?;
        }
        ensure!(
            b["world"][1].as_u64().is_some_and(|v| v <= SAFE)
                && b["epochs"] == json!([1, 1, 1])
                && cfg["goal_revision"] == 1
                && cfg["own"] != cfg["coordinator"]
                && cfg["model"] == "hud.choice.v1"
                && cfg["config"] == digest(hud::PROFILE.as_bytes())
                && cfg["profile"] == "T05ad.fixed"
                && cfg["entity"]
                    .as_i64()
                    .is_some_and(|v| (1..=i64::from(i32::MAX)).contains(&v)),
            "unregistered profile, epochs, streams or actor"
        );
        decimal(text(&cfg["ecs"])?)?;
        Ok(Self {
            cfg: cfg.clone(),
            ..Default::default()
        })
    }

    pub(super) fn next_order(&self) -> u64 {
        // At most 4096 events plus the three separate samples.
        self.order + 1
    }

    fn advance(&mut self, ns: &str, order: u64) -> Result<()> {
        let now = decimal(ns)?;
        ensure!(
            now >= self.ns && self.next_order() == order && self.phase < 3,
            "clock regression, missing order or sealed stream"
        );
        self.ns = now;
        self.order = order;
        Ok(())
    }

    fn time(&mut self, seq: u64, packet: &Packet) -> Result<Option<u64>> {
        // The host never creates tick bounds. T05ad checks every receipt
        // independently, including the earliest possible arrival time.
        match packet {
            Packet::Login {
                entity,
                dimension_type,
                dimension,
                mode,
                hardcore,
                debug,
            } => {
                ensure!(
                    self.login.is_none()
                        && self.cfg["entity"] == *entity
                        && dimension_type == WORLD
                        && dimension == WORLD
                        && mode == "survival"
                        && !hardcore
                        && !debug,
                    "wrong login"
                );
                self.login = Some(seq);
            }
            Packet::KeepAlive(_) => (),
            _ if self.login.is_none() => bail!("receipt before login"),
            Packet::TickingState { rate_bits, frozen } => {
                ensure!(
                    !self.state && !frozen && *rate_bits == 20f32.to_bits(),
                    "tick rate"
                );
                self.state = true;
            }
            Packet::TickingStep(n) => {
                ensure!(self.state && !self.step && *n == 0, "tick step");
                self.step = true;
            }
            Packet::SetTime { g, updates } => match updates.as_slice() {
                [(key, total, partial, rate)] => {
                    ensure!(
                        self.step
                            && self.individual.is_none()
                            && self.periodic.is_none()
                            && key == WORLD
                            && *total <= SAFE
                            && *partial == 0
                            && *rate == 1f32.to_bits()
                            && *g <= 19,
                        "individual clock"
                    );
                    self.individual = Some(*g);
                }
                [] => {
                    ensure!(
                        self.individual.is_some()
                            && matches!(
                                (self.phase, self.periodic, *g),
                                (0, None, 19) | (2, Some((_, 19)), 39)
                            ),
                        "unexpected periodic clock"
                    );
                    self.periodic = Some((seq, *g));
                    self.source += 1;
                    return Ok(Some(self.source));
                }
                _ => bail!("multiple clocks"),
            },
            _ => (),
        }
        Ok(None)
    }

    pub(super) fn accept(&mut self, row: &Record) -> Result<()> {
        ensure!(
            row.seq == self.seq + 1
                && row.seq <= LIMIT
                && (1..=SAFE).contains(&row.batch)
                && row.batch >= self.batch
                && row.batch > self.closed_batch
                && row.index
                    == if row.batch == self.batch {
                        self.index + 1
                    } else {
                        1
                    }
                && self.cfg["ecs"] == row.ecs
                && self.cfg["binding"]["connection"] == row.connection
                && self.cfg["binding"]["login"] == row.login,
            "gap, duplicate, mixed receiver or intake limit"
        );
        self.advance(&row.at_ns, row.order)?;
        let cursor = self.time(row.seq, &row.decoded)?;
        let own = i32::try_from(self.cfg["entity"].as_i64().ok_or_else(|| eyre!("actor"))?)?;
        self.body.accept(row.seq, &row.decoded, own)?;
        let facts = if let Some((rev, _)) = &self.frozen {
            ensure!(*rev == self.body.revisions(), "changed after J");
            self.body.facts(&self.cfg)?
        } else {
            Value::Null
        };
        self.rows.push(json!({
            "seq":row.seq,"batch":row.batch,"index":row.index,"at_ns":row.at_ns,
            "packet":row.decoded.tick(),"cursor":cursor,"facts":facts
        }));
        self.seq = row.seq;
        self.batch = row.batch;
        self.index = row.index;
        Ok(())
    }

    pub(super) fn finish(&mut self, at: &Sample, records: &[Record]) -> Result<Value> {
        self.advance(&at.at_ns, at.order)?;
        let utc = chrono::DateTime::parse_from_rfc3339(&at.utc)?;
        ensure!(
            at.utc == utc.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
                && at.utc.ends_with('Z')
                && at.actual == self.cfg
                && at.sent == 0,
            "noncanonical UTC, boot loss or transmission"
        );
        let received = at
            .oldest
            .checked_add(at.len)
            .ok_or_else(|| eyre!("queue overflow"))?;
        let login = self.login.ok_or_else(|| eyre!("missing login"))?;
        let carrier = self
            .periodic
            .ok_or_else(|| eyre!("missing periodic clock"))?;
        ensure!(
            self.seq == received
                && self.seq == at.processed
                && records.len() == self.rows.len()
                && at.login_seq == login
                && at.carrier == carrier
                && self.batch <= at.batch
                && self.closed_batch <= at.batch
                && at.batch <= SAFE
                && matches!(
                    (self.phase, carrier.1, self.source),
                    (0, 19, 1) | (1, 19, 3) | (2, 39, 4)
                ),
            "incomplete cut"
        );
        at.subject.check(&self.cfg)?;
        let current = serde_json::to_value(&at.subject)?;
        if let Some((rev, old)) = &self.frozen {
            ensure!(
                old == &current && *rev == self.body.revisions(),
                "changed ECS or resources"
            );
        } else {
            self.frozen = Some((self.body.revisions(), current));
        }
        let hud = self.body.hud(&at.subject, login, self.seq, self.ns)?;
        ensure!(hud.food().is_some(), "unknown HUD");
        let mut output = json!({
            "at_ns":at.at_ns,"utc":at.utc,"actual":at.actual,
            "exclusive":true,"received":received,"processed":at.processed,
            "login_seq":login,"carrier":carrier,"facts":self.body.facts(&self.cfg)?,
            "rows":std::mem::take(&mut self.rows),"sent":at.sent,"hud":hud,
            "sample":at,"records":records,"sources":self.body
        });
        if self.phase == 0 {
            let (f, u) = self
                .body
                .originals(&self.cfg, at, carrier.1, self.source + 1)?;
            output["f"] = f;
            output["u"] = u;
            self.source += 2;
        }
        self.closed_batch = at.batch;
        self.phase += 1;
        Ok(output)
    }
}
