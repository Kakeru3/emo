//! Caller-supplied, synthetic records. Child objects inherit scope and
//! calculation instant from the enclosing record unless explicitly repeated.
use serde::{Deserialize, Serialize};
use value_formation::Axes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Entity,
    Place,
    Goal,
    Activity,
    #[serde(rename = "self")]
    SelfTarget,
    Object,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub agent_id: String,
    pub branch_id: String,
    pub run_id: String,
    pub world_id: String,
    pub world_epoch: u64,
    pub world_boot_id: String,
    pub body_ref: String,
    pub embodiment_epoch: u64,
    pub target_ref: String,
    pub target_kind: TargetKind,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Time {
    pub ai_ms: u64,
    pub world_ms: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub revision: u64,
    pub core_step: u64,
    pub time: Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Horizon {
    Second,
    FiveSeconds,
    ThirtySeconds,
}
impl Horizon {
    pub fn milliseconds(self) -> u64 {
        match self {
            Self::Second => 1000,
            Self::FiveSeconds => 5000,
            Self::ThirtySeconds => 30000,
        }
    }
}

/// IDs denote immutable versions. The composition includes the exact set
/// of terms, e.g. nutrition alone versus nutrition and fatigue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measure {
    pub method: String,
    pub normalization: String,
    pub composition: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Predictor {
    pub model_sha256: [u8; 32],
    pub input_schema_sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureSpec {
    pub continuous_id: String,
    pub min: f32,
    pub max: f32,
    pub category_id: String,
    pub categories: Vec<String>,
}

/// Fixed before the first cycle. No model qualification is performed here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Calibration {
    Unknown,
    Uncalibrated,
    InProgress,
    SyntheticControl { assumption_id: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntheticProfile {
    pub predictor: Predictor,
    pub axes: Axes<Measure>,
    pub features: FeatureSpec,
    pub calibration: Calibration,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Missing {
    Input,
    Unqualified,
    OutOfDistribution,
    NotApplicable,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Axis {
    Missing(Missing),
    SyntheticControl { mean: f32, uncertainty: f32 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Base,
    Engage,
    Defer,
    Distance,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub id: String,
    pub role: Role,
    pub feasible: bool,
    pub permitted: bool,
    pub emergency_allowed: bool,
    pub payload_id: String,
    pub axes: Axes<Axis>,
}

/// All candidates in one comparison share this prediction origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub scope: Scope,
    pub context: String,
    pub at: Stamp,
    pub predictor: Predictor,
    pub horizon: Horizon,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Distribution {
    pub continuous_mean: f32,
    /// Same order as FeatureSpec::categories.
    pub probabilities: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    pub candidate_id: String,
    pub action_id: String,
    pub prediction_id: String,
    pub milestone: String,
    pub distribution: Option<Distribution>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternatives {
    pub origin: Origin,
    pub candidates: Vec<Candidate>,
    pub incumbent: Option<String>,
    pub issue: Option<Issue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    WorldSim,
    AiLogical,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deadline {
    pub time_basis: Basis,
    pub due_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub id: String,
    pub revision: u64,
    pub success: String,
    pub deadline: Option<Deadline>,
}

/// Prediction at this cycle's time. Never a progress fraction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub at: Stamp,
    pub predictor: Predictor,
    pub terms: Terms,
    pub payload_id: String,
    pub probability: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveGoal {
    pub terms: Terms,
    pub target: Option<String>,
    pub priority: f32,
    pub project: bool,
    pub expected_duration_ms: u64,
    pub prediction: Option<Completion>,
    /// A post-event estimate must name a first delivery in this cycle.
    pub cause_event: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub event_id: String,
    pub revision: u64,
    pub occurred: Time,
    pub received: Time,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assent {
    pub by: String,
    pub receipt: Receipt,
}
/// Initial offer and personal acceptance, or a replacement and its
/// required consents, as certified in the upstream commitment projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agreement {
    pub terms: Terms,
    pub proposal: Receipt,
    pub proposed_by: String,
    pub assents: Vec<Assent>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standing {
    Active,
    OverdueUnknown,
    Indeterminate,
    Censored,
    Fulfilled(Receipt),
    CancelledByAgreement(Receipt),
    MissedConfirmed(Receipt),
    Superseded(Receipt),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commitment {
    pub scope: Scope,
    pub read_at: Time,
    pub read_revision: u64,
    pub promisor: String,
    /// For entity targets this reference uses direct counterparties only.
    pub counterparties: Vec<String>,
    pub required_authorizers: Vec<String>,
    pub terms: Terms,
    pub agreement: Option<Agreement>,
    pub standing: Standing,
    pub expected_duration_ms: u64,
    pub importance: f32,
    pub prediction: Option<Completion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    pub source_id: String,
    pub source_boot_id: String,
    pub source_seq: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Physical {
    pub scope: Scope,
    pub evidence_ref: String,
    pub measured: Time,
    pub health_fraction: Option<f32>,
    pub nutrition_fraction: Option<f32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub before: Physical,
    /// Same time and immutable evidence reference as the containing observation.
    pub after: Physical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseKey {
    pub person: String,
    pub context: String,
    pub kind: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Positive,
    Negative,
    NoAnswer,
    Missing,
    Interrupted,
    SelfReport,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub key: ResponseKey,
    pub evidence_event: String,
    pub outcome_id: String,
    pub answer: Answer,
}

/// Complete reference to an earlier forecast. Measurement values and
/// calibration cannot be supplied in this reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PredictionRef {
    pub origin: Origin,
    pub payload_id: String,
    pub candidate_id: String,
    pub prediction_id: String,
    pub action_id: String,
    pub milestone: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    pub value: f32,
    pub measure: Measure,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feature<T> {
    pub id: String,
    pub value: T,
    pub confidence: f32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attribution {
    OwnConfirmed,
    Unknown,
    Censored,
    External,
    Unconfirmed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feedback {
    pub prediction: PredictionRef,
    pub outcome_id: String,
    pub record_id: String,
    pub evidence_event: String,
    pub attribution: Attribution,
    pub accepted: Option<Time>,
    pub executed: Option<Time>,
    pub axes: Axes<Option<Reading>>,
    pub continuous: Option<Feature<f32>>,
    pub category: Option<Feature<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provenance {
    Observed,
    Simulated,
    Asserted,
    Inferred,
    Recalled,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub scope: Scope,
    pub provenance: Provenance,
    pub event_id: String,
    pub episode: String,
    pub stream: Stream,
    pub evidence_ref: String,
    pub occurred: Time,
    pub measured: Time,
    pub received: Time,
    pub confidence: f32,
    pub importance: f32,
    pub body: Option<Pair>,
    pub response: Option<Response>,
    pub feedback: Option<Feedback>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recall {
    pub scope: Scope,
    pub key: String,
    pub event_id: String,
    pub episode: String,
    pub at: Stamp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cycle {
    pub scope: Scope,
    pub at: Stamp,
    pub context: String,
    pub response_kind: Option<String>,
    pub alternatives: Option<Alternatives>,
    pub goals: Vec<ActiveGoal>,
    pub commitments: Vec<Commitment>,
    pub observations: Vec<Observation>,
    pub recalls: Vec<Recall>,
}
