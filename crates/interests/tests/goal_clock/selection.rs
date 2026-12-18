use super::*;

#[test]
fn exact_switch_margin_and_one_f64_either_side_use_the_selected_policy() {
    for (q, change) in [
        (0.05f64.next_down(), false),
        (0.05, true),
        (0.05f64.next_up(), true),
    ] {
        let mut clock = job();
        let original = clock.position().clone();
        let mut c = cycle(&clock, &["job", "other"]);
        interrupt(&mut c);
        offer(&mut c, "other", q);
        forecast(&mut c, "job", 0.);
        let frame = clock.apply(c).unwrap();
        let d = reason(frame);
        assert_eq!(d.incumbent, original.selected);
        assert!(d.inserted_incumbent);
        assert_eq!(d.ordinary, [activity("job"), activity("other")]);
        assert_eq!(
            d.outcome,
            if change {
                Outcome::Switched
            } else {
                Outcome::Retained
            }
        );
        assert_eq!(
            frame.after.selected.as_ref().unwrap().plan.id,
            if change { "other" } else { "job" }
        );
        assert_eq!(frame.after.head.goal_epoch, 1 + u64::from(change));
        let slot = frame.after.slot.as_ref().unwrap();
        assert_eq!(slot.key, original.slot.unwrap().key);
        assert_eq!(slot.stop_requested_at.is_some(), change);
        println!("all axes 0 -> {q:?}, {:?}", d.outcome);
    }
}

#[test]
fn authority_and_liveness_do_not_depend_on_arrival_of_a_new_score() {
    for cause in [
        Ineligible::Infeasible,
        Ineligible::PermissionDenied,
        Ineligible::Emergency,
        Ineligible::ExpiredPlan,
        Ineligible::MissingConditions,
    ] {
        let mut clock = clock();
        let mut c = cycle(&clock, &["job"]);
        if cause == Ineligible::ExpiredPlan {
            c.current.conditions[0].plan.valid_through_ai_ms = 100;
        }
        offer(&mut c, "job", 0.9);
        let first = clock.apply(c).unwrap();
        let selected = first.after.selected.as_ref().unwrap().clone();
        let mut c = cycle(&clock, &["job", "other"]);
        c.current.conditions[0].plan = selected.plan.clone();
        let job = &mut c.current.conditions[0];
        job.version = 2;
        job.evidence = "facts.v2".into();
        match cause {
            Ineligible::Infeasible => job.feasible = false,
            Ineligible::PermissionDenied => job.permitted = false,
            Ineligible::Emergency => job.emergency_allowed = false,
            Ineligible::ExpiredPlan => (),
            Ineligible::MissingConditions => {
                c.current.conditions.remove(0);
            }
        }
        offer(&mut c, "other", -0.9);
        let second = clock.apply(c).unwrap();
        assert_eq!(
            reason(second).reasons,
            [Reason::CannotContinue {
                selection: selected.id,
                cause
            }]
        );
        assert_eq!(reason(second).incumbent, None);
        assert_eq!(second.after.selected.as_ref().unwrap().plan.id, "other");
        assert_eq!(second.after.head.goal_epoch, 2);
        assert_eq!(
            second
                .after
                .slot
                .as_ref()
                .unwrap()
                .stop_requested_at
                .unwrap()
                .ai_ms,
            200
        );
    }
}

#[test]
fn missing_current_forecast_defers_even_with_a_better_alternative() {
    for exclusion in [
        Disposition::ExpiredForecast,
        Disposition::WrongProfile,
        Disposition::StaleBase,
        Disposition::WrongEpoch,
        Disposition::WrongPoint,
        Disposition::DependencyMismatch,
        Disposition::OtherPlan,
    ] {
        let mut clock = job();
        let mut c = cycle(&clock, &["job", "other", "job2"]);
        c.current.conditions[2].plan.activity = activity("job");
        interrupt(&mut c);
        offer(&mut c, "other", 1.);
        forecast(&mut c, "job", 0.);
        let f = &mut c.forecasts[1];
        match exclusion {
            Disposition::ExpiredForecast => f.valid_through_ai_ms -= 1,
            Disposition::WrongProfile => f.profile = "other".into(),
            Disposition::StaleBase => f.base_revision = 1,
            Disposition::WrongEpoch => f.goal_epoch = 0,
            Disposition::WrongPoint => f.at = c.expected.point,
            Disposition::DependencyMismatch => f.dependency_version = 0,
            Disposition::OtherPlan => {
                f.plan_id = "job2".into();
                f.dependency_evidence = "facts.job2".into();
            }
            _ => unreachable!(),
        }
        let frame = clock.apply(c).unwrap();
        let d = reason(frame);
        assert_eq!(d.outcome, Outcome::DeferredMissingCurrentForecast);
        assert!(d.comparison.is_none());
        assert_eq!(frame.dispositions["q.job.2"], exclusion);
        assert_eq!(frame.dispositions["q.other.2"], Disposition::Deferred);
        assert_eq!(frame.after.head.goal_epoch, 1);
        let mut c = cycle(&clock, &["job", "other"]);
        forecast(&mut c, "job", 0.);
        offer(&mut c, "other", 1.);
        interrupt(&mut c);
        assert_eq!(reason(clock.apply(c).unwrap()).outcome, Outcome::Switched);
    }
}

#[test]
fn unreviewed_forecasts_cannot_be_recycled_or_relabelled_and_facts_are_versioned() {
    let mut clock = job();
    let mut c = cycle(&clock, &["job"]);
    offer(&mut c, "job", 0.);
    let old = c.forecasts[0].clone();
    let f = clock.apply(c).unwrap();
    assert!(f.review.is_none());
    assert_eq!(f.dispositions["q.job.2"], Disposition::NoReview);
    let mut c = cycle(&clock, &["job"]);
    interrupt(&mut c);
    c.forecasts.push(old);
    let mut changed = c.clone();
    changed.forecasts[0].prediction.q[0] = -0.;
    reject(&mut clock, changed);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.dispositions["q.job.2"], Disposition::Repeated);
    assert_eq!(
        reason(frame).outcome,
        Outcome::DeferredMissingCurrentForecast
    );
    let mut c = cycle(&clock, &["job"]);
    offer(&mut c, "job", 0.);
    interrupt(&mut c);
    c.current.conditions[0].version = 2;
    c.current.conditions[0].evidence = "facts.revised".into();
    let frame = clock.apply(c).unwrap();
    assert_eq!(
        frame.dispositions["q.job.4"],
        Disposition::DependencyMismatch
    );
    assert_eq!(
        frame.after.selected,
        frame.after.slot.as_ref().map(|s| s.key.chosen.clone())
    );
    let regressed = cycle(&clock, &["job"]);
    reject(&mut clock, regressed);
}

#[test]
fn only_valid_matching_forecasts_can_be_generated_or_scored() {
    for n in 0..7 {
        let mut clock = clock();
        let mut c = cycle(&clock, &["job", "extra"]);
        offer(&mut c, "job", 1.);
        forecast(&mut c, "extra", 0.5);
        let f = &mut c.forecasts[0];
        match n {
            0 => f.dependency_evidence = "wrong".into(),
            1 => f.prediction.success_predicate = "changed".into(),
            2 => f.prediction.measurement_method = "changed".into(),
            3 => f.prediction.feasible = false,
            4 => f.prediction.emergency_allowed = false,
            5 => f.prediction.permitted = false,
            _ => f.plan_id = "extra".into(),
        }
        let frame = clock.apply(c).unwrap();
        assert_eq!(
            frame.dispositions["q.job.1"],
            Disposition::DependencyMismatch
        );
        assert_eq!(frame.dispositions["q.extra.1"], Disposition::NotGenerated);
        assert_eq!(reason(frame).unavailable, [activity("job")]);
        assert!(frame.after.selected.is_none());
    }
}

#[test]
fn ordinary_capacity_includes_the_current_choice() {
    let mut clock = job();
    let mut c = cycle(
        &clock,
        &[
            "job", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
        ],
    );
    for n in ["b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"] {
        offer(&mut c, n, -1.);
    }
    forecast(&mut c, "job", 0.);
    c.ordinary.push(activity("m"));
    interrupt(&mut c);
    let mut bad = c.clone();
    forecast(&mut bad, "m", 0.);
    reject(&mut clock, bad);
    let mut bad = c.clone();
    bad.ordinary.push(activity("job"));
    reject(&mut clock, bad);
    let d = reason(clock.apply(c).unwrap());
    assert_eq!(d.dropped_tail, Some(activity("m")));
    assert_eq!(d.generated.len(), 12);
    assert_eq!(d.generated[0], activity("job"));
    assert_eq!(d.comparison.as_ref().unwrap().ranking.len(), 12);
}

#[test]
fn malformed_forecasts_or_changed_plans_fail_even_without_a_review() {
    let mut clock = job();
    let mut valid = cycle(&clock, &["job", "other"]);
    offer(&mut valid, "job", 0.);
    offer(&mut valid, "other", 0.);
    for n in 0..22 {
        let mut c = valid.clone();
        let f = &mut c.forecasts[1];
        match n {
            0 => f.prediction.q[1] = f64::NAN,
            1 => f.prediction.uncertainty = 1.1,
            2 => f.prediction.interruption_cost = -0.1,
            3 => f.base_revision += 1,
            4 => f.goal_epoch += 1,
            5 => f.at.core_step += 1,
            6 => f.series.run = "foreign".into(),
            7 => f.id = "q.job.2".into(),
            8 => f.prediction.activity = activity("job"),
            9 => f.valid_through_ai_ms = LIMIT + 1,
            10 => c.previous_weights[0] = 0.126,
            11 => c.context_pressure[0] = f64::INFINITY,
            12 => c.ordinary.push(activity("other")),
            13 => c.current.conditions[0].permitted = false,
            14 => c.current.conditions[0].plan.measurement_method = "different".into(),
            15 => c.current.conditions[0].evidence = "other".into(),
            16 => c.current.conditions[0].plan.activity = activity("other"),
            17 => c.current.conditions[0].plan.valid_through_ai_ms -= 1,
            18 => c.current.conditions.push(condition("job")),
            19 => c.current.conditions[1].version = LIMIT + 1,
            20 => f.dependency_version += 1,
            _ => c.cue.clear(),
        }
        reject(&mut clock, c);
    }
    assert!(clock.apply(valid).unwrap().review.is_none());
}
