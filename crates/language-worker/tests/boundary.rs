use emo_contracts::{Contracts, sha256};
use language_worker::{Control, INTENT, Job, MODEL_ID, VIEW};
use serde_json::{Value, json};
use std::sync::OnceLock;

const TASK: &[u8] = include_bytes!("../fixtures/task.json");
const VIEW_BYTES: &[u8] = include_bytes!("../fixtures/view.json");
const INTENT_BYTES: &[u8] = include_bytes!("../fixtures/intent.json");
const CONTROL: &[u8] = include_bytes!("../fixtures/control.json");
fn contracts() -> &'static Contracts {
    static C: OnceLock<Contracts> = OnceLock::new();
    C.get_or_init(|| Contracts::new().unwrap())
}
fn parse(v: &[u8]) -> Value {
    serde_json::from_slice(v).unwrap()
}
fn job() -> Job {
    Job::validate(contracts(), TASK, VIEW_BYTES, INTENT_BYTES).unwrap()
}
fn rebuilt(mut t: Value, v: &[u8], i: &[u8]) -> language_worker::Result<Job> {
    for (r, bytes) in t["inputs"].as_array_mut().unwrap().iter_mut().zip([v, i]) {
        r["digest"] = json!(sha256(bytes));
        r["byte_length"] = json!(bytes.len());
    }
    Job::validate(contracts(), &serde_json::to_vec(&t)?, v, i)
}

#[test]
fn only_nested_schema_views_and_exact_authorized_blobs_are_consumed() {
    assert_eq!(contracts().record_types().count(), 23);
    assert!(contracts().validate_record(VIEW, VIEW_BYTES).is_err());
    assert!(contracts().validate_record(INTENT, INTENT_BYTES).is_err());
    let prompt = job().prompt().unwrap();
    assert!(prompt.contains("low"));
    assert!(!prompt.contains("workspace.1200"));
    assert!(!prompt.contains("actor.body"));
    assert!(!prompt.contains("model_bundle"));
    assert!(Job::validate(contracts(), TASK, INTENT_BYTES, VIEW_BYTES).is_err());
    let view = parse(VIEW_BYTES);
    let mut cases = Vec::new();
    for name in [
        "full_internal_log_access",
        "observer_annotation_access",
        "subjective_truth_access",
    ] {
        let mut v = view.clone();
        v[name] = json!(true);
        cases.push(v);
    }
    let mut v = view.clone();
    v["items"] = json!(vec![v["items"][0].clone(); 9]);
    cases.push(v);
    let mut v = view.clone();
    v["selected_memory_evidence_ids"] = json!(["m1", "m2", "m3"]);
    cases.push(v);
    let mut v = view.clone();
    v["items"][0]["source_kind"] = json!("world_audit");
    cases.push(v);
    let mut v = view.clone();
    v["items"][0]["estimate"] = json!({"latent":[1,2,3]});
    cases.push(v);
    let mut v = view.clone();
    v["items"][0]["memory_evidence_ids"] = json!(["not-selected"]);
    cases.push(v);
    let mut v = view.clone();
    v["source_state"]["branch_id"] = json!("other");
    cases.push(v);
    let mut v = view.clone();
    v["items"][0]["observed_at_sim_time_ms"] = json!(180000);
    cases.push(v);
    let mut v = view.clone();
    v["world_audit"] = json!("forbidden");
    cases.push(v);
    for v in cases {
        assert!(rebuilt(parse(TASK), &serde_json::to_vec(&v).unwrap(), INTENT_BYTES).is_err());
    }
    let duplicate = String::from_utf8(VIEW_BYTES.to_vec()).unwrap().replacen(
        '{',
        "{\"full_internal_log_access\":false,",
        1,
    );
    assert!(rebuilt(parse(TASK), duplicate.as_bytes(), INTENT_BYTES).is_err());
    let mut intent = parse(INTENT_BYTES);
    intent["selected_memory_ids"] = json!(["unbound"]);
    assert!(
        rebuilt(
            parse(TASK),
            VIEW_BYTES,
            &serde_json::to_vec(&intent).unwrap()
        )
        .is_err()
    );
    let mut t = parse(TASK);
    t["inputs"][0]["schema_id"] = json!("urn:unrestricted");
    assert!(rebuilt(t, VIEW_BYTES, INTENT_BYTES).is_err());
}
#[test]
fn eight_items_two_memories_are_valid_and_source_ids_are_not_dereferenced() {
    let mut v = parse(VIEW_BYTES);
    let mut items = Vec::new();
    for n in 0..8 {
        let mut item = v["items"][0].clone();
        item["feature_id"] = json!(format!("feature{n}"));
        item["memory_evidence_ids"] = json!(["m1", "m2"]);
        items.push(item);
    }
    v["items"] = json!(items);
    v["selected_memory_evidence_ids"] = json!(["m1", "m2"]);
    let mut i = parse(INTENT_BYTES);
    i["selected_memory_ids"] = json!(["m1", "m2"]);
    let j = rebuilt(
        parse(TASK),
        &serde_json::to_vec(&v).unwrap(),
        &serde_json::to_vec(&i).unwrap(),
    )
    .unwrap();
    assert!(j.prompt().unwrap().contains("feature7"));
}
#[test]
fn coordinator_rejects_stale_dependencies_identity_generation_and_deadline() {
    let job = job();
    let initial: Control = serde_json::from_slice(CONTROL).unwrap();
    let mut later = initial.clone();
    later.state["state_revision"] = json!(1201);
    job.check(&later).unwrap();
    let mut cases = vec![];
    let mut v = initial.clone();
    v.cancelled = true;
    cases.push(v);
    let mut v = initial.clone();
    v.sim_ms = 128001;
    cases.push(v);
    let mut v = initial.clone();
    v.sim_ms = 119999;
    cases.push(v);
    let mut v = initial.clone();
    v.attempt_id = "other".into();
    cases.push(v);
    let mut v = initial.clone();
    v.cancellation_generation += 1;
    cases.push(v);
    let mut v = initial.clone();
    v.goal_epoch += 1;
    cases.push(v);
    let mut v = initial.clone();
    v.embodiment_epoch += 1;
    cases.push(v);
    let mut v = initial.clone();
    v.recipient_refs = json!(["other"]);
    cases.push(v);
    let mut v = initial.clone();
    v.view_sha256.clear();
    cases.push(v);
    let mut v = initial.clone();
    v.identity["run_id"] = json!("other");
    cases.push(v);
    let mut v = initial.clone();
    v.read_set[0]["revision"] = json!(9);
    cases.push(v);
    for v in cases {
        assert!(job.check(&v).is_err());
    }
    assert_eq!(initial.model_artifact_id, MODEL_ID);
}

#[test]
fn safe_transport_counts_preserve_decimal_values_and_original_digest_bindings() {
    for (literal, n) in [
        ("1200.0", 1200),
        ("12e2", 1200),
        ("90071992547409910e-1", 9007199254740991),
        ("-0.0", 0),
    ] {
        assert_eq!(
            emo_contracts::safe_integer(&parse(literal.as_bytes())),
            Some(n)
        );
    }
    for raw in [
        "9007199254740992",
        "9007199254740991.00000000001",
        "1200.00000000000000001",
        "-0.00001",
        "1e-400",
    ] {
        assert!(
            emo_contracts::safe_integer(&parse(raw.as_bytes())).is_none(),
            "{raw}"
        );
    }
    let mut v = parse(VIEW_BYTES);
    v["source_state"]["state_revision"] = parse(b"1.2e3");
    let v = serde_json::to_vec(&v).unwrap();
    assert!(Job::validate(contracts(), TASK, &v, INTENT_BYTES).is_err());
    let mut i = parse(INTENT_BYTES);
    i["source_state"]["writer_epoch"] = parse(b"0.1e1");
    let i = serde_json::to_vec(&i).unwrap();
    let mut task = parse(TASK);
    task["state"]["state_revision"] = parse(b"1200.0");
    let j = rebuilt(task.clone(), &v, &i).unwrap();
    for (r, bytes) in task["inputs"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip([&v, &i])
    {
        r["digest"] = json!(sha256(bytes));
        r["byte_length"] = json!(bytes.len());
    }
    let mut live = parse(CONTROL);
    live["task_sha256"] = json!(sha256(&serde_json::to_vec(&task).unwrap()));
    live["view_sha256"] = json!(sha256(&v));
    live["intent_sha256"] = json!(sha256(&i));
    live["state"]["writer_epoch"] = parse(b"1e0");
    live["read_set"][0]["revision"] = parse(b"80e-1");
    live["embodiment_epoch"] = parse(b"1.00");
    live["goal_epoch"] = parse(b"0.1e1");
    live["sim_ms"] = parse(b"12e4");
    let bound = contracts()
        .validate_language_control(&serde_json::to_vec(&live).unwrap())
        .unwrap();
    j.check(&serde_json::from_value(bound).unwrap()).unwrap();
}

#[test]
fn independently_reject_a_ninth_distinct_feature_or_third_memory() {
    let mut view = parse(VIEW_BYTES);
    let feature = view["items"][0].clone();
    let mut intent = parse(INTENT_BYTES);
    let evidence = json!(["m1", "m2"]);
    intent["selected_memory_ids"] = evidence.clone();
    view["selected_memory_evidence_ids"] = evidence;
    let features: Vec<_> = (0..9)
        .map(|i| {
            let mut value = feature.clone();
            value["feature_id"] = json!(format!("feature{i}"));
            value["memory_evidence_ids"] = json!(["m1", "m2"]);
            value
        })
        .collect();
    let validate = |v: &Value| {
        rebuilt(
            parse(TASK),
            &serde_json::to_vec(v).unwrap(),
            &serde_json::to_vec(&intent).unwrap(),
        )
    };
    view["items"] = json!(&features[..8]);
    assert!(validate(&view).is_ok());
    let mut nine = view.clone();
    nine["items"] = json!(features);
    assert!(validate(&nine).is_err());
    view["selected_memory_evidence_ids"] = json!(["m1", "m2", "m3"]);
    assert!(validate(&view).is_err());
}
