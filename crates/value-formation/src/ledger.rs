//! Branch-local C-057 reference transition. The input adapter must verify
//! observation blobs and causal contracts before supplying these records.
//! Clone a ledger for a replay snapshot. A commit validates the entire ordered
//! batch and publishes its staged state only after checking the weight gate.

use super::{
    AXES, Axes, UNIFORM_WEIGHTS, UpdateError, WeightUpdate, update_axis_salience, update_weights,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub instance: String,
    pub branch: String,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Method {
    pub id: String,
    pub version: String,
    pub normalization_version: String,
}
/// Pre-registered measurement methods for each axis in design order.
pub type MethodRegistry = Axes<BTreeSet<Method>>;

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Confirmed,
    Unknown,
    Censored,
}
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Observed,
    Inferred,
    Recalled,
    Simulated,
    SelfReport,
    Annotation,
}
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributionBasis {
    ActionConsequence,
    BodyChange,
    GoalOrMilestoneChange,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attribution {
    Grounded {
        basis: AttributionBasis,
        target_ref: String,
        contract_ref: String,
        causal_events: BTreeSet<String>,
    },
    Excluded {
        reason: String,
    },
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revision {
    Original,
    Correction {
        record_id: String,
        axis: usize,
        reason: String,
    },
    Retraction {
        record_id: String,
        axis: usize,
        reason: String,
    },
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct AxisMeasurement {
    pub method: Method,
    pub source_events: BTreeSet<String>,
    /// Resolves the original measurements and state references.
    pub evidence_ref: String,
    pub value: f64,
    /// Corresponds to learning_credit.confidence_by_axis.
    pub confidence: f64,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub scope: Scope,
    pub record_id: String,
    pub outcome_id: String,
    pub milestone_id: Option<String>,
    pub measured_at_sim_ms: u64,
    pub status: Status,
    pub provenance: Provenance,
    pub evidence_provenance: Option<Provenance>,
    pub event_ids: BTreeSet<String>,
    pub attribution: Attribution,
    pub new_evidence_credit: bool,
    /// Presence represents an observed axis, including a measured zero.
    pub measurements: Axes<Option<AxisMeasurement>>,
    pub eligible: Axes<bool>,
    pub revision: Revision,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct MeasurementKey {
    events: BTreeSet<String>,
    milestone: Option<String>,
    axis: usize,
    method_id: String,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AxisDecision {
    Missing,
    Excluded,
    ZeroConfidence,
    AlreadyCredited,
    Applied,
    Retracted,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct RecordEntry {
    pub record: Outcome,
    pub received_sim_ms: u64,
    pub canonical: Option<String>,
    pub decisions: Axes<AxisDecision>,
    pub counted_outcome: bool,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct WeightEntry {
    pub update: WeightUpdate,
    pub consumed_outcomes: u64,
    pub sim_ms: u64,
    /// Exclusive end of the record journal when the step was taken.
    pub credit_cursor: usize,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmpiricalStatus {
    Uncalibrated,
    GroundedHistory,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct ValueState {
    pub history_salience: Axes<f64>,
    pub axis_evidence_counts: Axes<u64>,
    pub total_unique_credited_outcomes: u64,
    pub confirmed_outcome_count_since_update: u64,
    pub last_update_sim_ms: u64,
    pub last_commit_sim_ms: u64,
    pub weight_update_count: u64,
    pub learned_weights: Axes<f32>,
}

impl ValueState {
    pub fn observed_axis_mask(&self) -> Axes<bool> {
        self.axis_evidence_counts.map(|count| count > 0)
    }
    pub fn empirical_status(&self) -> EmpiricalStatus {
        if self.total_unique_credited_outcomes == 0 {
            EmpiricalStatus::Uncalibrated
        } else {
            EmpiricalStatus::GroundedHistory
        }
    }
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct CreditLedger {
    scope: Scope,
    methods: MethodRegistry,
    state: ValueState,
    records: Vec<RecordEntry>,
    record_index: BTreeMap<String, usize>,
    weights: Vec<WeightEntry>,
    aliases: BTreeMap<String, String>,
    measurement_owner: BTreeMap<MeasurementKey, String>,
    /// Presence means the canonical outcome has already contributed one count.
    credited: BTreeMap<String, Axes<bool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerError {
    Invalid(&'static str),
    ScopeMismatch,
    ClockRegression,
    RecordConflict(String),
    CanonicalConflict,
    Numeric(UpdateError),
}
impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) => f.write_str(reason),
            Self::ScopeMismatch => f.write_str("outcome belongs to a different instance or branch"),
            Self::ClockRegression => f.write_str("commit precedes previous logical time"),
            Self::RecordConflict(id) => write!(
                f,
                "record ID {id} was previously delivered with different content"
            ),
            Self::CanonicalConflict => f.write_str(
                "measurement keys or outcome alias resolve to different canonical outcomes",
            ),
            Self::Numeric(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for LedgerError {}
impl From<UpdateError> for LedgerError {
    fn from(error: UpdateError) -> Self {
        Self::Numeric(error)
    }
}

fn populated(events: &BTreeSet<String>) -> bool {
    !events.is_empty() && events.iter().all(|v| !v.trim().is_empty())
}

impl CreditLedger {
    pub fn new(
        scope: Scope,
        initial_sim_ms: u64,
        methods: MethodRegistry,
    ) -> Result<Self, LedgerError> {
        if scope.branch.trim().is_empty() || scope.instance.trim().is_empty() {
            return Err(LedgerError::Invalid(
                "scope requires an instance and branch",
            ));
        }
        if methods.iter().flatten().any(|m| {
            [&m.id, &m.version, &m.normalization_version]
                .iter()
                .any(|v| v.trim().is_empty())
        }) {
            return Err(LedgerError::Invalid(
                "measurement methods require an ID, version and normalization version",
            ));
        }
        Ok(Self {
            scope,
            methods,
            state: ValueState {
                history_salience: [0.0; 8],
                axis_evidence_counts: [0; 8],
                total_unique_credited_outcomes: 0,
                confirmed_outcome_count_since_update: 0,
                last_update_sim_ms: initial_sim_ms,
                last_commit_sim_ms: initial_sim_ms,
                weight_update_count: 0,
                learned_weights: UNIFORM_WEIGHTS,
            },
            records: Vec::new(),
            record_index: BTreeMap::new(),
            weights: Vec::new(),
            aliases: BTreeMap::new(),
            measurement_owner: BTreeMap::new(),
            credited: BTreeMap::new(),
        })
    }
    /// Create a branch-local copy inheriting all consumed outcomes and measurement keys.
    pub fn fork(&self, branch: String) -> Result<Self, LedgerError> {
        if branch.trim().is_empty() || branch == self.scope.branch {
            return Err(LedgerError::Invalid(
                "fork requires a distinct nonempty branch ID",
            ));
        }
        let mut child = self.clone();
        child.scope.branch = branch;
        Ok(child)
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn state(&self) -> &ValueState {
        &self.state
    }
    pub fn record_journal(&self) -> &[RecordEntry] {
        &self.records
    }
    /// Return the keys that actually own measurement credit in this restored ledger.
    #[cfg(feature = "reference-snapshot")]
    pub fn measurement_owners(&self) -> impl serde::Serialize + '_ {
        self.measurement_owner.iter().collect::<Vec<_>>()
    }
    pub fn weight_journal(&self) -> &[WeightEntry] {
        &self.weights
    }

    pub fn commit(&mut self, now_sim_ms: u64, outcomes: &[Outcome]) -> Result<(), LedgerError> {
        self.commit_with_weight_policy(now_sim_ms, outcomes, false)
    }

    pub(crate) fn commit_with_weight_policy(
        &mut self,
        now_sim_ms: u64,
        outcomes: &[Outcome],
        fixed_prior: bool,
    ) -> Result<(), LedgerError> {
        if fixed_prior && self.state.weight_update_count != 0 {
            return Err(LedgerError::Invalid(
                "uniform prior intervention requires an unadapted ledger",
            ));
        }
        if now_sim_ms < self.state.last_commit_sim_ms {
            return Err(LedgerError::ClockRegression);
        }
        let mut staged = self.clone();
        for outcome in outcomes {
            staged.accept(now_sim_ms, outcome)?;
        }
        let state = &mut staged.state;
        if !fixed_prior
            && let Some(update) = update_weights(
                state.learned_weights,
                state.history_salience,
                state.confirmed_outcome_count_since_update,
                state.last_update_sim_ms,
                now_sim_ms,
            )?
        {
            state.learned_weights = update.after;
            staged.weights.push(WeightEntry {
                update,
                consumed_outcomes: state.confirmed_outcome_count_since_update,
                sim_ms: now_sim_ms,
                credit_cursor: staged.records.len(),
            });
            state.confirmed_outcome_count_since_update = 0;
            state.last_update_sim_ms = now_sim_ms;
            state.weight_update_count += 1;
        }
        state.last_commit_sim_ms = now_sim_ms;
        *self = staged;
        Ok(())
    }

    fn validate(&self, now: u64, r: &Outcome) -> Result<(), LedgerError> {
        use LedgerError::Invalid;
        if self.scope != r.scope {
            return Err(LedgerError::ScopeMismatch);
        }
        if r.record_id.trim().is_empty()
            || r.outcome_id.trim().is_empty()
            || r.milestone_id.as_ref().is_some_and(|s| s.trim().is_empty())
        {
            return Err(Invalid(
                "record, outcome and supplied milestone IDs must be nonempty",
            ));
        }
        if r.measured_at_sim_ms > now {
            return Err(Invalid("measurement is later than receipt"));
        }
        let observed = r.measurements.iter().any(Option::is_some);
        if r.status == Status::Confirmed {
            if r.provenance != Provenance::Observed
                || r.evidence_provenance != Some(Provenance::Observed)
                || !populated(&r.event_ids)
                || !observed
            {
                return Err(Invalid(
                    "confirmation requires observed provenance, events and measured axes",
                ));
            }
        } else if observed
            || r.new_evidence_credit
            || !matches!(r.attribution, Attribution::Excluded { .. })
        {
            return Err(Invalid(
                "unknown and censored outcomes require missing measurements and no credit",
            ));
        }
        match &r.attribution {
            Attribution::Excluded { reason }
                if reason.trim().is_empty()
                    || r.new_evidence_credit
                    || r.eligible.contains(&true) =>
            {
                return Err(Invalid(
                    "excluded outcomes require a reason and cannot request credit",
                ));
            }
            Attribution::Grounded {
                target_ref,
                contract_ref,
                causal_events,
                ..
            } if !r.eligible.contains(&true)
                || target_ref.trim().is_empty()
                || contract_ref.trim().is_empty()
                || !populated(causal_events) =>
            {
                return Err(Invalid(
                    "grounded attribution requires a target, contract and causal events",
                ));
            }
            _ => {}
        }
        for (axis, m) in r.measurements.iter().enumerate() {
            let Some(m) = m else {
                if r.eligible[axis] {
                    return Err(Invalid("eligible axis has no measurement"));
                }
                continue;
            };
            if !self.methods[axis].contains(&m.method)
                || m.evidence_ref.trim().is_empty()
                || !populated(&m.source_events)
                || !m.source_events.is_subset(&r.event_ids)
            {
                return Err(Invalid(
                    "axis requires a registered method, measurement reference and matching events",
                ));
            }
            if !(-1.0..=1.0).contains(&m.value) || !(0.0..=1.0).contains(&m.confidence) {
                return Err(Invalid(
                    "axis value or confidence outside finite measurement range",
                ));
            }
        }
        Ok(())
    }

    fn accept(&mut self, now: u64, r: &Outcome) -> Result<(), LedgerError> {
        self.validate(now, r)?;
        if let Some(&index) = self.record_index.get(&r.record_id) {
            return if self.records[index].record == *r {
                Ok(())
            } else {
                Err(LedgerError::RecordConflict(r.record_id.clone()))
            };
        }
        let mut decisions = std::array::from_fn(|i| match &r.measurements[i] {
            None => AxisDecision::Missing,
            Some(_) if !r.new_evidence_credit || !r.eligible[i] => AxisDecision::Excluded,
            Some(m) if m.confidence == 0.0 => AxisDecision::ZeroConfidence,
            Some(_) => AxisDecision::Applied,
        });
        let mut owners = BTreeSet::new();
        if let Some(owner) = self.aliases.get(&r.outcome_id) {
            owners.insert(owner.clone());
        }
        let mut revision_names = Vec::new();
        match &r.revision {
            Revision::Original => {}
            Revision::Correction {
                record_id,
                axis,
                reason,
            }
            | Revision::Retraction {
                record_id,
                axis,
                reason,
            } => {
                let prior = self
                    .record_index
                    .get(record_id)
                    .map(|i| &self.records[*i])
                    .ok_or(LedgerError::Invalid("revision refers to an unknown record"))?;
                if *axis >= AXES.len()
                    || prior.record.measurements[*axis].is_none()
                    || reason.trim().is_empty()
                {
                    return Err(LedgerError::Invalid(
                        "revision requires a previously observed axis and reason",
                    ));
                }
                // An excluded entry can predate the first credit under its
                // outcome ID. Reconcile today's aliases with the immutable
                // receipt at every explicit revision link.
                let mut ancestor = prior;
                loop {
                    let name = &ancestor.record.outcome_id;
                    revision_names.push(name.clone());
                    for canonical in ancestor.canonical.iter().chain(self.aliases.get(name)) {
                        owners.insert(canonical.clone());
                    }
                    let ancestor_id = match &ancestor.record.revision {
                        Revision::Original => break,
                        Revision::Correction { record_id, .. }
                        | Revision::Retraction { record_id, .. } => record_id,
                    };
                    ancestor = &self.records[self.record_index[ancestor_id]];
                }
                if matches!(r.revision, Revision::Retraction { .. }) {
                    if r.new_evidence_credit {
                        return Err(LedgerError::Invalid("retraction cannot grant credit"));
                    }
                    decisions[*axis] = AxisDecision::Retracted;
                }
            }
        }
        // Resolve all axes before assigning any of them to a canonical owner.
        let mut measured_keys = Vec::new();
        let mut matched_verified_key = false;
        let mut verified_correction_link = false;
        for (axis, m) in r.measurements.iter().enumerate() {
            let Some(m) = m else { continue };
            let key = MeasurementKey {
                events: m.source_events.clone(),
                milestone: r.milestone_id.clone(),
                axis,
                method_id: m.method.id.clone(),
            };
            let verified = r.eligible[axis] && m.confidence > 0.0;
            let correction = verified
                && matches!(r.revision, Revision::Correction { axis: revised, .. } if revised == axis);
            verified_correction_link |= correction;
            let retraction =
                matches!(r.revision, Revision::Retraction { axis: revised, .. } if revised == axis);
            if (verified || retraction)
                && let Some(owner) = self.measurement_owner.get(&key)
            {
                owners.insert(owner.clone());
                matched_verified_key |= verified;
            }
            measured_keys.push((axis, key, correction || retraction));
        }
        if owners.len() > 1 {
            return Err(LedgerError::CanonicalConflict);
        }
        let mut canonical = owners.pop_first();
        // Classify replacement keys only after resolving names, the complete
        // revision chain and all matching axes. Every source identifies the
        // same consumed-axis mask, irrespective of its lookup order.
        let consumed = canonical.as_ref().and_then(|id| self.credited.get(id));
        let keys: Vec<_> = measured_keys
            .into_iter()
            .filter_map(|(axis, key, revision)| {
                let replace_consumed = revision && consumed.is_some_and(|mask| mask[axis]);
                (decisions[axis] == AxisDecision::Applied || replace_consumed)
                    .then_some((axis, key))
            })
            .collect();
        let mut counted_outcome = false;
        // A grounded replay can establish an alias from an exact known key
        // without introducing a measurement, a counter increment or an EMA.
        if matched_verified_key
            || (verified_correction_link && canonical.is_some())
            || !keys.is_empty()
        {
            let id = canonical
                .get_or_insert_with(|| revision_names.last().unwrap_or(&r.outcome_id).clone());
            self.aliases.insert(r.outcome_id.clone(), id.clone());
            for name in revision_names {
                self.aliases.insert(name, id.clone());
            }
            for (axis, key) in keys {
                self.measurement_owner.insert(key, id.clone());
                if decisions[axis] != AxisDecision::Applied {
                    continue;
                }
                if !self.credited.contains_key(id) {
                    counted_outcome = true;
                }
                let credited = self.credited.entry(id.clone()).or_insert([false; 8]);
                if credited[axis] {
                    decisions[axis] = AxisDecision::AlreadyCredited;
                    continue;
                }
                let m = r.measurements[axis]
                    .as_ref()
                    .expect("key belongs to a measured axis");
                self.state.history_salience[axis] = update_axis_salience(
                    self.state.history_salience[axis],
                    Some((m.value, m.confidence)),
                )?;
                self.state.axis_evidence_counts[axis] += 1;
                credited[axis] = true;
            }
            if counted_outcome {
                self.state.total_unique_credited_outcomes += 1;
                self.state.confirmed_outcome_count_since_update += 1;
            }
        }
        self.record_index
            .insert(r.record_id.clone(), self.records.len());
        self.records.push(RecordEntry {
            record: r.clone(),
            received_sim_ms: now,
            canonical,
            decisions,
            counted_outcome,
        });
        Ok(())
    }
}
