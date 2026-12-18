use super::fixture::*;
use emo_contracts::nutrition_pair::*;
use serde_json::{Value, json};

#[test]
fn actual_bundled_bytes_and_closed_private_types() {
    assert_eq!(
        digest(METHOD),
        "sha256:cdb8992b739e079232fafbd70bbf346ed5384fb396c694d57eb7917d22987293"
    );
    assert_eq!(
        digest(K),
        "sha256:0f3a442d42b8999983952970f0439a0e5c8e570cbff69c9fe219dc0c47b762de"
    );
    assert_eq!(
        digest(K_SCHEMA),
        "sha256:f78d2410663cba522a0536c4076e58baf74efb8ddb11ca1b24bd393368ab32a0"
    );
    assert_eq!(
        digest(I_SCHEMA),
        "sha256:3e825e5620adf18564b3d1aaaa3064253c534735d07c4c001e1b5211bd1e5c3c"
    );
    let f = Fixture::default();
    for (schema, role, key) in [(I_SCHEMA, "input", "i"), (K_SCHEMA, "convention", "k")] {
        let schema: Value = serde_json::from_slice(schema).unwrap();
        assert_eq!(
            schema["$id"],
            format!("urn:emo:private:nutrition-pair:{role}:1")
        );
        let validator = jsonschema::draft202012::options()
            .offline()
            .build(&schema)
            .unwrap();
        let mut value: Value = serde_json::from_slice(&f.files()[key]).unwrap();
        assert!(validator.is_valid(&value));
        value["extra"] = json!(false);
        assert!(!validator.is_valid(&value));
    }
    println!("4 independent SHA-256 pins, 2 closed local schemas");
}

#[test]
fn four_fatigue_pairs_two_slots_and_two_scopes() {
    for bits in 0..4 {
        let before = bits & 1 != 0;
        let after = bits & 2 != 0;
        let f = Fixture::new(Example {
            fatigue: [before.then_some(0.2), after.then_some(0.3)],
            with_goal: before,
            other_scope: after,
            same_step: before,
            slot: if after { 44 } else { 36 },
            quantity: if before { 1 } else { 3 },
            hand_first: after,
            ..Example::default()
        });
        let result = f.check().unwrap();
        assert_eq!(result.comparison.nutrition_delta, Some(0.15));
        assert_eq!(
            result.comparison.before_known,
            Mask {
                nutrition: true,
                fatigue: before
            }
        );
        assert_eq!(
            result.comparison.after_known,
            Mask {
                nutrition: true,
                fatigue: after
            }
        );
        assert_eq!(
            result.comparison.paired,
            Mask {
                nutrition: true,
                fatigue: before && after
            }
        );
        assert_eq!(
            result.claimed_use,
            Mask {
                nutrition: true,
                fatigue: false
            }
        );
    }
    for food in [[16, 20], [19, 20]] {
        let f = Fixture::new(Example {
            food,
            ..Example::default()
        });
        let value = f.check().unwrap().comparison.nutrition_delta.unwrap();
        assert_eq!(value.to_bits(), 0.0_f64.to_bits());
    }
    println!(
        "four fatigue masks, slots 36/44, 3->2/1->0, both channel orders and clocks, goals, +0 twice"
    );
}

#[test]
fn permutations_and_repeated_reads_are_stable() {
    let mut f = Fixture::new(Example {
        with_goal: true,
        ..Example::default()
    });
    let baseline = f.check().unwrap();
    for (doc, path) in [
        ("intent", "/preconditions"),
        ("receipt", "/evidence_event_ids"),
        ("delta", "/observation_evidence_ids"),
        ("o", "/event_ids"),
        ("o", "/provenance/source_event_ids"),
        ("o", "/learning_credit/causal_evidence_event_ids"),
        ("m", "/event_ids"),
        ("m", "/provenance/source_event_ids"),
        ("m", "/measurements/body_balance/source_event_ids"),
    ] {
        f.edit(doc)
            .pointer_mut(path)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .reverse();
    }
    f.refresh();
    let files = f.files();
    verify_wire(&files);
    for outer_label in 0..100 {
        assert_eq!(f.read(&files), Ok(baseline), "external case {outer_label}");
    }
    println!("9 set reversals, 100 identical reads, no accounting inferred");
}

#[test]
fn independent_correspondence_cannot_be_replaced_by_positive_claims() {
    let base = Fixture::default();
    let public = base.files();
    let mut missing = base.clone();
    missing.reference.correspondence = None;
    assert_eq!(missing.read(&public), Err(Issue::AttributionPending));
    let mut unknown = base.clone();
    unknown.edit("receipt")["status"] = json!("unknown");
    unknown.edit("receipt")["resources_reconciled"] = json!(false);
    unknown.edit("receipt")["evidence_event_ids"] = json!([]);
    unknown.refresh();
    unknown.semantic(Issue::ActionUnresolved);

    let mut resources = base.clone();
    resources.edit("receipt")["evidence_event_ids"]
        .as_array_mut()
        .unwrap()
        .truncate(3);
    resources.refresh();
    resources.semantic(Issue::AttributionPending);
    for key in ["before", "after", "inventory_before", "inventory_after"] {
        assert_eq!(resources.files()[key], public[key]);
    }
    let reading = |food| Reading {
        food: Some(food),
        fatigue: None,
    };
    assert_eq!(
        compare(reading(6), reading(10)).unwrap().nutrition_delta,
        Some(0.15)
    );
    for index in [3, 4] {
        let mut one = base.clone();
        one.edit("receipt")["evidence_event_ids"]
            .as_array_mut()
            .unwrap()
            .remove(index);
        one.refresh();
        one.semantic(Issue::Reference);
    }
    for index in 0..9 {
        let mut f = base.clone();
        let link = f.reference.correspondence.as_mut().unwrap();
        let field = match index {
            0 => &mut link.convention_digest,
            1 => &mut link.gateway.source_boot_id,
            2 => &mut link.receipt_digest,
            3 => &mut link.action_id,
            4 => &mut link.step_id,
            5 => &mut link.execution_ledger_ref,
            6 => &mut link.before_id,
            7 => &mut link.after_id,
            _ => &mut link.outcome_id,
        };
        *field = "private-test-marker".into();
        let result = f.read(&public);
        assert_eq!(result, Err(Issue::Reference));
        assert!(!format!("{result:?}").contains("private-test-marker"));
    }
    println!(
        "same observations +0.15, absent match and resource-only pending, unresolved, 2 partial, 9 detached links"
    );
}

#[test]
fn blob_six_fields_times_three_and_local_originals() {
    let base = Fixture::default();
    for (key, path) in [
        ("o", "/measurement_evidence"),
        ("o", "/learning_credit/attribution_contract_ref"),
        ("m", "/measurements/body_balance/input_artifact_refs/0"),
    ] {
        for (field, value) in [
            ("artifact_id", json!("other-id")),
            ("digest", json!(digest(b"other"))),
            ("byte_length", json!(1)),
            ("media_type", json!("text/plain")),
            ("schema_id", json!("urn:other")),
            ("schema_digest", json!(digest(b"schema"))),
        ] {
            let mut f = base.clone();
            f.edit(key).pointer_mut(path).unwrap()[field] = value;
            if key == "m" {
                f.refresh_evidence();
            }
            f.semantic(Issue::Reference);
        }
    }
    let mut different = base.clone();
    different.convention.push(b' ');
    different.refresh_blobs();
    different.semantic(Issue::OriginalMismatch);
    let mut missing = base.clone();
    missing.convention.clear();
    missing.refresh_blobs();
    missing.semantic(Issue::OriginalMismatch);
    let mut disallowed = base.clone();
    disallowed.edit("i")["before"]["audit_ref"] = json!("private-test-marker");
    disallowed.refresh_blobs();
    disallowed.semantic(Issue::LocalFormat);
    let mut swapped = base.clone();
    swapped
        .reference
        .input_id
        .clone_from(&swapped.reference.evidence_id);
    swapped.refresh_blobs();
    swapped.semantic(Issue::Reference);
    let mut extra = base.clone();
    let references = extra.edit("m")["measurements"]["body_balance"]["input_artifact_refs"]
        .as_array_mut()
        .unwrap();
    references.push(references[0].clone());
    extra.refresh_evidence();
    extra.semantic(Issue::Reference);
    println!("18 detached BlobRef fields, 5 altered/absent/extra/aliased local artifacts");
}

#[test]
fn local_reconstruction_checks_knowledge_source_and_use() {
    let base = Fixture::default();
    let cases = [
        ("/before/food", json!(5)),
        ("/after/food", json!(11)),
        ("/before/food_carrier", json!(46)),
        ("/after/hand_carrier", json!(197)),
        ("/before/cut", json!(195)),
        ("/after/sim_time_ms", json!(4000)),
        ("/before/known/nutrition", json!(false)),
        ("/after/known/fatigue", json!(false)),
        ("/after/fatigue_status", json!("unavailable")),
        ("/after/fatigue", Value::Null),
        ("/before/fatigue", json!(0.201)),
        ("/paired/fatigue", json!(false)),
        ("/claimed_use/fatigue", json!(true)),
        ("/claimed_use/nutrition", json!(false)),
        ("/target_ref", json!("other")),
        ("/context_ref", json!("creative")),
        ("/method_digest", json!(digest(b"wrong"))),
        ("/method_id", json!("other")),
        ("/normalization_profile_id", json!("wrong")),
        ("/observation_profile_id", json!("wrong")),
    ];
    for (path, value) in cases {
        let mut f = base.clone();
        *f.edit("i").pointer_mut(path).unwrap() = value;
        f.refresh_blobs();
        f.semantic(Issue::Content);
    }
    for path in [
        "/originals/receipt/digest",
        "/originals/inventory_after/record_id",
        "/outcome_id",
        "/action_id",
        "/step_id",
    ] {
        let mut f = base.clone();
        *f.edit("i").pointer_mut(path).unwrap() = json!(digest(b"other"));
        f.refresh_blobs();
        f.semantic(Issue::Reference);
    }
    println!("20 local content and 5 reference contradictions with refreshed BlobRefs");
}

#[test]
fn exact_numeric_recomputation_even_after_refreshing_both_results() {
    let base = Fixture::default();
    for wrong in ["-0.15", "0.1500000000000000001", "0.2", "0.13"] {
        let mut f = base.clone();
        let number: Value = serde_json::from_str(wrong).unwrap();
        f.edit("m")["measurements"]["body_balance"]["normalized_result"] = number.clone();
        f.edit("o")["value_outcome"]["body_balance"] = number;
        f.refresh_evidence();
        f.semantic(Issue::Content);
    }
    // Keep the raw negative token even if a generic JSON builder folds -0.
    for spelling in ["-0.0", "-0", "-0e0"] {
        for role in ["m", "o"] {
            let mut f = Fixture::new(Example {
                food: [16, 20],
                ..Example::default()
            });
            let mut files = f.files();
            let key = if role == "m" {
                "normalized_result"
            } else {
                "body_balance"
            };
            let search = format!(r#""{key}":0.0"#);
            let replace = format!(r#""{key}":{spelling}"#);
            let raw = std::str::from_utf8(&files[role]).unwrap();
            assert_eq!(raw.matches(&search).count(), 1);
            let altered = raw.replace(&search, &replace).into_bytes();
            if role == "m" {
                f.edit("o")["measurement_evidence"]["digest"] = json!(digest(&altered));
                f.edit("o")["measurement_evidence"]["byte_length"] = json!(altered.len());
                files.insert("o", serde_json::to_vec(&f.docs["o"]).unwrap());
            }
            files.insert(role, altered);
            verify_wire(&files);
            assert_eq!(f.read(&files), Err(Issue::Content), "{role} {spelling}");
        }
    }
    for invalid in [json!(null), json!("6"), json!(6.25), json!(true), json!(10)] {
        let mut f = base.clone();
        f.edit("m")["measurements"]["body_balance"]["before"]["value"] = invalid;
        f.refresh_evidence();
        f.semantic(Issue::Content);
    }
    let mut null = base.clone();
    null.edit("m")["measurements"]["body_balance"]["before"] = Value::Null;
    null.refresh_evidence();
    null.semantic(Issue::Content);
    let mut same = base.clone();
    same.edit("m")["measurements"]["body_balance"]["before"]["value"] = json!(6.0);
    same.edit("m")["measurements"]["body_balance"]["normalized_result"] =
        serde_json::from_str("15e-2").unwrap();
    same.refresh_evidence();
    assert_eq!(same.check(), base.check());
    println!("4 paired wrong results, 6 signed zero substitutions and 6 missing/invalid endpoints");
}

#[test]
fn public_documents_can_pass_wire_and_still_disagree() {
    let base = Fixture::default();
    let cases = [
        (
            "m",
            "/measurements/body_balance/method_id",
            json!("other"),
            Issue::Content,
        ),
        (
            "m",
            "/measurements/body_balance/method_kind",
            json!("heldout_metric"),
            Issue::Content,
        ),
        (
            "m",
            "/measurements/body_balance/method_digest",
            json!(digest(b"x")),
            Issue::Content,
        ),
        (
            "m",
            "/measurements/body_balance/normalization_profile_id",
            json!("other"),
            Issue::Content,
        ),
        (
            "m",
            "/measurements/body_balance/after/unit",
            json!("fraction"),
            Issue::Content,
        ),
        (
            "m",
            "/measurements/body_balance/after/source_event_ids/0",
            json!("frame-a"),
            Issue::Reference,
        ),
        (
            "m",
            "/measurements/body_balance/source_event_ids/0",
            json!("frame-z"),
            Issue::Reference,
        ),
        (
            "m",
            "/measurements/body_balance/confidence",
            json!(0.99),
            Issue::Content,
        ),
        ("m", "/provenance/confidence", json!(0.5), Issue::Content),
        (
            "m",
            "/provenance/created_sim_time_ms",
            json!(3900),
            Issue::Content,
        ),
        ("m", "/event_ids/0", json!("frame-z"), Issue::Reference),
        (
            "m",
            "/identity/branch_id",
            json!("branch2"),
            Issue::Reference,
        ),
        (
            "m",
            "/based_on/config_digest",
            json!(digest(b"other")),
            Issue::Reference,
        ),
        ("m", "/based_on/writer_epoch", json!(13), Issue::Reference),
        (
            "m",
            "/measurement_end_sim_time_ms",
            json!(4000),
            Issue::WindowOrOrder,
        ),
        (
            "m",
            "/measurement_start_sim_time_ms",
            json!(0),
            Issue::WindowOrOrder,
        ),
        ("o", "/action_ids/0", json!("different"), Issue::Reference),
        ("o", "/goal_ids", json!(["added"]), Issue::Reference),
        ("o", "/milestone_id", json!("added"), Issue::Reference),
        ("o", "/outcome_id", json!("alias"), Issue::Reference),
        (
            "o",
            "/event_ids/0",
            json!("outcome-record"),
            Issue::Reference,
        ),
        (
            "o",
            "/provenance/source_event_ids/1",
            json!("intent"),
            Issue::Reference,
        ),
        (
            "o",
            "/learning_credit/causal_evidence_event_ids/0",
            json!("intent"),
            Issue::Reference,
        ),
        (
            "o",
            "/learning_credit/attribution_basis",
            json!("observed_body_change"),
            Issue::Content,
        ),
        (
            "o",
            "/learning_credit/confidence_by_axis/body_balance",
            json!(0.001),
            Issue::Content,
        ),
        (
            "o",
            "/observed_axis_mask/agency",
            json!(true),
            Issue::Content,
        ),
        ("o", "/value_outcome/project", json!(0.6), Issue::Content),
        (
            "o",
            "/value_outcome/body_balance",
            json!(0.13),
            Issue::Content,
        ),
    ];
    let count = cases.len();
    for (doc, path, value, issue) in cases {
        let mut f = base.clone();
        *f.edit(doc).pointer_mut(path).unwrap() = value;
        f.refresh_evidence();
        f.semantic(issue);
    }
    let mut f = base.clone();
    f.edit("m")["measurements"]["safety"] = base.docs["m"]["measurements"]["body_balance"].clone();
    f.refresh_evidence();
    f.semantic(Issue::Content);
    println!(
        "{count} wire-valid method, state, event, axis or time contradictions and one additional measured axis"
    );
}

#[test]
fn unknown_censored_duplicate_and_replay_are_not_positive_claims() {
    for (status, reason) in [
        ("unknown", "unknown_outcome"),
        ("censored", "censored_outcome"),
        ("confirmed", "duplicate_credit"),
        ("confirmed", "unresolved_attribution"),
    ] {
        let mut f = Fixture::default();
        let o = f.edit("o");
        o["status"] = json!(status);
        o["new_evidence_credit"] = json!(false);
        if status != "confirmed" {
            o["measurement_evidence"] = Value::Null;
            o["observed_axis_mask"]["body_balance"] = json!(false);
            o["value_outcome"]["body_balance"] = json!(0);
        }
        let credit = &mut o["learning_credit"];
        credit["eligibility"] = json!("excluded");
        credit["attribution_basis"] = json!("unresolved");
        credit["attribution_contract_ref"] = Value::Null;
        credit["causal_evidence_event_ids"] = json!([]);
        credit["confidence_by_axis"]["body_balance"] = json!(0);
        credit["eligible_axis_mask"]["body_balance"] = json!(false);
        credit["exclusion_reason"] = json!(reason);
        f.semantic(Issue::OutsideClaim);
    }
    let mut f = Fixture::default();
    f.edit("o")["new_evidence_credit"] = json!(false);
    f.semantic(Issue::OutsideClaim);
    println!("5 wire-valid claims outside the requested positive profile");
}

#[test]
fn private_formats_are_checked_even_with_valid_outer_references() {
    let base = Fixture::default();
    let files = base.files();
    let raw = std::str::from_utf8(&files["i"]).unwrap();
    for altered in [
        raw.replacen('{', r#"{"version":1,"#, 1),
        format!("{raw} {{}}"),
        raw.replacen("0.2", "1e309", 1),
    ] {
        assert_ne!(altered, raw);
        let mut f = base.clone();
        let i_ref = &mut f.edit("m")["measurements"]["body_balance"]["input_artifact_refs"][0];
        i_ref["digest"] = json!(digest(altered.as_bytes()));
        i_ref["byte_length"] = json!(altered.len());
        f.refresh_evidence();
        let mut updated = f.files();
        updated.insert("i", altered.into_bytes());
        verify_wire(&updated);
        assert_eq!(f.read(&updated), Err(Issue::LocalFormat));
    }
    let mut f = base.clone();
    let mut alternate: Value = serde_json::from_slice(K).unwrap();
    alternate["independent_gateway_match_required"] = json!(false);
    f.convention = serde_json::to_vec(&alternate).unwrap();
    f.reference.convention_digest = digest(&f.convention);
    f.reference
        .correspondence
        .as_mut()
        .unwrap()
        .convention_digest = digest(&f.convention);
    f.refresh_blobs();
    f.semantic(Issue::OriginalMismatch);
    println!("3 unparseable private inputs and 1 substituted convention including its pins");
}

#[test]
fn zero_food_is_known_and_absent_fatigue_cannot_be_filled_in() {
    let base = Fixture::new(Example {
        food: [0, 4],
        fatigue: [Some(0.0), None],
        ..Example::default()
    });
    let result = base.check().unwrap().comparison;
    assert_eq!(result.nutrition_delta, Some(expected(0, 4)));
    assert!(result.before_known.fatigue);
    assert!(!result.after_known.fatigue);
    let mut f = base.clone();
    f.edit("i")["after"]["fatigue"] = json!(0);
    f.refresh_blobs();
    f.semantic(Issue::Content);
    let mut f = base.clone();
    f.edit("m")["measurements"]["body_balance"]["before"]["value"] = json!(-0.0);
    f.refresh_evidence();
    f.semantic(Issue::Content);
    let mut f = base.clone();
    f.edit("before")["body"]["nutrition_fraction"] = json!(-0.0);
    f.refresh();
    f.semantic(Issue::Content);
    println!("known 0 at P, no fatigue imputation and no sign flip of food or fraction");
}
