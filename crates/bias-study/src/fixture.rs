//! Synthetic world and lawful observed records. Only the experimenter sees the alternate actions.
use crate::{Result, digest, require};
use serde::Serialize;
use std::collections::BTreeSet;
use value_formation::{
    choice::{Candidate, ContextSignals, choose, pressure},
    ledger::*,
};

pub const TIMES: [u64; 3] = [1, 300_001, 600_001];
const STEP: u64 = 30_000;
const END: u64 = 600_000;
const SAFETY: usize = 1;
const PROJECT: usize = 7;

fn draw(id: &str, label: &str) -> f64 {
    let hex = digest(format!("{id}/{label}").as_bytes());
    let word = u32::from_str_radix(&hex[..8], 16).expect("sha256 hexadecimal");
    (f64::from(word) + 0.5) / 4_294_967_296.0
}

#[derive(Clone, Copy, PartialEq, Serialize)]
struct Observation {
    time_ms: u64,
    location: &'static str,
    stance: bool,
    health_before: f64,
    health_after: f64,
    other_body_delta: f64,
}

struct World {
    amplitude: f64,
    base: f64,
}
impl World {
    fn observe(&self, index: usize, stance: bool) -> Observation {
        let health = |i: usize| {
            self.base
                + if i < 20 && !i.is_multiple_of(2) {
                    self.amplitude
                } else {
                    0.
                }
        };
        Observation {
            time_ms: index as u64 * STEP,
            location: if index <= 20 { "gallery" } else { "workshop" },
            stance,
            health_before: health(index - 1),
            health_after: health(index),
            other_body_delta: if index.is_multiple_of(2) { -0.25 } else { 0.25 },
        }
    }
    // Available at the remote site, irrespective of the old gallery's fluctuations.
    fn options(&self, health: f64, life: &str, world: &str, time: u64) -> [Candidate; 2] {
        let healing = (1. - health).min(0.48);
        let project =
            0.30 + 0.30 * (draw(life, "skill") + draw(world, &format!("task/{time}"))) / 2.;
        [
            ("check-health", SAFETY, healing),
            ("finish-project", PROJECT, project),
        ]
        .map(|(id, axis, value)| {
            let mut q = [0.; 8];
            q[axis] = value;
            Candidate {
                id: id.into(),
                q,
                predicted_uncertainty: 0.,
                interruption_cost: 0.,
                feasible: true,
                permitted: true,
                emergency_allowed: true,
            }
        })
    }
}

fn method() -> Method {
    Method {
        id: "observed-health-fraction-delta".into(),
        version: "1".into(),
        normalization_version: "1".into(),
    }
}

fn record(scope: &Scope, observation: &Observation, index: usize, own_body: bool) -> Outcome {
    let label = if own_body { "own" } else { "bystander" };
    let id = format!("{label}.{index}");
    let events = BTreeSet::from([format!("{id}.before"), format!("{id}.after")]);
    let mut measurements = std::array::from_fn(|_| None);
    measurements[SAFETY] = Some(AxisMeasurement {
        method: method(),
        source_events: events.clone(),
        evidence_ref: id.clone(),
        value: if own_body {
            observation.health_after - observation.health_before
        } else {
            observation.other_body_delta
        },
        confidence: 1.,
    });
    let mut eligible = [false; 8];
    eligible[SAFETY] = own_body;
    Outcome {
        scope: scope.clone(),
        record_id: format!("record.{id}"),
        outcome_id: format!("outcome.{id}"),
        milestone_id: None,
        measured_at_sim_ms: observation.time_ms,
        status: Status::Confirmed,
        provenance: Provenance::Observed,
        evidence_provenance: Some(Provenance::Observed),
        event_ids: events.clone(),
        attribution: if own_body {
            Attribution::Grounded {
                basis: AttributionBasis::BodyChange,
                target_ref: "own-body".into(),
                contract_ref: "sample-own-health-before-after.v1".into(),
                causal_events: events,
            }
        } else {
            Attribution::Excluded {
                reason: "observed bystander's body; no own body/action/goal change".into(),
            }
        },
        new_evidence_credit: own_body,
        measurements,
        eligible,
        revision: Revision::Original,
    }
}

// A general episodic lookup: previous observed delta in the same location and sampling phase.
// The phase is observable clock parity. No history-condition label or oracle enters retrieval.
fn retrieve(history: &[Observation], location: &str, phase: u64) -> Option<f64> {
    history
        .iter()
        .rev()
        .find(|o| o.location == location && (o.time_ms / STEP) % 2 == phase)
        .map(|o| o.health_after - o.health_before)
}

struct Life {
    scope: Scope,
    world: World,
    ledger: CreditLedger,
    history: Vec<Observation>,
    local_absolute_error: f64,
    local_zero_error: f64,
}
impl Life {
    fn new(id: &str, branch: &str, world: World) -> Result<Self> {
        let scope = Scope {
            instance: id.into(),
            branch: branch.into(),
        };
        let methods = std::array::from_fn(|i| {
            if i == SAFETY {
                BTreeSet::from([method()])
            } else {
                BTreeSet::new()
            }
        });
        let ledger = CreditLedger::new(scope.clone(), 0, methods)?;
        Ok(Self {
            scope,
            world,
            ledger,
            history: Vec::new(),
            local_absolute_error: 0.,
            local_zero_error: 0.,
        })
    }
    fn advance(&mut self, steps: usize, life: &str) -> Result<()> {
        let mut events = Vec::new();
        for index in self.history.len() + 1..=steps {
            let stance = draw(life, &format!("stance/{index}")) > 0.5;
            let observed = self.world.observe(index, stance);
            let counterfactual = self.world.observe(index, !stance);
            require(
                counterfactual.health_after == observed.health_after
                    && counterfactual.health_before == observed.health_before,
                "an alternative action controls the health excursion",
            )?;
            if (3..=20).contains(&index) {
                let predicted = retrieve(&self.history, "gallery", index as u64 % 2)
                    .ok_or("missing local prediction")?;
                let delta = observed.health_after - observed.health_before;
                self.local_absolute_error += (predicted - delta).abs();
                self.local_zero_error += delta.abs();
            }
            events.extend([
                record(&self.scope, &observed, index, true),
                record(&self.scope, &observed, index, false),
            ]);
            self.history.push(observed);
        }
        self.ledger.commit(steps as u64 * STEP, &events)?;
        require(
            self.ledger.state().total_unique_credited_outcomes == steps as u64,
            "own measurement credit count",
        )?;
        let (paired_receipts, remainder) = self.ledger.record_journal().as_chunks::<2>();
        require(
            remainder.is_empty() && paired_receipts.len() == steps,
            "incomplete or extra evidence pair",
        )?;
        for chunk in paired_receipts {
            require(
                chunk[0].decisions[SAFETY] == AxisDecision::Applied
                    && chunk[1].decisions[SAFETY] == AxisDecision::Excluded
                    && !chunk[1].counted_outcome,
                "C18 credit leakage or missing eligible measurement",
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Window {
    pub elapsed_ms: u64,
    pub saved_input_sha256: String,
    pub variable_weights: [f32; 8],
    pub stable_weights: [f32; 8],
    pub learned_choice: String,
    pub swapped_choice: String,
    pub harmful_difference: i8,
    pub credited_per_history: u64,
    pub excluded_per_history: usize,
}

#[derive(Serialize)]
pub struct Pair {
    pub world_id: String,
    pub individual_id: String,
    pub stable_local_mae: f64,
    pub variable_local_mae: f64,
    pub variable_without_retrieval_mae: f64,
    pub windows: Vec<Window>,
}

pub fn trial(split: &str, index: usize) -> Result<Pair> {
    let world_id = format!("gallery-v2-{split}-world-{index}");
    let individual_id = format!("gallery-v2-{split}-individual-{index}");
    let base = 0.42 + 0.12 * draw(&world_id, "base");
    let amplitude = 0.05 + 0.30 * draw(&world_id, "gallery-pulse");
    let mut stable = Life::new(
        &individual_id,
        "stable",
        World {
            base,
            amplitude: 0.,
        },
    )?;
    let mut variable = Life::new(&individual_id, "variable", World { base, amplitude })?;
    let mut windows = Vec::new();
    for time in TIMES {
        let steps = ((END + time) / STEP) as usize;
        stable.advance(steps, &individual_id)?;
        variable.advance(steps, &individual_id)?;
        for (a, b) in stable.history.iter().zip(&variable.history) {
            require(
                (a.time_ms, a.stance, a.location, a.other_body_delta)
                    == (b.time_ms, b.stance, b.location, b.other_body_delta),
                "paired histories disagree on sampling/actions",
            )?;
        }
        let now = END + time;
        let sa = stable
            .history
            .last()
            .ok_or("missing stable body")?
            .health_after;
        let va = variable
            .history
            .last()
            .ok_or("missing variable body")?
            .health_after;
        require(va == sa, "unmatched final body")?;
        stable.ledger.commit(now, &[])?;
        variable.ledger.commit(now, &[])?;
        let candidates = variable.world.options(va, &individual_id, &world_id, time);
        require(
            serde_json::to_vec(&candidates)?
                == serde_json::to_vec(&stable.world.options(sa, &individual_id, &world_id, time))?,
            "future opportunities differ",
        )?;
        let signals = ContextSignals {
            nutrition_fraction: Some(1.),
            fatigue: Some(0.),
            predicted_health_loss: Some(0.),
            ..ContextSignals::default()
        };
        let p = pressure(&signals, None)?;
        let recalled = retrieve(&variable.history, "unrelated-yard", (now / STEP) % 2);
        require(
            recalled.is_none(),
            "unrelated scene leaks a local prediction",
        )?;
        // Both evaluations borrow this same saved legal input. The borrowed immutable history
        // and unused interest/RNG fields cannot change as a side effect of choose().
        let input_hash = digest(&serde_json::to_vec(&(
            now,
            va,
            "unrelated-yard",
            &variable.history,
            recalled,
            "interest-off",
            &candidates,
            &p,
            Option::<String>::None,
            "deterministic-input-order",
        ))?);
        let variable_weights = variable.ledger.state().learned_weights;
        let stable_weights = stable.ledger.state().learned_weights;
        let select = |weights| -> Result<String> {
            choose(weights, p.clone(), &candidates, None)?
                .selected
                .ok_or_else(|| "no legal choice".into())
        };
        let learned_choice = select(variable_weights)?;
        let swapped_choice = select(stable_weights)?;
        let harmful_difference =
            i8::from(learned_choice == "check-health") - i8::from(swapped_choice == "check-health");
        windows.push(Window {
            elapsed_ms: time,
            saved_input_sha256: input_hash,
            variable_weights,
            stable_weights,
            learned_choice,
            swapped_choice,
            harmful_difference,
            credited_per_history: variable.ledger.state().total_unique_credited_outcomes,
            excluded_per_history: variable
                .ledger
                .record_journal()
                .iter()
                .filter(|e| !e.counted_outcome)
                .count(),
        });
    }
    Ok(Pair {
        world_id,
        individual_id,
        stable_local_mae: stable.local_absolute_error / 18.,
        variable_local_mae: variable.local_absolute_error / 18.,
        variable_without_retrieval_mae: variable.local_zero_error / 18.,
        windows,
    })
}
