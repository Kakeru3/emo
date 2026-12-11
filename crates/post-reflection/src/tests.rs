use crate::producer::emit;
use emo_contracts::Contracts;
use serde_json::{Value, json};

fn view() -> Value {
    let item = |id, estimate| {
        json!({"feature_id":id,"estimate":estimate,"confidence":1,
        "observed_at_sim_time_ms":50,"source_kind":"action_feedback","memory_evidence_ids":["receipt.1"],
        "epistemic_status":"self_estimate"})
    };
    json!({"verbal_report_view_id":"view.1","source_state":{"agent_id":"agent","branch_id":"workspace",
        "state_revision":3,"writer_epoch":1,"model_bundle_id":"workspace.v1","config_digest":format!("sha256:{}","a".repeat(64))},
        "created_sim_time_ms":50,"items":[item("own_action.avoid-loss",1),item("own_action_energy_change",-1)],
        "selected_memory_evidence_ids":["receipt.1"],"full_internal_log_access":false,"observer_annotation_access":false,
        "source_workspace_id":"workspace.1","source_self_model_id":"self.1","report_scope":"limited_language_summary","subjective_truth_access":false})
}

#[test]
fn interpretation_and_future_question_bound_to_actual_result() {
    let c = Contracts::new().unwrap();
    let bytes = serde_json::to_vec(&view()).unwrap();
    let make = || emit(&c, &bytes, "run", 75, &"a".repeat(64)).unwrap();
    assert_eq!(make(), make());
    let output: Value = serde_json::from_slice(&make()).unwrap();
    assert_eq!(
        output["interpretations"][0]["target_event_ids"],
        json!(["receipt.1"])
    );
    assert_eq!(
        output["interpretations"][0]["epistemic_status"],
        "hypothesis"
    );
    assert!(
        output["interpretations"][0]["interpretation"]
            .as_str()
            .unwrap()
            .contains("avoid-loss")
    );
    assert_eq!(output["new_external_evidence_credit"], false);
    assert_eq!(output["new_observed_facts_count"], 0);
    assert_ne!(output["questions_for_future_observation"], json!([]));
}

#[test]
fn rejects_unbounded_unavailable_mismatched_or_nonhistorical_input() {
    let c = Contracts::new().unwrap();
    let reject = |v: &Value, t| {
        assert!(
            emit(
                &c,
                &serde_json::to_vec(v).unwrap(),
                "run",
                t,
                &"a".repeat(64)
            )
            .is_err()
        )
    };
    reject(&view(), 50);
    for (pointer, value) in [
        ("/full_internal_log_access", json!(true)),
        ("/observer_annotation_access", json!(true)),
        ("/subjective_truth_access", json!(true)),
        ("/source_self_model_id", Value::Null),
        ("/selected_memory_evidence_ids", json!([])),
        ("/items/0/feature_id", json!("own_action.foreign")),
        ("/items/0/memory_evidence_ids", json!(["other"])),
        ("/items/1/observed_at_sim_time_ms", json!(49)),
        ("/items/1/source_kind", json!("memory_hint")),
    ] {
        let mut invalid = view();
        *invalid.pointer_mut(pointer).unwrap() = value;
        reject(&invalid, 75);
    }
}
