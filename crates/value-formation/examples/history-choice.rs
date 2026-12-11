//! Fixed-candidate intervention driven by the real in-memory credit transition.

use std::{collections::BTreeSet, env, error::Error};
use value_formation::{UNIFORM_WEIGHTS, choice::*, ledger::*, meaning::*};

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let value = match args.next().as_deref() {
        Some("--help") => {
            println!("Usage: history-choice [signed-body-outcome between -1 and 1]");
            return Ok(());
        }
        Some(v) => v.parse::<f64>()?,
        None => -1.0,
    };
    if !(-1.0..=1.0).contains(&value) || args.next().is_some() {
        return Err("expected one signed body outcome in [-1, 1]".into());
    }
    let scope = Scope {
        instance: "reference".into(),
        branch: "synthetic".into(),
    };
    let method = Method {
        id: "body-delta".into(),
        version: "1".into(),
        normalization_version: "1".into(),
    };
    let methods = std::array::from_fn(|_| BTreeSet::from([method.clone()]));
    let ledger = CreditLedger::new(scope.clone(), 0, methods)?;
    let context = Context {
        id: "recovery".into(),
        version: "1".into(),
    };
    let destination = TargetContext {
        target: "shelter".into(),
        context: context.clone(),
    };
    let rule = BindingRule {
        attribution_target: "body".into(),
        contract_ref: "observed-change".into(),
        axis: 0,
        destination: destination.clone(),
    };
    let mut core = ReferenceCore::new(ledger, BTreeSet::from([rule]))?;
    let candidates: Vec<_> = [("recover", 0, 0.98), ("avoid-loss", 1, 1.0)]
        .into_iter()
        .map(|(id, i, v)| {
            let mut q = [0.; 8];
            q[i] = v;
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
        .collect();
    let signals = ContextSignals::default();
    let targets = [destination.target.clone()];
    let scene = || Scene {
        context: &context,
        relevant_targets: &targets,
        signals: &signals,
        candidates: &candidates,
        incumbent: None,
    };
    let mut outcomes = Vec::new();
    let mut bindings = Vec::new();
    for i in 0..20 {
        let id = format!("record-{i}");
        let events = BTreeSet::from([format!("event-{i}")]);
        let mut measurements = std::array::from_fn(|_| None);
        measurements[0] = Some(AxisMeasurement {
            method: method.clone(),
            source_events: events.clone(),
            evidence_ref: format!("measurement-{i}"),
            value,
            confidence: 1.,
        });
        let mut eligible = [false; 8];
        eligible[0] = true;
        outcomes.push(Outcome {
            scope: scope.clone(),
            record_id: id.clone(),
            outcome_id: format!("outcome-{i}"),
            milestone_id: None,
            measured_at_sim_ms: 100 * i,
            status: Status::Confirmed,
            provenance: Provenance::Observed,
            evidence_provenance: Some(Provenance::Observed),
            event_ids: events.clone(),
            attribution: Attribution::Grounded {
                basis: AttributionBasis::BodyChange,
                target_ref: "body".into(),
                contract_ref: "observed-change".into(),
                causal_events: events.clone(),
            },
            new_evidence_credit: true,
            measurements,
            eligible,
            revision: Revision::Original,
        });
        bindings.push(Binding {
            record_id: id,
            axis: 0,
            destination: destination.clone(),
            episode_ref: format!("episode-{i}"),
            episode_events: events,
        });
    }
    let before = core.commit(599999, &outcomes, &bindings, scene())?;
    let gate = core.commit(600000, &[], &[], scene())?;
    let after = core.commit(600001, &[], &[], scene())?;
    let control = choose(
        UNIFORM_WEIGHTS,
        after.choice.pressure.clone(),
        &candidates,
        None,
    )?;
    println!("mode=REFERENCE_ONLY   affected_axis=body_balance");
    for (label, c) in [
        ("before gate", &before.choice),
        ("gate commit", &gate.choice),
        ("following commit", &after.choice),
        ("uniform control", &control),
    ] {
        println!(
            "{label}: selected={}  previous_body_weight={:.8}  scores={:?}",
            c.selected.as_deref().unwrap_or("none"),
            c.previous_weights[0],
            c.ranking
                .iter()
                .map(|s| (s.id.as_str(), s.score))
                .collect::<Vec<_>>()
        );
    }
    let meaning = core
        .significance(&destination)
        .ok_or("missing synthetic target context")?;
    println!(
        "credited={}  signed_prediction={:.8}  confidence={:.8}  unsigned_salience={:.8}",
        core.ledger().state().total_unique_credited_outcomes,
        meaning.predicted_outcome[0],
        meaning.confidence_by_axis[0],
        core.ledger().state().history_salience[0]
    );
    Ok(())
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
