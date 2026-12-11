//! Read-only G02 reconstruction and reference inventory resynchronization.
use super::*;
#[path = "g02_chronology.rs"]
mod chronology;
#[path = "g02_sessions.rs"]
mod sessions;
pub(super) fn count(v: &Value) -> Result<u64> {
    let inv = &v["inventory"];
    ensure!(
        v["vanilla_stacks"] == true
            && inv["observed_complete"] == true
            && v["absolute_packet"]
                .as_u64()
                .is_some_and(|i| i > 0 && i <= inv["revision"].as_u64().unwrap_or(0))
            && inv["revision"]
                .as_u64()
                .is_some_and(|i| i <= v["watermark"].as_u64().unwrap_or(0)),
        "no absolute inventory lineage"
    );
    let slots = inv["slots"].as_array().ok_or_else(|| eyre!("slots"))?;
    ensure!(slots.len() == 46, "incomplete own menu");
    let mut total = 0;
    for (i, s) in slots.iter().enumerate() {
        ensure!(s["slot_id"] == format!("slot.{i}"), "wrong slot layout");
        let quantity = s["quantity"]
            .as_u64()
            .ok_or_else(|| eyre!("invalid quantity"))?;
        ensure!(
            quantity <= 64
                && s.get("component_digest") == Some(&Value::Null)
                && s.get("item_ref").is_some(),
            "invalid ordinary slot"
        );
        if quantity == 0 {
            ensure!(s["item_ref"].is_null(), "invalid empty slot");
        } else {
            ensure!(
                s["item_ref"]
                    .as_str()
                    .is_some_and(|x| x == "minecraft:apple"),
                "unexpected stock"
            );
            total += quantity;
        }
    }
    Ok(total)
}
fn server_count(log: &str, label: &str, account: &str) -> Result<u64> {
    let (_, t) = log
        .split_once(&format!("[Server] G02_BEGIN_{label}"))
        .ok_or_else(|| eyre!("missing before count {label}"))?;
    let (window, _) = t
        .split_once(&format!("[Server] G02_END_{label}"))
        .ok_or_else(|| eyre!("missing after count {label}"))?;
    let mut amounts = vec![];
    for line in window.lines() {
        if let Some((_, tail)) = line.split_once("Found ")
            && let Some((n, id)) = tail.split_once(" matching item(s) on player ")
            && id.trim() == account
        {
            amounts.push(n.parse()?);
        }
        if line.contains(&format!("No items were found on player {account}")) {
            amounts.push(0);
        }
    }
    ensure!(
        amounts.len() == 1,
        "unrecognized server count {label}: {window}"
    );
    Ok(amounts[0])
}
fn read_stage(path: &Path, stage: &str) -> Result<Value> {
    let bytes = fs::read_to_string(path)?;
    let mut found = vec![];
    for line in bytes.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["stage"] == stage {
            found.push(row["value"].clone());
        }
    }
    ensure!(found.len() == 1, "ambiguous or absent player stage");
    Ok(found.remove(0))
}
pub(super) fn stored(db: &mut Store, branch: &str, owner: &str, id: &str) -> Result<Value> {
    let scope = Scope {
        agent_id: owner,
        branch_id: branch,
    };
    let rev = db
        .committed_revision(scope, id)?
        .ok_or_else(|| eyre!("absent {id}"))?;
    let f = db
        .frame(scope, Some(rev))?
        .ok_or_else(|| eyre!("missing frame"))?;
    ensure!(
        f.commit_id == id && f.digest == persistence::digest(&f.state),
        "frame bytes changed"
    );
    let value = serde_json::from_slice(&f.state)?;
    ensure!(
        serde_json::to_vec(&value)? == f.state,
        "frame differs from original serialization"
    );
    Ok(value)
}
pub(super) fn gap(previous: &Value) -> Value {
    json!({"profile":"private.g02.read_gap.v1","owner":previous["owner"],
        "source_session":previous["source_session"],"last_known_revision":previous["inventory"]["revision"],
        "require_fresh_absolute":true})
}
pub(super) fn reconcile(previous: &Value, missing: &Value, fresh: &Value) -> Result<Value> {
    let previous_qty = count(previous)?;
    let now = count(fresh)?;
    let inv = &fresh["inventory"];
    let old = &previous["inventory"];
    ensure!(
        missing == &gap(previous)
            && previous["owner"].as_str().is_some()
            && previous["owner"] == fresh["owner"]
            && inv["owner_ref"] == fresh["owner"]
            && old["owner_ref"] == previous["owner"]
            && inv["inventory_id"] == old["inventory_id"]
            && inv["slot_layout_id"] == old["slot_layout_id"]
            && inv["slot_layout_id"] == "java.777.player_menu"
            && inv["visibility"] == "own_body"
            && fresh["source_session"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && fresh["source_session"] != previous["source_session"]
            && fresh["absolute_packet"] == inv["revision"],
        "expected matching fresh complete own login absolute after gap"
    );
    Ok(
        json!({"profile":"private.g02.inventory-restored.v1","owner":fresh["owner"],
        "previous_session":previous["source_session"],"previous_revision":old["revision"],"previous_known_apples":previous_qty,
        "source_session":fresh["source_session"],"inventory":inv,"known_apples":now,"inferred_actions":[]}),
    )
}
fn server_sessions(log: &str, reg: &Value) -> Result<()> {
    let port = reg["port"]
        .as_u64()
        .filter(|p| (1..=65535).contains(p))
        .ok_or_else(|| eyre!("server port"))?;
    for marker in [
        "Starting Pumpkin ",
        "No level.dat in world, creating a new world with seed ",
        &format!("Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}"),
        "The server has stopped.",
    ] {
        ensure!(
            log.matches(marker).count() == 1,
            "missing or repeated world lifetime marker {marker}"
        );
    }
    ensure!(
        log.lines()
            .filter(|l| l.ends_with(" joined the game"))
            .count()
            == 9
            && log
                .lines()
                .filter(|l| l.ends_with(" left the game"))
                .count()
                == 9,
        "unexpected server login/logout count"
    );
    // Per-person phases accept either login order for the two simultaneous players.
    for (owner, phases) in [
        (
            A,
            vec![
                vec![],
                vec!["acquire_before", "acquire_after"],
                vec!["eat_before", "eat_after"],
                vec!["transfer_before", "transfer_after"],
                vec!["resident_final"],
            ],
        ),
        (
            B,
            vec![
                vec![],
                vec!["supply_before", "supply_after"],
                vec!["receive_after"],
                vec!["partner_final"],
            ],
        ),
    ] {
        let mut phase = 0;
        let mut online = false;
        let mut markers = vec![];
        for line in log.lines() {
            if line.ends_with(&format!("{owner} joined the game")) {
                ensure!(!online && phase < phases.len(), "out-of-order server join");
                online = true;
            }
            if line.ends_with(&format!("{owner} left the game")) {
                ensure!(
                    online && markers == phases[phase],
                    "missing or misplaced normal server session {owner}"
                );
                online = false;
                phase += 1;
                markers.clear();
            }
            if let Some((_, name)) = line.split_once("[Server] G02_BEGIN_")
                && phases.iter().flatten().any(|&id| id == name)
            {
                ensure!(online, "count outside logged-in player lifetime");
                markers.push(name);
            }
        }
        ensure!(
            !online && phase == phases.len(),
            "missing normal reconnect for {owner}"
        );
    }
    let expected = [
        "acquire_before",
        "supply_before",
        "acquire_after",
        "supply_after",
        "eat_before",
        "eat_after",
        "transfer_before",
        "transfer_after",
        "receive_after",
        "resident_final",
        "partner_final",
    ];
    let actual = log
        .lines()
        .filter_map(|line| line.split_once("[Server] G02_").map(|(_, label)| label));
    let expected = expected
        .iter()
        .flat_map(|label| [format!("BEGIN_{label}"), format!("END_{label}")]);
    ensure!(actual.eq(expected), "wrong server count marker order");
    Ok(())
}
pub(in super::super) fn inspect(root: &Path) -> Result<Value> {
    let reg = load(&root.join("registration.json"))?;
    let branch = reg["branch"]
        .as_str()
        .ok_or_else(|| eyre!("missing branch"))?;
    ensure!(
        matches!(
            reg["profile"].as_str(),
            Some("private.g02.v1" | "private.g02.v2")
        ) && branch
            .strip_prefix("g02-")
            .and_then(|n| n.parse::<u64>().ok())
            .is_some()
            && reg["protocol"] == 777
            && reg["actors"] == json!([A, B])
            && reg["food"] == "minecraft:apple"
            && reg["initial_donor_supply"] == 3,
        "wrong G02 profile"
    );
    let mut db = Store::connect(&url()?)?;
    let saved = |db: &mut Store, owner: &str, id: &str| stored(db, branch, owner, id);
    ensure!(
        fs::read(root.join("protocol.md"))? == include_bytes!("../fixture/g02-food-v1.md")
            && reg["registration_sha256"] == digest(&root.join("protocol.md"))?,
        "registration changed"
    );
    for (owner, expected_actions) in [(A, 2), (B, 1)] {
        let scope = Scope {
            agent_id: owner,
            branch_id: branch,
        };
        ensure!(
            saved(&mut db, owner, "study.open")?
                == json!({"profile":"private.g02.registration.v1","registration_sha256":digest(&root.join("registration.json"))?})
                && db.outbox(scope, None)?.len() == expected_actions,
            "registration or published action set changed"
        );
    }
    let v2 = reg["profile"] == "private.g02.v2";
    if v2 {
        ensure!(
            fs::read(root.join("capture-protocol.md"))?
                == include_bytes!("../fixture/g02-capture-v2.md")
                && reg["capture_sha256"] == digest(&root.join("capture-protocol.md"))?,
            "capture protocol changed"
        );
    }
    let database = evidence::ledger(branch)?;
    let streams = sessions::verify(root, &reg, &database, v2)?;
    let world = evidence::world(root)?;
    let mut traces = serde_json::Map::new();
    for (owner, id, path, stage) in [
        (A, "acquire.before", "acquire", "ready"),
        (A, "acquire.pickup", "acquire", "received"),
        (B, "supply.before", "supply", "ready"),
        (B, "supply.after", "supply", "after"),
        (A, "eat.before", "eat", "ready"),
        (A, "transfer.before", "transfer", "ready"),
        (B, "receive.before", "receive", "ready"),
        (B, "receive.pickup", "receive", "received"),
        (A, "reconnect.absolute", "resident_final", "ready"),
        (B, "reconnect.absolute", "partner_final", "ready"),
    ] {
        let f = saved(&mut db, owner, id)?;
        ensure!(
            f == read_stage(&root.join(format!("{path}.jsonl")), stage)?
                && f["owner"] == owner
                && f["inventory"]["owner_ref"] == owner
                && f["inventory"]["inventory_id"] == format!("own.{owner}"),
            "source mismatch {id}"
        );
        traces.insert(format!("{owner}.{id}"), f);
    }
    let obs = |a: &str, id: &str| &traces[&format!("{a}.{id}")];
    for (actor, source, id) in [
        (B, "supply", "supply"),
        (A, "eat", "eat"),
        (A, "transfer", "transfer"),
    ] {
        let intent = saved(&mut db, actor, id)?;
        let file = root.join(format!("{source}.jsonl"));
        ensure!(
            intent == read_stage(&file, "proposal")?
                && intent == read_stage(&file, "sent")?
                && intent["actor"] == actor
                && intent["branch"] == branch,
            "unbound action"
        );
        let rows = db.outbox(
            Scope {
                agent_id: actor,
                branch_id: branch,
            },
            Some(id),
        )?;
        ensure!(
            rows.len() == 1 && rows[0].delivery == persistence::Delivery::Unknown,
            "wrong action count or status"
        );
    }
    let log = fs::read_to_string(root.join("server.log"))?;
    server_sessions(&log, &reg)?;
    let claim_bounds = chronology::verify(root, &log, &reg, &streams, &database, v2)?;
    let mut commands = vec![
        "execute in minecraft:overworld run forceload add 0 0",
        "tp G02Resident 8.5 205 5.5",
        "tp G02Partner 6.5 205 5.5",
        "execute at G02Resident run fill 1 199 1 15 199 15 stone",
        "execute at G02Resident run fill 5 200 3 5 202 7 stone",
        "execute at G02Resident run fill 9 200 3 9 202 7 stone",
        "tp G02Resident 8.5 200 5.5",
        "tp G02Partner 6.5 200 5.5",
        "give G02Partner apple 3",
        "difficulty normal",
        "effect give G02Resident minecraft:hunger 3 255 true",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    let mut oracle = serde_json::Map::new();
    for (account, label, n) in [
        (A, "acquire_before", 0),
        (B, "supply_before", 3),
        (A, "acquire_after", 3),
        (B, "supply_after", 0),
        (A, "eat_before", 3),
        (A, "eat_after", 2),
        (A, "transfer_before", 2),
        (A, "transfer_after", 1),
        (B, "receive_after", 1),
        (A, "resident_final", 1),
        (B, "partner_final", 1),
    ] {
        commands.extend([
            format!("say G02_BEGIN_{label}"),
            format!("clear {account} minecraft:apple 0"),
            format!("say G02_END_{label}"),
        ]);
        let actual = server_count(&log, label, account)?;
        ensure!(
            actual == n,
            "server apple count {label} expected {n}, observed {actual}"
        );
        oracle.insert(label.into(), json!(actual));
    }
    ensure!(
        fs::read_to_string(root.join("console.log"))?
            .lines()
            .eq(commands.iter().map(String::as_str)),
        "unexpected world mutations or count checks in console log"
    );
    for (owner, id, n) in [
        (A, "acquire.before", 0),
        (B, "supply.before", 3),
        (A, "eat.before", 3),
        (A, "transfer.before", 2),
        (B, "receive.before", 0),
        (A, "reconnect.absolute", 1),
        (B, "reconnect.absolute", 1),
    ] {
        ensure!(
            count(obs(owner, id))? == n,
            "wrong absolute amount {owner}/{id}"
        );
    }
    for (owner, id, next, n) in [
        (A, "acquire.before", "acquire.pickup", 3),
        (B, "receive.before", "receive.pickup", 1),
    ] {
        let first = obs(owner, id);
        let post = obs(owner, next);
        let lower = first["watermark"].as_u64().unwrap();
        ensure!(
            first["source_session"] == post["source_session"]
                && post["own_events"].as_array().unwrap().iter().any(|e| {
                    e["kind"] == "own_item_pickup"
                        && e["amount"] == n
                        && e["client_packet_seq"]
                            .as_u64()
                            .is_some_and(|s| s > lower && s <= post["watermark"].as_u64().unwrap())
                }),
            "no personal pickup receipt"
        );
    }
    let before = obs(A, "eat.before");
    let meal = load(&root.join("withheld-meal-sample.json"))?;
    ensure!(
        meal == read_stage(&root.join("eat.jsonl"), "after")?
            && count(before)? == 3
            && count(&meal)? == 2
            && meal["inventory"]["revision"].as_u64() > before["watermark"].as_u64(),
        "missing genuine withheld meal inventory change"
    );
    let after = &meal;
    let points = |v: &Value| {
        v["food"]["points"]
            .as_u64()
            .ok_or_else(|| eyre!("missing nutrition"))
    };
    ensure!(
        before["source_session"] == after["source_session"]
            && points(after)? > points(before)?
            && after["food"]["packet"].as_u64().unwrap() > before["watermark"].as_u64().unwrap(),
        "no subsequent improvement in own nutrition"
    );
    let previous = obs(A, "transfer.before");
    let newest = obs(A, "reconnect.absolute");
    let gap = saved(&mut db, A, "transfer.observation-gap")?;
    ensure!(
        gap["source_session"] == previous["source_session"]
            && gap["require_fresh_absolute"] == true
            && previous["source_session"] != newest["source_session"]
            && newest["absolute_packet"] == newest["inventory"]["revision"],
        "no new login absolute resynchronization"
    );
    for owner in [A, B] {
        let slots = obs(owner, "reconnect.absolute")["inventory"]["slots"]
            .as_array()
            .ok_or_else(|| eyre!("final slots"))?;
        let hotbar = world[owner]["hotbar"]
            .as_u64()
            .ok_or_else(|| eyre!("saved slot"))? as usize;
        ensure!(
            slots[36 + hotbar]["quantity"] == 1,
            "saved hotbar differs from final login absolute"
        );
    }
    let omitted = load(&root.join("withheld-actor-sample.json"))?;
    ensure!(
        omitted == read_stage(&root.join("transfer.jsonl"), "after")?
            && omitted["source_session"] == gap["source_session"]
            && omitted.get("inventory").is_some()
            && gap.get("inventory").is_none(),
        "gap containment failed"
    );
    let mut restored = Vec::new();
    for (known_id, missing_id, fresh_id, stored_id) in [
        (
            "eat.before",
            "eat.observation-gap",
            "transfer.before",
            "eat.resynchronized",
        ),
        (
            "transfer.before",
            "transfer.observation-gap",
            "reconnect.absolute",
            "transfer.resynchronized",
        ),
    ] {
        let missing = saved(&mut db, A, missing_id)?;
        let state = saved(&mut db, A, stored_id)?;
        ensure!(
            state == reconcile(obs(A, known_id), &missing, obs(A, fresh_id))?,
            "persisted resynchronization mismatch"
        );
        restored.push(state);
    }
    let custody = if v2 {
        let seal = evidence::seal(root, branch)?;
        ensure!(
            seal == load(&root.join("seal.json"))?
                && seal == saved(&mut db, AUDIT, "archive.sealed")?,
            "stopped archive or original database differs from sealed bytes"
        );
        json!({"mode":"full_v2","files":seal["files"],"database_sealed":true})
    } else {
        json!({"mode":"legacy_v1","claim_bounds":claim_bounds,"measured":["ordered client stages","session start and PID","server joins and leaves","saved players","claim timestamp, outgoing bytes and closed admission"],
      "unmeasured":["per-stage clocks","pre-enqueue packet and admission time bounds","per-slot packet numbers","whole stopped archive seal"]})
    };
    Ok(
        json!({"profile":reg["profile"],"branch":branch,"qualification":"REFERENCE_ONLY","sessions":streams,"database":database,"stopped_players":world,"custody":custody,
          "sender_samples":{"supply":{"before":count(obs(B,"supply.before"))?,"after":count(obs(B,"supply.after"))?,"menu_unchanged":obs(B,"supply.before")["inventory"]==obs(B,"supply.after")["inventory"]},
          "transfer":{"before":count(previous)?,"after":count(&omitted)?,"menu_unchanged":previous["inventory"]==omitted["inventory"]}},
          "researcher_withheld":{"meal":meal,"transfer":omitted},"earned_credit":0,"choices":"fixed reference experiment","ordinary_requests":{"supply_stack":1,"use_once":1,"transfer_one":1},"server_apple_counts":oracle,"own_observations":traces,"actor_gap":gap,"withheld_meal_before_after":[count(before)?,count(after)?],"restored":restored,"original_actions_general_receipt":"UNKNOWN; no retry or credit","reconciled_actor_apples":1}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn absolute(session: &str, revision: u64, quantity: u64) -> Value {
        let slots:Vec<_>=(0..46).map(|i|{
            let n=if i==36{quantity}else{0};
            json!({"slot_id":format!("slot.{i}"),"item_ref":if n>0{Some("minecraft:apple")}else{None},"quantity":n,"component_digest":null})
        }).collect();
        json!({"owner":A,"source_session":session,"vanilla_stacks":true,"watermark":revision,"absolute_packet":revision,
        "inventory":{"observed_complete":true,"owner_ref":A,"inventory_id":format!("own.{A}"),"visibility":"own_body","revision":revision,"slot_layout_id":"java.777.player_menu","slots":slots}})
    }
    #[test]
    fn fresh_session_may_have_smaller_revision_without_inferring_missing_actions() {
        let old = absolute("before", 99, 3);
        let new = absolute("after", 17, 2);
        let v = reconcile(&old, &gap(&old), &new).unwrap();
        assert_eq!(v["known_apples"], 2);
        assert_eq!(v["inventory"], new["inventory"]);
        assert_eq!(v["inferred_actions"], json!([]));
    }
    #[test]
    fn reject_partial_foreign_and_old_session_samples_at_resynchronization() {
        let old = absolute("before", 99, 3);
        let new = absolute("after", 17, 2);
        let missing = gap(&old);
        for (pointer, value) in [
            ("/inventory/observed_complete", json!(false)),
            ("/source_session", json!("before")),
            ("/absolute_packet", json!(13)),
            ("/owner", json!(B)),
            ("/inventory/inventory_id", json!("foreign")),
            ("/inventory/slot_layout_id", json!("other")),
            ("/inventory/slots/7/slot_id", json!("slot.8")),
        ] {
            let mut bad = new.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(reconcile(&old, &missing, &bad).is_err(), "{pointer}");
        }
        let mut unrelated = missing.clone();
        unrelated["last_known_revision"] = json!(100);
        assert!(reconcile(&old, &unrelated, &new).is_err());
    }
    #[test]
    fn count_query_must_yield_one_answer_for_requested_person_within_markers() {
        let s = "[Server] G02_BEGIN_t\nFound 2 matching item(s) on player G02Resident\n[Server] G02_END_t\nFound 3 matching item(s) on player G02Partner";
        assert_eq!(server_count(s, "t", A).unwrap(), 2);
        assert!(server_count(s, "t", B).is_err());
    }
}
