//! The single-process reference registry and WorkerTask / WorkerResult boundary.
use super::*;
use crate::envelope;
use emo_contracts::parse_bounded_json;

const INPUT: &str = "urn:emo:local:selected-beliefs:v1";
const INPUT_SCHEMA: &[u8] = include_bytes!("selected.schema.json");
const INPUT_HASH: &str = "sha256:9dd4e0469850ce3583a4567f9373e0329aa834638871ea20fff87677be9c05ec";
const RULES: &[u8] = include_bytes!("rules.json");
const CONFIG: &[u8] = include_bytes!("../../../../docs/06_reference_config.json");
const MODEL: &str = "reference.consume.v1";
const MODEL_HASH: &str = "sha256:b7527205042f568392c78773ceeed54d5da8da940ee650d50e4c0e5ff3f74c09";

pub(super) fn model() -> Value {
    json!({"resource_id":MODEL,"revision":1,"digest":MODEL_HASH})
}

fn rules() -> Result<Value> {
    let rules = parse_bounded_json(RULES)?;
    if sha256(RULES) != MODEL_HASH
        || rules["artifact_id"] != MODEL
        || rules["revision"] != 1
        || rules["required_body"] != "can_act"
        || rules["quantity"] != "min_requested_and_limit"
        || rules["operation"] != "consume"
    {
        return Err("unregistered plan rules".into());
    }
    Ok(rules)
}

fn stream(role: &str) -> Value {
    json!({"source_id":role,"source_boot_id":"local.reference","source_seq":1})
}

fn blob(id: &str, schema: &str, schema_hash: &str, bytes: &[u8]) -> Value {
    json!({"artifact_id":id,"digest":sha256(bytes),"byte_length":bytes.len(),
       "media_type":"application/json","schema_id":schema,"schema_digest":schema_hash})
}

fn task_value(c: &Contracts, header: &Value, input: &Value, bytes: &[u8]) -> Result<Value> {
    if sha256(INPUT_SCHEMA) != INPUT_HASH {
        return Err("unregistered selected-beliefs definition".into());
    }
    let reference = blob(&sha256(bytes), INPUT, INPUT_HASH, bytes);
    let mut task = json!({
        "kind":"worker_task","schema_version":2,"source":stream("reference.coordinator"),
        "task_type":"propose_plan","input_scope":"selected_beliefs","inputs":[reference],
        "model_artifact_id":MODEL,"read_set":snapshot::read_set(input, &model()),
        "expected_output_schema_id":OUTPUT,"expected_output_schema_digest":c.schema_digest(OUTPUT)?,
        "budget_ms":header["budget_ms"],"valid_until_sim_time_ms":header["valid_until_sim_time_ms"],
        "max_candidates":1,"rng_seed":0
    });
    for key in snapshot::TASK_FIELDS {
        task[key] = header[key].clone();
    }
    task["record_id"] = json!(sha256(&serde_json::to_vec(&task)?));
    Ok(task)
}

pub(super) fn issue(c: &Contracts, source: &Value, bytes: &[u8]) -> Result<Envelope> {
    if !json_schema_equal(&source["model"], &model()) || source["cancelled"] != false {
        return Err("unregistered model or cancelled attempt".into());
    }
    let input = snapshot::read_selected(bytes)?;
    let value = task_value(c, source, &input, bytes)?;
    let request = envelope(c, TASK, serde_json::to_vec(&value)?)?;
    verify_request(c, &request, bytes)?;
    Ok(request)
}

fn quantity(input: &Value, policy: &Value) -> u64 {
    number(&input["goal"]["requested_quantity"]).min(number(&policy["limit"]))
}

pub(super) fn verify_request(
    c: &Contracts,
    request: &Envelope,
    bytes: &[u8],
) -> Result<(Value, Value)> {
    let t = c.verify_envelope(TASK, request)?;
    let input = snapshot::read_selected(bytes)?;
    let expected = task_value(c, &t, &input, bytes)?;
    if !json_schema_equal(&t["read_set"], &expected["read_set"]) {
        return Err("task read_set mismatch".into());
    }
    if !json_schema_equal(&t, &expected)
        || t["state"]["model_bundle_id"] != MODEL
        || t["state"]["config_digest"] != sha256(CONFIG)
        || t["identity"]["agent_id"] != t["state"]["agent_id"]
        || t["identity"]["branch_id"] != t["state"]["branch_id"]
        || number(&t["clock"]["sim_time_ms"]) > number(&t["valid_until_sim_time_ms"])
    {
        return Err("task outside registered plan profile".into());
    }
    if let Some(reason) = snapshot::eligibility(&t["identity"], &input, quantity(&input, &rules()?))
    {
        return Err(reason.into());
    }
    Ok((t, input))
}

fn fact(subject: &Value, predicate: &str, operator: &str, value: Value) -> Value {
    json!({"type":"fact","subject_ref":subject,"predicate":predicate,"operator":operator,
        "value":value,"permitted_evidence":"agent_observation_or_own_receipt"})
}

fn candidate(input: &Value, event: &str, policy: &Value) -> Value {
    let obs = &input["observation"];
    let item = &obs["inventory"]["resource_id"];
    let qty = quantity(input, policy);
    let duration = qty * number(&policy["duration_ms_per_unit"]);
    let success = fact(item, "confirmed_consumed_quantity", "gte", json!(qty));
    let table = fact(
        &obs["world_entity"]["resource_id"],
        policy["required_table"].as_str().unwrap(),
        "eq",
        json!(true),
    );
    let cancel = fact(
        &obs["known_map"]["resource_id"],
        policy["cancel_when"].as_str().unwrap(),
        "eq",
        json!(true),
    );
    json!({
        "candidate_id":"consume","related_goal_ids":[input["goal"]["resource_id"]],
        "description":"Consume selected food","forecast_required":true,
        "unverified_belief_ids":[],"required_observation_refs":[event],
        "preconditions":[table],"success":success,"proposed_duration_ms":duration,
        "steps":[{
            "step_id":"consume.1","depends_on_step_ids":[],
            "command":{"type":policy["operation"],"item_ref":item,"quantity":qty},
            "preconditions":[fact(item, "quantity", "gte", json!(qty))],
            "cancellation_conditions":[cancel],"completion_conditions":[success],
            "expected_duration_ms":duration
        }]
    })
}

fn provenance(event: &str, created: &Value) -> Value {
    json!({"kind":"inferred","source_event_ids":[event],"confidence":0.5,"created_sim_time_ms":created})
}

// Bind the returned identifiers to the immutable task including its input digest.
fn derived_id(kind: &str, task: &Envelope) -> String {
    sha256(format!("{kind}/{}", task.payload_sha256).as_bytes())
}

fn output_ref(c: &Contracts, request: &Envelope, bytes: &[u8]) -> Result<Value> {
    Ok(blob(
        &derived_id("plan", request),
        OUTPUT,
        c.schema_digest(OUTPUT)?,
        bytes,
    ))
}

/// Run the reference worker with only the task and selected-beliefs bytes.
pub fn propose(c: &Contracts, request: &Envelope, bytes: &[u8]) -> Result<(Envelope, Vec<u8>)> {
    let start = Instant::now();
    let (t, input) = verify_request(c, request, bytes)?;
    let event = snapshot::event_id(&t, &input)?;
    let created = &t["clock"]["sim_time_ms"];
    let common = json!({
        "schema_version":2,"identity":t["identity"],"task_id":t["task_id"],
        "attempt_id":t["attempt_id"],"based_on":t["state"],"model_artifact_id":MODEL,
        "read_set":t["read_set"],"provenance":provenance(&event,created)
    });
    let mut plan = json!({
        "kind":"plan_output","payload_id":derived_id("plan",request),"created_sim_time_ms":created,
        "model_digest":sha256(RULES),"direct_state_write_authority":false,
        "new_external_evidence_credit":false,"direct_dispatch_allowed":false,
        "proposal_status":"proposed","input_scope":"selected_beliefs",
        "generator_role":"reference_fixture","scoring_authority":"none",
        "candidates":[candidate(&input,&event,&rules()?)]
    });
    plan.as_object_mut()
        .unwrap()
        .extend(common.as_object().unwrap().clone());
    let output = serde_json::to_vec(&plan)?;
    c.validate_record(OUTPUT, &output)?;
    let mut r = json!({
        "kind":"worker_result","record_id":derived_id("result",request),"source":stream("reference.plan_worker"),
        "embodiment_epoch":t["embodiment_epoch"],"goal_epoch":t["goal_epoch"],
        "cancellation_generation":t["cancellation_generation"],"outputs":[output_ref(c,request,&output)?],
        "status":"proposed","error_code":null,"elapsed_ms":start.elapsed().as_millis() as u64
    });
    r.as_object_mut()
        .unwrap()
        .extend(common.as_object().unwrap().clone());
    let response = envelope(c, RESULT, serde_json::to_vec(&r)?)?;
    c.verify_envelope(RESULT, &response)?;
    Ok((response, output))
}

fn check_bindings(task: &Value, value: &Value, keys: &[&str]) -> Result<()> {
    for field in [
        "identity",
        "task_id",
        "attempt_id",
        "read_set",
        "model_artifact_id",
    ]
    .iter()
    .chain(keys)
    {
        if !json_schema_equal(&task[field], &value[field]) {
            return Err(format!("{} {field} mismatch", value["kind"]).into());
        }
    }
    if !json_schema_equal(&task["state"], &value["based_on"]) {
        return Err("based_on mismatch".into());
    }
    Ok(())
}

pub(super) fn result(
    c: &Contracts,
    request: &Envelope,
    t: &Value,
    input: &Value,
    response: &Envelope,
    bytes: &[u8],
) -> Result<Value> {
    let r = c.verify_envelope(RESULT, response)?;
    check_bindings(
        t,
        &r,
        &["embodiment_epoch", "goal_epoch", "cancellation_generation"],
    )?;
    let event = snapshot::event_id(t, input)?;
    let created = &r["provenance"]["created_sim_time_ms"];
    if r["record_id"] != derived_id("result", request)
        || !json_schema_equal(&r["source"], &stream("reference.plan_worker"))
        || !json_schema_equal(&r["provenance"], &provenance(&event, created))
    {
        return Err("result source, record or provenance mismatch".into());
    }
    if r["status"] != "proposed" {
        if !bytes.is_empty() || r["outputs"] != json!([]) {
            return Err("terminal result with output".into());
        }
    } else if bytes.len() > emo_contracts::MAX_ENVELOPE_BYTES
        || !json_schema_equal(&r["outputs"], &json!([output_ref(c, request, bytes)?]))
        || r["outputs"][0]["schema_id"] != t["expected_output_schema_id"]
        || r["outputs"][0]["schema_digest"] != t["expected_output_schema_digest"]
    {
        return Err("output reference mismatch".into());
    }
    Ok(r)
}

pub(super) fn plan(
    c: &Contracts,
    t: &Value,
    input: &Value,
    r: &Value,
    bytes: &[u8],
) -> Result<Value> {
    let p = c.validate_record(OUTPUT, bytes)?;
    check_bindings(t, &p, &["input_scope"])?;
    let event = snapshot::event_id(t, input)?;
    if p["payload_id"] != r["outputs"][0]["artifact_id"]
        || p["model_digest"] != MODEL_HASH
        || p["generator_role"] != "reference_fixture"
        || !json_schema_equal(&p["provenance"], &r["provenance"])
        || !json_schema_equal(
            &p["created_sim_time_ms"],
            &r["provenance"]["created_sim_time_ms"],
        )
    {
        return Err("plan model, role, payload or provenance mismatch".into());
    }
    // 08 pins authority and forecast_required. Independently bind the proposed
    // action and every condition to the facts selected by the coordinator.
    validate_candidate(&p["candidates"], input, &event)?;
    Ok(p)
}

fn validate_candidate(candidates: &Value, input: &Value, event: &str) -> Result<()> {
    let [candidate] = candidates
        .as_array()
        .ok_or("missing candidates")?
        .as_slice()
    else {
        return Err("expected a single candidate".into());
    };
    let [step] = candidate["steps"]
        .as_array()
        .ok_or("missing steps")?
        .as_slice()
    else {
        return Err("expected a single step".into());
    };
    let policy = rules()?;
    let obs = &input["observation"];
    let item = &obs["inventory"]["resource_id"];
    let qty = quantity(input, &policy);
    let duration = qty * number(&policy["duration_ms_per_unit"]);
    if candidate["candidate_id"] != "consume"
        || candidate["description"] != "Consume selected food"
        || candidate["related_goal_ids"] != json!([input["goal"]["resource_id"]])
        || candidate["unverified_belief_ids"] != json!([])
        || candidate["required_observation_refs"] != json!([event])
        || number(&candidate["proposed_duration_ms"]) != duration
        || step["step_id"] != "consume.1"
        || step["depends_on_step_ids"] != json!([])
        || number(&step["expected_duration_ms"]) != duration
        || step["command"]["type"] != "consume"
        || &step["command"]["item_ref"] != item
        || safe_integer(&step["command"]["quantity"]) != Some(qty)
    {
        return Err("unsupported candidate, evidence or command".into());
    }
    let table = fact(
        &obs["world_entity"]["resource_id"],
        "available",
        "eq",
        json!(true),
    );
    let stock = fact(item, "quantity", "gte", json!(qty));
    let danger = fact(
        &obs["known_map"]["resource_id"],
        "danger",
        "eq",
        json!(true),
    );
    let completion = fact(item, "confirmed_consumed_quantity", "gte", json!(qty));
    for (provided, required) in [
        (&candidate["preconditions"], json!([table])),
        (&step["preconditions"], json!([stock])),
        (&step["cancellation_conditions"], json!([danger])),
        (&step["completion_conditions"], json!([completion])),
        (&candidate["success"], completion),
    ] {
        if !json_schema_equal(provided, &required) {
            return Err("unsupported or missing plan condition".into());
        }
    }
    Ok(())
}
