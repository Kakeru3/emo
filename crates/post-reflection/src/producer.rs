//! A local deterministic, reference-only language producer. Its capability
//! consists of the supplied bounded view and coordinator routing metadata.
use crate::Result;
use emo_contracts::{Contracts, sha256};
use serde_json::json;
pub const SCHEMA: &str = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/ReflectionOutput";
pub const MODEL: &str = "reference.post-reflection-template.v1";
pub fn emit(
    c: &Contracts,
    view_bytes: &[u8],
    run: &str,
    review_ms: i64,
    job: &str,
) -> Result<Vec<u8>> {
    let v = c.validate_verbal_report_view(view_bytes)?;
    let events = v["selected_memory_evidence_ids"]
        .as_array()
        .ok_or("missing evidence")?;
    let [event] = events.as_slice() else {
        return Err("expected one selected receipt episode".into());
    };
    let members = v["items"].as_array().ok_or("missing items")?;
    let feedback: Vec<_> = members
        .iter()
        .filter(|x| {
            x["feature_id"] == "own_action_energy_change" && x["source_kind"] == "action_feedback"
        })
        .collect();
    let [change] = feedback.as_slice() else {
        return Err("expected one own action feedback item".into());
    };
    if change["memory_evidence_ids"] != json!([event])
        || change["epistemic_status"] != "self_estimate"
        || review_ms
            <= v["created_sim_time_ms"]
                .as_i64()
                .ok_or("invalid source time")?
        || v["source_workspace_id"].as_str().is_none()
        || v["source_self_model_id"].as_str().is_none()
    {
        return Err("unbound report or no later review clock".into());
    }
    let actions: Vec<_> = members
        .iter()
        .filter(|x| {
            x["feature_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("own_action."))
        })
        .collect();
    let [action] = actions.as_slice() else {
        return Err("requires one grounded own action".into());
    };
    if action["estimate"] != 1
        || action["source_kind"] != "action_feedback"
        || action["memory_evidence_ids"] != json!([event])
        || action["observed_at_sim_time_ms"] != change["observed_at_sim_time_ms"]
    {
        return Err("action and change come from different evidence".into());
    }
    let action_name = match action["feature_id"].as_str() {
        Some("own_action.recover") => "recover",
        Some("own_action.avoid-loss") => "avoid-loss",
        _ => return Err("unsupported own action".into()),
    };
    let delta = change["estimate"]
        .as_i64()
        .ok_or("requires signed energy feedback")?;
    let direction = match delta.cmp(&0) {
        std::cmp::Ordering::Less => "減る",
        std::cmp::Ordering::Equal => "維持される",
        std::cmp::Ordering::Greater => "増える",
    };
    let state = &v["source_state"];
    let identity =
        json!({"agent_id":state["agent_id"],"branch_id":state["branch_id"],"run_id":run});
    // A declared, uncalibrated expression of uncertainty. No outcome head is queried.
    let q = 0.0;
    let payload = json!({"schema_version":2,"kind":"reflection_output","identity":identity,
       "payload_id":format!("reflection.{job}"),"task_id":format!("reflect.{job}"),"attempt_id":format!("attempt.{job}"),
       "based_on":state,"created_sim_time_ms":review_ms,"model_artifact_id":MODEL,"model_digest":sha256(include_bytes!("producer.rs")),
       "read_set":[{"resource_type":"memory","resource_id":event,"revision":state["state_revision"]}],
       "provenance":{"kind":"reflected","source_event_ids":[event],"confidence":q,"created_sim_time_ms":review_ms},
       "direct_state_write_authority":false,"new_external_evidence_credit":false,"input_scope":"verbal_report_view",
       "interpretations":[{"interpretation_id":format!("interpretation.{job}"),"target_memory_ids":[event],"target_event_ids":[event],
       "interpretation":format!("自分の行動「{action_name}」の後の自己報告ではエネルギー差は{delta:+}だった。同様の場面でもエネルギーが{direction}可能性がある。"),
       "confidence":q,"epistemic_status":"hypothesis","supporting_memory_ids":[event],
       "alternative_interpretations":["次回の初期状態や周囲の条件が違えば、変化の方向も異なり得る。"],
       "supersedes_interpretation_id":null}],"questions_for_future_observation":["次に同じ行動を取ったとき、前後の身体観測と結果の対応は再び確認できるか。"],
       "proposed_goal_review_ids":[],"overwrite_existing_records":false,"new_observed_facts_count":0});
    let bytes = serde_json::to_vec(&payload)?;
    c.validate_record(SCHEMA, &bytes)?;
    Ok(bytes)
}
