use super::*;

fn awaiting(profile: SyntheticProfile) -> ActiveTargets {
    let mut a = ActiveTargets::new(Identity::from(&scope()), profile).unwrap();
    advance(&mut a, 1, vec![first()]);
    advance(&mut a, 2, group(2, 0..64));
    for t in 3..=11 {
        advance(&mut a, t, vec![]);
    }
    assert_eq!(a.state().archived, ["pat"]);
    assert_eq!(a.state().originals["pat"].issued["act.1"].due_ai_ms, 1100);
    restored(&a)
}
fn measured(id: u64) -> Observation {
    let mut o = late(id);
    o.occurred = time(5);
    let b = o.feedback.as_mut().unwrap();
    b.accepted = Some(time(3));
    b.executed = Some(time(5));
    o
}
fn delivered(t: u64, o: Observation) -> Cycle {
    let mut c = blank(t);
    c.observations.push(o);
    c
}

#[test]
fn ac6_delayed_measurement_instant_and_each_execution_clock() {
    let mut a = awaiting(profile());
    for i in 0..9 {
        let mut o = measured(3);
        let b = o.feedback.as_mut().unwrap();
        match i {
            0 => o.occurred.ai_ms -= 1,
            1 => o.occurred.world_ms -= 1,
            2 => b.accepted = Some(time(0)),
            3 => b.accepted = Some(time(6)),
            4 => o.occurred = time(12),
            5 => o.received = time(10),
            6 => o.received = time(13),
            7 => b.prediction.origin.scope.embodiment_epoch += 1,
            _ => b.axes[0].as_mut().unwrap().measure.method.push('x'),
        }
        let error = match i {
            7 => Error::Forecast,
            8 => Error::Contract,
            _ => Error::Clock,
        };
        deny(&mut a, blank(12).at, vec![delivered(12, o)], error);
    }
    for delta in [-1, 0, 1] {
        let mut branch = a.clone();
        let mut o = measured(3);
        o.measured.ai_ms = o.measured.ai_ms.checked_add_signed(delta).unwrap();
        let s = &advance(&mut branch, 12, vec![delivered(12, o)]).originals["pat"];
        let d = &s.audit.deliveries[0];
        let detail = d.feedback.as_ref().unwrap();
        if delta == 0 {
            assert_eq!(detail.value_status, Comparison::Applied);
            assert_eq!(detail.self_status, Comparison::Applied);
            assert_eq!(s.applied["e3"].at, blank(12).at);
            assert_eq!(s.issued["act.1"].comparison_time, Some(time(11)));
            close(d.self_discrepancy.unwrap(), 0.3375);
        } else {
            assert_eq!(detail.value_status, Comparison::WrongInstant);
            assert_eq!(detail.self_status, Comparison::WrongInstant);
            assert_eq!(d.impulse, [0.; 12]);
            assert_eq!(s.issued["act.1"].comparison_time, None);
            let s = &advance(&mut branch, 13, vec![delivered(13, measured(4))]).originals["pat"];
            assert_eq!(s.issued["act.1"].value_event.as_deref(), Some("e4"));
        }
    }
    let mut uncalibrated = profile();
    uncalibrated.calibration = Calibration::Uncalibrated;
    let mut branch = awaiting(uncalibrated);
    let s = &advance(&mut branch, 12, vec![delivered(12, measured(3))]).originals["pat"];
    assert_eq!(
        s.audit.deliveries[0].feedback.as_ref().unwrap().self_status,
        Comparison::Uncalibrated
    );
    assert!(s.issued["act.1"].self_event.is_none());
    assert!(s.projection.current.input_missing_mask.self_discrepancy);
}

#[test]
fn ac6_unconfirmed_true_zero_new_supplement_and_exact_duplicate() {
    let mut a = awaiting(profile());
    let mut pending = measured(3);
    pending.feedback.as_mut().unwrap().attribution = Attribution::Unconfirmed;
    let s = &advance(&mut a, 12, vec![delivered(12, pending)]).originals["pat"];
    let m = s.audit.deliveries[0].feedback.as_ref().unwrap();
    assert_eq!(
        (m.self_status, m.value_status),
        (Comparison::Unconfirmed, Comparison::Unconfirmed)
    );
    assert!(s.issued["act.1"].comparison_time.is_none());
    let mut zero = measured(4);
    let f = zero.feedback.as_mut().unwrap();
    f.axes[0] = reading(0, 1.);
    f.axes[1] = reading(1, 0.5);
    f.category = None;
    f.continuous = None;
    let s = &advance(&mut a, 13, vec![delivered(13, zero.clone())]).originals["pat"];
    let d = &s.audit.deliveries[0];
    assert_eq!(d.recent_prediction_error, Some(0.));
    assert_eq!(
        d.feedback.as_ref().unwrap().value_status,
        Comparison::Applied
    );
    assert_eq!(
        d.feedback.as_ref().unwrap().self_status,
        Comparison::NoPositiveWeight
    );
    assert_eq!(d.confidence_impulse[11], 0.25);
    assert_eq!(s.issued["act.1"].value_event.as_deref(), Some("e4"));
    advance(&mut a, 14, group(14, 0..64));
    let mut a = restored(&a);
    let mut reused = measured(5);
    reused.feedback.as_mut().unwrap().record_id = "record.4".into();
    deny(
        &mut a,
        blank(15).at,
        vec![delivered(15, reused)],
        Error::Collision,
    );
    let mut c = delivered(15, zero);
    c.observations.extend([measured(5), measured(5)]);
    let s = &advance(&mut a, 15, vec![c]).originals["pat"];
    let d = &s.audit.deliveries;
    assert!(d[0].duplicate && d[2].duplicate);
    assert_eq!(d[0].first_at, blank(13).at);
    assert_eq!(d[2].first_at, blank(15).at);
    assert_eq!(
        d[1].feedback.as_ref().unwrap().value_status,
        Comparison::AlreadyCompared
    );
    assert_eq!(
        d[1].feedback.as_ref().unwrap().self_status,
        Comparison::Applied
    );
    close(s.audit.impulse[7], 0.3375);
    assert_eq!(s.audit.confidence_impulse[11], 0.);
    assert_eq!(s.issued["act.1"].self_event.as_deref(), Some("e5"));
    assert_eq!(s.issued["act.1"].value_event.as_deref(), Some("e4"));
}

#[test]
fn ac6_belief_survives_eviction_without_leaking_across_context_kind_or_person() {
    let mut a = individual();
    let s = &advance(&mut a, 1, vec![first()]).originals["pat"];
    let before = s.audit.beta_before.as_ref().unwrap();
    let after = s.audit.beta_after.as_ref().unwrap();
    assert_eq!((before.a, before.b, before.count), (2., 2., 0));
    assert_eq!(
        (after.a, after.b, after.count, after.effective),
        (2., 3., 1, 1.)
    );
    assert_eq!(s.projection.current.values.expected_reciprocity, 0.);
    let old = after.clone();
    advance(&mut a, 2, group(2, 0..64));
    let mut a = restored(&a);
    let s = advance(&mut a, 3, vec![blank(3), row(3, "another")]);
    assert_eq!(
        s.originals["another"]
            .projection
            .current
            .values
            .expected_reciprocity,
        0.
    );
    close(
        s.originals["pat"]
            .projection
            .current
            .values
            .expected_reciprocity,
        -0.2,
    );
    let mut different = blank(4);
    different.context = "music".into();
    let mut changed = blank(5);
    changed.response_kind = Some("repair".into());
    for c in [different, changed] {
        let s = &advance(&mut a, c.at.core_step, vec![c]).originals["pat"];
        assert_eq!(s.projection.current.values.expected_reciprocity, 0.);
        assert_eq!(s.audit.beta_before.as_ref().unwrap().count, 0);
    }
    let mut o = event(6, 7);
    o.response = Some(response(&o, Answer::NoAnswer));
    let mut c = delivered(6, o);
    c.observations.push(negative_response(1, "pat", 1));
    let s = &advance(&mut a, 6, vec![c]).originals["pat"];
    assert_eq!(s.beliefs, [old]);
    close(s.projection.current.values.expected_reciprocity, -0.2);
    assert_eq!(s.audit.deliveries[1].first_at, blank(1).at);
    assert!(s.audit.deliveries[1].duplicate);
    assert_eq!(s.audit.impulse, [0.; 12]);
}

#[test]
fn ac6_world_and_ai_deadlines_are_recomputed_at_return() {
    let mut a = individual();
    let mut pat = blank(1);
    for (id, basis) in [("world", Basis::WorldSim), ("logical", Basis::AiLogical)] {
        pat.commitments
            .push(promise(1, terms(id, basis, 600), 1., None));
    }
    advance(&mut a, 1, vec![pat.clone()]);
    advance(&mut a, 2, group(2, 0..64));
    for world in [600, 601, 1_000_000] {
        let mut branch = a.clone();
        let mut c = blank(3);
        c.at.time.world_ms = world;
        c.commitments = pat.commitments.clone();
        for x in &mut c.commitments {
            x.read_at = c.at.time;
        }
        let mut wrong = c.clone();
        wrong.commitments[0].standing = Standing::OverdueUnknown;
        if world > 600 {
            std::mem::swap(&mut c, &mut wrong);
        }
        deny(&mut branch, c.at, vec![wrong], Error::Agreement);
        let s = &branch.advance(c.at, vec![c]).unwrap().originals["pat"];
        let obligations = &s.audit.obligations;
        assert_eq!(obligations[0].urgency, Some(1.));
        assert_eq!(obligations[0].status, GapStatus::Fallback);
        assert_eq!(obligations[1].standing, Standing::Active);
        close(obligations[1].urgency.unwrap(), 0.7);
        close(
            s.projection.current.values.obligation_gap,
            (0.5 + 0.35) / 2.,
        );
    }
}

#[test]
fn ac6_historical_receipt_ceiling_after_pending_read_eviction_and_restore() {
    let mut a = individual();
    let initial = promise(1, terms("parcel", Basis::WorldSim, 1000), 1., None);
    let mut start = blank(1);
    start.commitments.push(initial.clone());
    advance(&mut a, 1, vec![start]);
    advance(&mut a, 2, vec![]);
    advance(&mut a, 3, vec![]);
    let mut changed = initial.clone();
    changed.terms.revision = 2;
    changed.terms.deadline.as_mut().unwrap().due_ms = 1800;
    changed.read_at = time(7);
    changed.read_revision = 7;
    let vote = |id: &str, rev: u64, t: Time| Assent {
        by: id.into(),
        receipt: Receipt {
            received: t,
            ..receipt(id, rev)
        },
    };
    changed.agreement = Some(Agreement {
        terms: changed.terms.clone(),
        proposed_by: "me".into(),
        proposal: receipt("amend", 3),
        assents: vec![vote("me", 5, time(4)), vote("pat", 7, time(7))],
    });
    for pending in [true, false] {
        let mut branch = a.clone();
        let mut prior = if pending {
            changed.clone()
        } else {
            initial.clone()
        };
        if pending {
            prior.standing = Standing::Indeterminate;
            prior.agreement = None;
        }
        prior.read_revision = 5;
        prior.read_at = time(4);
        let mut c = blank(4);
        c.commitments.push(prior);
        let old = &advance(&mut branch, 4, vec![c]).originals["pat"];
        let gap = old.projection.current.values.obligation_gap;
        if pending {
            assert_eq!(old.audit.obligations[0].status, GapStatus::Pending);
        } else {
            close(gap, 0.4);
        }
        advance(&mut branch, 5, group(5, 0..64));
        advance(&mut branch, 6, vec![]);
        let mut b = restored(&branch);
        for (dw, da) in [(1, 0), (0, 1), (0, 0)] {
            let mut c = blank(7);
            let mut update = changed.clone();
            update.agreement.as_mut().unwrap().assents[0]
                .receipt
                .received = Time {
                world_ms: 800 + dw,
                ai_ms: 400 + da,
            };
            c.commitments.push(update);
            if dw + da > 0 {
                deny(&mut b, c.at, vec![c], Error::Agreement);
            } else {
                let s = &advance(&mut b, 7, vec![c]).originals["pat"];
                close(s.projection.current.values.obligation_gap, 0.3);
                assert_eq!(s.commitments["parcel"].terms.revision, 2);
                assert_eq!(
                    b.inputs("pat").map(|c| c.at.revision).collect::<Vec<_>>(),
                    [2, 5, 8]
                );
            }
        }
    }
}

#[test]
fn ac6_saved_goal_prediction_survives_but_cannot_substitute_for_a_current_one() {
    let mut a = individual();
    let mut start = first();
    start.goals.push(goal(1, 0.875, None));
    advance(&mut a, 1, vec![start]);
    advance(&mut a, 2, group(2, 0..64));
    let mut a = restored(&a);
    let mut now = with_options(3, "pat");
    now.goals.push(goal(3, 0.375, Some(2)));
    now.observations.push(event(3, 2));
    let mut stale = now.clone();
    stale.goals[0].prediction.as_mut().unwrap().at = blank(1).at;
    deny(&mut a, now.at, vec![stale], Error::Forecast);
    let mut stale = now.clone();
    stale.alternatives.as_mut().unwrap().origin.at = blank(1).at;
    deny(&mut a, now.at, vec![stale], Error::Clock);
    let mut changed = now.clone();
    let g = &mut changed.goals[0];
    g.terms.revision += 1;
    g.prediction.as_mut().unwrap().terms = g.terms.clone();
    let mut branch = a.clone();
    let s = &advance(&mut branch, 3, vec![changed]).originals["pat"];
    assert_eq!(s.audit.progress[0].status, GoalStatus::TermsChanged);
    assert!(s.projection.current.input_missing_mask.progress_block);
    let mut early = now.clone();
    early.observations[0].occurred = time(1);
    let mut branch = a.clone();
    let s = &advance(&mut branch, 3, vec![early]).originals["pat"];
    assert_eq!(s.audit.progress[0].status, GoalStatus::PredatesForecast);
    let s = &advance(&mut a, 3, vec![now]).originals["pat"];
    let p = &s.audit.progress[0];
    assert_eq!(p.before.as_ref().unwrap().at, blank(1).at);
    assert_eq!(p.after.as_ref().unwrap().at, blank(3).at);
    assert_eq!(p.status, GoalStatus::Compared);
    assert_eq!(p.block, Some(0.375));
}

#[test]
fn ac6_exact_sample_can_be_shared_with_next_measurement_after_restoration() {
    let mut a = individual();
    let start = first();
    let first_sample = start.observations[0].body.as_ref().unwrap().after.clone();
    advance(&mut a, 1, vec![start]);
    advance(&mut a, 2, group(2, 0..64));
    let mut a = restored(&a);
    let mut second = body(3, 2);
    let samples = second.body.as_mut().unwrap();
    samples.before = first_sample;
    samples.after.health_fraction = Some(0.5);
    let mut altered = second.clone();
    altered.body.as_mut().unwrap().before.health_fraction = Some(1.);
    deny(
        &mut a,
        blank(3).at,
        vec![delivered(3, altered)],
        Error::Evidence,
    );
    let mut changed = negative_response(1, "pat", 1);
    changed.importance = 0.5;
    deny(
        &mut a,
        blank(3).at,
        vec![delivered(3, changed)],
        Error::Collision,
    );
    let s = &advance(&mut a, 3, vec![delivered(3, second)]).originals["pat"];
    assert_eq!(s.applied["e2"].h, Some(0.25));
    assert_eq!(s.audit.impulse[0], 0.25);
    assert_eq!(s.beliefs[0].count, 1);
}
