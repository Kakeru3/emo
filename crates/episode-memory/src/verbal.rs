use crate::Result;
use emo_contracts::{Contracts, sha256};
use language_worker::{Control, INTENT, Job, MODEL_ID, OUTPUT, RESULT, VIEW, inference::Backend};
use postgres::Client;
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf};

pub fn material(db: &mut Client, rev: i64) -> Result<Value> {
    let row=db.query_one("SELECT data,receiver FROM emo_episode.my_views JOIN emo_episode.my_scope USING(life) WHERE revision=$1",&[&rev])?;
    let prepared: Value = serde_json::from_slice(&row.get::<_, Vec<u8>>(0))?;
    let recipient: String = row.get(1);
    let view = &prepared["view"];
    let state = &view["source_state"];
    let event = prepared["source_event"]
        .as_str()
        .ok_or("missing result event")?;
    let item = view["items"]
        .as_array()
        .ok_or("missing features")?
        .iter()
        .find(|i| {
            i["feature_id"] == "own_action_energy_change"
                && i["epistemic_status"] == "self_estimate"
                && i["memory_evidence_ids"] == json!([event])
        })
        .ok_or("missing evidence-bound own action estimate")?;
    let delta = match item["estimate"].as_i64() {
        Some(1) => "plus one",
        Some(-1) => "minus one",
        _ => return Err("unrecognized synthetic transition estimate".into()),
    };
    let claim = format!("I estimate that the action changed my energy by {delta}.");
    let clock = prepared["as_of_ms"].as_u64().ok_or("missing source time")?;
    let until = clock.checked_add(8000).ok_or("clock overflow")?;
    let scope = json!({"agent_id":state["agent_id"],"branch_id":state["branch_id"],"run_id":prepared["run"]});
    let suffix = &sha256(&serde_json::to_vec(&(&scope, state, &recipient, event))?)[7..39];
    let intent_id = format!("intent.{suffix}");
    let intent = json!({"communication_intent_id":intent_id,"source_state":state,"recipient_refs":[recipient],
  "speech_act":"express_self_estimate","selected_claims":[{"claim_id":"claim.energy","claim_kind":"self_estimate","content":claim,"evidence_event_ids":[event],"belief_ids":[],"confidence":item["confidence"],"epistemic_status":"self_estimate"}],
  "disclosure_level":"minimal","style_constraints":["English. Say the selected first-person sentence verbatim."],"selected_memory_ids":[event],"verbal_report_view_id":view["verbal_report_view_id"],
  "expires_sim_time_ms":until,"fact_policy":"evidence_bound_no_fabrication","may_change_core_state":false});
    let contracts = Contracts::new()?;
    let blob = |name: &str, schema: &str, v: &Value| -> Result<Value> {
        let bytes = serde_json::to_vec(v)?;
        Ok(
            json!({"artifact_id":name,"schema_id":schema,"schema_digest":contracts.schema_digest(OUTPUT)?,"digest":sha256(&bytes),"byte_length":bytes.len(),"media_type":"application/json"}),
        )
    };
    let read_set =
        json!([{"resource_type":"body","resource_id":view["source_self_model_id"],"revision":rev}]);
    let task = json!({"schema_version":2,"kind":"worker_task","record_id":format!("req.{suffix}"),"identity":scope,"source":{"source_id":"episode.publisher","source_boot_id":format!("pub.{suffix}"),"source_seq":1},
  "state":state,"clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":"reference.energy.register","game_tick":prepared["game_tick"],"world_sim_time_ms":clock,"core_step":rev,"sim_time_ms":clock,"received_at":prepared["received_at"]},
  "task_id":format!("verbal.{suffix}"),"task_type":"verbalize","attempt_id":format!("attempt.{suffix}"),"embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,
  "expected_output_schema_id":OUTPUT,"expected_output_schema_digest":contracts.schema_digest(OUTPUT)?,"input_scope":"verbal_report_view","inputs":[blob("memory.view",VIEW,view)?,blob("memory.intent",INTENT,&intent)?],
  "read_set":read_set,"budget_ms":8000,"valid_until_sim_time_ms":until,"model_artifact_id":MODEL_ID,"max_candidates":1,"rng_seed":42});
    let task_bytes = serde_json::to_vec(&task)?;
    let view_bytes = serde_json::to_vec(view)?;
    let intent_bytes = serde_json::to_vec(&intent)?;
    let job = Job::validate(&contracts, &task_bytes, &view_bytes, &intent_bytes)?;
    let control = Control {
        task_sha256: sha256(&task_bytes),
        view_sha256: sha256(&view_bytes),
        intent_sha256: sha256(&intent_bytes),
        identity: scope,
        state: state.clone(),
        read_set,
        task_id: task["task_id"].as_str().unwrap().into(),
        attempt_id: task["attempt_id"].as_str().unwrap().into(),
        communication_intent_id: intent_id,
        recipient_refs: json!([recipient]),
        model_artifact_id: MODEL_ID.into(),
        embodiment_epoch: 1,
        goal_epoch: 1,
        cancellation_generation: 0,
        sim_ms: clock,
        cancelled: false,
    };
    Ok(
        json!({"id":format!("report.{suffix}"),"source_episode":prepared["origin"],"view":view,"intent":intent,"task":task,"control":control,"prompt":job.prompt()?}),
    )
}
fn eligible(output: &Value, claim: &Value) -> Option<String> {
    let text = output["text"].as_str()?;
    output["claim_spans"].as_array()?.iter().find_map(|s| {
        if s["claim_kind"] != "self_estimate"
            || s["communication_claim_id"] != claim["claim_id"]
            || s["grounded_evidence_event_ids"] != claim["evidence_event_ids"]
        {
            return None;
        }
        let start = usize::try_from(s["start"].as_u64()?).ok()?;
        let end = usize::try_from(s["end"].as_u64()?).ok()?;
        let sentence = text
            .chars()
            .skip(start)
            .take(end.checked_sub(start)?)
            .collect::<String>();
        if end <= text.chars().count() && claim["content"] == sentence {
            Some(sentence)
        } else {
            None
        }
    })
}
pub fn report(db: &mut Client, rev: i64, executable: PathBuf, model: PathBuf) -> Result<Value> {
    let m = material(db, rev)?;
    let id = m["id"].as_str().ok_or("missing report identity")?;
    if let Some(row) = db.query_opt(
        "SELECT candidate FROM emo_episode.my_reports WHERE id=$1",
        &[&id],
    )? {
        return Ok(serde_json::from_slice(&row.get::<_, Vec<u8>>(0))?);
    }
    let contracts = Contracts::new()?;
    let job = Job::validate(
        &contracts,
        &serde_json::to_vec(&m["task"])?,
        &serde_json::to_vec(&m["view"])?,
        &serde_json::to_vec(&m["intent"])?,
    )?;
    let mut control = tempfile::NamedTempFile::new()?;
    control.write_all(&serde_json::to_vec(&m["control"])?)?;
    control.flush()?;
    let worker = Backend {
        executable,
        model,
        control: control.path().into(),
    }
    .run(&contracts, &job)?;
    let result =
        contracts.validate_record(RESULT, &serde_json::to_vec(&worker["worker_result"])?)?;
    let selected = if result["status"] == "proposed" {
        let bytes = worker["candidate_utf8_json"]
            .as_str()
            .ok_or("worker omitted proposal bytes")?
            .as_bytes();
        let candidate = contracts.validate_record(OUTPUT, bytes)?;
        if result["outputs"][0]["digest"] != sha256(bytes)
            || worker["candidate"] != candidate
            || candidate["based_on"] != m["task"]["state"]
            || worker["lineage"]["view_sha256"] != m["control"]["view_sha256"]
            || candidate["communication_intent_id"] != m["intent"]["communication_intent_id"]
        {
            return Err("unbound verbal proposal".into());
        }
        eligible(&candidate, &m["intent"]["selected_claims"][0])
    } else {
        None
    };
    let archive = json!({"id":id,"source_episode":m["source_episode"],"actual_material":m,"worker":worker,"selected_span":selected,"offered":selected.is_some()});
    db.query_one(
        "SELECT emo_episode.offer($1,$2,$3,$4)",
        &[&id, &rev, &serde_json::to_vec(&archive)?, &selected],
    )?;
    Ok(archive)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn issue_only_verbatim_grounded_unicode_span() {
        let claim = json!({"claim_id":"s","content":"私の推定","evidence_event_ids":["a"]});
        let output = json!({"text":"文：私の推定。","claim_spans":[{"claim_kind":"self_estimate","communication_claim_id":"s","start":2,"end":6,"grounded_evidence_event_ids":["a"]}]});
        assert_eq!(eligible(&output, &claim).as_deref(), Some("私の推定"));
        let mut bad = output.clone();
        bad["claim_spans"][0]["end"] = json!(7);
        assert!(eligible(&bad, &claim).is_none());
        let mut bad = output;
        bad["claim_spans"][0]["grounded_evidence_event_ids"] = json!(["x"]);
        assert!(eligible(&bad, &claim).is_none());
    }
}
