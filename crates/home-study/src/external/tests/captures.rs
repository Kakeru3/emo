use super::*;

// Rebind the entire first world (both treatments, three evaluation seeds,
// four model arms) so every decision and selected receipt refers to the
// supplied capture. The remaining 936 rows are retained byte-for-byte.
pub(super) fn rebind(bundle: &Path, rows: &[Value], logs: &[Value; 2]) -> Result<Vec<Value>> {
    let mut changed = rows.to_vec();
    let mut histories = Vec::new();
    for (n, log) in logs.iter().enumerate() {
        let bytes = if n == 1 {
            serde_json::to_vec_pretty(log)?
        } else {
            serde_json::to_vec(log)?
        };
        let recording = asset(bundle, &format!("objects/{}", digest(&bytes)), &bytes)?;
        let mut history = read_asset(bundle, &rows[n * 4]["history"])?;
        history["recorded_history"] = recording;
        histories.push(object(bundle, &history)?);
    }
    for group in changed[..24].as_chunks_mut::<8>().0 {
        let receipt = read_asset(bundle, &group[0]["outcome"])?;
        let mut journal = read_asset(bundle, &receipt["observation_journal"])?;
        for (i, row) in group.iter_mut().enumerate() {
            let history = &histories[usize::from(row["shared"].as_bool().unwrap())];
            let mut decision = read_asset(bundle, &row["decision"])?;
            decision["history_sha256"] = history["sha256"].clone();
            let decision = object(bundle, &decision)?;
            row["decision"] = decision.clone();
            row["history"] = history.clone();
            journal["events"][i]["decision_sha256"] = decision["sha256"].clone();
            journal["events"][i]["history_sha256"] = history["sha256"].clone();
        }
        let recording = object(bundle, &journal)?;
        for row in group.iter_mut() {
            let mut receipt = read_asset(bundle, &row["outcome"])?;
            receipt["decision_sha256"] = row["decision"]["sha256"].clone();
            receipt["observation_journal"] = recording.clone();
            row["outcome"] = object(bundle, &receipt)?;
        }
    }
    Ok(changed)
}
fn relabel(log: &mut Value, prefix: &str) {
    let events = log.as_array_mut().unwrap();
    let names: BTreeMap<_, _> = events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            (
                e["id"].as_str().unwrap().to_owned(),
                format!("{prefix}-{}", 10007 + 17 * i),
            )
        })
        .collect();
    for e in events {
        e["id"] = json!(names[e["id"].as_str().unwrap()]);
        let causes = e["causes"].as_array_mut().unwrap();
        for id in &mut *causes {
            *id = json!(names[id.as_str().unwrap()]);
        }
        causes.reverse();
    }
}
fn reschedule(
    seed: u64,
    shared: bool,
    log: &Value,
    peer_change: bool,
    shutter_change: bool,
) -> Result<Value> {
    let events: Vec<world::Event> = serde_json::from_value(log.clone())?;
    let mut trial = world::World::new(seed, world::Names::new(seed, false));
    let work: Vec<_> = events
        .iter()
        .filter(|e| e.verb == "inspect_delivery")
        .collect();
    let mut shutters: Vec<_> = work.iter().map(|e| e.open).collect();
    if shutter_change {
        let open = shutters.iter().position(|&open| open).unwrap();
        let closed = shutters.iter().position(|&open| !open).unwrap();
        shutters.swap(open, closed);
    }
    for (i, (e, open)) in work.into_iter().zip(shutters).enumerate() {
        let mut peer = trial
            .state
            .sites
            .iter()
            .position(|s| s == &e.peer_site)
            .unwrap();
        if i == 0 && peer_change {
            peer = 1 - peer;
        }
        trial.work(if shared { peer } else { 1 - peer }, peer, open)?;
    }
    trial.restore_by_actions()?;
    trial.greet(false);
    trial.verify()?;
    Ok(serde_json::to_value(trial.log)?)
}
pub(super) fn exercise(
    bundle: &Path,
    root: &Path,
    a: &Path,
    pin: &str,
    rows: &[Value],
) -> Result<Value> {
    let mut logs = [Value::Null, Value::Null];
    for (i, log) in logs.iter_mut().enumerate() {
        let h = read_asset(bundle, &rows[i * 4]["history"])?;
        *log = read_asset(bundle, &h["recorded_history"])?;
    }
    let seed = rows[0]["world"].as_u64().unwrap();
    let mut positive = [Value::Null, Value::Null];
    for i in 0..2 {
        positive[i] = reschedule(seed, i == 1, &logs[i], true, true)?;
        assert_ne!(positive[i][0]["peer_site"], logs[i][0]["peer_site"]);
        relabel(
            &mut positive[i],
            if i == 0 {
                "outside-parallel"
            } else {
                "outside-joint"
            },
        );
    }
    let save = |case: &str, source: &[Value; 2]| -> Result<()> {
        let changed = rebind(bundle, rows, source)?;
        let bytes = serde_json::to_vec(&changed)?;
        fs::write(root.join(format!("{case}-rows.json")), &bytes)?;
        fs::write(bundle.join("rows.json"), &bytes)?;
        Ok(())
    };
    save("independently_rescheduled", &positive)?;
    let accepted = intake(a, pin, bundle)?;
    assert_eq!(accepted["external_rows_structurally_verified"], 960);
    let matches = accepted["matched_history_pairs"].as_array().unwrap();
    assert_eq!(matches.len(), 40);
    let pair = matches.iter().find(|v| v["world"] == seed).unwrap();
    assert_ne!(pair["shared_raw_sha256"], pair["parallel_raw_sha256"]);
    assert_ne!(pair["shared_typed_sha256"], pair["parallel_typed_sha256"]);
    assert_eq!(pair["work_shifts_per_history"], 26);
    let mut rejected = BTreeMap::new();
    let mut check = |name: &str, source: &[Value; 2], message: &str| -> Result<()> {
        save(name, source)?;
        let rejected_msg = intake(a, pin, bundle).unwrap_err().to_string();
        assert!(rejected_msg.contains(message), "{name}: {rejected_msg}");
        rejected.insert(name.to_owned(), rejected_msg);
        Ok(())
    };
    let physics = "observed work does not implement";
    let mut same = [logs[0].clone(), logs[0].clone()];
    check("same_83_events_different_format", &same, physics)?;
    relabel(&mut same[1], "different-recorder");
    check("renumbered_parallel_as_joint", &same, physics)?;
    same[1][0]["focus"] = json!("changed descriptive focus");
    check("changed_focus_parallel_as_joint", &same, physics)?;
    check(
        "exchanged_physical_treatments",
        &[logs[1].clone(), logs[0].clone()],
        physics,
    )?;
    let mut wrong = logs.clone();
    wrong[1][2]["causes"] = json!([wrong[1][1]["id"]]);
    check("missing_joint_input", &wrong, "causes differ")?;
    wrong = logs.clone();
    wrong[0][2]["causes"] = json!([wrong[0][0]["id"]]);
    check(
        "parallel_receipt_uses_other_worker",
        &wrong,
        "causes differ",
    )?;
    wrong = logs.clone();
    wrong[0][1]["id"] = wrong[0][0]["id"].clone();
    check("duplicate_event_id", &wrong, "duplicate or empty")?;
    wrong = logs.clone();
    wrong[1].as_array_mut().unwrap().swap(1, 2);
    check("out_of_order_native_events", &wrong, "causes differ")?;
    wrong = logs.clone();
    wrong[1][5]["wood_after"] = json!(0);
    check(
        "impossible_mid_history_stock",
        &wrong,
        "native event differs",
    )?;
    wrong = logs.clone();
    wrong[1][6]["at"] = json!(1);
    check("discontinuous_clock", &wrong, "native event differs")?;
    wrong = logs.clone();
    wrong[1][0]["position"] = json!(i32::MIN);
    check("outside_reach_extreme", &wrong, "outside local reach")?;
    wrong = logs.clone();
    wrong[1][0]["fatigue"] = json!(u16::MAX);
    check("counter_ceiling", &wrong, "native clock or counter range")?;
    wrong = logs.clone();
    wrong[1][0]["at"] = json!(0);
    check("first_tick_underflow", &wrong, "missing first bench tick")?;
    wrong = logs.clone();
    wrong[1] = reschedule(seed, true, &logs[1], true, false)?;
    check(
        "unmatched_actual_peer_shifts",
        &wrong,
        "paired peer work schedule",
    )?;
    wrong[1] = reschedule(seed, true, &logs[1], false, true)?;
    check(
        "unmatched_actual_shutters",
        &wrong,
        "unequal history exposure/cost",
    )?;
    Ok(json!({"positive":accepted,"rejected":rejected,"world":seed,
    "positive_capture":"Both histories use a different feasible peer schedule and shutter pattern; capture-local event IDs are remapped, joint causes reordered, shared raw JSON pretty printed."}))
}
