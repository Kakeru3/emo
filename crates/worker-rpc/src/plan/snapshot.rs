//! Coordinator-only snapshots and the smaller local selected-beliefs profile.
use super::*;
use crate::valid_id;
use emo_contracts::parse_bounded_json;

pub(super) const RESOURCES: [&str; 6] = [
    "body",
    "inventory",
    "known_map",
    "world_entity",
    "goal",
    "model",
];
pub(super) const TASK_FIELDS: [&str; 8] = [
    "identity",
    "state",
    "clock",
    "task_id",
    "attempt_id",
    "embodiment_epoch",
    "goal_epoch",
    "cancellation_generation",
];

fn closed(value: &Value, fields: &[&str]) -> Result<()> {
    let object = value.as_object().ok_or("expected object")?;
    if object.len() != fields.len() || fields.iter().any(|f| !object.contains_key(*f)) {
        return Err(format!("expected exactly {fields:?}").into());
    }
    Ok(())
}

fn id(value: &Value) -> bool {
    value.as_str().is_some_and(valid_id)
}

fn digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .is_some_and(|h| {
            h.len() == 64
                && h.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

pub(super) fn resource<'a>(snapshot: &'a Value, name: &str) -> &'a Value {
    match name {
        "goal" | "model" => &snapshot[name],
        _ => &snapshot["observation"][name],
    }
}

// null means explicitly missing evidence in a live snapshot. The worker input
// and issuance require positive evidence for every required fact.
fn check_resources(value: &Value, selected: bool) -> Result<()> {
    let obs = &value["observation"];
    closed(
        obs,
        &[
            "kind",
            "observer_id",
            "body",
            "inventory",
            "known_map",
            "world_entity",
        ],
    )?;
    if obs["kind"] != "agent_observation" || !id(&obs["observer_id"]) {
        return Err("invalid observation source".into());
    }
    for name in RESOURCES {
        let r = resource(value, name);
        if (selected && name == "model") || (!selected && r.is_null()) {
            continue;
        }
        if !id(&r["resource_id"]) || safe_integer(&r["revision"]).is_none() {
            return Err(format!("invalid {name} id or revision").into());
        }
        let field = match name {
            "body" => "can_act",
            "inventory" => "quantity",
            "known_map" => "danger",
            "world_entity" => "available",
            "goal" => "active",
            "model" => "digest",
            _ => unreachable!(),
        };
        let mut fields = vec!["resource_id", "revision", field];
        if name == "goal" {
            fields.push("requested_quantity");
            if !matches!(safe_integer(&r["requested_quantity"]), Some(1..=64)) {
                return Err("requested_quantity outside 1..64".into());
            }
        }
        closed(r, &fields)?;
        let fact = &r[field];
        if !selected && fact.is_null() {
            continue;
        }
        let valid = match name {
            "inventory" => safe_integer(fact).is_some(),
            "model" => digest(fact),
            _ => fact.is_boolean(),
        };
        if !valid {
            return Err(format!("invalid {name}.{field}").into());
        }
    }
    Ok(())
}

pub(super) fn read(bytes: &[u8], issuing: bool) -> Result<Value> {
    let v = parse_bounded_json(bytes)?;
    let mut fields = TASK_FIELDS.to_vec();
    fields.extend([
        "version",
        "workspace",
        "cancelled",
        "observation",
        "goal",
        "model",
    ]);
    if issuing {
        fields.extend(["budget_ms", "valid_until_sim_time_ms"]);
    }
    closed(&v, &fields)?;
    let w = &v["workspace"];
    closed(w, &["workspace_id", "source_state", "logical_sim_time_ms"])?;
    if safe_integer(&v["version"]) != Some(1)
        || !v["cancelled"].is_boolean()
        || !id(&w["workspace_id"])
        || !json_schema_equal(&w["source_state"], &v["state"])
        || !json_schema_equal(&w["logical_sim_time_ms"], &v["clock"]["sim_time_ms"])
        || v["identity"]["agent_id"] != v["state"]["agent_id"]
        || v["identity"]["branch_id"] != v["state"]["branch_id"]
    {
        return Err("invalid version, cancellation flag, identity or workspace binding".into());
    }
    check_resources(&v, false)?;
    Ok(v)
}

// The v2 nested types (including Clock.received_at) stay under the original
// validator. This projection is never issued and cannot reset the budget.
pub(super) fn validate_live(c: &Contracts, task: &Value, current: &Value) -> Result<()> {
    let mut projection = task.clone();
    for field in TASK_FIELDS {
        projection[field] = current[field].clone();
    }
    c.validate_record(TASK, &serde_json::to_vec(&projection)?)?;
    Ok(())
}

pub(super) fn selected(source: &Value) -> Value {
    json!({"version":1, "observation":source["observation"], "goal":source["goal"]})
}

pub(super) fn read_selected(bytes: &[u8]) -> Result<Value> {
    let input = parse_bounded_json(bytes)?;
    closed(&input, &["version", "observation", "goal"])?;
    if safe_integer(&input["version"]) != Some(1) {
        return Err("invalid selected beliefs version".into());
    }
    check_resources(&input, true)?;
    Ok(input)
}

// The single observation is a synthetic, local event. Its identifier commits
// to the observer, original world, time, body generation and actual facts.
pub(super) fn event_id(task: &Value, input: &Value) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(&json!({
        "identity":task["identity"],"state":task["state"],"clock":task["clock"],
        "embodiment_epoch":task["embodiment_epoch"],"observation":input["observation"]
    }))?))
}

pub(super) fn read_set(input: &Value, model: &Value) -> Value {
    Value::Array(RESOURCES.iter().map(|name| {
        let r = if *name == "model" { model } else { resource(input, name) };
        json!({"resource_type":name,"resource_id":r["resource_id"],"revision":r["revision"]})
    }).collect())
}

pub(super) fn eligibility(identity: &Value, input: &Value, quantity: u64) -> Option<&'static str> {
    let obs = &input["observation"];
    if obs["observer_id"] != identity["agent_id"]
        || obs["body"]["resource_id"] != identity["agent_id"]
    {
        Some("foreign_observation")
    } else if obs["body"]["can_act"] != true {
        Some("body_unavailable")
    } else if !safe_integer(&obs["inventory"]["quantity"]).is_some_and(|q| q >= quantity) {
        Some("insufficient_inventory")
    } else if obs["known_map"]["danger"] != false {
        Some("danger")
    } else if obs["world_entity"]["available"] != true {
        Some("table_unavailable")
    } else if input["goal"]["active"] != true {
        Some("inactive_goal")
    } else {
        None
    }
}
