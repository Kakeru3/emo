//! Single-process REFERENCE_ONLY proposal and two-stage coordinator review.
//! No selection, scoring, evidence credit, external action or durable journal.
mod contract;
mod snapshot;

use crate::Result;
pub use contract::propose;
use emo_contracts::{Contracts, Envelope, json_schema_equal, safe_integer, sha256};
use language_worker::{RESULT, TASK, inference::bounded};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

pub const OUTPUT: &str = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/PlanOutput";

fn number(value: &Value) -> u64 {
    safe_integer(value).expect("validated transport integer")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Received,
    BeforeUse,
}

impl Stage {
    fn key(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::BeforeUse => "before_use",
        }
    }
}

/// The coordinator owns the immutable original bytes and one deadline. A
/// registration is spent even when decoding or a live read fails.
pub struct Registration<'a> {
    contracts: &'a Contracts,
    started: Instant,
    source: Value,
    source_digest: String,
    task: Envelope,
    input: Vec<u8>,
    spent: bool,
}

impl<'a> Registration<'a> {
    pub fn issue(contracts: &'a Contracts, bytes: &[u8]) -> Result<Self> {
        let started = Instant::now();
        let source = snapshot::read(bytes, true)?;
        let input = serde_json::to_vec(&snapshot::selected(&source))?;
        let task = contract::issue(contracts, &source, &input)?;
        Ok(Self {
            contracts,
            started,
            source,
            source_digest: sha256(bytes),
            task,
            input,
            spent: false,
        })
    }

    pub fn task(&self) -> &Envelope {
        &self.task
    }

    pub fn input(&self) -> &[u8] {
        &self.input
    }

    /// Recheck a delivered request against this registration, including the
    /// original bytes. Equivalent JSON does not permit a different retransmission.
    pub fn verify_request(&self, task: &Envelope, input: &[u8]) -> Result<()> {
        contract::verify_request(self.contracts, task, input)?;
        if self.spent || task != &self.task || input != self.input {
            return Err("spent or mismatched plan registration".into());
        }
        Ok(())
    }

    /// An untrusted response and its one raw output (empty for a terminal
    /// failure). Fetch live state separately, only when each stage is reached.
    pub fn review(
        &mut self,
        response: &Envelope,
        output: &[u8],
        mut current: impl FnMut(Stage) -> Result<Vec<u8>>,
    ) -> Result<Value> {
        if std::mem::replace(&mut self.spent, true) {
            return Err("spent plan registration".into());
        }
        let c = self.contracts;
        let (t, input) = contract::verify_request(c, &self.task, &self.input)?;
        let r = contract::result(c, &self.task, &t, &input, response, output)
            .map_err(|e| format!("arrival: {e}"))?;
        let mut log = json!({
            "mode":"REFERENCE_ONLY","version":1,
            "source":self.source,"source_sha256":self.source_digest,
            "task":t,"task_sha256":self.task.payload_sha256,
            "arrival":{"result":r,"result_sha256":response.payload_sha256},
            "received":null,"before_use":null,"disposition":"rejected",
            "direct_dispatch_allowed":false,"direct_state_write_authority":false,
            "new_external_evidence_credit":false,"scoring_authority":"none"
        });
        if r["status"] != "proposed" {
            log["stage"] = json!("arrival");
            log["reason"] = r["status"].clone();
            return Ok(log);
        }
        for stage in [Stage::Received, Stage::BeforeUse] {
            let key = stage.key();
            let raw = current(stage).map_err(|e| format!("{key}: {e}"))?;
            let live = snapshot::read(&raw, false)
                .and_then(|v| {
                    snapshot::validate_live(c, &t, &v)?;
                    Ok(v)
                })
                .map_err(|e| format!("{key}: {e}"))?;
            if stage == Stage::Received {
                let checked = contract::plan(c, &t, &input, &r, output)
                    .map_err(|e| format!("received: {e}"))?;
                log["arrival"]["plan"] = checked;
            }
            let previous = match stage {
                Stage::Received => &self.source,
                Stage::BeforeUse => &log["received"]["snapshot"],
            };
            let candidate = &log["arrival"]["plan"]["candidates"][0];
            let checks = conditions(candidate, &live);
            let reason = recheck(&t, &r, &self.source, previous, &live, &checks);
            log[key] = json!({
                "snapshot":live,"snapshot_sha256":sha256(&raw),
                "observation_ref":snapshot::event_id(&live,&live)?,
                "conditions":checks,"passed":false
            });
            log["stage"] = json!(key);
            let elapsed = self.started.elapsed().as_millis() as u64;
            log[key]["coordinator_elapsed_ms"] = json!(elapsed);
            if let Some(reason) = reason.or_else(|| {
                (elapsed >= number(&t["budget_ms"])).then(|| "coordinator_budget".to_string())
            }) {
                log["reason"] = json!(reason);
                return Ok(log);
            }
            log[key]["passed"] = json!(true);
        }
        log["disposition"] = json!("needs_forecast");
        log["reason"] = Value::Null;
        Ok(log)
    }
}

// Only this exact set of predicates can be evaluated here. In particular,
// success and completion describe future evidence, never current credit.
fn conditions(candidate: &Value, live: &Value) -> Value {
    let step = &candidate["steps"][0];
    let obs = &live["observation"];
    let check = |predicate: &Value, name: &str, key: &str, op: &str, required: Value| {
        let r = &obs[name];
        let actual = &r[key];
        let supported = predicate["type"] == "fact"
            && predicate["subject_ref"] == r["resource_id"]
            && predicate["predicate"] == key
            && predicate["operator"] == op
            && predicate["permitted_evidence"] == "agent_observation_or_own_receipt"
            && json_schema_equal(&predicate["value"], &required);
        let met = if !supported {
            None
        } else {
            match op {
                "eq" => actual
                    .as_bool()
                    .zip(predicate["value"].as_bool())
                    .map(|(a, b)| a == b),
                "gte" => safe_integer(actual)
                    .zip(safe_integer(&predicate["value"]))
                    .map(|(a, b)| a >= b),
                _ => None,
            }
        };
        json!({"predicate":predicate,"resource_type":name,"revision":r["revision"],"actual":actual,"met":met})
    };
    json!({
        "candidate":check(&candidate["preconditions"][0],"world_entity","available","eq",json!(true)),
        "step":check(&step["preconditions"][0],"inventory","quantity","gte",step["command"]["quantity"].clone()),
        "cancellation":check(&step["cancellation_conditions"][0],"known_map","danger","eq",json!(true))
    })
}

fn recheck(
    t: &Value,
    r: &Value,
    source: &Value,
    previous: &Value,
    live: &Value,
    checks: &Value,
) -> Option<String> {
    for (old, new, keys) in [
        (
            source,
            live,
            &[
                "identity",
                "task_id",
                "attempt_id",
                "embodiment_epoch",
                "goal_epoch",
                "cancellation_generation",
            ][..],
        ),
        (
            &source["state"],
            &live["state"],
            &["writer_epoch", "model_bundle_id", "config_digest"],
        ),
        (
            &source["clock"],
            &live["clock"],
            &["world_id", "world_epoch", "world_boot_id"],
        ),
    ] {
        for key in keys {
            if !json_schema_equal(&old[key], &new[key]) {
                return Some(format!("{key}_changed"));
            }
        }
    }
    if live["cancelled"] != false {
        return Some("cancelled".into());
    }
    let clock = &live["clock"];
    let created = number(&r["provenance"]["created_sim_time_ms"]);
    if created < number(&t["clock"]["sim_time_ms"]) || created > number(&clock["sim_time_ms"]) {
        return Some("creation_clock".into());
    }
    if number(&live["state"]["state_revision"]) < number(&previous["state"]["state_revision"]) {
        return Some("state_revision_regressed".into());
    }
    for key in ["sim_time_ms", "core_step", "game_tick", "world_sim_time_ms"] {
        if number(&clock[key]) < number(&previous["clock"][key]) {
            return Some(format!("{key}_regressed"));
        }
    }
    if number(&clock["sim_time_ms"]) > number(&t["valid_until_sim_time_ms"]) {
        return Some("logical_deadline".into());
    }
    if number(&r["elapsed_ms"]) >= number(&t["budget_ms"]) {
        return Some("worker_budget".into());
    }
    if live["observation"]["observer_id"] != t["identity"]["agent_id"] {
        return Some("foreign_observation".into());
    }
    for name in snapshot::RESOURCES {
        let old = snapshot::resource(source, name);
        let new = snapshot::resource(live, name);
        if new.is_null() {
            return Some(format!("{name}_missing"));
        }
        if old["resource_id"] != new["resource_id"] {
            return Some(format!("{name}_id_changed"));
        }
        if !json_schema_equal(&old["revision"], &new["revision"]) {
            return Some(format!("{name}_revision_changed"));
        }
    }
    if checks["candidate"]["met"] != true {
        return Some("table_unavailable".into());
    }
    if checks["step"]["met"] != true {
        return Some("insufficient_inventory".into());
    }
    match checks["cancellation"]["met"].as_bool() {
        Some(true) => return Some("danger".into()),
        None => return Some("danger_unknown".into()),
        Some(false) => {}
    }
    if let Some(reason) = snapshot::eligibility(
        &t["identity"],
        live,
        number(&checks["step"]["predicate"]["value"]),
    ) {
        return Some(reason.into());
    }
    for name in snapshot::RESOURCES {
        if !json_schema_equal(
            snapshot::resource(source, name),
            snapshot::resource(live, name),
        ) {
            return Some(format!("{name}_value_changed"));
        }
    }
    None
}

pub fn review_files(source: &Path, received: &Path, before_use: &Path) -> Result<Value> {
    let c = Contracts::new()?;
    let bytes = bounded(source).map_err(|e| format!("source: {e}"))?;
    let mut registration = Registration::issue(&c, &bytes).map_err(|e| format!("source: {e}"))?;
    let (response, output) = propose(&c, registration.task(), registration.input())?;
    registration.review(&response, &output, |stage| {
        bounded(match stage {
            Stage::Received => received,
            Stage::BeforeUse => before_use,
        })
        .map_err(|e| crate::err(e).into())
    })
}
