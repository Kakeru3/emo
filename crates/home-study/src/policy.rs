use crate::{
    Result, require,
    world::{Event, World},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use value_formation::{
    choice::{Candidate, Choice, ContextSignals},
    ledger::*,
    meaning::*,
};

pub const ARMS: [Arm; 4] = [
    Arm::Reference,
    Arm::NoSignificance,
    Arm::FixedPrior,
    Arm::OrdinaryMemory,
];
#[derive(Copy, Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    Reference,
    NoSignificance,
    FixedPrior,
    OrdinaryMemory,
}
impl Arm {
    fn meaning(self) -> bool {
        matches!(self, Self::Reference | Self::FixedPrior)
    }
    fn fixed(self) -> bool {
        matches!(self, Self::FixedPrior | Self::OrdinaryMemory)
    }
}
fn context() -> Context {
    Context {
        id: "bench-production".into(),
        version: "1".into(),
    }
}
fn dest(target: &str) -> TargetContext {
    TargetContext {
        context: context(),
        target: target.into(),
    }
}
fn scope() -> Scope {
    Scope {
        instance: "fixture-worker".into(),
        branch: "isolated-local-timeline".into(),
    }
}
fn method() -> Method {
    Method {
        id: "receipt-unit-change".into(),
        version: "1".into(),
        normalization_version: "one-product".into(),
    }
}
const AXIS: usize = 7;
const CONTRACT: &str = "completed-own-panel-v1";
const DEPTH: usize = 3;
#[derive(Serialize)]
pub struct Query {
    pub target: String,
    pub recalled: Vec<String>,
    pub signed_prior: f64,
    pub prior_evidence: u64,
    pub quality: f64,
    pub prior_latest_source: Option<String>,
    pub audit_grounding: Vec<Grounding>,
}
#[derive(Serialize)]
pub struct Evaluation {
    pub arm: Arm,
    pub selected: usize,
    pub order: [usize; 3],
    pub queries: Vec<Vec<Query>>,
    pub choice: Choice,
    pub current_peer: String,
    pub signature_records_before: u64,
    pub weight_updates_before: u64,
    pub prior_seen_events: usize,
    pub result: Vec<Event>,
    pub resulting_site_prediction: Option<f64>,
    pub resulting_site_evidence: u64,
    pub credited_before: u64,
    pub credited_after: u64,
    pub tokens: u8,
    pub candidate_slots: u8,
    pub target_read_slots: u8,
    pub memory_slots: u8,
}
struct Actor {
    arm: Arm,
    core: ReferenceCore,
    memory: BTreeMap<String, Vec<(String, f64)>>,
    // All source observations remain accessible under the same index keys.
    events: usize,
}
impl Actor {
    fn new(w: &World, arm: Arm) -> Result<Self> {
        let ledger = CreditLedger::new(
            scope(),
            0,
            std::array::from_fn(|_| BTreeSet::from([method()])),
        )?;
        let mut rules = BTreeSet::new();
        for site in &w.names.sites {
            for target in [site, &w.names.peer, &w.names.replacement] {
                rules.insert(BindingRule {
                    attribution_target: site.clone(),
                    contract_ref: CONTRACT.into(),
                    axis: AXIS,
                    destination: dest(target),
                });
            }
        }
        Ok(Self {
            arm,
            core: ReferenceCore::new(ledger, rules)?,
            memory: BTreeMap::new(),
            events: 0,
        })
    }
    fn step(
        &mut self,
        now: u64,
        outcomes: &[Outcome],
        bindings: &[Binding],
        scene: Scene<'_>,
    ) -> Result<Choice> {
        let t = if self.arm.fixed() {
            self.core
                .commit_at_uniform_prior(now, outcomes, bindings, scene)?
        } else {
            self.core.commit(now, outcomes, bindings, scene)?
        };
        Ok(t.choice)
    }
    fn observe(&mut self, world: &World, start: usize) -> Result<()> {
        for e in &world.log[start..] {
            self.events += 1;
            if e.verb != "inspect_delivery" {
                continue;
            }
            // A closed shutter yields an observed zero. A peer merely visible at
            // another bench cannot receive attribution for our receipt.
            let value = f64::from(e.delivered_after) - f64::from(e.delivered_before);
            let mut sources: BTreeSet<_> = e.causes.iter().cloned().collect();
            sources.insert(e.id.clone());
            let mut bindings = vec![];
            let mut targets = vec![e.worker_site.as_str()];
            if e.causes.len() == 2 {
                targets.push(&e.peer);
            }
            for t in targets {
                self.memory
                    .entry(t.into())
                    .or_default()
                    .push((e.id.clone(), value));
                if self.arm.meaning() {
                    bindings.push(Binding {
                        record_id: e.id.clone(),
                        axis: AXIS,
                        destination: dest(t),
                        episode_ref: format!("shift-{}", e.at),
                        episode_events: sources.clone(),
                    });
                }
            }
            let mut measurements = std::array::from_fn(|_| None);
            measurements[AXIS] = Some(AxisMeasurement {
                method: method(),
                source_events: sources.clone(),
                evidence_ref: e.id.clone(),
                value,
                confidence: 1.,
            });
            let mut eligible = [false; 8];
            eligible[AXIS] = true;
            let outcome = Outcome {
                scope: scope(),
                record_id: e.id.clone(),
                outcome_id: format!("delivery-{}", e.id),
                milestone_id: None,
                measured_at_sim_ms: e.at,
                status: Status::Confirmed,
                provenance: Provenance::Observed,
                evidence_provenance: Some(Provenance::Observed),
                event_ids: sources.clone(),
                attribution: Attribution::Grounded {
                    basis: AttributionBasis::ActionConsequence,
                    target_ref: e.worker_site.clone(),
                    contract_ref: CONTRACT.into(),
                    causal_events: sources,
                },
                new_evidence_credit: true,
                measurements,
                eligible,
                revision: Revision::Original,
            };
            self.step(
                e.at,
                &[outcome],
                &bindings,
                Scene {
                    context: &context(),
                    relevant_targets: &[],
                    signals: &ContextSignals::default(),
                    candidates: &[],
                    incumbent: None,
                },
            )?;
        }
        Ok(())
    }
    fn query(&self, t: &str) -> (Query, f64) {
        let reads: Vec<_> = self
            .memory
            .get(t)
            .into_iter()
            .flatten()
            .rev()
            .take(DEPTH)
            .collect();
        let record = self.core.significance(&dest(t));
        let prior = record.map_or(0., |s| s.predicted_outcome[AXIS]);
        let quality = record.map_or(0., |s| s.confidence_by_axis[AXIS]);
        // Same unit-mass prior in every arm. Replace the zero prior with
        // reliability-weighted experience when the record exists.
        let estimate =
            (reads.iter().map(|r| r.1).sum::<f64>() + prior * quality) / (reads.len() + 1) as f64;
        (
            Query {
                target: t.into(),
                recalled: reads.iter().map(|r| r.0.clone()).collect(),
                audit_grounding: record.map_or_else(Vec::new, |r| r.grounding.clone()),
                signed_prior: prior,
                quality,
                prior_evidence: record.map_or(0, |s| s.evidence_count_by_axis[AXIS]),
                prior_latest_source: record
                    .and_then(|s| s.grounding.last().map(|g| g.measurement_ref.clone())),
            },
            estimate,
        )
    }
}
pub fn evaluate(w: &World, arm: Arm, order: [usize; 3]) -> Result<Evaluation> {
    w.verify()?;
    let mut actor = Actor::new(w, arm)?;
    actor.observe(w, 0)?;
    let mut queries = Vec::new();
    let mut candidates = Vec::new();
    for slot in order {
        // A solo job has no peer contributor. The second index probe still
        // consumes its budget and yields no attributable peer evidence.
        let person = if slot == 2 {
            &w.state.peer
        } else {
            "unoccupied-role"
        };
        let (site, s) = actor.query(&w.state.sites[slot]);
        let (worker, p) = actor.query(person);
        let mut q = [0.; 8];
        q[AXIS] = (s + p) / 2.;
        let mut candidate_trial = w.clone();
        let feasible = candidate_trial.perform(slot).is_ok();
        candidates.push(Candidate {
            id: format!("slot-{slot}"),
            q,
            predicted_uncertainty: 0.,
            interruption_cost: 0.,
            feasible,
            permitted: true,
            emergency_allowed: true,
        });
        queries.push(vec![site, worker]);
    }
    let signature_records_before = w
        .names
        .sites
        .iter()
        .chain([&w.names.peer, &w.names.replacement])
        .filter(|t| actor.core.significance(&dest(t)).is_some())
        .count() as u64;
    let before = actor.core.ledger().state();
    let credited_before = before.total_unique_credited_outcomes;
    let weight_updates_before = before.weight_update_count;
    let choice = actor.step(
        w.state.time,
        &[],
        &[],
        Scene {
            context: &context(),
            relevant_targets: std::slice::from_ref(&w.state.peer),
            signals: &ContextSignals {
                nutrition_fraction: Some(f64::from(w.state.nutrition) / 100.),
                fatigue: Some(f64::from(w.state.fatigue) / 100.),
                interaction_opportunity: Some(1.),
                ..Default::default()
            },
            candidates: &candidates,
            incumbent: None,
        },
    )?;
    let selected = order
        .iter()
        .copied()
        .find(|s| choice.selected.as_deref() == Some(&format!("slot-{s}")))
        .ok_or("no first choice")?;
    let prior_seen_events = actor.events;
    let mut after = w.clone();
    after.perform(selected)?;
    after.verify()?;
    actor.observe(&after, w.log.len())?;
    require(
        actor.core.ledger().state().total_unique_credited_outcomes == credited_before + 1,
        "missing post-action credit",
    )?;
    let r = actor.core.significance(&dest(&w.state.sites[selected]));
    Ok(Evaluation {
        arm,
        selected,
        order,
        queries,
        choice,
        current_peer: w.state.peer.clone(),
        signature_records_before,
        weight_updates_before,
        prior_seen_events,
        result: after.log[w.log.len()..].to_vec(),
        resulting_site_prediction: r.map(|r| r.predicted_outcome[AXIS]),
        resulting_site_evidence: r.map_or(0, |r| r.evidence_count_by_axis[AXIS]),
        credited_before,
        credited_after: actor.core.ledger().state().total_unique_credited_outcomes,
        tokens: 0,
        candidate_slots: 3,
        target_read_slots: 6,
        memory_slots: (6 * DEPTH) as u8,
    })
}
