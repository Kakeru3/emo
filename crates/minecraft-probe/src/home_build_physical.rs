//! Cross-check the private controller's retained ordinary sessions, continuation and independent oracle.
use super::*;
use std::collections::BTreeSet;

fn uint(v: &Value, field: &str) -> Result<u64> {
    v[field]
        .as_u64()
        .ok_or_else(|| eyre!("missing {field} in ordinary home capture"))
}
/// A server transcript can bound an event to its real login interval. Its
/// local clock has one-second resolution; UTC and monotonic offsets are
/// unknown and independent. Retain the intersection of feasible offsets.
#[derive(Default)]
pub(super) struct ServerWindows {
    by_actor: [Vec<(Option<i64>, Option<i64>)>; 2],
}
#[derive(Default)]
struct ClockOffset(Option<(i128, i128)>);
impl ClockOffset {
    fn observe(&mut self, event_us: i128, window: (Option<i64>, Option<i64>)) -> Result<()> {
        if let (Some(join), Some(leave)) = window {
            let lo = event_us - (i128::from(leave) + 1) * 1_000_000 + 1;
            let hi = event_us - i128::from(join) * 1_000_000;
            let (low, high) = self.0.map_or((lo, hi), |(l, h)| (lo.max(l), hi.min(h)));
            ensure!(
                low <= high,
                "ordinary source outside original server login interval"
            );
            self.0 = Some((low, high));
        }
        Ok(())
    }
}
fn time_of_day(line: &str) -> Result<Option<i64>> {
    let line = line.strip_prefix("\x1b[2m").unwrap_or(line);
    let bytes = line.as_bytes();
    if bytes.get(2) != Some(&b':') || bytes.get(5) != Some(&b':') {
        return Ok(None);
    }
    let pair = |i: usize| -> Result<i64> {
        let chars = bytes
            .get(i..i + 2)
            .ok_or_else(|| eyre!("missing server clock digits"))?;
        ensure!(
            chars.iter().all(u8::is_ascii_digit),
            "invalid server log clock"
        );
        Ok(i64::from(chars[0] - b'0') * 10 + i64::from(chars[1] - b'0'))
    };
    let (h, m, s) = (pair(0)?, pair(3)?, pair(6)?);
    ensure!(h < 24 && m < 60 && s < 60, "invalid server time of day");
    Ok(Some(h * 3600 + m * 60 + s))
}
/// Reopen the actual player streams, including the two sessions outside the Core input journal.
pub(super) fn sessions(
    root: &Path,
    id: &Value,
    audit: &Value,
    ticks: &[u64],
    windows: &ServerWindows,
) -> Result<()> {
    let branch = id["scope"].as_str().ok_or_else(|| eyre!("missing scope"))?;
    let world = id["world"].as_str().ok_or_else(|| eyre!("missing world"))?;
    let monitored = audit["format"] != "g03.home.read.v2";
    let mut names = BTreeSet::new();
    let mut previous_login = 0;
    let mut incarnations = [1, 1];
    let mut utc = ClockOffset::default();
    let mut mono = ClockOffset::default();
    let mut previous_tick = 0;
    let mut previous_stamp = 0;
    for (name, actor, mode, stages, stock) in [
        (
            "watch",
            RES,
            "_home-watch",
            &["watching", "observed"][..],
            2,
        ),
        (
            "partner-left",
            PEER,
            "_home-left",
            &["origin", "intent", "enqueued"],
            1,
        ),
        ("partner-check", PEER, "_home-read", &["read"], 0),
        (
            "middle",
            RES,
            "_home-middle",
            &["origin", "intent", "enqueued"],
            2,
        ),
        ("midpoint-read", RES, "_home-audit-read", &["read"], 1),
        ("restart-read", RES, "_home-read", &["read"], 1),
        (
            "right",
            RES,
            "_home-right",
            &["origin", "intent", "enqueued"],
            1,
        ),
        ("complete-read", RES, "_home-read", &["read"], 0),
        (
            "final-stock-HomeResident",
            RES,
            "_home-audit-read",
            &["read"],
            0,
        ),
        (
            "final-stock-HomePartner",
            PEER,
            "_home-audit-read",
            &["read"],
            0,
        ),
    ] {
        let rows = lines(root, &format!("{name}.jsonl"))?;
        ensure!(
            rows.len() == stages.len() + 2
                && rows[0]["stage"] == "login_scene"
                && rows.last() == Some(&json!({"finished":mode}))
                && stages.iter().zip(&rows[1..]).all(|(s, r)| r["stage"] == *s),
            "incomplete or misordered ordinary session {name}"
        );
        let login = &rows[0]["value"];
        let sample = &rows[1]["value"];
        home_build_state::physical_sync(login, monitored)?;
        let (_, start) = custody::identity_ns(&login["session"])?;
        let stamp = uint(login, "stamp_ms")?;
        let tick = uint(&login["frame"], "latest_server_game_tick")?;
        let account = usize::from(actor == PEER);
        let range = *windows.by_actor[account]
            .get(incarnations[account])
            .ok_or_else(|| eyre!("missing original server connection"))?;
        incarnations[account] += 1;
        utc.observe(i128::from(start / 1000), range)?;
        mono.observe(i128::from(stamp) * 1000, range)?;
        mono.observe(i128::from(uint(sample, "stamp_ms")?) * 1000, range)?;
        if name == "watch" {
            mono.observe(
                i128::from(uint(&rows[2]["value"], "observed_ms")?) * 1000,
                range,
            )?;
        }
        if stages.contains(&"enqueued") {
            let ack = &rows[3]["value"];
            mono.observe(i128::from(uint(ack, "stamp_ms")?) * 1000, range)?;
            mono.observe(i128::from(uint(&ack["outgoing"], "sent_ms")?) * 1000, range)?;
        }
        ensure!(
            login["actor"] == actor
                && login["scope"] == branch
                && login["world"] == world
                && login["uuid"] == audit["lives"][actor]["uuid"]
                && login["uuid"] == sample["uuid"]
                && login["session"] == sample["session"]
                && names.insert(login["session"].as_str().unwrap().to_owned())
                && start >= previous_login
                && login["motion"]["login"] == sample["motion"]["login"]
                && login["motion"]["updates"] == sample["motion"]["updates"]
                && uint(&login["motion"]["login"][0], "received_ms")? >= previous_stamp
                && tick >= previous_tick
                && tick > 0
                && stamp <= uint(sample, "stamp_ms")?
                && uint(&login["frame"], "client_packet_seq")?
                    <= uint(&sample["frame"], "client_packet_seq")?
                && login["frame"]["body"]["vitals"]["health_points"]
                    .as_f64()
                    .is_some_and(|h| h > 0.)
                && login["frame"]["body"]["position"]
                    == json!([if actor == RES { 8.7 } else { 6.7 }, 200.0, 4.8]),
            "wrong first-person home connection, position or phase for {name}"
        );
        let origin_tick = uint(&sample["frame"], "latest_server_game_tick")?;
        ensure!(tick <= origin_tick, "reversed session game time for {name}");
        previous_login = start;
        previous_stamp = uint(sample, "stamp_ms")?;
        previous_tick = origin_tick;
        if stages == ["read"] {
            ensure!(
                login == sample,
                "read differs from this login scene in {name}"
            );
            let (panels, n) = home_build_state::observation(sample, actor, branch, world)?;
            let count = match name {
                "partner-check" => 1,
                "midpoint-read" | "restart-read" => 2,
                _ => 3,
            };
            ensure!(
                n == stock && panels == [count >= 1, count >= 2, count >= 3],
                "wrong ordinary geometry or stock at {name}"
            );
        }
        // A Time packet is the client's last known server time. It may lag the
        // server: use the upper bound for earlier scenes, and the measured
        // connection order for later ones.
        if name == "midpoint-read" {
            ensure!(
                origin_tick <= ticks[3],
                "midpoint observer lies after its external check"
            );
        }
        if name == "complete-read" {
            ensure!(
                origin_tick <= ticks[6],
                "complete observation lies after its external check"
            );
        }
        if name.starts_with("final-stock-") {
            // Both terminal reconnections are independently sampled after the
            // final query in this finite scene. An older sample cannot certify it.
            ensure!(
                origin_tick >= ticks[8],
                "terminal ordinary observation does not witness the completed world"
            );
        }
    }
    for actor in [RES, PEER] {
        ensure!(
            lines(root, &format!("setup-{actor}.jsonl"))?
                == [json!({"fixture_setup_session":true})],
            "missing original setup session"
        );
    }
    let mut db = persistence::Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    let last = db
        .frame(
            persistence::Scope {
                agent_id: RES,
                branch_id: branch,
            },
            None,
        )?
        .ok_or_else(|| eyre!("missing resumed state"))?;
    let state: Value = serde_json::from_slice(&last.state)?;
    let actual: Value = serde_json::from_slice(&fs::read(root.join("continuation.json"))?)?;
    ensure!(
        last.commit_id == "complete"
            && actual
                == json!({"scope":branch,"world":world,"state":state,"revision":last.revision,"writer_epoch":last.writer_epoch}),
        "continuation result differs from original resumed life"
    );
    Ok(())
}

pub(super) fn preparation(prefix: &[&str]) -> Result<()> {
    let (initial, rest) = prefix
        .split_first()
        .ok_or_else(|| eyre!("missing original preparation"))?;
    let polls = rest
        .iter()
        .take_while(|&&l| {
            l == "execute in minecraft:overworld if loaded 8 199 3 run time query gametime"
        })
        .count();
    ensure!(
        *initial == "execute in minecraft:overworld run forceload add 0 0"
            && polls > 0
            && rest[polls..]
                == [
                    "execute in minecraft:overworld run fill 1 199 1 15 199 15 stone",
                    "execute in minecraft:overworld run fill 6 200 9 10 202 9 oak_planks",
                    "execute in minecraft:overworld run fill 7 201 8 9 201 8 glowstone",
                    "difficulty peaceful",
                    "tp HomeResident 8.7 205 4.8 0 0",
                    "tp HomePartner 6.7 205 4.8 0 0",
                    "tp HomeResident 8.7 200 4.8 0 0",
                    "give HomeResident minecraft:stone 2",
                    "tp HomePartner 6.7 200 4.8 0 0",
                    "give HomePartner minecraft:stone 1",
                ],
        "unregistered command during preparation or measurement"
    );
    Ok(())
}
/// Match oracle positions in the original server transcript to the actual joined
/// and disconnected players, including the two distinct final inventory readers.
pub(super) fn oracle_windows(log: &str, oracle: &[Value]) -> Result<ServerWindows> {
    let mut windows = ServerWindows::default();
    let mut prior = None;
    let mut day = 0;
    let mut actors = [(0, false); 2];
    let mut rows = oracle.iter().peekable();
    let mut offset = 0;
    for line in log.split_inclusive('\n') {
        let text = line.trim_end();
        let tod = time_of_day(text)?;
        if let (Some(t), Some(p)) = (tod, prior)
            && t < p
        {
            ensure!(p - t > 43200, "server clock reversed across observations");
            day += 86400;
        }
        if tod.is_some() {
            prior = tod;
        }
        let clock = tod.map(|v| day + v);
        for (i, actor) in [RES, PEER].iter().enumerate() {
            if text.ends_with(&format!(" {actor} joined the game")) {
                // Both setup players and later the watcher/left actor overlap.
                // The two departures in either pair have no required order.
                let allowed = match (i, actors[i].0) {
                    (0, 0) => actors[1] == (0, false),
                    (1, 0) => actors[0] == (1, true),
                    (0, 1) => actors[1] == (1, false),
                    (1, 1) => actors[0] == (2, true),
                    (1, 2) => actors[0] == (2, false),
                    (0, 2..=7) => actors[1] == (3, false),
                    (1, 3) => actors[0] == (8, false),
                    _ => false,
                };
                ensure!(
                    allowed,
                    "ordinary player outside controller connection order"
                );
                ensure!(!actors[i].1, "duplicate game login");
                actors[i] = (actors[i].0 + 1, true);
                windows.by_actor[i].push((clock, None));
            } else if text.ends_with(&format!(" {actor} left the game")) {
                ensure!(actors[i].1, "unpaired game departure");
                actors[i].1 = false;
                windows.by_actor[i]
                    .last_mut()
                    .ok_or_else(|| eyre!("original session absent"))?
                    .1 = clock;
            }
        }
        if rows
            .peek()
            .is_some_and(|r| r["server_log_offset"].as_u64() == Some(offset))
        {
            let row = rows.next().unwrap();
            let expected = match row["stage"].as_str() {
                Some("prepared") => [(1, true), (1, true)],
                Some("before") => [(1, false), (1, false)],
                Some("midpoint-read") => [(4, true), (3, false)],
                Some("midpoint") => [(4, false), (3, false)],
                Some("finished") => [(7, false), (3, false)],
                Some("final-stock-HomeResident") => [(8, true), (3, false)],
                Some("final-stock-HomePartner") => [(8, false), (4, true)],
                _ => return Err(eyre!("unknown oracle phase")),
            };
            ensure!(
                actors == expected,
                "physical query outside the original observer's login at {}",
                row["stage"]
            );
        }
        offset += u64::try_from(line.len())?;
    }
    ensure!(
        rows.next().is_none() && actors == [(8, false), (4, false)],
        "missing physical observer or game departure"
    );
    Ok(windows)
}
