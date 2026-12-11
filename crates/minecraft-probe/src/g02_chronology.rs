//! Bound SQL UTC microseconds with recorded controller barriers and Pumpkin's
//! second-resolution local log. The reader's timezone is irrelevant.
use super::*;
use std::collections::BTreeMap;

const US: i64 = 1_000_000;
const GROUPS: &[(&[&str], &str, &str)] = &[
    (&["acquire", "supply"], "acquire_before", "supply_after"),
    (&["eat"], "eat_before", "eat_after"),
    (&["receive", "transfer"], "transfer_before", "receive_after"),
    (&["resident_final"], "resident_final", "resident_final"),
    (&["partner_final"], "partner_final", "partner_final"),
];
fn integer(v: &Value) -> Result<i64> {
    v.as_i64()
        .filter(|n| *n >= 0)
        .ok_or_else(|| eyre!("invalid time"))
}

fn second(line: &str) -> Option<i64> {
    let prefix = line
        .strip_prefix("\x1b[2m")
        .unwrap_or(line)
        .as_bytes()
        .get(..8)?;
    let pair = |p: &[u8]| {
        p.iter()
            .all(u8::is_ascii_digit)
            .then(|| i64::from(p[0] - b'0') * 10 + i64::from(p[1] - b'0'))
    };
    let (h, m, s) = (
        pair(&prefix[..2])?,
        pair(&prefix[3..5])?,
        pair(&prefix[6..])?,
    );
    (prefix[2] == b':' && prefix[5] == b':' && h < 24 && m < 60 && s < 60)
        .then_some(h * 3600 + m * 60 + s)
}
// The pinned local server refreshes each cache entry at login admission, before
// spawning the player. Its expiry is exactly 30 days after that last admission.
fn final_admissions(root: &Path) -> Result<BTreeMap<String, i64>> {
    let rows = load(&root.join("server/data/usercache.json"))?;
    let mut times = BTreeMap::new();
    for entry in rows.as_array().ok_or_else(|| eyre!("user cache"))? {
        let name = entry["name"]
            .as_str()
            .ok_or_else(|| eyre!("user cache name"))?;
        let expiry = chrono::DateTime::parse_from_rfc3339(
            entry["expiresOn"]
                .as_str()
                .ok_or_else(|| eyre!("user cache time"))?,
        )?;
        times.insert(name.to_owned(), expiry.timestamp_micros() - 30 * 86400 * US);
    }
    Ok(times)
}
// A stopped player's saved balanced-diet criterion records the native apple
// consumption, at nanoseconds since the Unix epoch. Some archives lack it.
fn apple_time(root: &Path) -> Result<Option<i64>> {
    let path = root.join(format!(
        "server/world/players/advancements/{}.json",
        evidence::uuid(A)
    ));
    if !path.try_exists()? {
        return Ok(None);
    }
    let record = &load(&path)?["minecraft:husbandry/balanced_diet"]["apple"];
    if record.is_null() {
        return Ok(None);
    }
    let secs = integer(&record["secs_since_epoch"])?;
    let nanos = integer(&record["nanos_since_epoch"])?;
    ensure!(nanos < 1_000_000_000, "invalid apple criterion clock");
    Ok(Some(
        secs.checked_mul(US)
            .and_then(|v| v.checked_add(nanos / 1000))
            .ok_or_else(|| eyre!("apple criterion overflow"))?,
    ))
}

fn saved_ms(root: &Path, name: &str) -> Result<i64> {
    evidence::read_nbt(&root.join("server/world").join(name))?
        .compound("Data")
        .and_then(|n| n.long("LastPlayed"))
        .filter(|ms| *ms > 0)
        .ok_or_else(|| eyre!("missing saved world clock"))
}
struct ServerClock {
    events: BTreeMap<String, i64>,
    // UTC second minus unwrapped local second. Preserve every feasible offset.
    low: i64,
    high: i64,
}
impl ServerClock {
    fn from_capture(root: &Path, log: &str, save_ms: i64) -> Result<Option<Self>> {
        let settings = fs::read_to_string(root.join("server/pumpkin.toml"))?;
        let logging = settings
            .lines()
            .skip_while(|l| *l != "[logging]")
            .skip(1)
            .take_while(|l| !l.starts_with('['))
            .collect::<Vec<_>>();
        if logging.contains(&"timestamp = false") {
            ensure!(
                !log.lines().any(|l| second(l).is_some()),
                "timestamp configuration differs from source"
            );
            return Ok(None);
        }
        ensure!(
            logging.contains(&"timestamp = true")
                && logging.contains(&"timestamp_format = \"[hour]:[minute]:[second]\""),
            "unrecognized server clock"
        );
        let mut events = BTreeMap::new();
        let mut previous = None;
        let mut day = 0;
        for line in log.lines() {
            let label = if let Some((_, name)) = line.split_once("[Server] G02_") {
                Some(name)
            } else if line.ends_with("G02Resident joined the game") {
                Some("last_join_a")
            } else if line.ends_with("G02Partner joined the game") {
                Some("last_join_b")
            } else if line.ends_with("Flushing entity data to disk for world...") {
                Some("saving")
            } else if line.ends_with("Completed worlds") {
                Some("saved")
            } else if line.ends_with("Starting save.") {
                Some("shutdown")
            } else if line.contains("Starting Pumpkin ") {
                Some("server_start")
            } else {
                None
            };
            let Some(now) = second(line) else {
                ensure!(label.is_none(), "missing time on server event");
                continue;
            };
            if let Some(old) = previous
                && now < old
            {
                // A genuine midnight advances seconds across the date boundary.
                ensure!(
                    old - now > 43200,
                    "server clock reversed within private life"
                );
                day += 86400;
            }
            previous = Some(now);
            if let Some(label) = label {
                events.insert(label.to_owned(), now + day);
            }
        }
        // The pinned world writer stamps LastPlayed (Unix ms) after dimension
        // shutdown and before logging "Completed worlds". Both can share a second.
        let save = save_ms / 1000;
        ensure!(!log.contains("Failed to save level.dat:"), "save failed");
        let event = |k: &str| {
            events
                .get(k)
                .copied()
                .ok_or_else(|| eyre!("missing {k} boundary"))
        };
        let saved = event("saved")?;
        let saving = event("saving")?;
        ensure!(
            event("shutdown")? <= saving
                && saving <= saved
                && event("END_partner_final")? <= event("shutdown")?,
            "wrong final save order"
        );
        Ok(Some(Self {
            low: save - saved,
            high: save - saving,
            events,
        }))
    }
    fn mark(&self, kind: &str, id: &str) -> Result<i64> {
        self.events
            .get(&format!("{kind}_{id}"))
            .copied()
            .ok_or_else(|| eyre!("missing timed {kind}_{id}"))
    }
    fn utc_before(&mut self, us: i64, local: i64) {
        self.low = self.low.max(us / US - local);
    }
    fn utc_after(&mut self, us: i64, local: i64) {
        self.high = self.high.min(us / US - local);
    }
}
pub(super) fn verify(
    root: &Path,
    log: &str,
    reg: &Value,
    streams: &Value,
    db: &Value,
    v2: bool,
) -> Result<Value> {
    let session_ns = |id: &str| -> Result<u64> {
        let (_, ns) = super::sessions::session_parts(
            streams[id]["session"]
                .as_str()
                .ok_or_else(|| eyre!("session"))?,
        )?;
        Ok(ns)
    };
    let start = |id: &str| -> Result<i64> { Ok(i64::try_from(session_ns(id)? / 1000)?) };
    let clock = |id: &str, stage: &str| integer(&streams[id]["clocks"][stage]["unix_us"]);
    let process = |id: &str, edge: &str| integer(&streams[id]["process"][edge]["unix_us"]);
    let save_ms = saved_ms(root, "level.dat")?;
    let previous_save_ms = saved_ms(root, "level.dat_old")?;
    let mut server = ServerClock::from_capture(root, log, save_ms)?;
    let apple = apple_time(root)?;
    let final_admit = final_admissions(root)?;
    let registered_ns = reg["branch"]
        .as_str()
        .and_then(|v| v.strip_prefix("g02-"))
        .ok_or_else(|| eyre!("registration clock"))?
        .parse::<u64>()?;
    ensure!(
        registered_ns / 1_000_000 <= u64::try_from(previous_save_ms)?
            && previous_save_ms <= save_ms,
        "world saves outside registered lifetime"
    );
    let mut previous_ns = registered_ns;
    let mut previous_end = i64::try_from(registered_ns / 1000)?;
    let mut previous_marker = None;
    let mut previous_exits = Vec::new();
    if let Some(s) = &mut server {
        s.utc_before(previous_end, s.events["server_start"]);
    }
    if v2 {
        for id in ["setup-a", "setup-b"] {
            let p = load(&root.join(format!("{id}.process.json")))?;
            ensure!(
                previous_end <= integer(&p["start"]["unix_us"])?,
                "setup predates registration"
            );
            previous_exits.push(p["exit"].clone());
        }
    }
    for &(ids, first, last) in GROUPS {
        let prior = previous_end;
        let prior_ns = previous_ns;
        for &id in ids {
            let ns = session_ns(id)?;
            ensure!(prior_ns <= ns, "reordered ordinary session {id}");
            previous_ns = previous_ns.max(ns);
            let (begin, end) = if v2 {
                for exit in &previous_exits {
                    sessions::clock_order(exit, &streams[id]["process"]["start"])?;
                }
                (process(id, "start")?, process(id, "exit")?)
            } else {
                (start(id)?, start(id)?)
            };
            ensure!(
                prior <= begin,
                "out-of-order ordinary player processes at {id}"
            );
            previous_end = previous_end.max(end);
            let admit = match id {
                "resident_final" => Some((final_admit[A], "last_join_a")),
                "partner_final" => Some((final_admit[B], "last_join_b")),
                _ => None,
            };
            if let Some((admitted, _)) = admit {
                ensure!(
                    prior <= admitted && admitted <= start(id)? && (!v2 || begin <= admitted),
                    "final login admission outside ordered player lifetime"
                );
            }
            if let Some(s) = &mut server {
                if let Some(marker) = previous_marker {
                    s.utc_after(begin, s.mark("END", marker)?);
                    if let Some((admitted, joined)) = admit {
                        s.utc_after(admitted, s.mark("END", marker)?);
                        s.utc_before(admitted, s.events[joined]);
                    }
                }
                s.utc_before(
                    if v2 { clock(id, "ready")? } else { start(id)? },
                    s.mark("BEGIN", first)?,
                );
                if v2 {
                    s.utc_after(clock(id, "logout")?, s.mark("END", last)?);
                }
            }
        }
        previous_marker = Some(last);
        if v2 {
            previous_exits = ids
                .iter()
                .map(|id| streams[*id]["process"]["exit"].clone())
                .collect();
        }
    }
    ensure!(previous_end / 1000 <= save_ms, "player beyond final save");
    if let Some(ate) = apple {
        ensure!(
            start("eat")? <= ate && ate <= start("transfer")?.min(start("receive")?),
            "native apple outside meal session"
        );
        if v2 {
            let sent = integer(&streams["eat"]["local_enqueue"]["dispatch_clock"]["unix_us"])?;
            ensure!(
                sent <= ate && ate <= clock("eat", "after")?,
                "native apple outside dispatch and observed meal"
            );
        }
        if let Some(s) = &mut server {
            s.utc_after(ate, s.mark("END", "eat_before")?);
            s.utc_before(ate, s.mark("BEGIN", "eat_after")?);
        }
    }
    if let Some(s) = &mut server {
        if v2 {
            for (id, before) in [
                ("supply", "supply_before"),
                ("eat", "eat_before"),
                ("transfer", "transfer_before"),
            ] {
                let claim = load(&root.join(format!("{id}.claim.json")))?;
                s.utc_after(integer(&claim["start"]["unix_us"])?, s.mark("END", before)?);
            }
        }
        for (source, post, after) in [
            ("supply", "after", "acquire_after"),
            ("acquire", "received", "acquire_after"),
            ("eat", "after", "eat_after"),
            ("transfer", "after", "transfer_after"),
            ("receive", "received", "transfer_after"),
        ] {
            if v2 {
                s.utc_before(clock(source, post)?, s.mark("BEGIN", after)?);
            }
        }
        ensure!(
            s.low <= s.high,
            "server save, markers and player clocks disagree"
        );
    }
    let mut shared_origin = server.as_ref().map(|s| (s.low, s.high));
    let mut bounds = serde_json::Map::new();
    for (action, peers, next, before, after) in [
        (
            "supply",
            GROUPS[0].0,
            GROUPS[1].0,
            "supply_before",
            "acquire_after",
        ),
        ("eat", GROUPS[1].0, GROUPS[2].0, "eat_before", "eat_after"),
        (
            "transfer",
            GROUPS[2].0,
            GROUPS[3].0,
            "transfer_before",
            "transfer_after",
        ),
    ] {
        let mut lower = 0;
        let mut upper = i64::MAX;
        for &id in peers {
            lower = lower.max(if v2 { clock(id, "ready")? } else { start(id)? });
        }
        for &id in next {
            upper = upper.min(if v2 {
                process(id, "start")?
            } else {
                start(id)?
            });
        }
        if action == "eat"
            && let Some(ate) = apple
        {
            upper = upper.min(ate);
        }
        if action == "transfer" {
            upper = upper.min(final_admit[A]);
        }
        let mut server_range = Value::Null;
        if let Some(s) = &server {
            let lo = (s.mark("END", before)? + s.low)
                .checked_mul(US)
                .ok_or_else(|| eyre!("server time overflow"))?;
            let hi = (s.mark("BEGIN", after)? + s.high + 1)
                .checked_mul(US)
                .ok_or_else(|| eyre!("server time overflow"))?
                - 1;
            lower = lower.max(lo);
            upper = upper.min(hi);
            server_range = json!({"last_before":before,"first_after":after,"earliest_unix_us":lo,"latest_unix_us":hi});
        }
        let claimed = integer(&db["actions"][action]["claim_unix_us"])?;
        ensure!(
            (lower..=upper).contains(&claimed),
            "claim outside observed server or session bounds for {action}"
        );
        // Where save crossed a second, all three claims must admit one common
        // fixed timezone origin for the whole Pumpkin process.
        if let (Some(s), Some((low, high))) = (&server, &mut shared_origin) {
            *high = (*high).min(claimed / US - s.mark("END", before)?);
            *low = (*low).max(claimed / US - s.mark("BEGIN", after)?);
            ensure!(low <= high, "no shared server-clock alignment for {action}");
        }
        bounds.insert(action.into(),json!({"earliest_unix_us":lower,"latest_unix_us":upper,"native_apple_consumed_unix_us":if action=="eat" {apple} else {None},"active_sessions":peers,"following_sessions":next,"server_bracket":server_range,"server_clock":if server.is_some(){"local seconds aligned with final world save"}else{"unmeasured"}}));
    }
    Ok(json!(bounds))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_recorded_seconds_without_reader_timezone() {
        assert_eq!(second("\x1b[2m23:59:59\x1b[0m INFO"), Some(86399));
        assert_eq!(second("00:00:00  INFO"), Some(0));
        for bad in ["04:60:00", "04:00:60", "24:00:00", "x4:00:00"] {
            assert_eq!(second(bad), None);
        }
    }
}
