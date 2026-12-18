//! Bind the role-specific raw bytes before following any record relationships.
use super::{
    APPLE, Check, Documents, Issue, OBSERVATION, Operation, Originals, Pin, Reference, Stream,
    exact, id_set, integer, require,
    trace::{Pair, Sample},
};
use crate::{Contracts, MAX_ENVELOPE_BYTES, json_schema_equal, sha256};
use serde_json::{Value, json};

pub(super) const EVIDENCE: &str =
    "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/OutcomeMeasurementEvidence";

pub(super) struct Records {
    pub originals: Originals<Value>,
    pub outcome: Value,
    pub evidence: Value,
}

pub(super) fn read(c: &Contracts, r: &Reference, docs: &Documents<'_>) -> Check<Records> {
    let raw = &docs.originals;
    let pins = &r.originals;
    for bytes in [
        raw.before,
        raw.after,
        raw.inventory_before,
        raw.inventory_after,
        raw.delta,
        raw.intent,
        raw.receipt,
        docs.outcome,
        docs.evidence,
        docs.input,
        docs.convention,
    ] {
        require(bytes.len() <= MAX_ENVELOPE_BYTES, Issue::Limit)?;
    }

    let record = |role: &str, bytes: &[u8]| {
        let urn = format!("urn:emotion-ai:contracts:2026-12-08-v2#/$defs/{role}");
        c.validate_record(&urn, bytes).map_err(|_| Issue::Wire)
    };
    let original = |role, pin: &Pin, bytes: &[u8]| {
        require(sha256(bytes) == pin.digest, Issue::OriginalMismatch)?;
        let doc = record(role, bytes)?;
        require(doc["record_id"] == pin.record_id, Issue::Reference)?;
        Ok(doc)
    };
    let originals = Originals {
        before: original("PerceptionFrame", &pins.before, raw.before)?,
        after: original("PerceptionFrame", &pins.after, raw.after)?,
        inventory_before: original(
            "InventorySnapshot",
            &pins.inventory_before,
            raw.inventory_before,
        )?,
        inventory_after: original(
            "InventorySnapshot",
            &pins.inventory_after,
            raw.inventory_after,
        )?,
        delta: original("DiscreteObservation", &pins.delta, raw.delta)?,
        intent: original("ActionIntent", &pins.intent, raw.intent)?,
        receipt: original("ActionReceipt", &pins.receipt, raw.receipt)?,
    };
    let outcome = record("OutcomeRecord", docs.outcome)?;
    let evidence = c
        .validate_record(EVIDENCE, docs.evidence)
        .map_err(|_| Issue::Wire)?;
    require(
        outcome["record_id"] == r.outcome_record_id && evidence["payload_id"] == r.evidence_id,
        Issue::Reference,
    )?;
    Ok(Records {
        originals,
        outcome,
        evidence,
    })
}

fn check_source(records: &[&Value], stream: &Stream) -> Check {
    let mut previous = None;
    for record in records {
        let source = &record["source"];
        let seq = integer(&source["source_seq"])?;
        require(
            source["source_id"] == stream.source_id
                && source["source_boot_id"] == stream.source_boot_id
                && previous.is_none_or(|old| old < seq),
            Issue::Reference,
        )?;
        previous = Some(seq);
    }
    Ok(())
}

fn check_clock(clock: &Value, r: &Reference) -> Check {
    let scope = &r.scope;
    require(
        clock["world_id"] == scope.world_id
            && clock["world_boot_id"] == scope.world_boot_id
            && integer(&clock["world_epoch"])? == scope.world_epoch,
        Issue::Reference,
    )?;
    let world = integer(&clock["game_tick"])?
        .checked_mul(50)
        .and_then(|elapsed| r.world_origin_ms.checked_add(elapsed));
    let sim = integer(&clock["core_step"])?.checked_mul(100);
    require(
        world == Some(integer(&clock["world_sim_time_ms"])?)
            && sim == Some(integer(&clock["sim_time_ms"])?),
        Issue::WindowOrOrder,
    )
}

impl Records {
    pub fn check(&self, r: &Reference, pair: &Pair) -> Check {
        let Originals {
            before: p,
            after: q,
            inventory_before: u,
            inventory_after: v,
            delta: d,
            intent: a,
            receipt,
        } = &self.originals;
        let o = &self.outcome;

        // Strict ordering within disjoint streams implies unique source keys
        // in this one world/epoch/boot. The payload has no source or clock.
        require(
            r.bridge != r.gateway && r.bridge != r.coordinator && r.gateway != r.coordinator,
            Issue::Reference,
        )?;
        check_source(&[p, u, q, v, d], &r.bridge)?;
        check_source(&[a, o], &r.coordinator)?;
        check_source(&[receipt], &r.gateway)?;

        for record in [p, u, q, v, d, a, receipt, o] {
            check_clock(&record["clock"], r)?;
            require(
                record["identity"] == self.evidence["identity"],
                Issue::Reference,
            )?;
        }
        let identity = &self.evidence["identity"];
        require(
            identity["agent_id"] == r.scope.agent_id
                && identity["branch_id"] == r.scope.branch_id
                && identity["run_id"] == r.scope.run_id,
            Issue::Reference,
        )?;

        for (lhs, rhs) in [(p, u), (q, v), (q, d)] {
            require(
                json_schema_equal(&lhs["clock"], &rhs["clock"]),
                Issue::WindowOrOrder,
            )?;
        }
        for field in ["sim_time_ms", "world_sim_time_ms"] {
            let start = integer(&p["clock"][field])?;
            let end = integer(&o["clock"][field])?;
            require(
                integer(&a["clock"][field])? == start
                    && (start..=end).contains(&integer(&q["clock"][field])?)
                    && (start..=end).contains(&integer(&receipt["clock"][field])?),
                Issue::WindowOrOrder,
            )?;
        }

        for record in [p, u, q, v, d] {
            require(
                record["perception_policy_digest"] == r.perception_policy_digest,
                Issue::Reference,
            )?;
        }
        check_frame(p, u, &pair.before, r)?;
        check_frame(q, v, &pair.after, r)?;
        let op = &r.operation;
        require(
            p["body"]["position"]["dimension"] == q["body"]["position"]["dimension"]
                && integer(&u["inventory"]["revision"])? == op.inventory.revision
                && integer(&v["inventory"]["revision"])? > op.inventory.revision,
            Issue::Content,
        )?;
        let delta = &d["payload"];
        require(
            delta["type"] == "inventory_delta"
                && delta["owner_ref"] == r.scope.agent_id
                && delta["item_ref"] == APPLE
                && json_schema_equal(&delta["quantity_delta"], &json!(-1))
                && delta["observed_action_id"].is_null(),
            Issue::Content,
        )?;
        require(
            id_set(
                &d["observation_evidence_ids"],
                &[
                    &r.originals.inventory_before.record_id,
                    &r.originals.inventory_after.record_id,
                ],
            ),
            Issue::Reference,
        )?;

        check_intent(a, r)?;
        check_receipt(receipt, r)
    }
}

fn check_frame(frame: &Value, snapshot: &Value, sample: &Sample, r: &Reference) -> Check {
    let body = &frame["body"];
    require(
        body["alive"] == true
            && body["health_fraction"].as_f64().is_some_and(|hp| hp > 0.0)
            && !body["nutrition_fraction"].is_null(),
        Issue::MissingObservation,
    )?;
    require(
        integer(&frame["sensor_sequence"])? == integer(&frame["source"]["source_seq"])?
            && body["normalization_profile_id"] == OBSERVATION
            && exact(&body["nutrition_fraction"], f64::from(sample.food) / 20.0)
            && ["entities", "visible_cells", "audible_event_refs"]
                .iter()
                .all(|key| frame[*key].as_array().is_some_and(Vec::is_empty)),
        Issue::Content,
    )?;

    let inv = &snapshot["inventory"];
    let op = &r.operation;
    require(
        json_schema_equal(&frame["own_inventory"], inv)
            && inv["inventory_id"] == op.inventory.id
            && inv["owner_ref"] == r.scope.agent_id
            && inv["visibility"] == "own_body"
            && inv["observed_complete"] == true
            && inv["slot_layout_id"] == "java.777.player_menu",
        Issue::Content,
    )?;
    let slots = inv["slots"].as_array().ok_or(Issue::Wire)?;
    require(slots.len() == 46, Issue::Content)?;
    for (index, slot) in slots.iter().enumerate() {
        let quantity = if index == usize::from(op.selected_slot) {
            sample.quantity
        } else {
            0
        };
        require(
            slot["slot_id"] == format!("slot.{index}")
                && integer(&slot["quantity"])? == u64::from(quantity),
            Issue::Content,
        )?;
        if quantity == 0 {
            require(
                slot["item_ref"].is_null() && slot["component_digest"].is_null(),
                Issue::Content,
            )?;
        } else {
            require(
                slot["item_ref"] == APPLE && slot["component_digest"] == op.component_digest,
                Issue::Content,
            )?;
        }
    }
    Ok(())
}

fn check_intent(a: &Value, r: &Reference) -> Check {
    let op = &r.operation;
    let state = &a["state"];
    require(
        a["action_id"] == op.action_id
            && a["step_id"] == op.step_id
            && a["parent_intent_id"] == op.parent_intent_id
            && integer(&a["embodiment_epoch"])? == r.window.domain.embodiment_epoch
            && integer(&a["goal_epoch"])? == op.goal_epoch
            && a["goal_ref"].as_str() == op.goal.as_ref().map(|goal| goal.id.as_str())
            && state["agent_id"] == r.scope.agent_id
            && state["branch_id"] == r.scope.branch_id
            && integer(&state["state_revision"])? == op.state_revision
            && integer(&state["writer_epoch"])? == op.writer_epoch
            && state["model_bundle_id"] == op.model_bundle_id
            && state["config_digest"] == op.config_digest,
        Issue::Reference,
    )?;
    require(
        a["command"]["type"] == "consume"
            && a["command"]["item_ref"] == APPLE
            && integer(&a["command"]["quantity"])? == 1
            && integer(&a["not_before_game_tick"])? < integer(&a["expires_game_tick"])?
            && integer(&a["command_ttl_ms"])? <= 4000
            && integer(&a["lease_duration_ms"])? == 300
            && a["retry_policy"] == "reconcile_before_retry",
        Issue::Content,
    )?;
    check_preconditions(&a["preconditions"], op)
}

fn check_preconditions(preconditions: &Value, op: &Operation) -> Check {
    let deps = preconditions.as_array().ok_or(Issue::Wire)?;
    require(
        deps.len() == 2 + usize::from(op.goal.is_some()),
        Issue::Reference,
    )?;
    for (kind, resource) in [("body", &op.body), ("inventory", &op.inventory)]
        .into_iter()
        .chain(op.goal.as_ref().map(|goal| ("goal", goal)))
    {
        require(
            deps.iter().any(|dep| {
                dep["resource_type"] == kind
                    && dep["resource_id"] == resource.id
                    && crate::safe_integer(&dep["revision"]) == Some(resource.revision)
            }),
            Issue::Reference,
        )?;
    }
    Ok(())
}

fn check_receipt(receipt: &Value, r: &Reference) -> Check {
    let op = &r.operation;
    require(
        receipt["action_id"] == op.action_id
            && receipt["step_id"] == op.step_id
            && integer(&receipt["embodiment_epoch"])? == r.window.domain.embodiment_epoch
            && integer(&receipt["writer_epoch"])? == op.writer_epoch,
        Issue::Reference,
    )?;
    match receipt["status"].as_str() {
        Some("succeeded") => (),
        Some("unknown" | "accepted" | "running") => return Err(Issue::ActionUnresolved),
        _ => return Err(Issue::OutsideClaim),
    }
    require(
        receipt["resources_reconciled"] == true
            && receipt["failure_reason"].is_null()
            && receipt["execution_ledger_ref"] == op.execution_ledger_ref,
        Issue::Content,
    )?;
    let ids = &receipt["evidence_event_ids"];
    let pins = &r.originals;
    let all: [&str; 5] = [
        &pins.inventory_before.record_id,
        &pins.inventory_after.record_id,
        &pins.delta.record_id,
        &pins.before.record_id,
        &pins.after.record_id,
    ];
    if id_set(ids, &all[..3]) {
        return Err(Issue::AttributionPending);
    }
    require(id_set(ids, &all), Issue::Reference)?;

    let link = r.correspondence.as_ref().ok_or(Issue::AttributionPending)?;
    require(
        link.convention_digest == r.convention_digest
            && link.gateway == r.gateway
            && link.receipt_digest == pins.receipt.digest
            && link.action_id == op.action_id
            && link.step_id == op.step_id
            && link.execution_ledger_ref == op.execution_ledger_ref
            && link.before_id == pins.before.record_id
            && link.after_id == pins.after.record_id
            && link.outcome_id == r.outcome_id,
        Issue::Reference,
    )
}
