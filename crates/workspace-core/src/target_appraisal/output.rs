use super::*;

/// Mirrors 06 and 08 without adding audit fields to the closed projection.
macro_rules! components {
    ($($field:ident),+) => {
        pub const COMPONENTS:[&str;12]=[$(stringify!($field)),+];
        #[derive(Clone,Copy,Debug,PartialEq,Serialize,Deserialize)]
        pub struct Components<T> {$(pub $field:T),+}
        impl<T> Components<T> {
            pub fn array(self)->[T;12] {[$(self.$field),+]}
        }
        impl<T> From<[T;12]> for Components<T> {
            fn from([$($field),+]:[T;12])->Self {Self{$($field),+}}
        }
    };
}
components!(
    relevance,
    anticipated_gain,
    anticipated_loss,
    controllability,
    uncertainty,
    progress_block,
    obligation_gap,
    self_discrepancy,
    approach_pull,
    avoidance_pull,
    expected_reciprocity,
    recent_prediction_error
);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppraisalEstimate {
    pub values: Components<f32>,
    pub confidence: Components<f32>,
    pub input_missing_mask: Components<bool>,
    pub stale_mask: Components<bool>,
    pub calculated_sim_time_ms: u64,
    pub source_forecast_payload_ids: Vec<String>,
    pub source_event_ids: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppraisalTrace {
    pub values: Components<f32>,
    pub confidence: Components<f32>,
    pub input_missing_mask: Components<bool>,
    pub last_update_sim_time_ms: u64,
    pub tau_ms: u64,
    pub last_impulse_event_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetAppraisalState {
    pub target_ref: String,
    pub target_kind: TargetKind,
    pub current: AppraisalEstimate,
    pub fast: AppraisalTrace,
    pub mid: AppraisalTrace,
    pub slow: AppraisalTrace,
    pub last_accessed_sim_time_ms: u64,
    pub last_evidence_event_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Signals {
    pub approach_pull: Option<f32>,
    pub obligation_gap: Option<f32>,
    pub commitment_urgency: Option<f32>,
    pub project_urgency: Option<f32>,
    pub project_block: Option<f32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Weights {
    pub previous_at: Stamp,
    pub previous: Axes<f64>,
    pub signals: Signals,
    pub pressure: Axes<f64>,
    pub missing_terms: Axes<Vec<String>>,
    pub learned: Axes<f32>,
    pub current: Axes<f64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Utility {
    pub id: String,
    pub role: Role,
    pub payload_id: String,
    pub admissible: bool,
    pub predicted: Axes<bool>,
    pub sigma: Option<f32>,
    pub gain: f32,
    pub loss: f32,
    pub u: Option<f32>,
    pub comparable: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Prospects {
    pub utilities: Vec<Utility>,
    pub reference_id: Option<String>,
    pub base_id: Option<String>,
    pub impact: Option<f32>,
    pub sigma: Option<f32>,
    pub extrema: Option<[f32; 2]>,
    pub engage_max: Option<f32>,
    pub avoidance_max: Option<f32>,
    pub overlap: Option<f32>,
    pub unknown_goals: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalStatus {
    Unrelated,
    NoEvent,
    NoBefore,
    TermsChanged,
    NoDeadline,
    MissingPrediction,
    PredatesForecast,
    Compared,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub goal_id: String,
    pub event_id: Option<String>,
    pub before: Option<Completion>,
    pub after: Option<Completion>,
    pub status: GoalStatus,
    pub block: Option<f32>,
    pub urgency: Option<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GapStatus {
    Excluded,
    Pending,
    NoDeadline,
    Forecast,
    Fallback,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Obligation {
    pub terms: Terms,
    pub standing: Standing,
    pub read_revision: u64,
    pub evidence: Vec<String>,
    pub importance: f32,
    pub urgency: Option<f32>,
    pub probability: Option<f32>,
    pub status: GapStatus,
    pub weighted_gap: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Belief {
    pub key: ResponseKey,
    pub a: f64,
    pub b: f64,
    pub effective: f64,
    pub count: u64,
    pub last_event: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Comparison {
    Unconfirmed,
    WrongInstant,
    NoCommonAxes,
    NoDistribution,
    Uncalibrated,
    NoPositiveWeight,
    AlreadyCompared,
    Applied,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub prediction: PredictionRef,
    pub outcome_id: String,
    pub issued_weights: Axes<f64>,
    pub predicted: Axes<bool>,
    pub observed: Axes<bool>,
    pub comparable: Axes<bool>,
    pub terms: Axes<Option<f32>>,
    pub feature_errors: [Option<f32>; 2],
    pub value_status: Comparison,
    pub self_status: Comparison,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub event_id: String,
    pub recall_key: Option<String>,
    pub first_at: Stamp,
    pub duplicate: bool,
    pub bodily_signal: Option<f32>,
    pub progress_block: Option<f32>,
    pub feedback: Option<Match>,
    pub self_discrepancy: Option<f32>,
    pub recent_prediction_error: Option<f32>,
    pub beta_update: Option<Belief>,
    pub impulse: [f32; 12],
    pub confidence_impulse: [f32; 12],
}
impl Delivery {
    pub(super) fn new(
        event_id: &str,
        recall_key: Option<String>,
        first_at: Stamp,
        duplicate: bool,
    ) -> Self {
        Self {
            event_id: event_id.into(),
            recall_key,
            first_at,
            duplicate,
            bodily_signal: None,
            progress_block: None,
            feedback: None,
            self_discrepancy: None,
            recent_prediction_error: None,
            beta_update: None,
            impulse: [0.; 12],
            confidence_impulse: [0.; 12],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Audit {
    pub weights: Option<Weights>,
    pub prospects: Prospects,
    pub progress: Vec<Progress>,
    pub obligations: Vec<Obligation>,
    pub beta_before: Option<Belief>,
    pub beta_after: Option<Belief>,
    pub deliveries: Vec<Delivery>,
    pub continuous: [f32; 12],
    pub continuous_confidence: [f32; 12],
    pub impulse: [f32; 12],
    pub confidence_impulse: [f32; 12],
    pub next: Signals,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Issued {
    pub prediction: PredictionRef,
    pub provenance: Provenance,
    pub direct_external_evidence_credit: bool,
    pub axes: Axes<Axis>,
    pub distribution: Option<Distribution>,
    pub evaluation_weights: Axes<f64>,
    pub weights: Axes<f64>,
    pub due_ai_ms: u64,
    pub outcome_id: Option<String>,
    pub acceptance: Option<Time>,
    pub execution: Option<Time>,
    pub comparison_time: Option<Time>,
    pub value_event: Option<String>,
    pub self_event: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub observation: Observation,
    pub at: Stamp,
    pub h: Option<f32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub scope: Scope,
    pub profile: SyntheticProfile,
    pub at: Stamp,
    pub weights: Axes<f64>,
    pub goals: Vec<ActiveGoal>,
    pub projection: TargetAppraisalState,
    pub audit: Audit,
    pub issued: BTreeMap<String, Issued>,
    pub beliefs: Vec<Belief>,
    pub applied: BTreeMap<String, Applied>,
    pub recalled: BTreeMap<String, Recall>,
    pub commitments: BTreeMap<String, Commitment>,
    pub(super) agreement_events: BTreeMap<String, (Terms, String, Receipt)>,
    pub(super) candidate_ids: BTreeSet<String>,
    pub(super) payload_ids: BTreeSet<String>,
    pub(super) physical: BTreeMap<String, Physical>,
}
