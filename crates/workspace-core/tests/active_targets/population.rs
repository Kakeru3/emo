use super::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// Walk the actual closed subtree, including group-specific allOf constants.
fn conforms(defs: &Value, schema: &Value, view: &Value) {
    if let Some(reference) = schema["$ref"].as_str() {
        let child = &defs[reference.strip_prefix("#/$defs/").unwrap()];
        assert!(child.is_object());
        conforms(defs, child, view);
    }
    if let Some(parts) = schema["allOf"].as_array() {
        for part in parts {
            conforms(defs, part, view);
        }
    }
    if let Some(parts) = schema["anyOf"].as_array() {
        assert_eq!(parts[1]["type"], "null");
        conforms(defs, &parts[usize::from(view.is_null())], view);
    }
    if let Some(constant) = schema.get("const") {
        assert_eq!(view, constant);
    }
    if let Some(choices) = schema["enum"].as_array() {
        assert!(choices.contains(view));
    }
    if let Some(properties) = schema["properties"].as_object() {
        for (key, child) in properties {
            conforms(defs, child, view.get(key).unwrap());
        }
    }
    match schema["type"].as_str() {
        None => (),
        Some("null") => assert!(view.is_null()),
        Some("boolean") => assert!(view.is_boolean()),
        Some("object") => {
            assert_eq!(schema["additionalProperties"], false);
            let expected = schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect::<BTreeSet<_>>();
            let keys = view
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            assert_eq!(keys, expected);
        }
        Some("array") => {
            let values = view.as_array().unwrap();
            assert!(
                (schema["minItems"].as_u64().unwrap()..=schema["maxItems"].as_u64().unwrap())
                    .contains(&(values.len() as u64))
            );
            for x in values {
                conforms(defs, &schema["items"], x);
            }
        }
        Some(kind @ ("number" | "integer")) => {
            if kind == "integer" {
                assert!(view.is_u64());
            }
            assert!(
                (schema["minimum"].as_f64().unwrap()..=schema["maximum"].as_f64().unwrap())
                    .contains(&view.as_f64().unwrap())
            );
        }
        Some("string") => {
            assert_eq!(schema["pattern"], "^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$");
            let id = view.as_str().unwrap();
            assert!(id.len() <= 128 && id.as_bytes()[0].is_ascii_alphanumeric());
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            );
        }
        kind => panic!("unexpected type {kind:?}"),
    }
}

#[test]
fn ac4_config_schema_and_capacity_boundaries() {
    use emo_workspace_core::appraisal::{CAPACITY, GAIN, TAU_SECONDS};
    let cfg: Value =
        serde_json::from_str(include_str!("../../../../docs/06_reference_config.json")).unwrap();
    assert_eq!(cfg["scheduler"]["core_dt_ms"], STEP_MS);
    let config = &cfg["appraisal"];
    assert_eq!(config["active_target_capacity"], ACTIVE_CAPACITY);
    assert_eq!(config["event_batch_capacity"], CAPACITY);
    assert_eq!(config["components"], json!(COMPONENTS));
    assert_eq!(config["tau_s"], json!(TAU_SECONDS.map(|x| x as u64)));
    assert_eq!(config["impulse_gain"], json!(GAIN));
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../docs/08_core_payloads.schema.json"
    ))
    .unwrap();
    let defs = &schema["$defs"];
    let array = &defs["CoreStructuredState"]["properties"]["active_target_appraisals"];
    assert_eq!(array["type"], "array");
    assert_eq!(array["items"]["$ref"], "#/$defs/TargetAppraisalState");
    assert_eq!(
        (array["minItems"].as_u64(), array["maxItems"].as_u64()),
        (Some(0), Some(64))
    );
    let mut a = individual();
    let mut prior = 0;
    for (t, n) in [(0, 0), (1, 1), (2, 63), (3, 64), (4, 65), (5, 71)] {
        if t > 0 {
            let mut rows = group(t, prior..n);
            if t == 1 {
                rows[0].observations.push(negative_response(1, "t00", 1));
            }
            advance(&mut a, t, rows);
        }
        let s = a.state();
        assert_eq!(s.at, blank(t).at);
        assert_eq!(
            (s.originals.len(), s.active.len(), s.archived.len()),
            (n, n.min(64), n.saturating_sub(64))
        );
        conforms(defs, array, &json!(s.active));
        for p in &s.active {
            let now = t * 100;
            assert_eq!(p.current.calculated_sim_time_ms, now);
            assert_eq!(
                p.last_accessed_sim_time_ms,
                s.originals[&p.target_ref].at.time.ai_ms
            );
            for trace in [&p.fast, &p.mid, &p.slow] {
                assert_eq!(trace.input_missing_mask, p.current.input_missing_mask);
                assert_eq!(trace.last_update_sim_time_ms, now);
            }
        }
        prior = n;
    }
}

#[test]
fn ac4_ties_permutations_recovery_and_repeated_eviction() {
    let mut a = individual();
    let mut b = individual();
    let mut expected = BTreeMap::new();
    for (t, range) in [
        (1, 0..65),
        (2, 64..65),
        (3, 65..72),
        (4, 0..0),
        (5, 56..64),
        (6, 0..65),
    ] {
        let mut rows = group(t, range);
        for row in &rows {
            expected.insert(row.scope.target_ref.clone(), time(t));
        }
        advance(&mut a, t, rows.clone());
        rows.reverse();
        advance(&mut b, t, rows);
        assert_eq!(a.save().unwrap(), b.save().unwrap());
        let mut rank: Vec<_> = expected.keys().cloned().collect();
        rank.sort_by(|x, y| expected[y].ai_ms.cmp(&expected[x].ai_ms).then(x.cmp(y)));
        let state = a.state();
        assert_eq!(state.originals.len(), expected.len());
        assert!(state.active.iter().map(|x| &x.target_ref).eq(&rank[..64]));
        assert_eq!(state.archived, rank[64..]);
        for (id, s) in &state.originals {
            assert_eq!(s.at.time, expected[id]);
            assert_eq!(a.inputs(id).last().unwrap().at, s.at);
        }
        let change = a.journal().last().unwrap();
        match t {
            1 => {
                assert_eq!(change.newly_archived, ["t64"]);
                assert_eq!(change.evaluated.len(), 65);
                assert!(change.evaluated["t64"].previous_access.is_none());
            }
            2 => {
                assert_eq!(change.newly_archived, ["t63"]);
                assert!(change.evaluated["t64"].was_archived);
                b = restored(&b);
            }
            4 => {
                assert!(change.evaluated.is_empty());
                assert_eq!(state.archived.len(), 8);
                for id in &state.archived {
                    assert_eq!(a.inputs(id).count(), 1);
                    assert_eq!(a.state().originals[id], b.state().originals[id]);
                }
            }
            5 => {
                assert!(change.evaluated.values().all(|e| e.was_archived));
                assert_eq!(change.newly_archived.len(), 8);
            }
            6 => assert_eq!(
                change.newly_archived,
                ["t64", "t65", "t66", "t67", "t68", "t69", "t70", "t71"]
            ),
            _ => (),
        }
        assert_eq!(a.save().unwrap(), b.save().unwrap());
    }
}

#[test]
fn ac4_refreshing_the_oldest_changes_who_leaves() {
    let mut a = individual();
    advance(&mut a, 1, group(1, 0..1));
    advance(&mut a, 2, group(2, 1..64));
    let mut b = a.clone();
    advance(&mut a, 3, group(3, 0..1));
    advance(&mut b, 3, vec![]);
    assert_eq!(advance(&mut a, 4, group(4, 64..65)).archived, ["t63"]);
    assert_eq!(advance(&mut b, 4, group(4, 64..65)).archived, ["t00"]);
}
