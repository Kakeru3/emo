use super::fixture::*;
use emo_contracts::{MAX_ENVELOPE_BYTES, nutrition_pair::*};
use serde_json::{Value, json};

#[test]
fn fixed_original_digest_and_missing_inputs() {
    let f = Fixture::default();
    for key in [
        "before",
        "after",
        "inventory_before",
        "inventory_after",
        "delta",
        "intent",
        "receipt",
    ] {
        let mut files = f.files();
        files.get_mut(key).unwrap().push(b' ');
        verify_wire(&files);
        assert_eq!(f.read(&files), Err(Issue::OriginalMismatch));
        files.get_mut(key).unwrap().clear();
        assert_eq!(f.read(&files), Err(Issue::OriginalMismatch));
    }
    let mut files = f.files();
    files.insert("i", vec![0; MAX_ENVELOPE_BYTES + 1]);
    assert_eq!(f.read(&files), Err(Issue::Limit));
    println!("7 one-byte changes and 7 absent originals, 8 MiB + 1 refused");
}

#[test]
fn raw_wire_errors_are_not_semantic_counterexamples() {
    let base = Fixture::default();
    let files = base.files();
    let original = std::str::from_utf8(&files["o"]).unwrap();
    for altered in [
        format!("{original} null"),
        original.replacen('{', r#"{"schema_version":2,"#, 1),
        original.replacen('{', r#"{"sch\u0065ma_version":2,"#, 1),
        original.replacen("0.15", "1e309", 1),
        original.replacen("0.15", "NaN", 1),
    ] {
        assert_ne!(altered, original);
        let mut docs = files.clone();
        docs.insert("o", altered.into_bytes());
        assert_eq!(base.read(&docs), Err(Issue::Wire));
    }
    for (key, path, val) in [
        (
            "before",
            "/clock/received_at",
            json!("2023-02-29T12:00:00Z"),
        ),
        (
            "before",
            "/clock/received_at",
            json!("2024-02-29T12:00:00+00:00"),
        ),
        (
            "intent",
            "/state/state_revision",
            json!(9_007_199_254_740_992_u64),
        ),
        (
            "o",
            "/learning_credit/confidence_by_axis/body_balance",
            json!(0),
        ),
        (
            "o",
            "/learning_credit/eligible_axis_mask/agency",
            json!(true),
        ),
        ("o", "/provenance/confidence", json!(1.1)),
        ("m", "/measurements/commitment/normalized_result", json!(0)),
        ("receipt", "/resources_reconciled", json!(false)),
        ("before", "/body/grounded", Value::Null),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = val;
        f.refresh();
        assert_eq!(f.check(), Err(Issue::Wire));
    }
    for key in ["m", "receipt", "o"] {
        let mut f = base.clone();
        f.edit(key)["unknown_field"] = json!("private-test-marker");
        f.refresh();
        let result = f.check();
        assert_eq!(result, Err(Issue::Wire));
        assert!(!format!("{result:?}").contains("private-test-marker"));
    }
    let mut swapped = base.clone();
    swapped
        .docs
        .insert("inventory_before", base.docs["before"].clone());
    swapped.refresh();
    assert_eq!(swapped.check(), Err(Issue::Wire));
    println!(
        "raw duplicate, suffix, nonfinite and UTC errors, bad wire values, unknown fields and wrong role"
    );
}

#[test]
fn source_identity_world_and_clock_bindings_survive_refreshed_pins() {
    let base = Fixture::default();
    for (key, path, value) in [
        ("before", "/identity/agent_id", json!("other")),
        ("after", "/identity/branch_id", json!("other")),
        ("receipt", "/identity/run_id", json!("other")),
        ("intent", "/clock/world_id", json!("other")),
        ("delta", "/clock/world_epoch", json!(4)),
        ("inventory_after", "/clock/world_boot_id", json!("other")),
        ("receipt", "/source/source_id", json!("bridge")),
        ("receipt", "/source/source_boot_id", json!("other")),
        ("inventory_before", "/source/source_seq", json!(51)),
        ("inventory_after", "/source/source_seq", json!(51)),
        ("o", "/source/source_seq", json!(1)),
        (
            "after",
            "/perception_policy_digest",
            json!(digest(b"policy")),
        ),
        ("delta", "/observation_evidence_ids/0", json!("bag-z")),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = value;
        f.refresh();
        f.semantic(Issue::Reference);
    }
    let mut f = base.clone();
    f.reference.gateway = f.reference.bridge.clone();
    f.edit("receipt")["source"] =
        json!({"source_id":"bridge","source_boot_id":"boot.bridge","source_seq":77});
    f.reference.correspondence.as_mut().unwrap().gateway = f.reference.gateway.clone();
    f.refresh();
    f.semantic(Issue::Reference);
    let mut f = base.clone();
    f.reference.outcome_record_id = "intent".into();
    f.edit("o")["record_id"] = json!("intent");
    f.semantic(Issue::Reference);

    for (key, path, value) in [
        ("before", "/clock/core_step", json!(4)),
        ("after", "/clock/game_tick", json!(84)),
        (
            "inventory_before",
            "/clock/received_at",
            json!("2024-02-29T12:00:00Z"),
        ),
        ("receipt", "/clock/sim_time_ms", json!(300)),
        ("o", "/clock/core_step", json!(9_007_199_254_740_991_u64)),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = value;
        f.refresh();
        f.semantic(Issue::WindowOrOrder);
    }
    let mut f = base.clone();
    f.reference.world_origin_ms = u64::MAX;
    f.semantic(Issue::WindowOrOrder);
    let mut f = base.clone();
    f.edit("receipt")["clock"]["core_step"] = json!(2);
    f.edit("receipt")["clock"]["sim_time_ms"] = json!(200);
    f.refresh();
    f.semantic(Issue::WindowOrOrder);
    let mut f = base.clone();
    f.edit("o")["clock"]["game_tick"] = json!(80);
    f.edit("o")["clock"]["world_sim_time_ms"] = json!(4177);
    f.semantic(Issue::WindowOrOrder);
    let mut f = base.clone();
    f.edit("o")["source"]["source_seq"] = json!(9_007_199_254_740_991_u64);
    assert_eq!(f.check(), base.check());
    println!("15 identity/source and 8 clock contradictions, valid maximum source counter");
}

#[test]
fn frames_and_absolute_snapshots_must_match_both_carriers() {
    let base = Fixture::default();
    for (key, path, value, issue) in [
        (
            "before",
            "/body/alive",
            json!(false),
            Issue::MissingObservation,
        ),
        (
            "after",
            "/body/health_fraction",
            json!(0),
            Issue::MissingObservation,
        ),
        (
            "before",
            "/body/health_fraction",
            Value::Null,
            Issue::MissingObservation,
        ),
        (
            "after",
            "/body/nutrition_fraction",
            Value::Null,
            Issue::MissingObservation,
        ),
        (
            "before",
            "/body/position/dimension",
            json!("other"),
            Issue::Content,
        ),
        (
            "before",
            "/body/normalization_profile_id",
            json!("other"),
            Issue::Content,
        ),
        (
            "before",
            "/body/nutrition_fraction",
            serde_json::from_str("0.30000000000000001").unwrap(),
            Issue::Content,
        ),
        ("after", "/sensor_sequence", json!(201), Issue::Content),
        (
            "before",
            "/audible_event_refs",
            json!(["unresolved"]),
            Issue::Content,
        ),
        (
            "after",
            "/own_inventory/revision",
            json!(55),
            Issue::Content,
        ),
        (
            "delta",
            "/payload/item_ref",
            json!("minecraft:bread"),
            Issue::Content,
        ),
        (
            "delta",
            "/payload/observed_action_id",
            json!("eat"),
            Issue::Content,
        ),
        (
            "delta",
            "/payload/owner_ref",
            json!("other"),
            Issue::Content,
        ),
        (
            "delta",
            "/payload/quantity_delta",
            json!(-2),
            Issue::Content,
        ),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = value;
        f.refresh();
        f.semantic(issue);
    }
    let mut slots = base.docs["after"]["own_inventory"]["slots"].clone();
    slots.as_array_mut().unwrap().pop();
    let mut extra = base.docs["after"]["own_inventory"]["slots"].clone();
    let duplicate = extra[0].clone();
    extra.as_array_mut().unwrap().push(duplicate);
    for (path, value) in [
        ("/slots", slots),
        ("/slots", extra),
        ("/owner_ref", json!("other")),
        ("/visibility", json!("open_container")),
        ("/observed_complete", json!(false)),
        ("/slot_layout_id", json!("other")),
        ("/inventory_id", json!("other")),
        ("/revision", json!(32)),
        ("/slots/3/slot_id", json!("slot.4")),
        ("/slots/36/item_ref", json!("minecraft:bread")),
        ("/slots/36/quantity", json!(1)),
        ("/slots/36/component_digest", Value::Null),
        ("/slots/36/component_digest", json!(digest(b"other"))),
        (
            "/slots/45",
            json!({"slot_id":"slot.45","item_ref":"minecraft:apple","quantity":1,"component_digest":null}),
        ),
    ] {
        let mut f = base.clone();
        *f.edit("inventory_after")["inventory"]
            .pointer_mut(path)
            .unwrap() = value;
        f.edit("after")["own_inventory"] = f.docs["inventory_after"]["inventory"].clone();
        f.refresh();
        f.semantic(Issue::Content);
    }
    println!("14 frame/delta contradictions, 14 matching but invalid absolute inventory pairs");
}

#[test]
fn action_receipt_state_and_preconditions_are_bound() {
    let base = Fixture::new(Example {
        with_goal: true,
        ..Example::default()
    });
    for (key, path, value) in [
        ("intent", "/action_id", json!("another")),
        ("intent", "/step_id", json!("other")),
        ("intent", "/parent_intent_id", json!("new")),
        ("intent", "/embodiment_epoch", json!(8)),
        ("intent", "/goal_epoch", json!(9)),
        ("intent", "/goal_ref", Value::Null),
        ("intent", "/state/agent_id", json!("other")),
        ("intent", "/state/branch_id", json!("other")),
        ("intent", "/state/state_revision", json!(72)),
        ("intent", "/state/writer_epoch", json!(8)),
        ("intent", "/state/model_bundle_id", json!("model2")),
        (
            "intent",
            "/state/config_digest",
            json!(digest(b"new config")),
        ),
        ("intent", "/preconditions/0/resource_id", json!("new")),
        ("intent", "/preconditions/1/revision", json!(31)),
        ("intent", "/preconditions/2/revision", json!(67)),
        (
            "intent",
            "/preconditions/0",
            base.docs["intent"]["preconditions"][1].clone(),
        ),
        ("receipt", "/action_id", json!("unrelated")),
        ("receipt", "/step_id", json!("other")),
        ("receipt", "/embodiment_epoch", json!(8)),
        ("receipt", "/writer_epoch", json!(8)),
        ("receipt", "/evidence_event_ids/1", json!("audit-ref")),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = value;
        f.refresh();
        f.semantic(Issue::Reference);
    }
    for (key, path, value) in [
        ("intent", "/command/item_ref", json!("minecraft:bread")),
        ("intent", "/command/quantity", json!(2)),
        ("intent", "/command_ttl_ms", json!(4001)),
        ("intent", "/lease_duration_ms", json!(301)),
        ("intent", "/expires_game_tick", json!(11)),
        ("receipt", "/failure_reason", json!("conflict")),
        ("receipt", "/execution_ledger_ref", Value::Null),
        ("receipt", "/execution_ledger_ref", json!("unresolved")),
    ] {
        let mut f = base.clone();
        *f.edit(key).pointer_mut(path).unwrap() = value;
        f.refresh();
        f.semantic(Issue::Content);
    }
    let mut f = base.clone();
    f.edit("intent")["preconditions"]
        .as_array_mut()
        .unwrap()
        .pop();
    f.refresh();
    f.semantic(Issue::Reference);
    let mut f = base.clone();
    f.edit("receipt")["evidence_event_ids"]
        .as_array_mut()
        .unwrap()
        .push(json!("audit-ref"));
    f.refresh();
    f.semantic(Issue::Reference);
    println!("31 action, generation, prerequisite and receipt contradictions");
}
