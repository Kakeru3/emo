//! The parent waits for each process before launching the next. All host stamps
//! use truncated CLOCK_MONOTONIC milliseconds. World ticks have their own order.
use super::*;

fn stamp(row: &Value) -> Result<u64> {
    count(&row["stamp_ms"])
}
fn login_ms(row: &Value) -> Result<u64> {
    count(&row["motion_packets"]["login"][0]["received_ms"])
}

fn setup_history(
    setup: &[Value],
    identity: &Value,
    ordinary: &Value,
    timed: bool,
    launched: u64,
) -> Result<()> {
    let [terrain, grounded, end] = setup else {
        bail!("incomplete setup clock sequence");
    };
    let session = &grounded["source_session"];
    ensure!(
        terrain["phase"] == "terrain"
            && grounded["phase"] == "setup_grounded"
            && end["complete"] == "_g01-setup"
            && terrain["source_session"] == *session
            && end["source_session"] == *session
            && grounded["scope"] == identity["scope"]
            && grounded["uuid"] == ordinary["uuid"]
            && session.as_str().is_some_and(|s| !s.is_empty()),
        "wrong setup clock source"
    );
    let terrain_seq = count(&terrain["watermark"])?;
    let terrain_time = if timed { Some(stamp(terrain)?) } else { None };
    let mut previous = std::collections::BTreeMap::new();
    let mut prior_watermark = 0;
    let mut prior_stamp = launched;
    for row in [grounded, end] {
        let t = stamp(row)?;
        let watermark = count(&row["watermark"])?;
        let history = &row["motion_packets"];
        let full = identity["motion_profile"] == "protocol777.motion.v3";
        ensure!(
            history["profile"] == identity["motion_profile"]
                && history["gaps"] == json!([])
                && (!full
                    || (history["through_seq"] == row["watermark"]
                        && history["connection_errors"].as_u64() == Some(0)
                        && row["connection_alive"] == true))
                && row["source_session"] == *session
                && terrain_seq <= watermark
                && prior_watermark <= watermark
                && prior_stamp <= t
                && terrain_time.is_none_or(|v| v <= t),
            "setup capture clock or coverage differs"
        );
        let mut events = std::collections::BTreeMap::new();
        for field in ["login", "updates"] {
            let items = history[field]
                .as_array()
                .ok_or_else(|| eyre!("missing setup packet history"))?;
            let mut last = 0;
            for event in items {
                let seq = count(&event["seq"])?;
                ensure!(
                    last < seq && seq <= watermark && events.insert(seq, event).is_none(),
                    "duplicate or disordered setup receipt"
                );
                last = seq;
            }
        }
        let logins = history["login"].as_array().unwrap();
        ensure!(
            logins.len() == 1
                && logins[0]["entity"] == grounded["entity"]
                && logins[0]["seq"] == grounded["login"]
                && count(&logins[0]["seq"])? <= terrain_seq,
            "ambiguous setup login"
        );
        let sync = history["updates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == "player_position")
            .ok_or_else(|| eyre!("missing initial setup synchronization"))?;
        let first_sync = count(&sync["seq"])?;
        ensure!(
            count(&logins[0]["seq"])? < first_sync
                && first_sync <= terrain_seq
                && (!full || sync["local_entity"] == grounded["entity"]),
            "initial setup sync outside login and terrain"
        );
        if row["phase"] == "setup_grounded" {
            let teleport = &row["absolute_teleport"];
            let event = events
                .get(&count(&teleport[0])?)
                .ok_or_else(|| eyre!("missing setup teleport receipt"))?;
            ensure!(
                event["kind"] == "player_position"
                    && event["position"] == teleport[1]
                    && (!full || event["local_entity"] == grounded["entity"]),
                "unbound setup teleport receipt"
            );
        }
        ensure!(
            previous
                .iter()
                .all(|(seq, event)| events.get(seq) == Some(event)),
            "changed historical setup receipt"
        );
        let mut last_time = 0;
        for (seq, event) in &events {
            let received = count(&event["received_ms"])?;
            ensure!(
                last_time <= received && received <= t,
                "setup receipt outside ordered sample clock"
            );
            if let Some(at) = terrain_time {
                ensure!(
                    if *seq <= terrain_seq {
                        received <= at
                    } else {
                        at <= received
                    },
                    "setup receipt and terrain watermark disagree"
                );
            }
            if !previous.contains_key(seq) {
                ensure!(
                    prior_watermark < *seq && prior_stamp <= received,
                    "late disclosed setup receipt precedes recorded boundary"
                );
            }
            last_time = received;
        }
        previous = events;
        prior_watermark = watermark;
        prior_stamp = t;
    }
    Ok(())
}

pub(super) fn verify(root: &Path, id: &Value, walk: &[Value], rejoin: &[Value]) -> Result<()> {
    let timed = id["clock_profile"] == CLOCK_PROFILE;
    ensure!(
        id["setup_profile"] == "preloaded-grounded.v2",
        "missing clocked setup"
    );
    let setup = rows(root, "setup.jsonl")?;
    ensure!(setup.len() == 3, "incomplete setup clock sequence");
    let streams = [
        ("setup", setup.as_slice(), &setup[1]),
        ("walk", walk, &walk[0]),
        ("rejoin", rejoin, &rejoin[0]),
    ];
    let windows = if timed {
        rows(root, CLOCK_FILE)?
    } else {
        Vec::new()
    };
    if timed {
        ensure!(
            windows.len() == streams.len()
                && id["clock_domain"].as_str().is_some_and(|s| s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
            "wrong controller clock domain or process count"
        );
    }
    let setup_launch = if timed {
        count(&windows[0]["launched_ms"])?
    } else {
        0
    };
    setup_history(&setup, id, &walk[0], timed, setup_launch)?;
    let mut prior_end = 0;
    let mut seen = std::collections::BTreeSet::new();
    for (i, (stem, observations, first)) in streams.into_iter().enumerate() {
        let session = first["source_session"]
            .as_str()
            .ok_or_else(|| eyre!("missing session identifier"))?;
        let login = login_ms(first)?;
        let completion = stamp(observations.last().unwrap())?;
        ensure!(
            !session.is_empty()
                && seen.insert(session)
                && prior_end <= login
                && login <= completion,
            "overlapping or reversed process handover"
        );
        prior_end = completion;
        if timed {
            let window = &windows[i];
            let launch = count(&window["launched_ms"])?;
            let finish = count(&window["finished_ms"])?;
            ensure!(
                window["mode"] == stem
                    && window["source_session"] == session
                    && launch <= login
                    && completion <= finish
                    && (i == 0 || count(&windows[i - 1]["finished_ms"])? <= launch),
                "recorded child lifetime or handover reversed"
            );
            for row in observations {
                ensure!(
                    row["clock_domain"] == id["clock_domain"]
                        && row["source_session"] == session
                        && (launch..=finish).contains(&stamp(row)?),
                    "foreign process clock or observation outside lifetime"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn oracle_window(audit: &[Value], sample: &Value, release: &Value) -> Result<()> {
    let mut lower = stamp(sample)?;
    let upper = stamp(release)?;
    for field in audit {
        let request = count(&field["request_ms"])?;
        let observed = count(&field["observed_ms"])?;
        ensure!(
            lower <= request && request <= observed && observed <= upper,
            "oracle host clock outside checkpoint"
        );
        lower = observed;
    }
    Ok(())
}
