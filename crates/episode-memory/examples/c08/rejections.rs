use crate::{Result, issuer::Publication};
use emo_contracts::{Contracts, sha256};
use language_worker::{Control, Job};
use serde_json::{Value, json};

// The attacker can replace every public digest and the complete control.
// Prove each envelope passes the generic contract before testing the issuer.
fn rebind(c: &Contracts, m: &mut Value) -> Result<()> {
    let view = serde_json::to_vec(&m["view"])?;
    let intent = serde_json::to_vec(&m["intent"])?;
    for (n, bytes) in [&view, &intent].into_iter().enumerate() {
        let item = &mut m["task"]["inputs"][n];
        item["digest"] = json!(sha256(bytes));
        item["byte_length"] = json!(bytes.len());
    }
    let task = serde_json::to_vec(&m["task"])?;
    let job = Job::validate(c, &task, &view, &intent)?;
    m["prompt"] = json!(job.prompt()?);
    m["control"]["task_sha256"] = json!(sha256(&task));
    m["control"]["view_sha256"] = json!(sha256(&view));
    m["control"]["intent_sha256"] = json!(sha256(&intent));
    for field in ["identity", "state", "read_set"] {
        m["control"][field] = m["task"][field].clone();
    }
    m["control"]["recipient_refs"] = m["intent"]["recipient_refs"].clone();
    let live: Control =
        serde_json::from_value(c.validate_language_control(&serde_json::to_vec(&m["control"])?)?)?;
    job.check(&live)
}

pub fn audit(c: &Contracts, source: &Publication, good: &Value) -> Result<Value> {
    source.authorize(c, good)?;
    let mut rejected = vec![];
    let mut check = |name: &str, mut m: Value| -> Result<()> {
        rebind(c, &mut m).map_err(|e| format!("invalid attack fixture {name}: {e}"))?;
        let Err(error) = source.authorize(c, &m) else {
            return Err(format!("issuer accepted {name}").into());
        };
        assert_eq!(
            error.to_string(),
            "report differs from enrolled publication"
        );
        rejected.push(name.to_owned());
        Ok(())
    };
    for (name, pointer, replacement) in [
        ("feature", "/view/items/0/feature_id", json!("hidden")),
        ("number", "/view/items/0/estimate", json!(123)),
        ("text", "/view/items/0/estimate", json!("hidden")),
        ("delta", "/view/items/1/estimate", json!(1)),
        ("confidence", "/view/items/1/confidence", json!(0.25)),
        ("origin", "/view/items/1/source_kind", json!("body")),
        (
            "observation_time",
            "/view/items/1/observed_at_sim_time_ms",
            json!(1),
        ),
        (
            "workspace",
            "/view/source_workspace_id",
            json!("workspace.other"),
        ),
        ("self", "/view/source_self_model_id", json!("self.other")),
        ("episode", "/source_episode", json!("ep.other")),
        (
            "utc",
            "/task/clock/received_at",
            json!("2025-12-01T01:00:00Z"),
        ),
        (
            "extra_evidence",
            "/view/selected_memory_evidence_ids",
            json!([good["view"]["selected_memory_evidence_ids"][0], "more"]),
        ),
        (
            "claim",
            "/intent/selected_claims/0/content",
            json!("unselected"),
        ),
        (
            "claim_confidence",
            "/intent/selected_claims/0/confidence",
            json!(0.2),
        ),
        ("style", "/intent/style_constraints/0", json!("unselected")),
        ("recipient", "/intent/recipient_refs/0", json!("outsider")),
    ] {
        let mut m = good.clone();
        *m.pointer_mut(pointer).ok_or("missing input")? = replacement;
        check(name, m)?;
    }
    let mut swapped = good.clone();
    for field in [
        "/intent/selected_memory_ids",
        "/view/selected_memory_evidence_ids",
        "/view/items/1/memory_evidence_ids",
        "/intent/selected_claims/0/evidence_event_ids",
    ] {
        *swapped.pointer_mut(field).ok_or("missing evidence")? = json!(["result.other"]);
    }
    check("swapped_evidence", swapped)?;
    for (name, field, replacement) in [
        ("branch", "branch_id", json!("wrong")),
        ("revision", "state_revision", json!(2)),
        ("epoch", "writer_epoch", json!(777)),
    ] {
        let mut m = good.clone();
        m["view"]["source_state"][field] = replacement.clone();
        m["intent"]["source_state"][field] = replacement.clone();
        m["task"]["state"][field] = replacement;
        m["task"]["identity"]["branch_id"] = m["task"]["state"]["branch_id"].clone();
        check(name, m)?;
    }
    assert_eq!(rejected.len(), 20);
    Ok(
        json!({"stage":"issuer_before_backend","generic_valid":rejected.len(),"rejected":rejected.len(),"cases":rejected}),
    )
}
