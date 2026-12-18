//! Positive claim profile. The public v2 language is intentionally broader.
use super::{
    Check, ConsistentClaim, Documents, Issue, METHOD_DIGEST, Mask, OBSERVATION, Reference, exact,
    id_set, integer,
    records::{EVIDENCE, Records},
    require,
    trace::{Pair, Sample},
};
use crate::{Contracts, json_schema_equal, parse_bounded_json, sha256};
use jsonschema::draft202012;
use serde_json::Value;

const METHOD_ID: &str = "private.java777.apple.nutrition-pair.v1";
const NORMALIZATION: &str = "c050.food20.deficit16.weight06.v1";
const TARGET: &str = "activity.own.consume.apple";
const CONTEXT: &str = "survival.mainhand.default-apple.food-below20.v1";
const INPUT_ID: &str = "urn:emo:private:nutrition-pair:input:1";
const CONVENTION_ID: &str = "urn:emo:private:nutrition-pair:convention:1";
const INPUT_SCHEMA: &[u8] = include_bytes!("input.schema.json");
const CONVENTION_SCHEMA: &[u8] = include_bytes!("convention.schema.json");
const CONVENTION: &[u8] = include_bytes!("convention.json");

fn local(id: &str, schema_bytes: &[u8], bytes: &[u8]) -> Check<Value> {
    let parse = |data| parse_bounded_json(data).map_err(|_| Issue::LocalFormat);
    let schema = parse(schema_bytes)?;
    require(
        schema["$id"] == id && schema["$schema"] == crate::DRAFT,
        Issue::LocalFormat,
    )?;
    let validator = draft202012::options()
        .offline()
        .build(&schema)
        .map_err(|_| Issue::LocalFormat)?;
    let value = parse(bytes)?;
    require(validator.is_valid(&value), Issue::LocalFormat)?;
    Ok(value)
}

fn blob(blob: &Value, id: &str, bytes: &[u8], schema_id: &str, schema_digest: &str) -> Check {
    require(
        blob["artifact_id"] == id
            && blob["digest"] == sha256(bytes)
            && integer(&blob["byte_length"])? == bytes.len() as u64
            && blob["media_type"] == "application/json"
            && blob["schema_id"] == schema_id
            && blob["schema_digest"] == schema_digest,
        Issue::Reference,
    )
}

fn check_blobs(
    c: &Contracts,
    r: &Reference,
    docs: &Documents<'_>,
    records: &Records,
) -> Check<Value> {
    let o = &records.outcome;
    let m = &records.evidence;
    blob(
        &o["measurement_evidence"],
        &r.evidence_id,
        docs.evidence,
        EVIDENCE,
        c.schema_digest(EVIDENCE).map_err(|_| Issue::Reference)?,
    )?;
    let inputs = m["measurements"]["body_balance"]["input_artifact_refs"]
        .as_array()
        .ok_or(Issue::Wire)?;
    let [input] = inputs.as_slice() else {
        return Err(Issue::Reference);
    };
    blob(
        input,
        &r.input_id,
        docs.input,
        INPUT_ID,
        &sha256(INPUT_SCHEMA),
    )?;
    blob(
        &o["learning_credit"]["attribution_contract_ref"],
        &r.convention_id,
        docs.convention,
        CONVENTION_ID,
        &sha256(CONVENTION_SCHEMA),
    )?;
    require(
        docs.convention == CONVENTION && sha256(CONVENTION) == r.convention_digest,
        Issue::OriginalMismatch,
    )?;
    let k = local(CONVENTION_ID, CONVENTION_SCHEMA, docs.convention)?;
    require(
        k["method_digest"] == METHOD_DIGEST
            && k["context_ref"] == CONTEXT
            && k["target_ref"] == TARGET,
        Issue::Content,
    )?;
    local(INPUT_ID, INPUT_SCHEMA, docs.input)
}

fn mask(input: &Value, mask: Mask) -> bool {
    input["nutrition"] == mask.nutrition && input["fatigue"] == mask.fatigue
}

fn sample_matches(
    sample: &Value,
    expected: &Sample,
    frame: &Value,
    fatigue: Option<f64>,
    known: Mask,
) -> Check {
    let status = match fatigue {
        Some(value) => sample["fatigue_status"] == "known" && exact(&sample["fatigue"], value),
        None => sample["fatigue_status"] == "unavailable" && sample["fatigue"].is_null(),
    };
    require(
        status
            && mask(&sample["known"], known)
            && exact(&sample["food"], f64::from(expected.food))
            && integer(&sample["food_carrier"])? == expected.food_carrier
            && integer(&sample["hand_carrier"])? == expected.hand_carrier
            && integer(&sample["cut"])? == expected.cut
            && integer(&sample["sim_time_ms"])? == integer(&frame["clock"]["sim_time_ms"])?,
        Issue::Content,
    )
}

fn check_input(
    i: &Value,
    r: &Reference,
    records: &Records,
    pair: &Pair,
    result: ConsistentClaim,
) -> Check {
    require(
        i["method_id"] == METHOD_ID
            && i["method_digest"] == METHOD_DIGEST
            && i["observation_profile_id"] == OBSERVATION
            && i["normalization_profile_id"] == NORMALIZATION
            && i["target_ref"] == TARGET
            && i["context_ref"] == CONTEXT,
        Issue::Content,
    )?;
    require(
        i["action_id"] == r.operation.action_id
            && i["step_id"] == r.operation.step_id
            && i["outcome_id"] == r.outcome_id,
        Issue::Reference,
    )?;

    let pins = &r.originals;
    for (role, pin) in [
        ("before", &pins.before),
        ("after", &pins.after),
        ("inventory_before", &pins.inventory_before),
        ("inventory_after", &pins.inventory_after),
        ("delta", &pins.delta),
        ("intent", &pins.intent),
        ("receipt", &pins.receipt),
    ] {
        let id = &i["originals"][role];
        require(
            id["record_id"] == pin.record_id && id["digest"] == pin.digest,
            Issue::Reference,
        )?;
    }

    let comparison = result.comparison;
    sample_matches(
        &i["before"],
        &pair.before,
        &records.originals.before,
        r.fatigue_before,
        comparison.before_known,
    )?;
    sample_matches(
        &i["after"],
        &pair.after,
        &records.originals.after,
        r.fatigue_after,
        comparison.after_known,
    )?;
    require(
        mask(&i["paired"], comparison.paired) && mask(&i["claimed_use"], result.claimed_use),
        Issue::Content,
    )
}

fn links(r: &Reference, records: &Records) -> Check {
    let o = &records.outcome;
    let m = &records.evidence;
    let pins = &r.originals;
    let events: [&str; 6] = [
        &pins.before.record_id,
        &pins.after.record_id,
        &pins.inventory_before.record_id,
        &pins.inventory_after.record_id,
        &pins.delta.record_id,
        &pins.receipt.record_id,
    ];
    for doc in [o, m] {
        let provenance = &doc["provenance"];
        let goals = &doc["goal_ids"];
        let goal_matches = match &r.operation.goal {
            Some(goal) => id_set(goals, &[&goal.id]),
            None => id_set(goals, &[]),
        };
        require(
            doc["outcome_id"] == r.outcome_id
                && doc["milestone_id"].is_null()
                && id_set(&doc["action_ids"], &[&r.operation.action_id])
                && goal_matches
                && id_set(&doc["event_ids"], &events)
                && id_set(&provenance["source_event_ids"], &events),
            Issue::Reference,
        )?;
        require(
            provenance["kind"] == "observed"
                && exact(&provenance["confidence"], 1.0)
                && integer(&provenance["created_sim_time_ms"])?
                    == integer(&o["clock"]["sim_time_ms"])?,
            Issue::Content,
        )?;
    }
    let credit = &o["learning_credit"];
    require(
        id_set(&credit["causal_evidence_event_ids"], &events)
            && json_schema_equal(&m["based_on"], &records.originals.intent["state"]),
        Issue::Reference,
    )?;
    require(
        credit["attribution_basis"] == "observed_action_consequence"
            && credit["exclusion_reason"].is_null()
            && credit["credit_unit"] == "branch_outcome_axis_once"
            && credit["outcome_counter_unit"] == "branch_outcome_once"
            && m["measurement_credit_policy"]
                == "unique_event_milestone_axis_and_branch_outcome_axis_credit",
        Issue::Content,
    )?;
    require(
        integer(&m["measurement_start_sim_time_ms"])?
            == integer(&records.originals.before["clock"]["sim_time_ms"])?
            && integer(&m["measurement_end_sim_time_ms"])?
                == integer(&records.originals.after["clock"]["sim_time_ms"])?,
        Issue::WindowOrOrder,
    )
}

fn check_axis(records: &Records, r: &Reference, pair: &Pair, result: f64) -> Check {
    let o = &records.outcome;
    let credit = &o["learning_credit"];
    let measurements = &records.evidence["measurements"];
    for axis in [
        "body_balance",
        "safety",
        "mastery",
        "learning_progress",
        "relationship",
        "commitment",
        "agency",
        "project",
    ] {
        let used = axis == "body_balance";
        require(
            o["observed_axis_mask"][axis] == used
                && credit["eligible_axis_mask"][axis] == used
                && exact(
                    &credit["confidence_by_axis"][axis],
                    if used { 1.0 } else { 0.0 },
                )
                && exact(&o["value_outcome"][axis], if used { result } else { 0.0 })
                && measurements[axis]["observed"] == used,
            Issue::Content,
        )?;
        // For observed=false, the pinned 08 AxisMeasurement schema also
        // requires null method/values/profile, zero confidence and empty refs.
    }
    let body = &measurements["body_balance"];
    let p = &r.originals.before.record_id;
    let q = &r.originals.after.record_id;
    require(
        body["method_id"] == METHOD_ID
            && body["method_kind"] == "observed_delta"
            && body["method_digest"] == METHOD_DIGEST
            && body["normalization_profile_id"] == NORMALIZATION
            && exact(&body["confidence"], 1.0)
            && exact(&body["normalized_result"], result),
        Issue::Content,
    )?;
    require(id_set(&body["source_event_ids"], &[p, q]), Issue::Reference)?;
    for (key, sample, id) in [("before", &pair.before, p), ("after", &pair.after, q)] {
        let endpoint = &body[key];
        require(
            endpoint["unit"] == "minecraft.food_points"
                && exact(&endpoint["value"], f64::from(sample.food)),
            Issue::Content,
        )?;
        require(
            id_set(&endpoint["source_event_ids"], &[id]),
            Issue::Reference,
        )?;
    }
    Ok(())
}

pub(super) fn check(
    c: &Contracts,
    r: &Reference,
    docs: &Documents<'_>,
    records: &Records,
    pair: &Pair,
    result: ConsistentClaim,
) -> Check {
    let o = &records.outcome;
    require(
        o["status"] == "confirmed"
            && o["new_evidence_credit"] == true
            && o["learning_credit"]["eligibility"] == "grounded_observed",
        Issue::OutsideClaim,
    )?;
    let input = check_blobs(c, r, docs, records)?;
    for bytes in [
        docs.outcome,
        docs.evidence,
        docs.input,
        docs.originals.before,
        docs.originals.after,
    ] {
        check_zero_sign(bytes)?;
    }
    check_input(&input, r, records, pair, result)?;
    links(r, records)?;
    check_axis(
        records,
        r,
        pair,
        result
            .comparison
            .nutrition_delta
            .ok_or(Issue::MissingObservation)?,
    )
}

// Integer parsing may fold the bare token -0 to 0 before as_f64(). Inspect
// decoded object keys in the validated bytes too, including escaped spellings.
// Other coordinates (e.g. position) have no such sign convention.
fn check_zero_sign(bytes: &[u8]) -> Check {
    use json_event_parser::{JsonEvent, SliceJsonParser};
    let mut measured = false;
    for token in SliceJsonParser::new(bytes) {
        match token.map_err(|_| Issue::Content)? {
            JsonEvent::ObjectKey(name) => {
                measured = matches!(
                    name.as_ref(),
                    "value" | "normalized_result" | "body_balance" | "nutrition_fraction" | "food"
                );
            }
            JsonEvent::Number(raw) if measured && raw == "-0" => return Err(Issue::Content),
            _ => measured = false,
        }
    }
    Ok(())
}
