//! Independent synthetic launch and host timings. This checks order and
//! measured call bounds, never a database-internal durability timestamp.
use super::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TICK: u64 = 50_000_000;

pub(super) fn wait_tick(l: u64, g: u64) -> Result<()> {
    let deadline = l
        .checked_add(g.checked_mul(TICK).ok_or_eyre("tick")?)
        .ok_or_eyre("clock")?;
    let at = now()?;
    ensure!(at >= l && matches!(g, 19 | 39), "clock before origin");
    if at < deadline {
        std::thread::sleep(Duration::from_nanos(deadline - at));
    }
    ensure!(now()? >= deadline, "early synthetic carrier");
    Ok(())
}

// Shared registration tokens identify the same receiver. The independently
// supplied machine, ECS identity, writer and control premises are sampled at
// activation and on every cut. No real server process is alleged here.
fn supplied(cfg: &Value, ecs: &str, writer: i64) -> Value {
    let b = &cfg["binding"];
    json!({
        "binding":{"agent":b["agent"],"branch":b["branch"],"run":b["run"],"world":b["world"],
             "epochs":[writer,1,1],"gateway":b["gateway"],"receiver":b["receiver"],
             "connection":b["connection"],"login":b["login"],"reservation":b["reservation"],
             "body":b["body"],"clock":b["clock"]},
        "server":[7221,"909010"],"profile":"T05ad.fixed",
        "controls":["ticker","overworld","configuration","writers","management",
                    "commands","plugins","packs","tests","timing"],
        "entity":71,"ecs":ecs,"own":cfg["own"],"coordinator":cfg["coordinator"],
        "inventory":cfg["inventory"], "goal":cfg["goal"],"goal_revision":1,
        "f":cfg["f"],"u":cfg["u"],"j":cfg["j"],
        "model":"hud.choice.v1", "config":sha(hud::PROFILE.as_bytes())
    })
}

pub(super) struct Watch<'a> {
    cfg: &'a Value,
    lost: bool,
}

impl<'a> Watch<'a> {
    pub(super) fn new(cfg: &'a Value) -> Self {
        Self { cfg, lost: false }
    }
    pub(super) fn observe(&mut self, ecs: &str, writer: i64) -> Result<Value> {
        self.inspect(supplied(self.cfg, ecs, writer))
    }
    fn inspect(&mut self, actual: Value) -> Result<Value> {
        self.lost |= self.cfg != &actual;
        ensure!(!self.lost, "synthetic launch or owner lost");
        Ok(actual)
    }
}

pub(super) fn wall() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_micros()
        .try_into()?)
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Span {
    name: String,
    start_ns: u64,
    pub(super) end_ns: u64,
    start_utc_us: u64,
    end_utc_us: u64,
}
#[derive(Serialize, Deserialize, Clone, Default)]
pub(super) struct Trace(Vec<Span>);

const ORDER: [&str; 17] = [
    "boot", "J", "capture", "ingest.F", "ingest.U", "ingest.J", "R", "read.R", "decision", "P",
    "select", "ingest.P", "R+1", "read.R+1", "delivery", "D", "finish",
];

impl Trace {
    pub(super) fn call<T>(&mut self, name: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        ensure!(
            ORDER.get(self.0.len()) == Some(&name),
            "unexpected operation {name}"
        );
        let start_utc_us = wall()?;
        let start_ns = now()?;
        let value = f()?;
        let end_ns = now()?;
        let end_utc_us = wall()?;
        let previous = self.0.last();
        ensure!(
            start_ns <= end_ns
                && start_utc_us <= end_utc_us
                && previous.is_none_or(|s| s.end_ns <= start_ns && s.end_utc_us <= start_utc_us),
            "reversed clock at {name}"
        );
        self.0.push(Span {
            name: name.to_owned(),
            start_ns,
            end_ns,
            start_utc_us,
            end_utc_us,
        });
        Ok(value)
    }
    pub(super) fn span(&self, label: &str) -> Result<&Span> {
        self.0
            .iter()
            .find(|s| s.name == label)
            .ok_or_eyre("call missing")
    }
    // Transport ordering alone cannot show that a response was available
    // during the corresponding host call. Both recordings use the same
    // monotonic time domain.
    pub(super) fn exchanges(&self, l: u64, terminal: &Value) -> Result<()> {
        let turns = terminal["audit"]["turns"]
            .as_array()
            .ok_or_eyre("expected IPC audit")?;
        ensure!(
            turns.len() == 5 && ns(&turns[0]["end_ns"])? <= l,
            "hello after launch"
        );
        for (turn, name) in turns[1..]
            .iter()
            .zip(["boot", "capture", "select", "finish"])
        {
            let span = self.span(name)?;
            let start = ns(&turn["start_ns"])?;
            let end = ns(&turn["end_ns"])?;
            ensure!(
                span.start_ns <= start && start <= end && end <= span.end_ns,
                "IPC outside {name} call"
            );
        }
        Ok(())
    }
    pub(super) fn verify(&self, l: u64, cuts: [&Value; 3], db_times: &[u64]) -> Result<()> {
        ensure!(
            self.0.len() == ORDER.len() && db_times.len() == 4,
            "incomplete chronology"
        );
        let (mut mono, mut utc) = (l, 0);
        for (call, name) in self.0.iter().zip(ORDER) {
            ensure!(
                call.name == name
                    && mono <= call.start_ns
                    && call.start_ns <= call.end_ns
                    && utc <= call.start_utc_us
                    && call.start_utc_us <= call.end_utc_us,
                "chronology {name}"
            );
            mono = call.end_ns;
            utc = call.end_utc_us;
        }
        for (name, cut) in ["J", "P", "D"].into_iter().zip(cuts) {
            let t = self.span(name)?;
            let utc = text(&cut["utc"])?;
            let stamp = chrono::DateTime::parse_from_rfc3339(utc)?.timestamp_micros();
            let at = ns(&cut["at_ns"])?;
            ensure!(
                utc.ends_with('Z')
                    && (t.start_utc_us..=t.end_utc_us).contains(&u64::try_from(stamp)?)
                    && (t.start_ns..=t.end_ns).contains(&at)
                    && cut["sent"] == 0,
                "unbounded cut or outbound event {name}"
            );
            let base = input::cut(cut);
            let mut prev = t.start_ns;
            for row in base["rows"].as_array().ok_or_eyre("missing rows")? {
                let stamp = ns(&row["at_ns"])?;
                ensure!((prev..=at).contains(&stamp), "unbounded arrival");
                if let Some(ordinal) = row["cursor"].as_u64() {
                    let g = match ordinal {
                        1 => 19,
                        4 => 39,
                        _ => eyre::bail!("cursor"),
                    };
                    ensure!(
                        row["packet"][1] == g && stamp - l >= g * TICK,
                        "early periodic carrier"
                    );
                }
                prev = stamp;
            }
        }
        for (name, stamp) in ["ingest.F", "ingest.U", "ingest.J", "ingest.P"]
            .into_iter()
            .zip(db_times)
        {
            let s = self.span(name)?;
            ensure!(
                (s.start_utc_us..=s.end_utc_us).contains(stamp),
                "DB UTC {name}"
            );
        }
        Ok(())
    }
}

// Private integer arithmetic from the original P only. U is nondecreasing,
// so checking B-1 covers the full half-open interval following D.
pub(super) fn deadline(l: u64, p: u64, d: u64) -> Result<Value> {
    let h = l
        .checked_add(8_000_000_000)
        .ok_or_eyre("horizon overflow")?;
    let x = l + 98 * TICK;
    let t = p.checked_add(4_000_000_000).ok_or_eyre("ttl overflow")?;
    let b = h.min(t).min(x);
    ensure!(
        l + 19 * TICK <= p && p <= d && d >= l + 39 * TICK && b == x && d < b,
        "point expired"
    );
    let upper = |n: u64| 1 + (n - l) / TICK;
    ensure!(
        upper(d) < 99 && upper(b - 1) == 98 && upper(b) == 99,
        "invalid span"
    );
    Ok(
        json!({"phase":"Selected","X":x.to_string(),"B":b.to_string(),"H":h.to_string(),
        "T":t.to_string(),"last_upper":upper(b-1),"not_before":19,"expires":99,
        "point":"Within","span":"Within"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_and_interval_are_not_reissued() {
        let l = 11_000_000_000_000_007;
        let p = l + 19 * TICK;
        let x = l + 98 * TICK;
        assert_eq!(deadline(l, p, x - 1).unwrap()["last_upper"], 98);
        for d in [x, x + 1, l + 39 * TICK - 1] {
            assert!(deadline(l, p, d).is_err());
        }
        assert!(deadline(l, p - 1, x - 1).is_err());
        assert!(deadline(u64::MAX, p, x).is_err());
        assert!(nanos(u64::MAX, 0).is_err());
    }

    #[test]
    fn synthetic_controls_are_independent_and_loss_sticks() -> Result<()> {
        let cfg = wire::registration(71, 12, 1)?;
        for key in [
            "server",
            "profile",
            "entity",
            "ecs",
            "goal_revision",
            "config",
        ] {
            let mut w = Watch::new(&cfg);
            let mut changed = w.observe("12", 1)?;
            changed[key] = Value::Null;
            assert!(w.inspect(changed).is_err());
            assert!(w.observe("12", 1).is_err());
        }
        for i in 0..10 {
            let mut w = Watch::new(&cfg);
            let mut lost = w.observe("12", 1)?;
            lost["controls"][i] = Value::Null;
            assert!(w.inspect(lost).is_err());
            assert!(w.observe("12", 1).is_err());
        }
        assert!(Watch::new(&cfg).observe("12", 2).is_err());
        assert!(Watch::new(&cfg).observe("13", 1).is_err());
        Ok(())
    }
}
