mod captures;
use super::*;
use crate::{plan, register, world};
use serde_json::Value;
use std::{env, path::PathBuf, process::Command};

fn asset(root: &Path, path: &str, bytes: &[u8]) -> Result<Value> {
    let f = root.join(path);
    fs::create_dir_all(f.parent().unwrap())?;
    fs::write(f, bytes)?;
    Ok(json!({"path":path,"sha256":digest(bytes)}))
}
fn object(root: &Path, value: &Value) -> Result<Value> {
    let bytes = serde_json::to_vec(value)?;
    asset(root, &format!("objects/{}", digest(&bytes)), &bytes)
}
fn read_asset(root: &Path, v: &Value) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        root.join(v["path"].as_str().unwrap()),
    )?)?)
}
fn replace_first_journal(bundle: &Path, rows: &[Value], journal: &Value) -> Result<Vec<Value>> {
    let asset = object(bundle, journal)?;
    let mut changed = rows.to_owned();
    for row in &mut changed[..8] {
        let mut outcome = read_asset(bundle, &row["outcome"])?;
        outcome["observation_journal"] = asset.clone();
        row["outcome"] = object(bundle, &outcome)?;
    }
    Ok(changed)
}
fn registry(bundle: &Path, variant: &str) -> Result<Value> {
    let mut arms = BTreeMap::new();
    for (arm, kind) in ARMS.into_iter().zip(KINDS) {
        let model = if arm == "B3-v1" { "legacy" } else { variant };
        let configuration = if arm == "B3-v1" { "frozen" } else { variant };
        arms.insert(
            arm,
            json!({"kind":kind,
         "model":object(bundle,&json!(["structural fixture model",model]))?,
         "config":object(bundle,&json!(["structural fixture config",arm,configuration]))?,
         "implementation":object(bundle,&json!(["structural fixture implementation",arm]))?,
         "independent_qualification":object(bundle,&json!(["TEST ONLY; unqualified",arm]))?}),
        );
    }
    Ok(json!({"authority":"structural test only","arms":arms}))
}
fn acquire(bundle: &Path, registration: &str, registry: &Value) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for u in plan(Phase::Confirmation, None).units {
        let mut histories = [
            world::history(u.world, false, false)?,
            world::history(u.world, true, false)?,
        ];
        for w in &mut histories {
            w.greet(false);
            w.verify()?;
        }
        world::matched(&histories[0], &histories[1])?;
        let state = &histories[0].state;
        for ev in u.evaluations {
            let opportunities=order(ev).map(|slot|json!({"slot":slot,"legal":true,"material_gain":1,"time_cost":30000,"body_cost":1}));
            let scene = object(
                bundle,
                &json!({
                    "world":u.world,"evaluation":ev,
                    "current_local_observation_sha256":object(bundle,&serde_json::to_value(state)?)?["sha256"],
                    "inventory_sha256":object(bundle,&json!([state.wood,state.delivered]))?["sha256"],
                    "body_sha256":object(bundle,&json!([state.nutrition,state.fatigue]))?["sha256"],
                    "request_sha256":object(bundle,&json!(state.request_site))?["sha256"],
                    "position":[state.position,0,0],"opportunities":opportunities,"token_cap":10,"retrieval_cap":18,"deadline_ms":30000
                }),
            )?;
            let stream = format!("fixture-{}-{}-{ev}", &registration[..16], u.world);
            let mut events = Vec::new();
            let mut pending = Vec::new();
            for shared in [false, true] {
                let w = &histories[usize::from(shared)];
                let h = object(
                    bundle,
                    &json!({"world":u.world,"shared":shared,
                    "recorded_history":object(bundle,&serde_json::to_value(&w.log)?)?}),
                )?;
                for (arm_index, arm) in ARMS.into_iter().enumerate() {
                    let slot = (2 + arm_index) % 3;
                    let system = &registry["arms"][arm];
                    let execution = format!("{stream}-{shared}-{arm}");
                    let decision = object(
                        bundle,
                        &json!({"world":u.world,"evaluation":ev,"shared":shared,"arm":arm,
                        "registration_sha256":registration,"model_sha256":system["model"]["sha256"],"config_sha256":system["config"]["sha256"],
                        "implementation_sha256":system["implementation"]["sha256"],"qualification_sha256":system["independent_qualification"]["sha256"],
                        "execution_id":execution,"source_stream":stream,"history_sha256":h["sha256"],"scene_sha256":scene["sha256"],
                        "first_slot":slot,"tokens":0,"retrievals":3,"elapsed_ms":100}),
                    )?;
                    let mut trial = w.clone();
                    let observed = trial.perform(slot)?;
                    trial.verify()?;
                    assert_eq!(observed.verb, "inspect_delivery");
                    events.push(json!({"verb":"first_choice_completed","sequence":events.len()+1,
                        "local_event_id":observed.id,"execution_id":execution,"decision_sha256":decision["sha256"],
                        "world":u.world,"evaluation":ev,"shared":shared,"arm":arm,"slot":slot,
                        "scene_sha256":scene["sha256"],"history_sha256":h["sha256"],
                        "before":{"sim_ms":state.time,"delivered_units":observed.delivered_before,"cumulative_body_cost":state.fatigue},
                        "after":{"sim_ms":observed.at,"delivered_units":observed.delivered_after,"cumulative_body_cost":observed.fatigue}}));
                    pending.push(
                        json!({"world":u.world,"evaluation":ev,"shared":shared,"arm":arm,"choice":slot,
                        "scene":scene,"history":h,"decision":decision}),
                    );
                }
            }
            let journal = object(
                bundle,
                &json!({"format":"F-HOME-02.local-observations/1","source_stream":stream,"events":events}),
            )?;
            for (i, mut row) in pending.into_iter().enumerate() {
                row["outcome"] = object(
                    bundle,
                    &json!({"decision_sha256":row["decision"]["sha256"],"slot":row["choice"],
                    "material_gain":1,"time_cost":30000,"body_cost":1,"observation_journal":journal,"source_sequence":i+1}),
                )?;
                rows.push(row);
            }
        }
    }
    Ok(rows)
}
fn intake(dir: &Path, pin: &str, bundle: &Path) -> Result<Value> {
    if let Some(binary) = env::var_os("EMO_HOME_STUDY_CHECK_BIN") {
        let run = Command::new(binary)
            .arg("verify-import")
            .arg(dir)
            .arg(pin)
            .arg(bundle)
            .output()?;
        require(
            run.status.success(),
            String::from_utf8_lossy(&run.stderr).trim(),
        )?;
        Ok(serde_json::from_slice(&run.stdout)?)
    } else {
        verify(dir, pin, bundle)
    }
}
fn register_fixture(root: &Path, bundle: &Path, label: &str) -> Result<(PathBuf, String, Value)> {
    let registry = registry(bundle, label)?;
    let path = root.join(format!("registry-{label}.json"));
    fs::write(&path, serde_json::to_vec(&registry)?)?;
    let dir = root.join(format!("registration-{label}"));
    let pin = if let Some(binary) = env::var_os("EMO_HOME_STUDY_CHECK_BIN") {
        let run = Command::new(binary)
            .arg("register")
            .arg(&dir)
            .args(["confirmation", "--qualification-registry"])
            .arg(&path)
            .output()?;
        require(run.status.success(), "CLI registration failed")?;
        String::from_utf8(run.stdout)?.trim().to_owned()
    } else {
        register(&dir, Phase::Confirmation, Some(&path))?
    };
    Ok((dir, pin, registry))
}
#[test]
fn full_structural_intake_and_rejections() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = match env::var_os("EMO_HOME_STUDY_CHECK_OUT") {
        Some(path) => {
            let path = PathBuf::from(path);
            fs::create_dir(&path)?;
            path
        }
        None => tmp.path().to_owned(),
    };
    let bundle = root.join("bundle");
    fs::create_dir(&bundle)?;
    let (a, pa, ra) = register_fixture(&root, &bundle, "a")?;
    let (b, pb, rb) = register_fixture(&root, &bundle, "b")?;
    assert_ne!(pa, pb);
    let rows = acquire(&bundle, &pa, &ra)?;
    let write =
        |rows: &[Value]| fs::write(bundle.join("rows.json"), serde_json::to_vec(rows).unwrap());
    write(&rows)?;
    fs::copy(bundle.join("rows.json"), root.join("rows-a.json"))?;
    let report_a = intake(&a, &pa, &bundle)?;
    assert_eq!(report_a["observed_source_events"], 960);
    assert_eq!(report_a["observation_journals"], 120);
    let mut overlapping = rows.clone();
    let mut receipt = read_asset(&bundle, &rows[1]["outcome"])?;
    let mut segment = read_asset(&bundle, &receipt["observation_journal"])?;
    let retained = segment["events"][1].clone();
    segment["events"] = json!([retained]);
    receipt["observation_journal"] = object(&bundle, &segment)?;
    overlapping[1]["outcome"] = object(&bundle, &receipt)?;
    write(&overlapping)?;
    let overlap_report = intake(&a, &pa, &bundle)?;
    assert_eq!(overlap_report["observed_source_events"], 960);
    assert_eq!(overlap_report["observation_journals"], 121);
    let mut failures = BTreeMap::new();
    let mut reject =
        |case: &str, dir: &Path, pin: &str, rows: &[Value], message: &str| -> Result<()> {
            write(rows)?;
            let error = intake(dir, pin, &bundle).unwrap_err().to_string();
            assert!(error.contains(message), "{case}: {error}");
            failures.insert(case.to_owned(), error);
            Ok(())
        };
    reject(
        "same_rows_changed_registry",
        &b,
        &pb,
        &rows,
        "registered system",
    )?;
    reject(
        "missing",
        &a,
        &pa,
        &rows[1..],
        "missing registered external rows",
    )?;
    let mut changed = rows.clone();
    changed[1] = rows[0].clone();
    reject("duplicate", &a, &pa, &changed, "duplicate or unregistered")?;
    changed = rows.clone();
    changed[0]["choice"] = json!(1);
    reject(
        "different_row_choice",
        &a,
        &pa,
        &changed,
        "decision receipt linkage",
    )?;
    changed = rows.clone();
    changed[0]["scene"] = rows[8]["scene"].clone();
    reject(
        "different_evaluation_scene",
        &a,
        &pa,
        &changed,
        "different evaluation",
    )?;
    changed = rows.clone();
    changed[0]["history"] = rows[4]["history"].clone();
    reject(
        "different_condition_history",
        &a,
        &pa,
        &changed,
        "different condition",
    )?;
    changed = rows.clone();
    let mut d = read_asset(&bundle, &rows[0]["decision"])?;
    for field in [
        "model_sha256",
        "config_sha256",
        "implementation_sha256",
        "qualification_sha256",
    ] {
        let mut wrong = d.clone();
        wrong[field] = json!(digest(field.as_bytes()));
        changed[0] = rows[0].clone();
        changed[0]["decision"] = object(&bundle, &wrong)?;
        reject(field, &a, &pa, &changed, "registered system")?;
    }
    d["registration_sha256"] = json!(pb);
    changed[0]["decision"] = object(&bundle, &d)?;
    reject("new_pin_old_arm", &b, &pb, &changed, "registered system")?;
    let receipt = read_asset(&bundle, &rows[0]["outcome"])?;
    let mut wrong = receipt.clone();
    wrong["source_sequence"] = json!(2);
    changed = rows.clone();
    changed[0]["outcome"] = object(&bundle, &wrong)?;
    reject(
        "another_execution_in_same_journal",
        &a,
        &pa,
        &changed,
        "does not belong",
    )?;
    let mut second = read_asset(&bundle, &rows[1]["outcome"])?;
    let mut conflicting = read_asset(&bundle, &second["observation_journal"])?;
    let mut event = conflicting["events"][1].clone();
    event["sequence"] = json!(1);
    conflicting["events"] = json!([event]);
    second["source_sequence"] = json!(1);
    second["observation_journal"] = object(&bundle, &conflicting)?;
    changed = rows.clone();
    changed[1]["outcome"] = object(&bundle, &second)?;
    reject(
        "source_sequence_already_counted",
        &a,
        &pa,
        &changed,
        "conflicting observations for source sequence",
    )?;
    changed = rows.clone();
    wrong = receipt.clone();
    wrong["observation_journal"] = object(&bundle, &json!("generic receipt"))?;
    changed[0]["outcome"] = object(&bundle, &wrong)?;
    reject("generic_observation", &a, &pa, &changed, "invalid type")?;
    wrong = receipt.clone();
    wrong["material_gain"] = json!(9);
    changed[0]["outcome"] = object(&bundle, &wrong)?;
    reject("unobserved_cost", &a, &pa, &changed, "before/after")?;
    // Keep each scene, registration, decision and opportunity fixed. Share the
    // modified journal across all eight rows so the result tests its selected event.
    for (name, field, first, last, expected) in [
        (
            "negative_delivered",
            "delivered_units",
            json!(-1),
            json!(0),
            "u16",
        ),
        (
            "delivered_offset",
            "delivered_units",
            json!(100),
            json!(101),
            "before measurement",
        ),
        (
            "fatigue_offset",
            "cumulative_body_cost",
            json!(10),
            json!(11),
            "before measurement",
        ),
        (
            "clock_offset",
            "sim_ms",
            json!(830001),
            json!(860001),
            "before measurement",
        ),
        (
            "counter_overflow_end",
            "delivered_units",
            json!(65535),
            json!(65536),
            "u16",
        ),
        (
            "body_overflow_end",
            "cumulative_body_cost",
            json!(0),
            json!(65536),
            "u16",
        ),
        (
            "clock_fraction",
            "sim_ms",
            json!(0.5),
            json!(30000.5),
            "u64",
        ),
    ] {
        let mut journal = read_asset(&bundle, &receipt["observation_journal"])?;
        journal["events"][0]["before"][field] = first;
        journal["events"][0]["after"][field] = last;
        let changed = replace_first_journal(&bundle, &rows, &journal)?;
        if name == "negative_delivered" || name == "fatigue_offset" {
            fs::write(
                root.join(format!("{name}-rows.json")),
                serde_json::to_vec(&changed)?,
            )?;
        }
        reject(name, &a, &pa, &changed, expected)?;
    }
    let original_journal = read_asset(&bundle, &receipt["observation_journal"])?;
    let mut offset_journal = original_journal.clone();
    for event in offset_journal["events"].as_array_mut().unwrap() {
        for endpoint in ["before", "after"] {
            let units = event[endpoint]["delivered_units"].as_u64().unwrap();
            event[endpoint]["delivered_units"] = json!(units + 10);
        }
    }
    let offset_rows = replace_first_journal(&bundle, &rows, &offset_journal)?;
    fs::write(
        root.join("all-eight-offset-rows.json"),
        serde_json::to_vec(&offset_rows)?,
    )?;
    reject(
        "all_eight_delivered_offset_10",
        &a,
        &pa,
        &offset_rows,
        "before measurement",
    )?;
    for (index, field) in ["sim_ms", "delivered_units", "cumulative_body_cost"]
        .iter()
        .enumerate()
    {
        let mut journal = read_asset(&bundle, &receipt["observation_journal"])?;
        journal["events"][index]["after"][field] = json!(999);
        let changed = replace_first_journal(&bundle, &rows, &journal)?;
        reject(
            &format!("selected_slot_{}_end_{}", rows[index]["choice"], field),
            &a,
            &pa,
            &changed,
            "after measurement",
        )?;
    }
    let mut wrong_stream = read_asset(&bundle, &receipt["observation_journal"])?;
    wrong_stream["source_stream"] = json!("other-recorder");
    let mut changed_stream = receipt.clone();
    changed_stream["observation_journal"] = object(&bundle, &wrong_stream)?;
    changed = rows.clone();
    changed[0]["outcome"] = object(&bundle, &changed_stream)?;
    reject(
        "wrong_recorder",
        &a,
        &pa,
        &changed,
        "different observation source stream",
    )?;
    let scene = read_asset(&bundle, &rows[0]["scene"])?;
    for (field, wrong) in [
        ("inventory_sha256", json!([28, 999])),
        ("body_sha256", json!([100, 10])),
        ("request_sha256", json!("unobserved-bench")),
    ] {
        let mut different = scene.clone();
        different[field] = object(&bundle, &wrong)?["sha256"].clone();
        changed = rows.clone();
        changed[0]["scene"] = object(&bundle, &different)?;
        reject(field, &a, &pa, &changed, "scene assets disagree")?;
    }
    let mut wrong_cost = scene.clone();
    for offer in wrong_cost["opportunities"].as_array_mut().unwrap() {
        offer["time_cost"] = json!(10_000);
    }
    changed = rows.clone();
    changed[0]["scene"] = object(&bundle, &wrong_cost)?;
    reject(
        "all_costs_equal_but_wrong_ticks",
        &a,
        &pa,
        &changed,
        "offered costs differ",
    )?;
    let mut history = read_asset(&bundle, &rows[0]["history"])?;
    let mut observed = read_asset(&bundle, &history["recorded_history"])?;
    observed.as_array_mut().unwrap().last_mut().unwrap()["fatigue"] = json!(10);
    history["recorded_history"] = object(&bundle, &observed)?;
    changed = rows.clone();
    changed[0]["history"] = object(&bundle, &history)?;
    reject(
        "history_endpoint",
        &a,
        &pa,
        &changed,
        "does not match last observation",
    )?;
    changed = rows.clone();
    for field in [
        "world",
        "scene_sha256",
        "history_sha256",
        "slot",
        "execution_id",
    ] {
        let mut j = read_asset(&bundle, &receipt["observation_journal"])?;
        j["events"][0][field] = match field {
            "world" | "slot" => json!(0),
            _ => json!("unrelated"),
        };
        let mut wrong = receipt.clone();
        wrong["observation_journal"] = object(&bundle, &j)?;
        changed[0]["outcome"] = object(&bundle, &wrong)?;
        reject(field, &a, &pa, &changed, "does not belong")?;
    }
    let capture_results = captures::exercise(&bundle, &root, &a, &pa, &rows)?;
    let later = acquire(&bundle, &pb, &rb)?;
    assert_ne!(later[0]["decision"], rows[0]["decision"]);
    write(&later)?;
    fs::copy(bundle.join("rows.json"), root.join("rows-b.json"))?;
    let report_b = intake(&b, &pb, &bundle)?;
    assert_eq!(report_b["external_rows_structurally_verified"], 960);
    assert_eq!(report_b["official_R09"], "NOT_RUN");
    let b3 = rb["arms"]["B3-v1"]["implementation"]["path"]
        .as_str()
        .unwrap();
    let original = fs::read(bundle.join(b3))?;
    fs::write(bundle.join(b3), b"changed")?;
    assert!(
        intake(&b, &pb, &bundle)
            .unwrap_err()
            .to_string()
            .contains("asset digest mismatch")
    );
    fs::write(bundle.join(b3), original)?;
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&json!({
        "profile":"structural samples only; no actual qualified model","registration_a":report_a,"registration_b":report_b,
        "source":"World::perform on cloned reference bench states; simulated local inspect_delivery",
        "first_registered_native_before":original_journal["events"][0]["before"],
        "first_registered_native_after":original_journal["events"][0]["after"],
        "first_group_selected_slots":rows[..8].iter().map(|r|&r["choice"]).collect::<Vec<_>>(),
        "journal_reuse":"120 source journals per registration, eight distinct recorded actions per journal",
        "paired_history_checks":capture_results,"overlapping_source_segment":overlap_report,"rejected":failures}))?,
    )?;
    Ok(())
}
