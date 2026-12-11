//! C-057 grounded target/context records and the REFERENCE_ONLY commit path.

use crate::choice::{Candidate, Choice, ContextSignals, choose, pressure};
use crate::ledger::{Attribution, AxisDecision, CreditLedger, LedgerError, Outcome};
use crate::{AXES, Axes};
use std::collections::{BTreeMap, BTreeSet};

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Context {
    pub id: String,
    pub version: String,
}
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TargetContext {
    pub target: String,
    pub context: Context,
}
/// Verified mappings installed before the reference run. A contract may
/// authorize several destinations for a measured axis.
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BindingRule {
    pub attribution_target: String,
    pub contract_ref: String,
    pub axis: usize,
    pub destination: TargetContext,
}
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone)]
pub struct Binding {
    pub record_id: String,
    pub axis: usize,
    pub destination: TargetContext,
    pub episode_ref: String,
    /// Event IDs resolved from this episode by the input adapter.
    pub episode_events: BTreeSet<String>,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct Grounding {
    pub canonical: String,
    pub record_id: String,
    pub axis: usize,
    pub source_events: BTreeSet<String>,
    pub measurement_ref: String,
    pub contract_ref: String,
    pub episode_refs: BTreeSet<String>,
    pub received_sim_ms: u64,
    pub value: f64,
    pub confidence: f64,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct FutureAffordance {
    pub id: String,
    pub predicted_availability_delta: f64,
    pub confidence: f64,
    pub grounded_outcomes: BTreeSet<String>,
    pub evidence_refs: BTreeSet<String>,
}
impl FutureAffordance {
    pub const fn epistemic_status(&self) -> &'static str {
        "predicted_not_observed"
    }
    pub const fn extra_reward_credit(&self) -> bool {
        false
    }
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Significance {
    pub predicted_outcome: Axes<f64>,
    pub confidence_by_axis: Axes<f64>,
    pub observed_axis_mask: Axes<bool>,
    pub evidence_count_by_axis: Axes<u64>,
    pub grounding: Vec<Grounding>,
    pub future_predictions: BTreeMap<String, FutureAffordance>,
    pub last_update_sim_ms: Option<u64>,
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceCore {
    ledger: CreditLedger,
    rules: BTreeSet<BindingRule>,
    records: BTreeMap<TargetContext, Significance>,
    revision: u64,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Input(&'static str),
    Ledger(LedgerError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Input(s) => f.write_str(s),
            Self::Ledger(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl From<&'static str> for Error {
    fn from(reason: &'static str) -> Self {
        Self::Input(reason)
    }
}
impl From<LedgerError> for Error {
    fn from(e: LedgerError) -> Self {
        Self::Ledger(e)
    }
}

pub struct Scene<'a> {
    pub context: &'a Context,
    pub relevant_targets: &'a [String],
    pub signals: &'a ContextSignals,
    pub candidates: &'a [Candidate],
    pub incumbent: Option<&'a str>,
}
#[cfg_attr(feature = "reference-snapshot", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq)]
pub struct SelectionTrace {
    pub input_revision: u64,
    pub sim_ms: u64,
    pub choice: Choice,
}

impl ReferenceCore {
    pub fn new(ledger: CreditLedger, rules: BTreeSet<BindingRule>) -> Result<Self, Error> {
        for r in &rules {
            if r.axis >= AXES.len()
                || [
                    &r.attribution_target,
                    &r.contract_ref,
                    &r.destination.target,
                    &r.destination.context.id,
                    &r.destination.context.version,
                ]
                .iter()
                .any(|s| s.trim().is_empty())
            {
                return Err(
                    "binding rules require an axis, target, contract and versioned destination"
                        .into(),
                );
            }
        }
        Ok(Self {
            ledger,
            rules,
            records: BTreeMap::new(),
            revision: 0,
        })
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn ledger(&self) -> &CreditLedger {
        &self.ledger
    }
    pub fn significance(&self, key: &TargetContext) -> Option<&Significance> {
        self.records.get(key)
    }

    /// Evaluate the fixed scene at commit entry. Ordered outcomes, then their
    /// explicit target bindings, become visible only on a successful commit.
    pub fn commit(
        &mut self,
        now: u64,
        outcomes: &[Outcome],
        bindings: &[Binding],
        scene: Scene<'_>,
    ) -> Result<SelectionTrace, Error> {
        self.commit_with_weight_policy(now, outcomes, bindings, scene, false)
    }

    /// Preserve all ordinary evidence and significance processing while preventing
    /// the long-term update gate from opening. Apply from the initial checkpoint.
    pub fn commit_at_uniform_prior(
        &mut self,
        now: u64,
        outcomes: &[Outcome],
        bindings: &[Binding],
        scene: Scene<'_>,
    ) -> Result<SelectionTrace, Error> {
        self.commit_with_weight_policy(now, outcomes, bindings, scene, true)
    }

    fn commit_with_weight_policy(
        &mut self,
        now: u64,
        outcomes: &[Outcome],
        bindings: &[Binding],
        scene: Scene<'_>,
        fixed_prior: bool,
    ) -> Result<SelectionTrace, Error> {
        if scene.context.id.trim().is_empty()
            || scene.context.version.trim().is_empty()
            || scene.relevant_targets.iter().any(|s| s.trim().is_empty())
        {
            return Err("scene requires a versioned context and nonempty target IDs".into());
        }
        let relationship = scene
            .relevant_targets
            .iter()
            .filter_map(|target| {
                let record = self.records.get(&TargetContext {
                    target: target.clone(),
                    context: scene.context.clone(),
                })?;
                record.observed_axis_mask[4]
                    .then(|| record.predicted_outcome[4].max(0.) * record.confidence_by_axis[4])
            })
            .reduce(f64::max);
        let trace = SelectionTrace {
            input_revision: self.revision,
            sim_ms: now,
            choice: choose(
                self.ledger.state().learned_weights,
                pressure(scene.signals, relationship)?,
                scene.candidates,
                scene.incumbent,
            )?,
        };
        let mut staged = self.clone();
        staged
            .ledger
            .commit_with_weight_policy(now, outcomes, fixed_prior)?;
        // Use ledger order for noncommuting signed EMA updates in this batch.
        let journal = staged.ledger.record_journal();
        let positions: BTreeMap<_, _> = journal
            .iter()
            .enumerate()
            .map(|(i, e)| (e.record.record_id.as_str(), i))
            .collect();
        let mut ordered = Vec::new();
        for binding in bindings {
            let index = *positions
                .get(binding.record_id.as_str())
                .ok_or("unknown binding record")?;
            ordered.push((index, binding));
        }
        ordered.sort_by_key(|(i, _)| *i);
        for (index, binding) in ordered {
            staged.bind(now, index, binding)?;
        }
        staged.revision = staged
            .revision
            .checked_add(1)
            .ok_or("reference revision overflow")?;
        *self = staged;
        Ok(trace)
    }

    fn bind(&mut self, now: u64, index: usize, b: &Binding) -> Result<(), Error> {
        let entry = &self.ledger.record_journal()[index];
        let axis = b.axis;
        if axis >= AXES.len()
            || entry.decisions[axis] != AxisDecision::Applied
            || b.episode_ref.trim().is_empty()
        {
            return Err(
                "binding requires an applied canonical axis and an episode reference".into(),
            );
        }
        let Attribution::Grounded {
            target_ref,
            contract_ref,
            ..
        } = &entry.record.attribution
        else {
            return Err("missing observed attribution".into());
        };
        if !self.rules.contains(&BindingRule {
            attribution_target: target_ref.clone(),
            contract_ref: contract_ref.clone(),
            axis,
            destination: b.destination.clone(),
        }) {
            return Err("target and context are outside the registered attribution rule".into());
        }
        let canonical = entry
            .canonical
            .as_ref()
            .ok_or("missing canonical outcome")?;
        let m = entry.record.measurements[axis]
            .as_ref()
            .ok_or("missing axis measurement")?;
        if !m.source_events.is_subset(&b.episode_events) {
            return Err("episode does not contain the measured source events".into());
        }
        let record = self.records.entry(b.destination.clone()).or_default();
        if let Some(prior) = record
            .grounding
            .iter_mut()
            .find(|e| e.axis == axis && e.canonical == *canonical)
        {
            if prior.episode_refs.insert(b.episode_ref.clone()) {
                record.last_update_sim_ms = Some(now);
            }
            return Ok(());
        }
        let eta = 0.05 * m.confidence;
        record.predicted_outcome[axis] =
            ((1. - eta) * record.predicted_outcome[axis] + eta * m.value).clamp(-1., 1.);
        record.confidence_by_axis[axis] = 0.95 * record.confidence_by_axis[axis] + eta;
        record.evidence_count_by_axis[axis] += 1;
        record.observed_axis_mask[axis] = true;
        record.last_update_sim_ms = Some(now);
        record.grounding.push(Grounding {
            canonical: canonical.clone(),
            record_id: b.record_id.clone(),
            axis,
            source_events: m.source_events.clone(),
            measurement_ref: m.evidence_ref.clone(),
            contract_ref: contract_ref.clone(),
            episode_refs: BTreeSet::from([b.episode_ref.clone()]),
            received_sim_ms: entry.received_sim_ms,
            value: m.value,
            confidence: m.confidence,
        });
        Ok(())
    }

    /// Attach a forecast to existing grounded history. Forecasts have no path
    /// to outcome credit or the signed evidence update.
    pub fn record_forecast(
        &mut self,
        key: &TargetContext,
        prediction: FutureAffordance,
    ) -> Result<(), Error> {
        let record = self.records.get_mut(key).ok_or("unknown target/context")?;
        if prediction.id.trim().is_empty()
            || !(-1.0..=1.0).contains(&prediction.predicted_availability_delta)
            || !(0.0..=1.0).contains(&prediction.confidence)
            || prediction.grounded_outcomes.is_empty()
            || prediction.evidence_refs.is_empty()
            || !prediction
                .grounded_outcomes
                .iter()
                .all(|c| record.grounding.iter().any(|e| &e.canonical == c))
            || !prediction.evidence_refs.iter().all(|r| {
                record.grounding.iter().any(|e| {
                    prediction.grounded_outcomes.contains(&e.canonical)
                        && (e.episode_refs.contains(r) || &e.measurement_ref == r)
                })
            })
        {
            return Err(
                "forecast requires finite predictions and references to grounded history".into(),
            );
        }
        record
            .future_predictions
            .insert(prediction.id.clone(), prediction);
        Ok(())
    }
}
