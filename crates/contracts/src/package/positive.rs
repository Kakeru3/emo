//! The six missing top-level examples and the three enriched positive cases from the design package.
use super::{Report, Result, Samples, axis_values, sample};
use crate::Contracts;
use serde_json::{Value, json};

const DIGEST: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

fn blob(name: &str) -> Value {
    json!({
        "artifact_id": name, "digest": DIGEST, "byte_length": 123,
        "media_type": "application/json", "schema_id": "urn:emotion-ai:fixture-payload", "schema_digest": DIGEST
    })
}

fn body_axis(default: Value, body: Value) -> Value {
    let mut values = axis_values(default);
    values["body_balance"] = body;
    values
}

fn evidence() -> Value {
    let mut reference = blob("measurement.example");
    reference["schema_id"] =
        json!("urn:emotion-ai:payloads:2026-12-08-v2#/$defs/OutcomeMeasurementEvidence");
    reference
}

fn enriched(mut state: Value) -> Value {
    let formation = &mut state["value_formation"];
    formation["empirical_status"] = json!("grounded_history");
    formation["total_unique_credited_outcomes"] = json!(1);
    formation["confirmed_outcome_count_since_update"] = json!(1);
    formation["observed_axis_mask"]["body_balance"] = json!(true);
    formation["axis_evidence_counts"]["body_balance"] = json!(1);
    formation["history_salience"]["body_balance"] = json!(0.02);
    state["significance_records"] = json!([{
        "significance_id":"synthetic.shared_recovery", "target_ref":"synthetic.shelter", "context_ref":"synthetic.shared_repair",
        "predicted_outcome":body_axis(json!(0),json!(0.02)), "observed_axis_mask":body_axis(json!(false),json!(true)),
        "confidence_by_axis":body_axis(json!(0),json!(0.8)), "evidence_count_by_axis":body_axis(json!(0),json!(1)),
        "grounded_outcome_ids":["outcome.example"], "grounded_episode_refs":[blob("synthetic.shared_repair.episode")],
        "shared_activity_history_ref":blob("synthetic.shared_repair.history"),
        "future_affordance_predictions":[{
            "affordance_id":"synthetic.rest", "context_ref":"synthetic.shelter", "predicted_availability_delta":0.2,
            "confidence":0.5, "grounded_outcome_ids":["outcome.example"], "evidence_refs":[blob("synthetic.shelter.evidence")],
            "epistemic_status":"predicted_not_observed", "extra_reward_credit":false
        }],
        "last_update_sim_time_ms":0, "credit_ledger_ref":blob("synthetic.significance.credit"),
        "interpretation":"contextual_grounded_outcome_prediction", "subjective_feeling_verdict":"not_determined"
    }]);
    let revision = state["state"].clone();
    let workspace = &mut state["workspace"];
    workspace["slots"] = json!([{
        "slot_id":"synthetic.slot", "content_id":"synthetic.body.content", "content_ref":blob("synthetic.body.content"),
        "content_kind":"body", "source_state":revision, "confidence":1, "salience":0.5,
        "provenance":{"kind":"observed","source_event_ids":["synthetic.event"],"confidence":1,"created_sim_time_ms":0},
        "eligible_consumers":["action","self_model"], "created_sim_time_ms":0, "expires_sim_time_ms":1000
    }]);
    workspace["passes_completed"] = json!(2);
    workspace["numeric_pass_trace_ref"] = blob("synthetic.numeric.pass.trace");
    workspace["consumer_uses"] = json!([{
        "slot_id":"synthetic.slot", "consumer":"self_model", "pass_index":2, "consumer_model_id":"synthetic.numeric.model",
        "input_digest":DIGEST, "output_ref":blob("synthetic.self_model.output"), "used_at_state":revision
    }]);
    state["minimal_self_model"]["action_observation_predictions"] = json!([{
        "prediction_id":"synthetic.self.prediction", "candidate_id":"synthetic.candidate", "action_id":"synthetic.action",
        "embodiment_epoch":0, "predicted_observation_ref":blob("synthetic.prediction"), "observed_feedback_ref":blob("synthetic.feedback"),
        "prediction_error_ref":blob("synthetic.error"), "observation_status":"confirmed","evidence_event_ids":["synthetic.event"],
        "confidence":0.5,"provenance":{"kind":"inferred","source_event_ids":["synthetic.event"],"confidence":0.5,"created_sim_time_ms":0},
        "direct_external_evidence_credit":false
    }]);
    state
}

pub(super) fn extend(
    report: &mut Report,
    contracts: &Contracts,
    samples: &mut Samples,
    config: &Value,
) -> Result<()> {
    let frame = sample(samples, "perception_frame")?;
    let state = &sample(samples, "worker_task")?["state"];
    let clock = &frame["clock"];
    let identity = frame["identity"].clone();
    let extra = [
        (
            "inventory_snapshot",
            json!({
                "clock":clock, "inventory":frame["own_inventory"], "perception_policy_digest":DIGEST
            }),
        ),
        (
            "outcome_record",
            json!({
                "clock":clock, "outcome_id":"outcome.example", "action_ids":["action.example"], "goal_ids":["goal.example"],
                "measurement_evidence":evidence(), "event_ids":["event.example"], "status":"confirmed",
                "value_outcome":axis_values(json!(0)), "observed_axis_mask":body_axis(json!(false),json!(true)), "milestone_id":null,
                "learning_credit":{
                    "eligibility":"grounded_observed", "eligible_axis_mask":body_axis(json!(false),json!(true)),
                    "confidence_by_axis":body_axis(json!(0),json!(1)), "attribution_basis":"observed_body_change",
                    "attribution_contract_ref":blob("synthetic.attribution.contract"), "causal_evidence_event_ids":["event.example"],
                    "exclusion_reason":null, "credit_unit":"branch_outcome_axis_once", "outcome_counter_unit":"branch_outcome_once"
                },
                "new_evidence_credit":true, "provenance":{"kind":"observed","source_event_ids":["event.example"],"confidence":1,"created_sim_time_ms":clock["sim_time_ms"]}
            }),
        ),
        (
            "runtime_state",
            json!({
                "writer_epoch":1, "embodiment_epoch":1, "goal_epoch":1, "source_cursors":[],
                "input_journal_ref":blob("journal.input"), "task_ledger_ref":blob("ledger.task"),
                "action_ledger_ref":blob("ledger.action"), "result_journal_ref":blob("journal.result"), "known_map_ref":blob("map.known"),
                "unprocessed_ingest_sequences":[], "pending_result_ids":[], "blob_closure_refs":[]
            }),
        ),
        (
            "core_snapshot",
            json!({
                "state":state, "clock":clock, "runtime_state":blob("runtime.example"), "observed_body":frame["body"],
                "artificial_body":config["artificial_body"]["initial"], "latent_fast":vec![0;512],"latent_mid":vec![0;1024],"latent_slow":vec![0;512],
                "structured_state":blob("structured.example"),"memory_index":blob("memory.index"),"parameter_bundle":blob("parameters.example"),
                "rng_state":blob("rng.example"),"pending_tasks":[],"pending_actions":[],"applied_event_sequence":1
            }),
        ),
        (
            "checkpoint_manifest",
            json!({
                "checkpoint_id":"checkpoint.example","state":state,"clock":clock,"capture_mode":"live_observation_boundary",
                "core_snapshot":blob("snapshot.example"),"world_snapshot":null,"action_ledger":blob("ledger.action"),"model_bundle":blob("model.example"),
                "pending_unknown_action_ids":[],"restores_world_and_core_exactly":false
            }),
        ),
        (
            "model_manifest",
            json!({
                "model_bundle_id":"model.unbound","qualification_status":"unbound","encoder":null,"recurrent_model":null,"prediction_heads":null,
                "language_model":null,"qualification_report":null,"input_schema_digest":DIGEST,"latent_dimensions":2048,"trained_with_emotion_labels":false,
                "workspace_model":null,"minimal_self_model":null,"value_learning_rule":null
            }),
        ),
    ];
    for (kind, mut record) in extra {
        record["kind"] = json!(kind);
        record["record_id"] = json!(format!("synthetic.{kind}"));
        record["identity"] = identity.clone();
        record["schema_version"] = json!(2);
        record["source"] = json!({"source_id":"synthetic_validator","source_boot_id":"synthetic_boot","source_seq":1});
        let id = contracts
            .validate_example(&serde_json::to_vec(&record)?)?
            .to_owned();
        if samples.insert(kind.to_owned(), (id, record)).is_some() {
            return Err(format!("duplicate synthetic kind {kind}").into());
        }
        report.pass("positive", &format!("追加構造例: {kind}"))?;
    }
    let mut unattributed = sample(samples, "outcome_record")?.clone();
    unattributed["new_evidence_credit"] = json!(false);
    let credit = &mut unattributed["learning_credit"];
    credit["eligibility"] = json!("excluded");
    credit["eligible_axis_mask"] = axis_values(json!(false));
    credit["confidence_by_axis"] = axis_values(json!(0));
    credit["attribution_basis"] = json!("unresolved");
    credit["attribution_contract_ref"] = Value::Null;
    credit["causal_evidence_event_ids"] = json!([]);
    credit["exclusion_reason"] = json!("unresolved_attribution");
    contracts.validate_example(&serde_json::to_vec(&unattributed)?)?;
    report.pass("positive", "観測はconfirmedだが帰属不明のため学習信用なし")?;

    let mut respawn = sample(samples, "action_intent")?.clone();
    respawn["command"] =
        json!({"type":"respawn","death_event_id":"death.example","dead_embodiment_epoch":2});
    respawn["embodiment_epoch"] = json!(2);
    contracts.validate_example(&serde_json::to_vec(&respawn)?)?;
    report.pass("positive", "死亡eventを指定した再出現ActionIntent")?;
    report.check(
        "coverage",
        "23のトップ型を正例で確認",
        samples.len() == 23
            && contracts
                .record_types()
                .all(|(_, kind)| samples.contains_key(kind)),
    )?;

    let extended = enriched(sample(samples, "core_structured_state")?.clone());
    let id = contracts.validate_example(&serde_json::to_vec(&extended)?)?;
    samples.insert("core_structured_state".into(), (id.into(), extended));
    report.pass(
        "positive",
        "非空のWorkspace使用trace・Significance・自己予測を持つ合成状態",
    )
}
