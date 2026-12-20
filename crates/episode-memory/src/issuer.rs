//! Issuer policy for ordinary synthetic self-reports. Neither the generic
//! language schema nor a caller-provided control authenticates the selection.
use crate::Result;
use emo_contracts::{Contracts, sha256};
use emo_workspace_core::{FORMAT, Profile, hash, source::Receipt};
use language_worker::{Control, INTENT, Job, MODEL_ID, OUTPUT, VIEW};
use postgres::GenericClient;
use serde_json::{Value, json};

pub struct Publication {
    prepared: Value,
    recipient: String,
    revision: i64,
}

impl Publication {
    // Only capture can publish a view. Its workspace ID, writer epoch and UTC
    // stamp attest data the publisher cannot inspect through Core privileges.
    // Reconcile its actual selection with the two immutable, scoped episodes.
    pub fn load(db: &mut impl GenericClient, revision: i64) -> Result<Self> {
        let row=db.query_one(
            "SELECT v.data,s.agent,s.branch,s.run,s.receiver,o.entry,i.entry
             FROM emo_episode.my_views v JOIN emo_episode.my_scope s USING(life)
             JOIN emo_episode.my_records o ON o.life=v.life AND o.origin=v.revision
                AND o.kind='observed' AND convert_from(o.entry,'UTF8')::jsonb#>>'{source,schema}'='reference-run.receipt.v1'
             JOIN emo_episode.my_records i ON i.life=v.life AND i.origin=v.revision
                AND i.kind='inferred' AND i.cue=o.cue
             WHERE v.revision=$1",&[&revision])?;
        let read = |n| serde_json::from_slice::<Value>(&row.get::<_, Vec<u8>>(n));
        let prepared = read(0)?;
        let enrollment = [1, 2, 3].map(|n| row.get::<_, String>(n));
        check_selection(&prepared, &enrollment, revision, &read(5)?, &read(6)?)?;
        Ok(Self {
            prepared,
            recipient: row.get(4),
            revision,
        })
    }

    pub fn material(&self, contracts: &Contracts) -> Result<Value> {
        let prepared = &self.prepared;
        let recipient = &self.recipient;
        let rev = self.revision;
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
        let blob = |name: &str, schema: &str, v: &Value| -> Result<Value> {
            let bytes = serde_json::to_vec(v)?;
            Ok(
                json!({"artifact_id":name,"schema_id":schema,"schema_digest":contracts.schema_digest(OUTPUT)?,"digest":sha256(&bytes),"byte_length":bytes.len(),"media_type":"application/json"}),
            )
        };
        let read_set = json!([{"resource_type":"body","resource_id":view["source_self_model_id"],"revision":rev}]);
        let task = json!({"schema_version":2,"kind":"worker_task","record_id":format!("req.{suffix}"),"identity":scope,"source":{"source_id":"episode.publisher","source_boot_id":format!("pub.{suffix}"),"source_seq":1},
  "state":state,"clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":"reference.energy.register","game_tick":prepared["game_tick"],"world_sim_time_ms":clock,"core_step":rev,"sim_time_ms":clock,"received_at":prepared["received_at"]},
  "task_id":format!("verbal.{suffix}"),"task_type":"verbalize","attempt_id":format!("attempt.{suffix}"),"embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,
  "expected_output_schema_id":OUTPUT,"expected_output_schema_digest":contracts.schema_digest(OUTPUT)?,"input_scope":"verbal_report_view","inputs":[blob("memory.view",VIEW,view)?,blob("memory.intent",INTENT,&intent)?],
  "read_set":read_set,"budget_ms":8000,"valid_until_sim_time_ms":until,"model_artifact_id":MODEL_ID,"max_candidates":1,"rng_seed":42});
        let task_bytes = serde_json::to_vec(&task)?;
        let view_bytes = serde_json::to_vec(view)?;
        let intent_bytes = serde_json::to_vec(&intent)?;
        let job = Job::validate(contracts, &task_bytes, &view_bytes, &intent_bytes)?;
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

    // Match the entire proposed envelope, including the actual serialized
    // numbers. Mint the executable Job only from those same checked bytes.
    pub fn authorize(&self, contracts: &Contracts, proposed: &Value) -> Result<Job> {
        if serde_json::to_vec(proposed)? != serde_json::to_vec(&self.material(contracts)?)? {
            return Err("report differs from enrolled publication".into());
        }
        let job = Job::validate(
            contracts,
            &serde_json::to_vec(&proposed["task"])?,
            &serde_json::to_vec(&proposed["view"])?,
            &serde_json::to_vec(&proposed["intent"])?,
        )?;
        job.check(&serde_json::from_value(proposed["control"].clone())?)?;
        Ok(job)
    }
}

fn check_selection(
    p: &Value,
    enrollment: &[String; 3],
    rev: i64,
    observed: &Value,
    inferred: &Value,
) -> Result<()> {
    let [agent, branch, run] = enrollment;
    let receipt = &observed["source"]["payload"];
    let raw = receipt["bytes_utf8"]
        .as_str()
        .ok_or("missing receipt")?
        .as_bytes();
    let actual: Receipt = serde_json::from_slice(raw)?;
    let intent = &actual.intent;
    let event = format!("result.{}", intent.request);
    let clock = intent.sim_ms;
    let origin = observed["frame_sha256"]
        .as_str()
        .ok_or("missing source frame")?;
    let derived = format!(
        "ws.{}",
        hash(&(FORMAT, agent, branch, Profile::OnePass, Value::Null))?
    );
    let used = &inferred["source"]["payload"];
    let u = &used["use"];
    let output = &used["output"];
    let delta = actual
        .after
        .energy
        .checked_sub(intent.observation.energy)
        .ok_or("energy overflow")?;
    if p["agent"] != *agent
        || p["branch"] != *branch
        || p["run"] != *run
        || intent.agent != *agent
        || intent.branch != *branch
        || p["origin"] != observed["id"]
        || p["source_revision"] != rev
        || p["source_event"] != event
        || p["as_of_ms"] != clock
        || p["game_tick"] != actual.after.sequence
        || receipt["input_sha256"] != sha256(raw)
        || receipt["input_id"] != event
        || receipt["applied_at"] != rev
        || receipt["message_id"] != intent.message_id
        || observed["source"]["id"] != event
        || inferred["earlier_episode"] != observed["id"]
        || [observed, inferred].iter().any(|e| {
            e["scope"] != json!(enrollment)
                || e["source_revision"] != rev
                || e["frame_sha256"] != origin
                || e["source_ms"] != clock
        })
        || used["derived_branch"] != derived
        || used["pass"] != 1
        || u["consumer"] != "self_model"
        || u["input_slots"] != json!([0, 1])
        || hash(output)? != u["output_ref"]
        || output["accepted_action"] != intent.message_id
        || output["observed_energy_change"] != delta
        || output["receipt_frame"] != origin
        || output["observed_sequence"] != actual.after.sequence
    {
        return Err("unbound applied result or one-pass self estimate".into());
    }
    let observations = [
        ("body", json!({"body":actual.after,"source":origin})),
        ("receipt", json!({"receipt":actual,"source":origin})),
    ];
    for (index, (kind, value)) in observations.iter().enumerate() {
        let slot = &used["slots"][index]["slot"];
        if slot["kind"] != *kind
            || slot["id"] != index
            || slot["provenance"] != "observed"
            || slot["source_revision"] != rev
            || slot["source_time_ms"] != clock
            || slot["confidence_milli"] != 1000
            || slot["content_ref"] != hash(value)?
            || used["slots"][index]["value"] != *value
            || !slot["available_to"]
                .as_array()
                .is_some_and(|cs| cs.contains(&json!("self_model")))
        {
            return Err("unresolved observed self read".into());
        }
    }
    let view = &p["view"];
    let state = json!({"agent_id":agent,"branch_id":derived,"state_revision":rev,
        "writer_epoch":view["source_state"]["writer_epoch"],"model_bundle_id":"reference.workspace.numeric.v1",
        "config_digest":format!("sha256:{}",hash(&(FORMAT,Profile::OnePass,Value::Null))?)});
    let workspace = &view["source_workspace_id"];
    let model = format!("self.{}", hash(&(origin, u))?);
    let items = json!([
        {"feature_id":"own_energy","estimate":actual.after.energy,"confidence":1.0,"observed_at_sim_time_ms":clock,
        "source_kind":"body","memory_evidence_ids":[],"epistemic_status":"self_estimate"},
        {"feature_id":"own_action_energy_change","estimate":delta,"confidence":1.0,"observed_at_sim_time_ms":clock,
        "source_kind":"action_feedback","memory_evidence_ids":[event],"epistemic_status":"self_estimate"}
    ]);
    let evidence = json!([event]);
    let expected = json!({"verbal_report_view_id":format!("view.{}",hash(&(&state,workspace,&model,&items,&evidence))?),
        "source_state":state,"created_sim_time_ms":clock,"items":items,"selected_memory_evidence_ids":evidence,
        "source_workspace_id":workspace,"source_self_model_id":model,"report_scope":"limited_language_summary",
        "full_internal_log_access":false,"observer_annotation_access":false,"subjective_truth_access":false});
    if serde_json::to_vec(view)? != serde_json::to_vec(&expected)? {
        return Err("view differs from observed self reads".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../examples/c08/rejections.rs"]
mod cases;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_rehashed_inputs_before_launch() -> Result<()> {
        let contracts = Contracts::new()?;
        let mut view: Value =
            serde_json::from_slice(include_bytes!("../../language-worker/fixtures/view.json"))?;
        let mut item = view["items"][0].clone();
        item["feature_id"] = json!("own_energy");
        item["estimate"] = json!(898);
        view["items"][0] = item.clone();
        item["feature_id"] = json!("own_action_energy_change");
        item["estimate"] = json!(-1);
        item["source_kind"] = json!("action_feedback");
        item["memory_evidence_ids"] = json!(["result.example"]);
        view["items"].as_array_mut().unwrap().push(item);
        view["selected_memory_evidence_ids"] = json!(["result.example"]);
        let source = Publication {
            revision: 1200,
            recipient: "listener".into(),
            prepared: json!({"view":view,"source_event":"result.example","origin":"ep.source","as_of_ms":120000,
                "game_tick":4,"run":"fixture","received_at":"2026-12-01T00:00:00Z"}),
        };
        cases::audit(&contracts, &source, &source.material(&contracts)?)?;
        Ok(())
    }
}
