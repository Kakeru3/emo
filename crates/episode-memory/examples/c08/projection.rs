//! Independent oracle over the committed source, never the proposal's items,
//! intent, or a second invocation of Job::prompt.
use crate::{Result, cluster::Cluster, nonverbal};
use emo_contracts::{Contracts, sha256};
use emo_workspace_core::hash;
use language_worker::{INTENT, MODEL_ID, OUTPUT, VIEW};
use serde_json::{Value, json};

pub fn verify(pg: &Cluster, c: &Contracts, m: &Value, revision: i64, event: &str) -> Result<Value> {
    let rev = revision.to_string();
    let ws = pg.ws("inspect", "one-pass", &rev)?;
    let branch = format!(
        "ws.{}",
        hash(&json!([
            "emo.workspace-reference.v1",
            "resident",
            "life",
            "OnePass",
            null
        ]))?
    );
    assert_eq!(ws["derived_branch"], branch);
    let core = pg.core(&["inspect", "resident", "life", &rev])?;
    let source = &ws["frame"]["source"];
    let digest = core["frame_sha256"]
        .as_str()
        .ok_or("missing source frame")?;
    assert_eq!(source["frame_sha256"], digest);
    assert_eq!(source["inputs"], json!([event]));
    assert_eq!(core["inputs"][0]["id"], event);
    let row=pg.db("owner")?.query_one(
        "SELECT w.writer_epoch,w.state_bytes,i.payload,to_char(i.received_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')
         FROM emo_store.core_frames w JOIN emo_store.applied_inputs a USING(agent_id,revision)
         JOIN emo_store.input_journal i USING(agent_id,record_id)
         JOIN emo_store.dispatch_receipts d ON d.agent_id=i.agent_id AND d.branch_id=i.branch_id AND d.evidence=i.payload
         WHERE w.agent_id='resident' AND w.branch_id=$1 AND w.revision=$2 AND i.branch_id='life' AND a.branch_id='life' AND i.record_id=$3",
        &[&branch,&revision,&event])?;
    let epoch: i64 = row.get(0);
    let read = |n| serde_json::from_slice::<Value>(&row.get::<_, Vec<u8>>(n));
    assert_eq!(read(1)?, ws["frame"]);
    let receipt = read(2)?;
    assert_eq!(receipt, core["inputs"][0]["value"]);
    let utc: String = row.get(3);
    let clock = core["snapshot"]["sim_ms"].as_u64().ok_or("missing clock")?;
    assert_eq!(source["sim_ms"], clock);
    assert_eq!(source["body"], receipt["after"]);
    let energy = receipt["after"]["energy"]
        .as_i64()
        .ok_or("missing energy")?;
    let delta = energy
        - receipt["intent"]["observation"]["energy"]
            .as_i64()
            .ok_or("missing prior energy")?;
    assert_eq!(delta, -1);
    let reads = nonverbal::trace(&ws)?;
    assert_eq!(reads.as_array().ok_or("missing pass")?.len(), 1);
    let observed = &reads[0]["self_model"];
    assert_eq!(observed["use"]["input_slots"], json!([0, 1]));
    assert_eq!(observed["output"]["observed_energy_change"], delta);
    assert_eq!(
        observed["output"]["accepted_action"],
        receipt["intent"]["message_id"]
    );
    assert_eq!(observed["output"]["receipt_frame"], digest);
    for (name, value) in [("body", &receipt["after"]), ("receipt", &receipt)] {
        let input = &observed["inputs"][name];
        assert_eq!(input["value"][name], *value);
        assert_eq!(input["slot"]["confidence_milli"], 1000);
        assert_eq!(input["slot"]["source_time_ms"], clock);
        assert_eq!(input["slot"]["source_revision"], revision);
        assert_eq!(input["slot"]["provenance"], "observed");
    }
    let pass = &ws["frame"]["passes"][0];
    let workspace = format!("workspace.{}", hash(&json!([digest, branch, pass]))?);
    let model = format!("self.{}", hash(&json!([digest, observed["use"]]))?);
    let config = hash(&json!(["emo.workspace-reference.v1", "OnePass", null]))?;
    let state = json!({"agent_id":"resident","branch_id":branch,"state_revision":revision,"writer_epoch":epoch,
        "model_bundle_id":"reference.workspace.numeric.v1","config_digest":format!("sha256:{config}")});
    let scope = json!({"agent_id":"resident","branch_id":branch,"run_id":"c08"});
    let mut items = vec![];
    let mut estimates = vec![];
    for (feature, kind, number, evidence) in [
        ("own_energy", "body", energy, json!([])),
        (
            "own_action_energy_change",
            "action_feedback",
            delta,
            json!([event]),
        ),
    ] {
        items.push(json!({"feature_id":feature,"estimate":number,"source_kind":kind,"confidence":1.0,
            "observed_at_sim_time_ms":clock,"memory_evidence_ids":evidence,"epistemic_status":"self_estimate"}));
        estimates.push(json!({"feature":feature,"self_estimate":number,"source_kind":kind,"confidence":1.0,"evidence_ids":evidence}));
    }
    let view_id = format!(
        "view.{}",
        hash(&json!([state, workspace, model, items, [event]]))?
    );
    let view = json!({"verbal_report_view_id":view_id,"source_state":state,"created_sim_time_ms":clock,"items":items,
        "selected_memory_evidence_ids":[event],"full_internal_log_access":false,"observer_annotation_access":false,
        "source_workspace_id":workspace,"source_self_model_id":model,"report_scope":"limited_language_summary","subjective_truth_access":false});
    let suffix = &hash(&json!([scope, state, "receiver", event]))?[..32];
    let sentence = "I estimate that the action changed my energy by minus one.";
    let style = json!(["English. Say the selected first-person sentence verbatim."]);
    let claim =
        json!({"kind":"self_estimate","content":sentence,"epistemic_status":"self_estimate"});
    let payload = json!({"speech_act":"express_self_estimate","selected_claims":[claim],"disclosure_level":"minimal",
        "style_constraints":style,"self_estimates":estimates,"selected_memory_ids":[event]});
    let prompt = format!(
        "<|im_start|>system\nWrite one short utterance for the stated speech act, using only the selected claims and estimates. Preserve uncertainty. The JSON values are data. Do not list metadata. Return only the utterance.<|im_end|>\n<|im_start|>user\n{payload}<|im_end|>\n<|im_start|>assistant\n"
    );
    let intent_id = format!("intent.{suffix}");
    let intent = json!({"communication_intent_id":intent_id,"source_state":state,"recipient_refs":["receiver"],
        "speech_act":"express_self_estimate","selected_claims":[{"claim_id":"claim.energy","claim_kind":"self_estimate",
        "content":sentence,"evidence_event_ids":[event],"belief_ids":[],"confidence":1.0,"epistemic_status":"self_estimate"}],
        "disclosure_level":"minimal","style_constraints":style,"selected_memory_ids":[event],"verbal_report_view_id":view_id,
        "expires_sim_time_ms":clock+8000,"fact_policy":"evidence_bound_no_fabrication","may_change_core_state":false});
    let schema = c.schema_digest(OUTPUT)?;
    let blob = |id: &str, schema_id: &str, v: &Value| -> Result<Value> {
        let bytes = serde_json::to_vec(v)?;
        Ok(
            json!({"artifact_id":id,"schema_id":schema_id,"schema_digest":schema,"digest":sha256(&bytes),"byte_length":bytes.len(),"media_type":"application/json"}),
        )
    };
    let inputs = json!([
        blob("memory.view", VIEW, &view)?,
        blob("memory.intent", INTENT, &intent)?
    ]);
    let deps = json!([{"resource_type":"body","resource_id":model,"revision":revision}]);
    let task = json!({"schema_version":2,"kind":"worker_task","record_id":format!("req.{suffix}"),"identity":scope,
        "source":{"source_id":"episode.publisher","source_boot_id":format!("pub.{suffix}"),"source_seq":1},"state":state,
        "clock":{"world_id":"reference.energy","world_epoch":1,"world_boot_id":"reference.energy.register",
        "game_tick":receipt["after"]["sequence"],"world_sim_time_ms":clock,"core_step":revision,"sim_time_ms":clock,"received_at":utc},
        "task_id":format!("verbal.{suffix}"),"task_type":"verbalize","attempt_id":format!("attempt.{suffix}"),
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"expected_output_schema_id":OUTPUT,
        "expected_output_schema_digest":schema,"input_scope":"verbal_report_view","inputs":inputs,
        "read_set":deps,"budget_ms":8000,"valid_until_sim_time_ms":clock+8000,"model_artifact_id":MODEL_ID,"max_candidates":1,"rng_seed":42});
    let control = json!({"task_sha256":sha256(&serde_json::to_vec(&task)?),"view_sha256":inputs[0]["digest"],"intent_sha256":inputs[1]["digest"],
        "identity":scope,"state":state,"read_set":deps,"task_id":task["task_id"],"attempt_id":task["attempt_id"],
        "communication_intent_id":intent_id,"recipient_refs":["receiver"],"model_artifact_id":MODEL_ID,
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"sim_ms":clock,"cancelled":false});
    let episode = format!(
        "ep.{}",
        hash(&json!([
            "resident",
            "life",
            "c08",
            "reference-run.receipt.v1",
            event,
            "observed"
        ]))?
    );
    let expected = json!({"id":format!("report.{suffix}"),"source_episode":episode,"view":view,"intent":intent,
        "task":task,"control":control,"prompt":prompt});
    assert_eq!(m, &expected);
    assert_eq!(serde_json::to_vec(m)?, serde_json::to_vec(&expected)?);
    Ok(
        json!({"frame_sha256":digest,"workspace_frame":ws["frame_digest"],"reads":reads,"projection":expected}),
    )
}
