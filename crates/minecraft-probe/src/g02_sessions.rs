//! Cross-check ordinary player streams with their process, durable permit and server lifetime.
use super::evidence::{SESSIONS, uuid};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
fn num(v: &Value, key: &str) -> Result<u64> {
    v[key]
        .as_u64()
        .ok_or_else(|| eyre!("missing unsigned {key}"))
}
pub(super) fn clock_order(a: &Value, b: &Value) -> Result<()> {
    for key in ["mono_ns", "unix_us"] {
        ensure!(num(a, key)? <= num(b, key)?, "reversed {key}");
    }
    Ok(())
}
pub(super) fn session_parts(s: &str) -> Result<(u64, u64)> {
    let mut fields = s.split('.');
    ensure!(fields.next() == Some("azalea"), "invalid player session");
    let pid = fields.next().ok_or_else(|| eyre!("missing pid"))?.parse()?;
    let ns = fields
        .next()
        .ok_or_else(|| eyre!("missing start"))?
        .parse()?;
    ensure!(
        fields.next().is_none() && pid > 0 && ns > 0,
        "invalid player identity"
    );
    Ok((pid, ns))
}
fn validate_sample(v: &Value, owner: &str, session: &str, v2: bool) -> Result<()> {
    let inv = &v["inventory"];
    count(v)?;
    let absolute = num(v, "absolute_packet")?;
    let revision = num(inv, "revision")?;
    let watermark = num(v, "watermark")?;
    let food = num(&v["food"], "packet")?;
    ensure!(
        v["owner"] == owner
            && v["source_session"] == session
            && inv["owner_ref"] == owner
            && inv["inventory_id"] == format!("own.{owner}")
            && inv["slot_layout_id"] == "java.777.player_menu"
            && inv["visibility"] == "own_body"
            && food > 0
            && food <= watermark
            && num(&v["food"], "points")? <= 20,
        "wrong sample owner, menu or nutrition watermark"
    );
    let events = v["own_events"]
        .as_array()
        .ok_or_else(|| eyre!("missing own events"))?;
    let mut last = 0;
    for e in events {
        let packet = num(e, "client_packet_seq")?;
        ensure!(
            packet > last
                && packet <= watermark
                && matches!(
                    e["kind"].as_str(),
                    Some("own_item_pickup" | "own_damage" | "own_hurt_animation")
                ),
            "wrong own event or watermark"
        );
        last = packet;
    }
    if v2 {
        let login = num(v, "login_packet")?;
        ensure!(
            login > 0
                && login <= absolute
                && login <= food
                && v["entity_id"].as_i64().is_some()
                && v["body_generation"] == 1
                && v["normal_body"] == true
                && v["health"].as_f64().is_some_and(|h| h > 0. && h <= 20.),
            "invalid current body"
        );
        let packets = v["slot_packets"]
            .as_array()
            .ok_or_else(|| eyre!("missing per-slot packet lineage"))?;
        ensure!(
            packets.len() == 46
                && packets
                    .iter()
                    .all(|s| s.as_u64().is_some_and(|n| absolute <= n && n <= revision))
                && packets.iter().any(|p| p.as_u64() == Some(revision)),
            "invalid per-slot packet lineage"
        );
    }
    Ok(())
}
fn pair(a: &Value, b: &Value, v2: bool) -> Result<()> {
    ensure!(
        a["absolute_packet"] == b["absolute_packet"]
            && num(a, "watermark")? <= num(b, "watermark")?,
        "broken same-session menu lineage"
    );
    for key in ["login_packet", "entity_id"] {
        ensure!(a[key] == b[key], "changed body within session");
    }
    if a["inventory"] != b["inventory"] {
        ensure!(
            num(&b["inventory"], "revision")? > num(a, "watermark")?,
            "changed inventory on old packet"
        );
    }
    if a["food"] != b["food"] {
        ensure!(
            num(&b["food"], "packet")? > num(a, "watermark")?,
            "changed nutrition on old packet"
        );
    }
    if v2 {
        let watermark = num(a, "watermark")?;
        for i in 0..46 {
            let x = &a["slot_packets"][i];
            let y = &b["slot_packets"][i];
            ensure!(
                x == y || y.as_u64().is_some_and(|n| n > watermark),
                "slot packet predates earlier sample"
            );
            ensure!(
                a["inventory"]["slots"][i] == b["inventory"]["slots"][i] || x != y,
                "slot changed without corresponding packet"
            );
        }
    }
    Ok(())
}
fn hotbar(v: &Value) -> Result<usize> {
    let slots = v["inventory"]["slots"]
        .as_array()
        .ok_or_else(|| eyre!("missing menu"))?;
    let indices: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s["quantity"].as_u64().is_some_and(|q| q > 0))
        .map(|(i, _)| i)
        .collect();
    ensure!(
        indices.len() == 1 && (36..45).contains(&indices[0]),
        "wrong apple slot"
    );
    Ok(indices[0] - 36)
}
fn verify_action(
    rows: &[Value],
    label: &str,
    reg: &Value,
    admission: &Value,
    process: &Value,
    claim: &Value,
    v2: bool,
) -> Result<u64> {
    let value = |tag: &str| {
        rows.iter()
            .find(|r| r["stage"] == tag)
            .map(|r| &r["value"])
            .ok_or_else(|| eyre!("missing {tag}"))
    };
    let before = value("ready")?;
    let action = value("proposal")?;
    let (verb, n) = match label {
        "transfer" => ("drop", 2),
        "eat" => ("eat", 3),
        _ => ("supply", 3),
    };
    let session = before["source_session"]
        .as_str()
        .ok_or_else(|| eyre!("session"))?;
    let (pid, _) = session_parts(session)?;
    let claimed = num(admission, "claim_unix_us")?;
    ensure!(
        value("sent")? == action
            && action["step_id"] == label
            && action["profile"] == reg["profile"]
            && action["verb"] == verb
            && action["actor"] == before["owner"]
            && action["branch"] == reg["branch"]
            && action["session"] == session
            && action["revision"] == before["inventory"]["revision"]
            && action["quantity"] == n
            && count(before)? == n
            && num(action, "slot")? == hotbar(before)? as u64
            && num(action, "expires_ms")? > 0
            && num(&admission["process"], "pid")? == pid,
        "misaddressed action, claim time or actuator for {label}"
    );
    // Both capture versions set expires_ms to the local proposal clock + 8 s.
    // Compare only within the common monotonic clock of these local children.
    let issued_ms = num(action, "expires_ms")?
        .checked_sub(8000)
        .ok_or_else(|| eyre!("invalid proposal expiry"))?;
    let after = value("after")?;
    if label == "eat" {
        ensure!(
            count(after)? == 2 && hotbar(after)? == hotbar(before)?,
            "missing measured meal slot change"
        );
    } else {
        let after_n = count(after)?;
        ensure!(
            after_n == n || after_n == if label == "transfer" { 1 } else { 0 },
            "contradictory post-drop source sample"
        );
        if after_n > 0 {
            ensure!(hotbar(after)? == hotbar(before)?, "moved sender stack");
        }
    }
    if v2 {
        let clock = |tag: &str| &rows.iter().find(|r| r["stage"] == tag).unwrap()["clock"];
        ensure!(
            num(clock("ready"), "mono_ns")? / 1_000_000 <= issued_ms
                && issued_ms <= num(clock("proposal"), "mono_ns")? / 1_000_000,
            "expiry outside measured proposal"
        );
        let enq = value("enqueue")?;
        let local = &enq["before_send"];
        let packet = &enq["packet"];
        validate_sample(local, action["actor"].as_str().unwrap(), session, true)?;
        pair(before, local, true)?;
        pair(local, after, true)?;
        ensure!(
            process["process"] == admission["process"]
                && claim["actor"] == action["actor"]
                && claim["branch"] == reg["branch"]
                && claim["message_id"] == label
                && claim["writer_epoch"] == admission["writer_epoch"]
                && claimed >= num(&claim["start"], "unix_us")?
                && claimed <= num(&claim["end"], "unix_us")?,
            "claim or admitted process outside measured boundary"
        );
        for (a, b) in [
            (clock("proposal"), &claim["start"]),
            (&claim["start"], &claim["end"]),
            (&claim["end"], &enq["permit_received"]),
            (&enq["permit_received"], &enq["dispatch_clock"]),
            (&enq["dispatch_clock"], clock("enqueue")),
        ] {
            clock_order(a, b)?;
        }
        let dispatch_ms = num(&enq["dispatch_clock"], "mono_ns")? / 1_000_000;
        ensure!(
            enq["step_id"] == label
                && enq["session"] == session
                && enq["selected_hotbar_slot"] == action["slot"]
                && local["inventory"] == before["inventory"]
                && dispatch_ms < num(enq, "deadline_ms")?
                && dispatch_ms < num(action, "expires_ms")?
                && rows.last().unwrap()["outgoing_food_packets"] == json!([packet]),
            "local food dispatch count, slot or expiry"
        );
        if label == "eat" {
            ensure!(
                packet["packet"] == "use_item"
                    && packet["hand"] == "MainHand"
                    && num(packet, "seq")? > 0
                    && packet["x_rot"].as_f64().is_some()
                    && packet["y_rot"].as_f64().is_some()
                    && num(&local["food"], "points")? < 20,
                "wrong native meal packet"
            );
        } else {
            ensure!(
                packet
                    == &json!({"packet":"player_action","action":if label=="transfer"{"DropItem"}else{"DropAllItems"},
                "direction":"Down","pos":[0,0,0],"seq":0}),
                "wrong native drop packet"
            );
        }
    }
    Ok(issued_ms)
}
pub(super) fn verify(root: &Path, reg: &Value, db: &Value, v2: bool) -> Result<Value> {
    let mut last: BTreeMap<&str, (u64, Value)> = BTreeMap::new();
    let mut previous_issued_ms = 0;
    let mut identities = BTreeSet::new();
    let mut streams = serde_json::Map::new();
    for (label, owner) in SESSIONS {
        let text = fs::read_to_string(root.join(format!("{label}.jsonl")))?;
        ensure!(text.ends_with('\n'), "incomplete player stream");
        let rows: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let action = matches!(label, "supply" | "eat" | "transfer");
        let mut expected = Vec::new();
        if v2 {
            expected.push("connected");
        }
        expected.push("ready");
        if action {
            expected.push("proposal");
            if v2 {
                expected.push("enqueue");
            }
            expected.extend(["sent", "after"]);
        } else if matches!(label, "acquire" | "receive") {
            expected.push("received");
        }
        expected.push("logout");
        ensure!(
            rows.iter()
                .map(|r| r["stage"].as_str().unwrap_or("logout"))
                .eq(expected.iter().copied()),
            "invalid ordered stages in {label}"
        );
        let ready = &rows[usize::from(v2)]["value"];
        let session = ready["source_session"]
            .as_str()
            .ok_or_else(|| eyre!("missing ready session"))?;
        let (pid, start) = session_parts(session)?;
        ensure!(identities.insert((pid, start)), "reused source session");
        let end = rows.last().unwrap();
        ensure!(
            end["ordinary_logout_requested"] == true
                && end["actor"] == owner
                && end["session"] == session,
            "missing ordinary scoped logout"
        );
        let mut process = Value::Null;
        if v2 {
            process = load(&root.join(format!("{label}.process.json")))?;
            let connect = &rows[0]["value"];
            ensure!(
                num(&process["process"], "pid")? == pid
                    && process["actor"] == owner
                    && process["exit_code"] == 0
                    && connect["actor"] == owner
                    && connect["session"] == session
                    && connect["profile_name"] == owner
                    && connect["uuid"] == uuid(owner)
                    && connect["world"] == "minecraft:overworld"
                    && connect["survival"] == true
                    && connect["clock_domain"] == reg["clock_domain"]
                    && start / 1000 >= num(&process["start"], "unix_us")?
                    && start / 1000 <= num(&rows[0]["clock"], "unix_us")?,
                "process start or login identity"
            );
            clock_order(&process["start"], &rows[0]["clock"])?;
            for pair in rows.windows(2) {
                clock_order(&pair[0]["clock"], &pair[1]["clock"])?;
            }
            clock_order(&end["clock"], &process["exit"])?;
        }
        if let Some((previous, exit)) = last.insert(owner, (start, process["exit"].clone())) {
            ensure!(previous <= start, "reused or reordered ordinary login");
            if v2 {
                clock_order(&exit, &process["start"])?;
            }
        }
        ensure!(
            ready["absolute_packet"] == ready["inventory"]["revision"],
            "first sample is not a fresh absolute"
        );
        validate_sample(ready, owner, session, v2)?;
        for row in &rows {
            if matches!(row["stage"].as_str(), Some("after" | "received")) {
                validate_sample(&row["value"], owner, session, v2)?;
                pair(ready, &row["value"], v2)?;
            }
        }
        if action {
            let claim = if v2 {
                load(&root.join(format!("{label}.claim.json")))?
            } else {
                Value::Null
            };
            let issued_ms = verify_action(
                &rows,
                label,
                reg,
                &db["actions"][label],
                &process,
                &claim,
                v2,
            )?;
            ensure!(previous_issued_ms <= issued_ms, "reversed proposal clock");
            previous_issued_ms = issued_ms;
        } else if v2 {
            ensure!(
                end["outgoing_food_packets"] == json!([]),
                "unexpected food dispatch"
            );
        }
        if let Some(row) = rows.iter().find(|r| r["stage"] == "received") {
            let received = &row["value"];
            let n = if label == "receive" { 1 } else { 3 };
            ensure!(
                count(ready)? == 0 && count(received)? == n && hotbar(received).is_ok(),
                "pickup lacks measured held stack"
            );
            let hits: Vec<_> = received["own_events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| {
                    e["kind"] == "own_item_pickup"
                        && e["client_packet_seq"].as_u64() > ready["watermark"].as_u64()
                })
                .collect();
            ensure!(
                hits.len() == 1 && hits[0]["amount"] == n,
                "wrong scoped pickup count"
            );
        }
        let clocks: BTreeMap<_, _> = rows
            .iter()
            .filter_map(|r| {
                r.get("clock")
                    .map(|c| (r["stage"].as_str().unwrap_or("logout"), c))
            })
            .collect();
        streams.insert(
            label.into(),
            json!({"actor":owner,"session":session,"stages":expected,"clocks":clocks,"process":process,
            "local_enqueue":rows.iter().find(|r|r["stage"]=="enqueue").map(|r|&r["value"])}),
        );
    }
    if v2 {
        for (source, recipient) in [("supply", "acquire"), ("transfer", "receive")] {
            let enqueue = &streams[source]["local_enqueue"];
            clock_order(
                &streams[recipient]["clocks"]["ready"],
                &enqueue["permit_received"],
            )?;
            clock_order(
                &enqueue["dispatch_clock"],
                &streams[recipient]["clocks"]["received"],
            )?;
        }
        for (setup, account, first) in [("setup-a", A, "acquire"), ("setup-b", B, "supply")] {
            let proc = load(&root.join(format!("{setup}.process.json")))?;
            ensure!(
                proc["actor"] == account
                    && proc["exit_code"] == 0
                    && num(&proc["process"], "pid")? > 0,
                "invalid fixture process"
            );
            clock_order(&proc["start"], &proc["exit"])?;
            clock_order(&proc["exit"], &streams[first]["process"]["start"])?;
        }
    }
    Ok(json!(streams))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_comparison_accepts_ties_and_rejects_each_reversed_domain() {
        let a = json!({"mono_ns":2000,"unix_us":50});
        assert!(clock_order(&a, &a).is_ok());
        assert!(clock_order(&a, &json!({"mono_ns":2001,"unix_us":50})).is_ok());
        for b in [
            json!({"mono_ns":1999,"unix_us":50}),
            json!({"mono_ns":2001,"unix_us":49}),
        ] {
            assert!(clock_order(&a, &b).is_err());
        }
    }
}
