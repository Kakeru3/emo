use std::collections::BTreeSet;
use value_formation::{UNIFORM_WEIGHTS, choice::*, ledger::*, meaning::*};

fn key(target: &str, version: &str) -> TargetContext {
    TargetContext {
        target: target.into(),
        context: Context {
            id: "shared-work".into(),
            version: version.into(),
        },
    }
}
fn rule(axis: usize, key: TargetContext) -> BindingRule {
    BindingRule {
        attribution_target: "joint-action".into(),
        contract_ref: "preassigned".into(),
        axis,
        destination: key,
    }
}
fn method() -> Method {
    Method {
        id: "delta".into(),
        version: "v1".into(),
        normalization_version: "n1".into(),
    }
}
fn scope() -> Scope {
    Scope {
        instance: "actor".into(),
        branch: "history".into(),
    }
}
fn core(rules: Vec<BindingRule>) -> ReferenceCore {
    let methods = std::array::from_fn(|_| BTreeSet::from([method()]));
    ReferenceCore::new(
        CreditLedger::new(scope(), 100, methods).unwrap(),
        rules.into_iter().collect(),
    )
    .unwrap()
}
fn outcome(id: usize, axis: usize, value: f64, c: f64) -> Outcome {
    let events = BTreeSet::from([format!("e{id}")]);
    let mut measurements = std::array::from_fn(|_| None);
    measurements[axis] = Some(AxisMeasurement {
        method: method(),
        source_events: events.clone(),
        evidence_ref: format!("m{id}"),
        value,
        confidence: c,
    });
    let mut eligible = [false; 8];
    eligible[axis] = true;
    Outcome {
        scope: scope(),
        record_id: format!("r{id}"),
        outcome_id: format!("o{id}"),
        milestone_id: None,
        measured_at_sim_ms: 100,
        status: Status::Confirmed,
        provenance: Provenance::Observed,
        evidence_provenance: Some(Provenance::Observed),
        event_ids: events.clone(),
        attribution: Attribution::Grounded {
            basis: AttributionBasis::ActionConsequence,
            target_ref: "joint-action".into(),
            contract_ref: "preassigned".into(),
            causal_events: events,
        },
        new_evidence_credit: true,
        measurements,
        eligible,
        revision: Revision::Original,
    }
}
fn binding(id: usize, axis: usize, destination: TargetContext) -> Binding {
    Binding {
        record_id: format!("r{id}"),
        axis,
        destination,
        episode_ref: format!("episode{id}"),
        episode_events: BTreeSet::from([format!("e{id}")]),
    }
}
fn candidate(id: &str, q: [f64; 8]) -> Candidate {
    Candidate {
        id: id.into(),
        q,
        predicted_uncertainty: 0.,
        interruption_cost: 0.,
        feasible: true,
        permitted: true,
        emergency_allowed: true,
    }
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} vs {b}");
}

#[test]
fn signed_meaning_is_ordered_and_shared_grounding_preserves_one_global_credit() {
    let person = key("person", "1");
    let place = key("place", "1");
    let mut core = core(vec![
        rule(4, person.clone()),
        rule(4, place.clone()),
        rule(0, person.clone()),
    ]);
    let signals = ContextSignals {
        interaction_opportunity: Some(1.),
        approach_pull: Some(0.),
        ..Default::default()
    };
    let active = [person.target.clone(), place.target.clone()];
    let scene = || Scene {
        context: &person.context,
        relevant_targets: &active,
        signals: &signals,
        candidates: &[],
        incumbent: None,
    };
    let a = binding(1, 4, person.clone());
    let first = core
        .commit(
            110,
            &[outcome(1, 4, 0.8, 0.5)],
            &[a.clone(), binding(1, 4, place.clone()), a.clone()],
            scene(),
        )
        .unwrap();
    assert!(first.choice.pressure.missing_terms[4].contains(&"relationship_prediction"));
    assert_eq!(core.ledger().state().total_unique_credited_outcomes, 1);
    let before = core.significance(&place).unwrap().clone();
    near(before.predicted_outcome[4], 0.02);
    near(before.confidence_by_axis[4], 0.025);
    assert_eq!(before.evidence_count_by_axis, [0, 0, 0, 0, 1, 0, 0, 0]);
    let second = core
        .commit(
            120,
            &[outcome(2, 4, -1., 1.), outcome(3, 0, 0., 0.5)],
            &[
                binding(3, 0, person.clone()),
                binding(2, 4, person.clone()),
                a,
            ],
            scene(),
        )
        .unwrap();
    near(second.choice.pressure.values[4], 0.02 * 0.025 - 0.25);
    near(
        core.ledger().state().history_salience[4],
        0.95 * 0.02 + 0.05,
    );
    let record = core.significance(&person).unwrap();
    near(record.predicted_outcome[4], 0.95 * 0.02 - 0.05);
    near(record.confidence_by_axis[4], 0.95 * 0.025 + 0.05);
    assert_eq!(record.evidence_count_by_axis, [1, 0, 0, 0, 2, 0, 0, 0]);
    assert!(record.observed_axis_mask[0]);
    assert!(!record.observed_axis_mask[1]);
    assert_eq!(record.grounding[0].canonical, "o1");
    assert_eq!(
        record.grounding[0].episode_refs,
        BTreeSet::from(["episode1".into()])
    );
    assert_eq!(&before, core.significance(&place).unwrap());
    assert!(core.significance(&key("person", "2")).is_none());
    let old_ledger = core.ledger().clone();
    let forecast = FutureAffordance {
        id: "work-together".into(),
        predicted_availability_delta: 0.5,
        confidence: 0.7,
        grounded_outcomes: BTreeSet::from(["o1".into()]),
        evidence_refs: BTreeSet::from(["episode1".into()]),
    };
    assert_eq!(forecast.epistemic_status(), "predicted_not_observed");
    assert!(!forecast.extra_reward_credit());
    core.record_forecast(&person, forecast.clone()).unwrap();
    let mut invalid = forecast;
    invalid.evidence_refs = BTreeSet::from(["imagined".into()]);
    assert!(core.record_forecast(&person, invalid).is_err());
    assert_eq!(&old_ledger, core.ledger());
}

#[test]
fn unregistered_or_unobserved_bindings_abort_the_entire_commit() {
    let person = key("person", "1");
    let mut core = core(vec![rule(4, person.clone())]);
    let signals = ContextSignals::default();
    let scene = || Scene {
        context: &person.context,
        relevant_targets: &[],
        signals: &signals,
        candidates: &[],
        incumbent: None,
    };
    for b in [
        binding(1, 4, key("person", "2")),
        binding(1, 5, person.clone()),
        binding(2, 4, person.clone()),
        Binding {
            episode_events: BTreeSet::from(["other-event".into()]),
            ..binding(1, 4, person.clone())
        },
    ] {
        let before = core.clone();
        assert!(
            core.commit(110, &[outcome(1, 4, 1., 1.)], &[b], scene())
                .is_err()
        );
        assert_eq!(before, core);
    }
    let mut no_credit = outcome(1, 4, 1., 1.);
    no_credit.new_evidence_credit = false;
    assert!(
        core.commit(110, &[no_credit], &[binding(1, 4, person.clone())], scene())
            .is_err()
    );
    assert_eq!(core.ledger().state().total_unique_credited_outcomes, 0);
}

#[test]
fn every_pressure_axis_matches_analytic_values_and_reports_partial_missingness() {
    let s = ContextSignals {
        nutrition_fraction: None,
        fatigue: Some(0.5),
        predicted_health_loss: Some(1.),
        skill_goal_priority: Some(0.5),
        mastery_opportunity: Some(1.),
        heldout_improvement: Some(0.),
        load: Some(1.),
        interaction_opportunity: Some(0.5),
        approach_pull: Some(0.4),
        obligation_gap: Some(0.75),
        commitment_urgency: Some(1.),
        goal_disruption: Some(0.),
        lost_options: None,
        project_urgency: Some(0.25),
        project_block: Some(0.5),
    };
    let p = pressure(&s, Some(0.6)).unwrap();
    for (actual, expected) in p
        .values
        .into_iter()
        .zip([0., 1., 0.5, -0.5, 0.45, 1., -0.25, 0.5])
    {
        near(actual, expected);
    }
    assert_eq!(p.missing_terms[0], ["nutrition_fraction"]);
    assert_eq!(p.missing_terms[6], ["lost_options"]);
    assert!(p.missing_terms[4].is_empty());
    let s = ContextSignals {
        nutrition_fraction: Some(0.4),
        fatigue: None,
        ..Default::default()
    };
    near(pressure(&s, None).unwrap().values[0], 0.1);
    assert!(
        pressure(
            &ContextSignals {
                load: Some(f64::NAN),
                ..Default::default()
            },
            None
        )
        .is_err()
    );
}

#[test]
fn normalized_scores_obey_costs_feasibility_and_exact_switch_boundary() {
    let flat = Pressure {
        values: [0.; 8],
        missing_terms: Default::default(),
    };
    let old = candidate("old", [0.; 8]);
    let mut alt = candidate("new", [0.; 8]);
    alt.q[0] = 0.4;
    let rank = |other: Candidate| {
        choose(
            UNIFORM_WEIGHTS,
            flat.clone(),
            &[old.clone(), other],
            Some("old"),
        )
        .unwrap()
    };
    assert_eq!(rank(alt.clone()).selected.as_deref(), Some("new"));
    alt.q[0] = 0.39999;
    assert_eq!(rank(alt.clone()).selected.as_deref(), Some("old"));
    alt.q = [1.; 8];
    alt.predicted_uncertainty = 0.3;
    alt.interruption_cost = 0.4;
    near(rank(alt.clone()).ranking[0].score, 1. - 0.03 - 0.032);
    for i in 0..3 {
        let mut forbidden = alt.clone();
        match i {
            0 => forbidden.feasible = false,
            1 => forbidden.permitted = false,
            _ => forbidden.emergency_allowed = false,
        }
        let r = rank(forbidden);
        assert_eq!(r.selected.as_deref(), Some("old"));
        assert!(!r.ranking[0].admissible);
    }
    let p = Pressure {
        values: [1., 0., 0., 0., 0., 0., 0., 0.],
        missing_terms: Default::default(),
    };
    let weighted = choose(UNIFORM_WEIGHTS, p, &[], None).unwrap();
    near(weighted.current_weights[0], 1f64.exp() / (7. + 1f64.exp()));
    near(weighted.current_weights.iter().sum(), 1.);
    assert_eq!(weighted.selected, None);
    assert!(choose([0.2; 8], flat.clone(), &[], None).is_err());
    alt.q[3] = f64::INFINITY;
    assert!(choose(UNIFORM_WEIGHTS, flat, &[alt], None).is_err());
}

#[test]
fn historical_credit_changes_fixed_ranking_only_after_the_gate_commit() {
    let mut core = core(vec![]);
    let context = key("test", "1").context;
    let signals = ContextSignals::default();
    let mut a = candidate("safety", [0.; 8]);
    a.q[1] = 1.;
    let mut b = candidate("body", [0.; 8]);
    b.q[0] = 0.98;
    let choices = [a, b];
    let scene = || Scene {
        context: &context,
        relevant_targets: &[],
        signals: &signals,
        candidates: &choices,
        incumbent: None,
    };
    let outcomes: Vec<_> = (0..20).map(|i| outcome(i, 0, -1., 1.)).collect();
    core.commit(600099, &outcomes, &[], scene()).unwrap();
    let gate = core.commit(600100, &[], &[], scene()).unwrap();
    let next = core.commit(600101, &[], &[], scene()).unwrap();
    let fixed = choose(
        UNIFORM_WEIGHTS,
        next.choice.pressure.clone(),
        &choices,
        None,
    )
    .unwrap();
    assert_eq!(gate.choice.selected.as_deref(), Some("safety"));
    assert_eq!(fixed.selected, gate.choice.selected);
    assert_eq!(fixed.ranking, gate.choice.ranking);
    assert_eq!(next.choice.selected.as_deref(), Some("body"));
    assert_eq!(gate.choice.previous_weights, UNIFORM_WEIGHTS);
    assert_eq!(
        next.choice.previous_weights,
        core.ledger().weight_journal()[0].update.after
    );
    assert_eq!(gate.input_revision + 1, next.input_revision);
    assert_eq!(gate.choice.pressure, next.choice.pressure);
}

#[test]
fn constant_predictions_preserve_exact_margin_and_its_neighbors_at_different_baselines() {
    let m = 0.05_f64;
    for p in [[0.; 8], [1., 0.3, -0.45, 0.5, 0.1, -0.25, 0.75, 0.8]] {
        let pressure = Pressure {
            values: p,
            missing_terms: Default::default(),
        };
        for (old_value, challenger, switches) in [
            (0., m.next_down(), false),
            (0., m, true),
            (0., m.next_up(), true),
            (m, (2. * m).next_down(), false),
            (m, 2. * m, true),
            (m, (2. * m).next_up(), true),
            (1e-18, m, false),
            (-1e-18, m, true),
        ] {
            let old = candidate("old", [old_value; 8]);
            let alt = candidate("new", [challenger; 8]);
            let trace = choose(
                UNIFORM_WEIGHTS,
                pressure.clone(),
                &[old.clone(), alt.clone()],
                Some("old"),
            )
            .unwrap();
            assert_eq!(trace.ranking[0].score, challenger);
            assert_eq!(
                trace.selected.as_deref(),
                Some(if switches { "new" } else { "old" })
            );
            // Equal nonzero penalties cancel even when storing the two
            // absolute scores rounds away part of their difference.
            let with_cost = [old, alt].map(|mut c| {
                c.predicted_uncertainty = 0.77;
                c.interruption_cost = 0.83;
                c
            });
            let under_cost =
                choose(UNIFORM_WEIGHTS, pressure.clone(), &with_cost, Some("old")).unwrap();
            assert_eq!(trace.selected, under_cost.selected);
        }
    }
}

#[test]
fn signed_mixed_utilities_costs_and_rankings_use_the_same_exact_order() {
    let flat = Pressure {
        values: [0.; 8],
        missing_terms: Default::default(),
    };
    let old = candidate("old", [0.; 8]);
    for positive_axis in 0..8 {
        let negative_axis = (positive_axis + 5) % 8;
        for (negative, switches) in [
            ((-0.6_f64).next_down(), false),
            (-0.6, true),
            ((-0.6_f64).next_up(), true),
        ] {
            let mut alt = candidate("alt", [0.; 8]);
            alt.q[positive_axis] = 1.;
            alt.q[negative_axis] = negative;
            let trace = choose(
                UNIFORM_WEIGHTS,
                flat.clone(),
                &[old.clone(), alt.clone()],
                Some("old"),
            )
            .unwrap();
            assert_eq!(
                trace.selected.as_deref(),
                Some(if switches { "alt" } else { "old" })
            );
            if negative == -0.6 {
                assert_eq!(trace.ranking[0].score, 0.05);
                alt.interruption_cost = 1e-20;
                let with_cost = choose(
                    UNIFORM_WEIGHTS,
                    flat.clone(),
                    &[old.clone(), alt],
                    Some("old"),
                )
                .unwrap();
                assert_eq!(with_cost.ranking[0].score, 0.05);
                assert_eq!(with_cost.selected.as_deref(), Some("old"));
            }
        }
    }
    let mut worse = candidate("first", [0.5; 8]);
    worse.predicted_uncertainty = 1e-25;
    let better = candidate("second", [0.5; 8]);
    let ordered = choose(UNIFORM_WEIGHTS, flat, &[worse, better], None).unwrap();
    assert_eq!(ordered.ranking[0].score, ordered.ranking[1].score);
    assert_eq!(ordered.selected.as_deref(), Some("second"));
}
