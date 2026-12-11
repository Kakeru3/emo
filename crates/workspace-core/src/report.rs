//! Read-only language adapter for the final pass of a verified workspace commit.
use crate::{FORMAT, Frame, Result, hash};
use serde_json::{Value, json};

pub(crate) fn project(frame: &Frame, branch: &str, writer: u64) -> Result<Value> {
    project_view(frame, branch, writer, false)
}

pub(crate) fn project_settled_action(frame: &Frame, branch: &str, writer: u64) -> Result<Value> {
    project_view(frame, branch, writer, true)
}

fn project_view(frame: &Frame, branch: &str, writer: u64, include_action: bool) -> Result<Value> {
    let source = &frame.source;
    if [source.revision, source.sim_ms, writer]
        .iter()
        .any(|&n| n > 9_007_199_254_740_991)
    {
        return Err("report state or clock exceeds v2 safe integer range".into());
    }
    let pass = frame.passes.last().ok_or("missing workspace pass")?;
    let workspace = format!("workspace.{}", hash(&(&source.frame_sha256, branch, pass))?);
    let self_use = pass.uses.iter().find(|u| u.consumer == "self_model");
    let self_id = self_use
        .map(|u| hash(&(&source.frame_sha256, u)))
        .transpose()?
        .map(|h| format!("self.{h}"));
    let config = hash(&(FORMAT, frame.profile, &frame.calibration))?;
    let state = json!({"agent_id":source.agent,"branch_id":branch,"state_revision":source.revision,"writer_epoch":writer,
        "model_bundle_id":"reference.workspace.numeric.v1","config_digest":format!("sha256:{config}")});
    let mut items = Vec::new();
    let mut evidence = Vec::new();
    if let Some(u) = self_use {
        let own_result = frame
            .blobs
            .get(&u.output_ref)
            .ok_or("missing self-model result")?;
        for slot in pass.slots.iter().filter(|s| {
            s.provenance == "observed"
                && u.input_slots.contains(&s.id)
                && s.available_to.iter().any(|c| c == "self_model")
        }) {
            if items.len() == 8 {
                break;
            }
            let Some(confidence) = slot.confidence_milli else {
                continue;
            };
            let data = frame
                .blobs
                .get(&slot.content_ref)
                .ok_or("missing observed slot")?;
            let (id, kind, estimate, refs) = match slot.kind.as_str() {
                "body" => (
                    "own_energy",
                    "body",
                    data["body"]["energy"]
                        .as_i64()
                        .ok_or("invalid own energy")?,
                    vec![],
                ),
                "receipt" => {
                    let (Some(delta), Some(action), [event]) = (
                        own_result["observed_energy_change"].as_i64(),
                        own_result["accepted_action"].as_str(),
                        source.inputs.as_slice(),
                    ) else {
                        continue;
                    };
                    if data["receipt"]["intent"]["message_id"] != action
                        || own_result["receipt_frame"] != data["source"]
                    {
                        return Err("self feedback/source mismatch".into());
                    }
                    if !evidence.contains(event) {
                        if evidence.len() == 2 {
                            continue;
                        }
                        evidence.push(event.clone());
                    }
                    // A reflection can cite the kind of its selected and received
                    // action. The ordinary v1 language projection remains byte-stable.
                    if include_action && items.len() + 1 < 8 {
                        let selected = data["receipt"]["intent"]["selected"]
                            .as_str()
                            .ok_or("missing selected action in consumed receipt slot")?;
                        let feature = match selected {
                            "recover" => "own_action.recover",
                            "avoid-loss" => "own_action.avoid-loss",
                            _ => return Err("unrecognized reference receipt action".into()),
                        };
                        items.push(json!({"feature_id":feature,"estimate":1,"confidence":f64::from(confidence)/1000.,
                            "observed_at_sim_time_ms":slot.source_time_ms,"source_kind":"action_feedback",
                            "memory_evidence_ids":[event],"epistemic_status":"self_estimate"}));
                    }
                    (
                        "own_action_energy_change",
                        "action_feedback",
                        delta,
                        vec![event.clone()],
                    )
                }
                _ => continue,
            };
            items.push(json!({"feature_id":id,"estimate":estimate,"confidence":f64::from(confidence)/1000.,"observed_at_sim_time_ms":slot.source_time_ms,
                "source_kind":kind,"memory_evidence_ids":refs,"epistemic_status":"self_estimate"}));
        }
    }
    Ok(
        json!({"verbal_report_view_id":format!("view.{}",hash(&(&state,&workspace,&self_id,&items,&evidence))?),
        "source_state":state,"created_sim_time_ms":source.sim_ms,"items":items,"selected_memory_evidence_ids":evidence,"full_internal_log_access":false,
        "observer_annotation_access":false,"source_workspace_id":workspace,"source_self_model_id":self_id,"report_scope":"limited_language_summary","subjective_truth_access":false}),
    )
}
