use super::*;
fn evaluate(a: Alternatives) -> State {
    let mut c = blank(1);
    c.alternatives = Some(a);
    engine().advance(c).unwrap().clone()
}
#[test]
fn ac2_roles_feasibility_and_unavailable_reference() {
    let mut a = options(1);
    for (id, mean) in [("high", 1.), ("low", -1.), ("unsafe", 0.99)] {
        let mut excluded = candidate(id, Role::Engage, [mean; 8]);
        match id {
            "high" => excluded.feasible = false,
            "low" => excluded.permitted = false,
            _ => excluded.emergency_allowed = false,
        }
        a.candidates.push(excluded);
    }
    let s = evaluate(a.clone());
    let p = &s.audit.prospects;
    assert_eq!(
        p.utilities.iter().map(|u| u.u).collect::<Vec<_>>(),
        [Some(-0.5), Some(0.25), Some(0.5), None, None, None]
    );
    assert_eq!(p.impact, Some(0.5));
    let v = s.projection.current.values;
    assert_eq!(
        [
            v.anticipated_gain,
            v.anticipated_loss,
            v.controllability,
            v.uncertainty,
            v.approach_pull,
            v.avoidance_pull
        ],
        [0.375, 0.125, 0.375, 0.25, 0.375, 0.5]
    );
    assert!(s.projection.current.input_missing_mask.relevance);
    assert_eq!(s.projection.current.source_forecast_payload_ids.len(), 3);
    a.incumbent = Some("low".into());
    let v = evaluate(a.clone()).projection.current;
    assert!(v.input_missing_mask.anticipated_loss);
    assert_eq!(v.values.uncertainty, 1.);
    a.incumbent = None;
    a.candidates.truncate(1);
    let b = evaluate(a.clone()).projection.current;
    assert_eq!(b.values.anticipated_loss, 0.5);
    assert_eq!(b.values.controllability, 0.);
    assert_eq!(b.confidence.approach_pull, 0.);
    assert!(b.input_missing_mask.avoidance_pull && b.input_missing_mask.controllability);
    a.candidates.clear();
    let empty = evaluate(a).projection.current;
    assert_eq!(empty.values.uncertainty, 1.);
    assert_eq!(empty.confidence.uncertainty, 0.);
    assert_eq!(empty.values.obligation_gap, 0.);
    assert!(!empty.input_missing_mask.obligation_gap);
    let mut a = options(1);
    a.candidates[0].role = Role::Other;
    let v = evaluate(a).projection.current;
    assert_eq!(v.values.controllability, 0.375);
    assert!(v.input_missing_mask.approach_pull);
    assert!(v.input_missing_mask.relevance);
}
#[test]
fn ac2_mask_intersections_sigma_and_known_zero() {
    let mut a = options(1);
    a.candidates[1].axes[3] = Axis::Missing(Missing::Input);
    let mismatch = evaluate(a.clone());
    assert!(!mismatch.audit.prospects.utilities[1].comparable);
    let v = mismatch.projection.current;
    assert_eq!(v.values.anticipated_gain, 0.375);
    assert_eq!(v.values.uncertainty, 0.375);
    assert_eq!(v.confidence.anticipated_gain, 0.875);
    assert!(v.input_missing_mask.approach_pull);
    assert_eq!(v.values.approach_pull, 0.);
    assert_eq!(v.values.controllability, 0.3125);
    a.candidates[0].axes[3] = Axis::Missing(Missing::NotApplicable);
    a.candidates[2].axes[7] = Axis::Missing(Missing::OutOfDistribution);
    a.candidates[1].axes[7] = Axis::SyntheticControl {
        mean: 0.,
        uncertainty: 0.125,
    };
    let equal = evaluate(a.clone());
    assert_eq!(equal.audit.prospects.sigma, Some(0.125));
    assert_eq!(equal.projection.current.values.uncertainty, 0.625);
    assert_eq!(
        equal.projection.current.values.approach_pull,
        (0.25 + 7. / 16.) / 2.
    );
    assert_eq!(equal.projection.current.values.avoidance_pull, 0.);
    assert!(equal.audit.next.approach_pull.is_none());
    for n in 0..=8 {
        let mut x = options(1);
        for v in &mut x.candidates[1].axes[..n] {
            *v = Axis::Missing(Missing::Unqualified);
        }
        let v = evaluate(x).projection.current;
        close(
            v.values.anticipated_gain,
            MEANS[n..].iter().map(|m| f64::from(m.max(0.)) / 8.).sum(),
        );
        close(v.confidence.anticipated_gain, (8 - n) as f64 / 8.);
        close(v.values.uncertainty, (0.25 + n as f64 / 8.).min(1.));
        assert_eq!(v.input_missing_mask.anticipated_gain, n > 0);
    }
    a.candidates[1].axes = axes([0.; 8]);
    let observed = evaluate(a).projection.current;
    assert!(!observed.input_missing_mask.anticipated_gain);
    assert_eq!(observed.values.anticipated_gain, 0.);
}

#[test]
fn ac3_role_only_intervention_reaches_pressure_then_appraisal() {
    fn branch(swap: bool) -> Vec<State> {
        let mut a = engine();
        (1..=3)
            .map(|t| {
                let mut c = blank(t);
                let mut choices = options(t);
                if t == 1 && swap {
                    choices.candidates[1].role = Role::Distance;
                    choices.candidates[2].role = Role::Engage;
                }
                c.alternatives = Some(choices);
                a.advance(c).unwrap().clone()
            })
            .collect()
    }
    let left = branch(false);
    let right = branch(true);
    assert_eq!(left[0].weights, right[0].weights);
    let first = left[0].projection.current.values;
    let swapped = right[0].projection.current.values;
    assert_eq!(first.approach_pull, swapped.avoidance_pull);
    assert_eq!(first.avoidance_pull, swapped.approach_pull);
    assert_eq!(left[1].projection.current, right[1].projection.current);
    let p = |s: &State| s.audit.weights.as_ref().unwrap().pressure[4];
    assert_eq!((p(&left[1]), p(&right[1])), (0.125, 0.25));
    assert_ne!(left[1].weights, right[1].weights);
    assert_ne!(
        left[2].projection.current.values.anticipated_gain,
        right[2].projection.current.values.anticipated_gain
    );
    assert_eq!(left[2].weights, right[2].weights);
    assert!(left.iter().all(|s| s.issued.is_empty()));
}

#[test]
fn ac4_progress_needs_a_new_cause_identical_terms_and_a_deadline() {
    let mut a = engine();
    let mut c = blank(1);
    c.goals.push(goal(1, 0.875, None));
    a.advance(c).unwrap();
    for id in 0..11 {
        let mut c = blank(2);
        c.observations.push(event(2, 1));
        let mut g = goal(2, 0.375, Some(1));
        let expected = match id {
            0 => GoalStatus::Compared,
            1 => {
                g.terms.revision += 1;
                GoalStatus::TermsChanged
            }
            2 => {
                g.terms.success.push('z');
                GoalStatus::TermsChanged
            }
            3 => {
                g.terms.deadline.as_mut().unwrap().time_basis = Basis::AiLogical;
                GoalStatus::TermsChanged
            }
            4 => {
                g.terms.deadline.as_mut().unwrap().due_ms += 1;
                GoalStatus::TermsChanged
            }
            5 => {
                g.target = None;
                GoalStatus::Unrelated
            }
            6 => {
                g.prediction = None;
                GoalStatus::MissingPrediction
            }
            7 => {
                c.observations[0].occurred = time(0);
                GoalStatus::PredatesForecast
            }
            8 => {
                g.cause_event = None;
                GoalStatus::NoEvent
            }
            9 => {
                g.prediction.as_mut().unwrap().probability = 1.;
                GoalStatus::Compared
            }
            _ => {
                g.terms.id = "else".into();
                GoalStatus::NoBefore
            }
        };
        if let Some(p) = &mut g.prediction {
            p.terms = g.terms.clone();
        }
        c.goals.push(g);
        let mut branch = a.clone();
        let s = branch.advance(c).unwrap();
        assert_eq!(s.audit.progress[0].status, expected);
        assert_eq!(
            s.projection.current.values.progress_block,
            if id == 0 { 0.375 } else { 0. }
        );
        assert_eq!(
            s.projection.current.input_missing_mask.progress_block,
            expected != GoalStatus::Compared
        );
    }
    let mut b = engine();
    for t in 1..=2 {
        let mut c = blank(t);
        c.observations.push(event(t, t));
        let mut g = goal(t, 1. / t as f32, Some(t));
        g.terms.deadline = None;
        g.prediction.as_mut().unwrap().terms.deadline = None;
        c.goals.push(g);
        b.advance(c).unwrap();
    }
    assert_eq!(b.state().audit.progress[0].status, GoalStatus::NoDeadline);
    let mut stale = blank(3);
    stale.observations.push(event(2, 2));
    stale.goals.push(goal(3, 0., Some(2)));
    reject(&mut b, stale, Error::Evidence);
}
#[test]
fn ac4_maximum_per_event_project_filter_and_partial_overlap() {
    let mut a = engine();
    for t in 1..=2 {
        let mut c = blank(t);
        if t == 2 {
            c.observations = vec![event(2, 1), event(2, 2)];
        }
        for (i, p) in [0.75, 0., 0.5].into_iter().enumerate() {
            let mut g = goal(
                t,
                if t == 1 { 1. } else { p },
                (t == 2).then_some(if i < 2 { 1 } else { 2 }),
            );
            g.project = i != 1;
            g.terms.id = format!("g{i}");
            g.prediction = Some(completion(t, &g.terms, if t == 1 { 1. } else { p }));
            c.goals.push(g);
        }
        let mut other = goal(t, 0., None);
        other.target = None;
        c.goals.push(other);
        a.advance(c).unwrap();
    }
    let s = a.state();
    assert_eq!(s.projection.current.values.progress_block, 0.75);
    assert_eq!(s.audit.impulse[5], 1.125);
    assert_eq!(s.audit.next.project_block, Some(0.375));
    assert_eq!(s.audit.prospects.overlap, Some(0.75));
    assert!(s.projection.current.input_missing_mask.relevance);
    assert_eq!(
        a.advance(blank(3))
            .unwrap()
            .audit
            .weights
            .as_ref()
            .unwrap()
            .pressure[7],
        0.125
    );
}

#[test]
fn ac4_commitment_clocks_unknowns_urgency_and_resolution() {
    let mut c = blank(1);
    c.commitments = vec![
        promise(1, terms("a", Basis::WorldSim, 700), 0.75, Some(0.25)),
        promise(1, terms("b", Basis::AiLogical, 100), 0.25, None),
    ];
    let mut a = engine();
    let s = a.advance(c).unwrap();
    assert_eq!(s.projection.current.values.obligation_gap, 0.40625);
    assert_eq!(s.audit.obligations[1].status, GapStatus::Fallback);
    assert_eq!(s.audit.next.commitment_urgency, Some(1.));
    assert_eq!(s.audit.next.obligation_gap, None);
    let s = a.advance(blank(2)).unwrap();
    let w = s.audit.weights.as_ref().unwrap();
    assert_eq!(w.pressure[5], 0.75);
    assert_eq!(w.missing_terms[5], ["obligation_gap"]);
    for (basis, due, expected) in [
        (Basis::AiLogical, 101, 0.999),
        (Basis::WorldSim, 201, 0.999),
        (Basis::WorldSim, 200, 1.),
        (Basis::WorldSim, 199, 1.),
        (Basis::AiLogical, 99, 1.),
        (Basis::AiLogical, (1 << 53) - 1, 0.),
    ] {
        let mut c = blank(1);
        let mut x = promise(1, terms("c", basis, due), 1., None);
        x.expected_duration_ms = 1;
        if due == 99 || due == 199 {
            x.standing = Standing::OverdueUnknown;
        }
        c.commitments.push(x);
        let mut a = engine();
        let s = a.advance(c).unwrap();
        close(s.projection.current.values.obligation_gap, expected * 0.5);
        assert!(s.projection.current.input_missing_mask.obligation_gap);
    }
    let mut c = blank(1);
    let mut x = promise(1, terms("c", Basis::AiLogical, 200), 1., None);
    x.terms.deadline = None;
    x.agreement.as_mut().unwrap().terms = x.terms.clone();
    c.commitments.push(x);
    let mut a = engine();
    let s = a.advance(c).unwrap();
    assert_eq!(s.audit.obligations[0].status, GapStatus::NoDeadline);
    assert_eq!(s.audit.next.commitment_urgency, None);
    assert!(s.projection.current.input_missing_mask.obligation_gap);
    for standing in [
        Standing::Censored,
        Standing::Indeterminate,
        Standing::CancelledByAgreement(receipt("cancel", 3)),
        Standing::Fulfilled(receipt("ok", 3)),
        Standing::Superseded(receipt("new", 3)),
        Standing::MissedConfirmed(receipt("miss", 3)),
    ] {
        let pending = matches!(standing, Standing::Indeterminate | Standing::Censored);
        let mut c = blank(1);
        let mut x = promise(
            1,
            terms(
                "c",
                Basis::AiLogical,
                if matches!(standing, Standing::MissedConfirmed(_)) {
                    2
                } else {
                    100
                },
            ),
            1.,
            None,
        );
        if pending {
            x.agreement = None;
        }
        x.read_revision = 3;
        x.standing = standing;
        c.commitments.push(x);
        let mut a = engine();
        let s = a.advance(c).unwrap();
        assert_eq!(
            s.projection.current.input_missing_mask.obligation_gap,
            pending
        );
        assert_eq!(s.projection.current.values.obligation_gap, 0.);
        assert_eq!(s.audit.next.commitment_urgency, None);
    }
}

#[test]
fn ac4_amendment_changes_only_after_received_authorization() {
    let make = |t, read_revision| {
        let mut x = promise(t, terms("c", Basis::WorldSim, 1000), 1., Some(0.25));
        x.read_revision = read_revision;
        x
    };
    let mut c = blank(1);
    c.commitments.push(make(1, 4));
    let mut a = engine();
    close(
        a.advance(c)
            .unwrap()
            .projection
            .current
            .values
            .obligation_gap,
        0.15,
    );
    let mut c = blank(2);
    let mut x = make(2, 5);
    x.terms.deadline.as_mut().unwrap().due_ms = 1200;
    x.terms.revision = 2;
    x.agreement = Some(Agreement {
        terms: x.terms.clone(),
        proposed_by: "me".into(),
        proposal: receipt("ask", 3),
        assents: vec![
            Assent {
                by: "me".into(),
                receipt: receipt("self", 4),
            },
            Assent {
                by: "pat".into(),
                receipt: receipt("pat", 5),
            },
        ],
    });
    c.commitments.push(x);
    reject(&mut a, c.clone(), Error::Forecast);
    c.commitments[0].prediction = Some(completion(2, &c.commitments[0].terms, 0.5));
    for j in 0..10 {
        let mut changed = c.clone();
        let x = &mut changed.commitments[0];
        let ag = x.agreement.as_mut().unwrap();
        let e = match j {
            0 => {
                x.read_revision = 4;
                Error::Agreement
            }
            1 => {
                ag.assents.pop();
                Error::Agreement
            }
            2 => {
                ag.assents[1].by = "me".into();
                Error::Agreement
            }
            3 => {
                ag.assents[1].receipt.received.ai_ms = 201;
                Error::Agreement
            }
            4 => {
                x.terms.revision = 1;
                Error::Agreement
            }
            5 => {
                x.promisor = "pat".into();
                Error::Scope
            }
            6 => {
                x.read_at.ai_ms = 199;
                Error::Clock
            }
            7 => {
                ag.terms.success = "wrong".into();
                Error::Agreement
            }
            8 => {
                x.scope.world_epoch += 1;
                Error::Scope
            }
            _ => {
                x.agreement = None;
                Error::Agreement
            }
        };
        reject(&mut a, changed, e);
    }
    close(
        a.advance(c)
            .unwrap()
            .projection
            .current
            .values
            .obligation_gap,
        0.1,
    );
    assert_eq!(
        a.inputs()[0].commitments[0].terms.deadline.unwrap().due_ms,
        1000
    );
}

#[test]
fn ac4_terminal_receipts_cannot_predate_agreement_or_contradict_deadline() {
    let mut a = engine();
    for (due, state) in [
        (9, Standing::MissedConfirmed(receipt("too.early", 3))),
        (2, Standing::Fulfilled(receipt("too.late", 3))),
        (9, Standing::CancelledByAgreement(receipt("pre", 1))),
    ] {
        let mut c = blank(1);
        let mut x = promise(1, terms("delivery", Basis::WorldSim, due), 1., None);
        x.read_revision = 3;
        x.standing = state;
        c.commitments.push(x);
        reject(&mut a, c, Error::Agreement);
    }
    let mut c = blank(1);
    c.commitments.push(promise(
        1,
        terms("p", Basis::AiLogical, 100),
        f32::from_bits(1),
        Some(0.5),
    ));
    close(
        a.advance(c)
            .unwrap()
            .projection
            .current
            .values
            .obligation_gap,
        0.5,
    );
}
