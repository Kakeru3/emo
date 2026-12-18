//! Private synthetic nutrition comparison and conditional v2 claim checks.
//!
//! The caller must supply independent originals, projection and correspondence.
//! A match says nothing about actual issuance, causation or prior use. See
//! NUTRITION_PAIR.md for input boundaries and the fixed local material.
mod claim;
mod records;
mod trace;

pub use trace::{Boundary, Domain, Event, Mark, Packet, Probe, Projection, Row, Selection, Window};

use crate::{Contracts, json_schema_equal, safe_integer, sha256};
use serde_json::Value;

const METHOD: &[u8] = include_bytes!("nutrition_pair/method.txt");
const METHOD_DIGEST: &str =
    "sha256:cdb8992b739e079232fafbd70bbf346ed5384fb396c694d57eb7917d22987293";
const OBSERVATION: &str = "java777.points20.v1";
const APPLE: &str = "minecraft:apple";

/// Fixed local diagnostics. No supplied identifier, JSON or parser error escapes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Range,
    MissingObservation,
    ActionUnresolved,
    AttributionPending,
    OutsideClaim,
    WindowOrOrder,
    Discontinuity,
    OriginalMismatch,
    Wire,
    LocalFormat,
    Reference,
    Content,
    Limit,
}

type Check<T = ()> = Result<T, Issue>;

fn require(condition: bool, issue: Issue) -> Check {
    condition.then_some(()).ok_or(issue)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub food: Option<i32>,
    pub fatigue: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mask {
    pub nutrition: bool,
    pub fatigue: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Comparison {
    pub before_known: Mask,
    pub after_known: Mask,
    pub paired: Mask,
    pub nutrition_delta: Option<f64>,
}

/// Signed C-050 nutrition component only. Even an unpaired known value must
/// be in range. Missing fatigue never supplies a default or alters the scale.
pub fn compare(before: Reading, after: Reading) -> Check<Comparison> {
    fn known(x: Reading) -> Check<Mask> {
        require(
            x.food.is_none_or(|n| (0..=20).contains(&n))
                && x.fatigue.is_none_or(|f| (0.0..=1.0).contains(&f)),
            Issue::Range,
        )?;
        Ok(Mask {
            nutrition: x.food.is_some(),
            fatigue: x.fatigue.is_some(),
        })
    }
    fn numerator(x: i32) -> i32 {
        3 * (16 - x).max(0).pow(2)
    }

    let before_known = known(before)?;
    let after_known = known(after)?;
    let nutrition_delta = before
        .food
        .zip(after.food)
        .map(|(p, q)| f64::from(numerator(p) - numerator(q)) / 1280.0);
    Ok(Comparison {
        before_known,
        after_known,
        paired: Mask {
            nutrition: nutrition_delta.is_some(),
            fatigue: before_known.fatigue && after_known.fatigue,
        },
        nutrition_delta,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    pub agent_id: String,
    pub branch_id: String,
    pub run_id: String,
    pub world_id: String,
    pub world_epoch: u64,
    pub world_boot_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stream {
    pub source_id: String,
    pub source_boot_id: String,
}

#[derive(Clone, Debug)]
pub struct Resource {
    pub id: String,
    pub revision: u64,
}

/// StateRef identity comes from Scope. The embodiment comes from Window.
#[derive(Clone, Debug)]
pub struct Operation {
    pub action_id: String,
    pub step_id: String,
    pub parent_intent_id: String,
    pub state_revision: u64,
    pub writer_epoch: u64,
    pub model_bundle_id: String,
    pub config_digest: String,
    pub goal_epoch: u64,
    pub goal: Option<Resource>,
    pub body: Resource,
    pub inventory: Resource,
    pub execution_ledger_ref: String,
    pub selected_slot: u8,
    pub component_digest: String,
}

/// Roles are fixed before reading kind, identifiers or any self-description.
#[derive(Clone, Debug)]
pub struct Originals<T> {
    pub before: T,
    pub after: T,
    pub inventory_before: T,
    pub inventory_after: T,
    pub delta: T,
    pub intent: T,
    pub receipt: T,
}

#[derive(Clone, Debug)]
pub struct Pin {
    pub record_id: String,
    pub digest: String,
}

/// Supplied separately by the receiver. This check cannot establish how the
/// correspondence was obtained, or infer it from a successful receipt.
#[derive(Clone, Debug)]
pub struct Correspondence {
    pub convention_digest: String,
    pub gateway: Stream,
    pub receipt_digest: String,
    pub action_id: String,
    pub step_id: String,
    pub execution_ledger_ref: String,
    pub before_id: String,
    pub after_id: String,
    pub outcome_id: String,
}

#[derive(Clone, Debug)]
pub struct Reference {
    pub scope: Scope,
    pub world_origin_ms: u64,
    pub bridge: Stream,
    pub coordinator: Stream,
    pub gateway: Stream,
    pub perception_policy_digest: String,
    pub operation: Operation,
    pub window: Window,
    pub fatigue_before: Option<f64>,
    pub fatigue_after: Option<f64>,
    pub originals: Originals<Pin>,
    pub outcome_id: String,
    pub outcome_record_id: String,
    pub evidence_id: String,
    pub input_id: String,
    pub convention_id: String,
    pub convention_digest: String,
    pub correspondence: Option<Correspondence>,
}

/// Original byte slices, including the exact objects pointed to by BlobRefs.
pub struct Documents<'a> {
    pub originals: Originals<&'a [u8]>,
    pub outcome: &'a [u8],
    pub evidence: &'a [u8],
    pub input: &'a [u8],
    pub convention: &'a [u8],
}

/// Agreement of the supplied claim under the supplied assumptions only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConsistentClaim {
    pub comparison: Comparison,
    pub claimed_use: Mask,
}

pub fn check_claim(
    contracts: &Contracts,
    reference: &Reference,
    projection: Projection<'_>,
    documents: &Documents<'_>,
) -> Check<ConsistentClaim> {
    require(sha256(METHOD) == METHOD_DIGEST, Issue::OriginalMismatch)?;
    let pair = trace::inspect(reference, projection)?;
    let comparison = compare(
        Reading {
            food: Some(pair.before.food),
            fatigue: reference.fatigue_before,
        },
        Reading {
            food: Some(pair.after.food),
            fatigue: reference.fatigue_after,
        },
    )?;
    let records = records::read(contracts, reference, documents)?;
    records.check(reference, &pair)?;
    let result = ConsistentClaim {
        comparison,
        claimed_use: Mask {
            nutrition: true,
            fatigue: false,
        },
    };
    claim::check(contracts, reference, documents, &records, &pair, result)?;
    Ok(result)
}

fn integer(value: &Value) -> Check<u64> {
    safe_integer(value).ok_or(Issue::Content)
}

fn exact(value: &Value, expected: f64) -> bool {
    json_schema_equal(value, &Value::from(expected))
        && value.as_f64().map(f64::to_bits) == Some(expected.to_bits())
}

/// Expected IDs have already been checked for distinctness.
fn id_set(value: &Value, expected: &[&str]) -> bool {
    value.as_array().is_some_and(|ids| {
        ids.len() == expected.len() && expected.iter().all(|id| ids.iter().any(|v| v == id))
    })
}
