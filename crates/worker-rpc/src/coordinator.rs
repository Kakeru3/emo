use crate::{
    wire::{AgentScope, EpochFence, TaskCancel, worker_client::WorkerClient},
    *,
};
use language_worker::{MODEL_SHA256, OUTPUT, RESULT, TASK};
use serde_json::json;
use std::{net::SocketAddr, time::Instant};
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};

async fn connect(address: SocketAddr, keys: &Path, role: &str) -> Result<WorkerClient<Channel>> {
    if !address.ip().is_loopback() {
        return Err("single-host coordinator requires loopback".into());
    }
    if !matches!(role, "coordinator" | "guest") {
        return Err("unknown local identity".into());
    }
    let (ca, identity) = tls_files(keys, role)?;
    let channel = Endpoint::from_shared(format!("https://{address}"))?
        .tls_config(
            ClientTlsConfig::new()
                .domain_name("localhost")
                .ca_certificate(ca)
                .identity(identity),
        )?
        .connect()
        .await?;
    Ok(WorkerClient::new(channel)
        .max_encoding_message_size(emo_contracts::MAX_ENVELOPE_BYTES)
        .max_decoding_message_size(emo_contracts::MAX_ENVELOPE_BYTES))
}

fn receive(
    c: &Contracts,
    task: &Value,
    job: &Job,
    result: &Envelope,
    blobs: &Path,
    admitted: u64,
    mut current: impl FnMut() -> Result<Control>,
) -> Result<Value> {
    let r = c.verify_envelope(RESULT, result)?;
    for field in [
        "identity",
        "task_id",
        "attempt_id",
        "embodiment_epoch",
        "goal_epoch",
        "cancellation_generation",
        "read_set",
        "model_artifact_id",
    ] {
        if !json_schema_equal(&r[field], &task[field]) {
            return Err(format!("result {field} mismatch").into());
        }
    }
    if !json_schema_equal(&r["based_on"], &task["state"]) {
        return Err("result based_on mismatch".into());
    }
    let outputs = r["outputs"].as_array().ok_or("missing outputs")?;
    if r["status"] != "proposed" {
        if !outputs.is_empty() {
            return Err("non-proposal returned output".into());
        }
        return Ok(
            json!({"disposition":r["status"],"error_code":r["error_code"],"validated_result_sim_ms":r["provenance"]["created_sim_time_ms"],"outputs":outputs}),
        );
    }
    let live = current()?;
    job.check(&live).map_err(err)?;
    let [reference] = outputs.as_slice() else {
        return Err("expected exactly one output".into());
    };
    if reference["schema_id"] != task["expected_output_schema_id"]
        || reference["schema_digest"] != task["expected_output_schema_digest"]
        || reference["media_type"] != "application/json"
    {
        return Err("unexpected output schema".into());
    }
    let digest = reference["digest"]
        .as_str()
        .ok_or("missing output digest")?;
    let bytes = bounded(&artifact_path(blobs, digest)?).map_err(err)?;
    if safe_integer(&reference["byte_length"]) != Some(bytes.len() as u64)
        || digest != sha256(&bytes)
    {
        return Err("output bytes do not match reference".into());
    }
    let a = c.validate_record(OUTPUT, &bytes)?;
    for field in [
        "identity",
        "task_id",
        "attempt_id",
        "read_set",
        "model_artifact_id",
    ] {
        if !json_schema_equal(&a[field], &task[field]) {
            return Err(format!("utterance {field} mismatch").into());
        }
    }
    let created = proposal_clock(&r, &a)?;
    check_publication_time(created, admitted, live.sim_ms)?;
    let admitted_sim =
        safe_integer(&task["clock"]["sim_time_ms"]).ok_or("invalid admitted task clock")?;
    if !json_schema_equal(&a["based_on"], &task["state"])
        || a["payload_id"] != reference["artifact_id"]
        || a["model_digest"] != MODEL_SHA256
        || a["communication_intent_id"] != live.communication_intent_id
        || created < admitted_sim
        || a["direct_dispatch_allowed"] != false
        || a["new_external_evidence_credit"] != false
        || a["direct_state_write_authority"] != false
    {
        return Err("utterance provenance/authority mismatch".into());
    }
    let final_control = current()?;
    job.check(&final_control).map_err(err)?;
    check_publication_time(created, live.sim_ms, final_control.sim_ms)?;
    Ok(json!({"disposition":"received_for_review","utterance":a,"output_ref":reference}))
}

pub async fn submit(
    address: SocketAddr,
    keys: &Path,
    role: &str,
    input: &Path,
    blobs: &Path,
    timeout: Duration,
) -> Result<Value> {
    let start = Instant::now();
    let c = Contracts::new()?;
    let bytes = bounded(&input.join("task.json")).map_err(err)?;
    let job = prepare(&c, input, &bytes)?;
    let deadline = start + timeout.min(Duration::from_millis(job.budget_ms()));
    let raw = envelope(&c, TASK, bytes)?;
    let task = c.verify_envelope(TASK, &raw)?;
    let original = validated_control(&c, input)?;
    job.check(&original).map_err(err)?;
    let mut client =
        tokio::time::timeout_at(deadline.into(), connect(address, keys, role)).await??;
    let mut request = Request::new(raw);
    request.set_timeout(
        deadline
            .checked_duration_since(Instant::now())
            .ok_or("deadline before submission")?,
    );
    let call = client.execute(request);
    tokio::pin!(call);
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(25),
        Duration::from_millis(25),
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks = 0u64;
    let reply = loop {
        tokio::select! {
            _=tokio::time::sleep_until(deadline.into())=>return Err("coordinator original deadline elapsed".into()),
            _=tick.tick()=>{ticks+=1;if ticks==1{emit(json!({"event":"coordinator_tick_while_pending","task":task["task_id"]}));}},
            value=&mut call=>break value?.into_inner()
        }
    };
    let mut checked = receive(&c, &task, &job, &reply, blobs, original.sim_ms, || {
        validated_control(&c, input)
    })?;
    if Instant::now() >= deadline {
        return Err("deadline while validating result".into());
    }
    checked["result_sha256"] = json!(reply.payload_sha256);
    checked["scheduler_ticks"] = json!(ticks);
    checked["mode"] = json!("REFERENCE_ONLY");
    Ok(checked)
}

fn advance_cancel(input: &Path, g: u64, id: &str) -> Result<TaskCancel> {
    if !valid_id(id) {
        return Err("invalid request ID".into());
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(input.join("control.lock"))?;
    lock.lock()?;
    let c = Contracts::new()?;
    let bytes = bounded(&input.join("task.json")).map_err(err)?;
    let t = c.validate_record(TASK, &bytes)?;
    let mut live = validated_control(&c, input)?;
    if live.task_sha256 != sha256(&bytes)
        || live.task_id != t["task_id"]
        || live.attempt_id != t["attempt_id"]
        || live.identity != t["identity"]
        || g > 9_007_199_254_740_991
        || g <= safe_integer(&t["cancellation_generation"]).ok_or("invalid initial generation")?
        || g < live.cancellation_generation
    {
        return Err("invalid cancellation generation or target".into());
    }
    let req = TaskCancel {
        request_id: id.into(),
        scope: Some(AgentScope {
            agent_id: live.identity["agent_id"]
                .as_str()
                .ok_or("agent missing")?
                .into(),
            branch_id: live.identity["branch_id"]
                .as_str()
                .ok_or("branch missing")?
                .into(),
        }),
        task_id: live.task_id.clone(),
        attempt_id: live.attempt_id.clone(),
        caller_fence: Some(EpochFence {
            writer_epoch: Some(
                safe_integer(&live.state["writer_epoch"]).ok_or("missing writer epoch")?,
            ),
            embodiment_epoch: Some(live.embodiment_epoch),
            goal_epoch: Some(live.goal_epoch),
        }),
        cancellation_generation: Some(g),
    };
    // A request ID permanently binds one scope/generation in this fixture. Save
    // that binding before publishing the generation so recovery can retry it.
    let path = input.join(format!("cancel-{id}.json"));
    let encoded = serde_json::to_vec(&json!([
        t["identity"],
        req.task_id,
        req.attempt_id,
        req.caller_fence.as_ref().unwrap().writer_epoch,
        live.embodiment_epoch,
        live.goal_epoch,
        g
    ]))?;
    match fs::read(&path) {
        Ok(v) if v != encoded => return Err("cancel ID conflict".into()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => atomic_write(&path, &encoded)?,
        Err(e) => return Err(e.into()),
    }
    live.cancelled = true;
    live.cancellation_generation = g;
    atomic_write(&input.join("control.json"), &serde_json::to_vec(&live)?)?;
    Ok(req)
}

pub async fn cancel(
    address: SocketAddr,
    keys: &Path,
    input: &Path,
    g: u64,
    id: &str,
    timeout: Duration,
) -> Result<Value> {
    let end = Instant::now() + timeout.min(Duration::from_secs(8));
    let req = advance_cancel(input, g, id)?;
    let mut client =
        tokio::time::timeout_at(end.into(), connect(address, keys, "coordinator")).await??;
    let mut r = Request::new(req.clone());
    r.set_timeout(
        end.checked_duration_since(Instant::now())
            .ok_or("cancel deadline")?,
    );
    let ack = tokio::time::timeout_at(end.into(), client.cancel(r))
        .await??
        .into_inner();
    if ack.request_id != req.request_id
        || ack.task_id != req.task_id
        || ack.attempt_id != req.attempt_id
        || ack.cancellation_generation != Some(g)
        || !(1..=3).contains(&ack.disposition)
        || ack.worker_boot_id.is_empty()
    {
        return Err("cancel acknowledgment mismatch".into());
    }
    Ok(
        json!({"disposition":ack.disposition,"worker_boot_id":ack.worker_boot_id,"request_id":id,"task_id":req.task_id,"attempt_id":req.attempt_id,"cancellation_generation":g}),
    )
}

#[cfg(test)]
mod tests;
