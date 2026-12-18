use super::*;

fn memory(self_chosen: bool, cue: &str, duration_ms: u64) -> Change {
    Change::Episode(Episode {
        topic: "walk".into(),
        cue: cue.into(),
        skill: "study".into(),
        origin: Origin::Observed,
        self_chosen,
        duration_ms,
    })
}

pub(super) fn running(grounded: bool) -> Clock {
    let mut clock = job();
    let mut c = cycle(&clock, &["job"]);
    report(
        &mut c,
        key(&clock),
        "start",
        Execution::Start(action("job")),
    );
    push(&mut c, "chosen", memory(grounded, "old", 12));
    push(&mut c, "seen", memory(false, "signal", 13));
    let f = clock.apply(c).unwrap();
    assert!(f.review.is_none());
    clock
}

fn allowance(clock: &Clock, free_ms: u64, loss: f64) -> Change {
    Change::Budget {
        key: key(clock),
        action: action("job"),
        free_ms,
        max_score_loss: loss,
    }
}

pub(super) fn budgeted(grounded: bool, free_ms: u64, loss: f64) -> Clock {
    let mut clock = running(grounded);
    let mut c = cycle(&clock, &["job"]);
    push(&mut c, "budget", allowance(&clock, free_ms, loss));
    assert!(clock.apply(c).unwrap().review.is_none());
    clock
}

fn promise() -> PromiseRead {
    PromiseRead {
        commitment_id: "order".into(),
        terms_revision: 1,
        known_at_revision: 2,
        terms_evidence: "terms.1".into(),
        due_world_ms: 1000,
        predicted_delivery_without_trial_world_ms: 990,
    }
}

pub(super) fn compare(clock: &Clock, fixed: bool) -> Cycle {
    let mut c = cycle(clock, &["job", "walk"]);
    interrupt(&mut c);
    offer(&mut c, "job", 0.);
    forecast(&mut c, "walk", -0.125);
    if fixed {
        c.ordinary.push(activity("walk"));
    }
    c
}

#[test]
fn interest_can_precede_a_request_and_generate_without_a_budget() {
    for grounded in [false, true] {
        let mut clock = clock();
        let mut c = cycle(&clock, &[]);
        push(&mut c, "before", memory(grounded, "old", 12));
        let first = clock.apply(c).unwrap();
        assert!(first.after.selected.is_none());
        assert_eq!(first.interests.contains_key("walk"), grounded);
        let mut c = cycle(&clock, &[]);
        push(&mut c, "cue", memory(false, "signal", 13));
        assert!(clock.apply(c).unwrap().review.is_none());
        let c = compare(&clock, false);
        let frame = clock.apply(c).unwrap();
        let d = reason(frame);
        assert_eq!(d.ordinary_recall, ["cue"]);
        assert_eq!(d.ordinary, [activity("job")]);
        assert_eq!(d.generated.len(), if grounded { 2 } else { 1 });
        assert_eq!(d.attention_topics.contains(&"walk".into()), grounded);
        assert_eq!(d.retrieved_episodes.contains(&"before".into()), grounded);
        assert!(d.budget_record.is_none() && d.incumbent.is_none());
        assert_eq!(
            d.comparison.as_ref().unwrap().selected,
            Some(activity("job"))
        );
    }
}

#[test]
fn fixed_predictions_and_identical_costs_isolate_the_interest_override() {
    for with_promise in [true, false] {
        let mut on = budgeted(true, 13, 0.125);
        let mut off = budgeted(false, 13, 0.125);
        assert_eq!(on.position(), off.position());
        let mut c = compare(&on, true);
        if with_promise {
            c.promise = Some(promise());
        }
        let a = on.apply(c.clone()).unwrap();
        let b = off.apply(c).unwrap();
        let d = reason(a);
        let e = reason(b);
        let selected = d.comparison.as_ref().unwrap();
        let control = e.comparison.as_ref().unwrap();
        assert_eq!(a.input, b.input);
        assert_eq!(d.generated, e.generated);
        assert_eq!(selected.ranking, control.ranking);
        assert_eq!(selected.baseline, control.selected);
        assert_eq!(selected.baseline, Some(activity("job")));
        assert_eq!(selected.selected, Some(activity("walk")));
        assert_eq!(selected.reason_episode.as_deref(), Some("chosen"));
        assert_eq!(selected.trial_interest_revision, Some(3));
        assert_eq!(selected.ranking[1].cost_episode_refs, ["chosen", "seen"]);
        assert_eq!(selected.ranking[1].predicted_self_delay_ms, Some(13));
        assert_eq!(
            selected.ranking[1].predicted_lateness_ms,
            with_promise.then_some(3)
        );
        assert_eq!(d.outcome, Outcome::InterestTrial);
        assert_eq!(e.outcome, Outcome::Retained);
        assert_eq!(d.budget_record.as_deref(), Some("budget"));
        assert_eq!(a.interests["walk"].trials_used, 1);
        assert_eq!(a.after.slot.as_ref().unwrap().key.chosen.plan.id, "job");
        assert_eq!(a.after.selected.as_ref().unwrap().plan.id, "walk");
        println!(
            "promise {with_promise}, 13 ms self delay, {:?} ms late, baseline job -> walk",
            selected.ranking[1].predicted_lateness_ms
        );
    }
}

#[test]
fn prospective_allowance_limits_and_natural_choices_do_not_spend_trials() {
    for case in 0..7 {
        let mut clock = match case {
            0 => budgeted(true, 12, 0.125),
            1 => budgeted(true, 13, 0.125f64.next_down()),
            2 | 3 => running(true),
            _ => budgeted(true, 13, 0.125),
        };
        let mut c = compare(&clock, false);
        match case {
            3 => push(&mut c, "same", allowance(&clock, 13, 0.125)),
            4 => c.forecasts[1].prediction.q = [0.5; 8],
            5 => c.current.conditions[1].permitted = false,
            6 => {
                c.forecasts.remove(0);
            }
            _ => (),
        }
        let frame = clock.apply(c).unwrap();
        let d = reason(frame);
        assert_eq!(frame.interests["walk"].trials_used, 0);
        if case == 6 {
            assert!(d.comparison.is_none());
        }
        if case == 1 {
            assert!(!d.within_loss_allowance.contains(&activity("walk")));
        }
        if matches!(case, 2 | 3) {
            assert!(d.budget_record.is_none());
        }
        assert_eq!(
            frame.after.selected.as_ref().unwrap().plan.id,
            if case == 4 { "walk" } else { "job" }
        );
        if case == 3 {
            let c = compare(&clock, false);
            assert_eq!(clock.apply(c).unwrap().interests["walk"].trials_used, 1);
        }
    }
}

#[test]
fn only_one_budget_binds_to_a_confirmed_current_execution_and_replay_cannot_spend_it_again() {
    let mut pending = job();
    let mut c = cycle(&pending, &["job"]);
    push(&mut c, "budget", allowance(&pending, 13, 0.125));
    reject(&mut pending, c);
    let mut clock = running(true);
    for case in 0..7 {
        let mut c = cycle(&clock, &["job"]);
        let mut change = allowance(&clock, 13, 0.125);
        let Change::Budget {
            key,
            action,
            free_ms,
            max_score_loss,
        } = &mut change
        else {
            unreachable!()
        };
        match case {
            0 => key.chosen.goal_epoch += 1,
            1 => key.chosen.plan.id = "other".into(),
            2 => action.step_id = "other".into(),
            3 => *free_ms = LIMIT + 1,
            4 => *max_score_loss = f64::NAN,
            5 => *max_score_loss = 2.19,
            _ => push(&mut c, "duplicate", allowance(&clock, 13, 0.125)),
        }
        push(&mut c, "budget", change);
        reject(&mut clock, c);
    }
    let mut c = cycle(&clock, &["job"]);
    push(&mut c, "budget", allowance(&clock, 13, 0.125));
    let evidence = c.records[0].clone();
    clock.apply(c).unwrap();
    let c = compare(&clock, false);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.interests["walk"].trials_used, 1);
    let mut c = cycle(&clock, &["walk"]);
    c.records.push(evidence);
    let old = key(&clock);
    report(&mut c, old, "end", end("job"));
    offer(&mut c, "walk", 0.);
    let frame = clock.apply(c).unwrap();
    assert!(frame.receipts[0].duplicate);
    assert_eq!(reason(frame).budget_record, None);
    assert!(frame.after.slot.as_ref().unwrap().budget.is_none());
    assert_eq!(frame.interests["walk"].trials_used, 1);
}

#[test]
fn expiration_withdrawal_and_new_evidence_have_separate_histories() {
    let mut s = setup();
    s.config.lifetime_ms = 200;
    let mut clock = Clock::new(s).unwrap();
    let mut c = cycle(&clock, &[]);
    push(&mut c, "observed", memory(true, "old", 4));
    clock.apply(c).unwrap();
    let mut c = cycle(&clock, &[]);
    interrupt(&mut c);
    push(&mut c, "second", memory(false, "signal", 4));
    let f = clock.apply(c).unwrap();
    assert_eq!(reason(f).remaining_interest_ms["walk"], 100);
    let f = clock.apply(cycle(&clock, &[])).unwrap();
    assert_eq!(f.interests["walk"].status, Status::Expired);
    assert_eq!(
        reason(f).reasons,
        [Reason::Expired {
            topic: "walk".into(),
            evidence: vec!["observed".into()]
        }]
    );
    let mut c = cycle(&clock, &[]);
    push(&mut c, "again", memory(true, "signal", 5));
    let f = clock.apply(c).unwrap();
    assert_eq!(f.interests["walk"].evidence, ["again"]);
    let mut c = cycle(&clock, &[]);
    push(
        &mut c,
        "withdraw",
        Change::Withdraw {
            topic: "walk".into(),
            episode: "again".into(),
        },
    );
    let mut bad = c.clone();
    bad.records[0].occurred = clock.history()[2].after.head.point;
    reject(&mut clock, bad);
    let mut bad = c.clone();
    bad.records[0].change = Change::Withdraw {
        topic: "other".into(),
        episode: "again".into(),
    };
    reject(&mut clock, bad);
    let f = clock.apply(c).unwrap();
    assert_eq!(reason(f).reasons, [Reason::Withdrawn("withdraw".into())]);
    assert_eq!(f.interests["walk"].status, Status::Withdrawn);
    let mut c = cycle(&clock, &[]);
    push(&mut c, "new", memory(true, "signal", 6));
    let f = clock.apply(c).unwrap();
    assert_eq!(f.interests["walk"].formed_at_revision, 7);
    assert_eq!(f.interests["walk"].evidence, ["new"]);
    assert_eq!(clock.history()[0].interests["walk"].formed_at_revision, 2);
}

#[test]
fn later_terms_and_measurement_do_not_rewrite_the_decision() {
    let mut clock = budgeted(true, 13, 0.125);
    let mut c = compare(&clock, true);
    let mut p = promise();
    p.predicted_delivery_without_trial_world_ms = LIMIT - 12;
    c.promise = Some(p);
    reject(&mut clock, c.clone());
    c.promise = Some(promise());
    clock.apply(c).unwrap();
    let mut c = cycle(&clock, &["walk"]);
    let mut newer = promise();
    newer.known_at_revision = c.expected.point.revision;
    newer.terms_revision = 2;
    newer.due_world_ms = 1200;
    newer.terms_evidence = "terms.2".into();
    c.promise = Some(newer.clone());
    let mut future = c.clone();
    future.promise.as_mut().unwrap().known_at_revision += 1;
    reject(&mut clock, future);
    report(
        &mut c,
        key(&clock),
        "end",
        Execution::End {
            action: action("job"),
            delay: Some(MeasuredDelay {
                ms: 19,
                evidence: "measured".into(),
            }),
        },
    );
    offer(&mut c, "walk", 0.);
    let f = clock.apply(c).unwrap();
    assert_eq!(f.input.promise, Some(newer.clone()));
    assert!(matches!(
        &f.input.records[0].change,
        Change::Execution {
            report: Execution::End {
                delay: Some(MeasuredDelay { ms: 19, .. }),
                ..
            },
            ..
        }
    ));
    for case in 0..3 {
        let mut c = cycle(&clock, &["walk"]);
        let mut bad = newer.clone();
        match case {
            0 => bad.terms_revision = 1,
            1 => bad.terms_evidence = "changed".into(),
            _ => bad.due_world_ms += 1,
        }
        c.promise = Some(bad);
        reject(&mut clock, c);
    }
    let original = &clock.history()[3];
    assert_eq!(original.input.promise, Some(promise()));
    assert_eq!(
        reason(original).comparison.as_ref().unwrap().ranking[1].predicted_lateness_ms,
        Some(3)
    );
}

#[test]
fn changing_plans_cannot_reset_a_trial_but_reforming_the_interest_can() {
    let mut clock = budgeted(true, 13, 0.125);
    let c = compare(&clock, false);
    assert_eq!(
        reason(clock.apply(c).unwrap()).outcome,
        Outcome::InterestTrial
    );
    let mut c = cycle(&clock, &["walk"]);
    report(&mut c, key(&clock), "job.end", end("job"));
    offer(&mut c, "walk", 0.);
    clock.apply(c).unwrap();
    let mut c = cycle(&clock, &["walk"]);
    report(
        &mut c,
        key(&clock),
        "walk.start",
        Execution::Start(action("walk")),
    );
    clock.apply(c).unwrap();
    for t in 7..=11 {
        let mut c = cycle(&clock, &["job2", "walk2"]);
        c.current.conditions[0].plan.activity = activity("job");
        c.current.conditions[1].plan.activity = activity("walk");
        match t {
            7 => {
                report(&mut c, key(&clock), "walk.end", end("walk"));
                offer(&mut c, "job2", 0.);
            }
            8 => report(
                &mut c,
                key(&clock),
                "job2.start",
                Execution::Start(action("job2")),
            ),
            9 => push(
                &mut c,
                "job2.budget",
                Change::Budget {
                    key: key(&clock),
                    action: action("job2"),
                    free_ms: 13,
                    max_score_loss: 0.125,
                },
            ),
            _ => {
                if t == 11 {
                    push(
                        &mut c,
                        "withdraw",
                        Change::Withdraw {
                            topic: "walk".into(),
                            episode: "seen".into(),
                        },
                    );
                    push(&mut c, "fresh", memory(true, "signal", 13));
                }
                offer(&mut c, "job2", 0.);
                forecast(&mut c, "walk2", -0.125);
            }
        }
        let frame = clock.apply(c).unwrap();
        assert_eq!(frame.interests["walk"].trials_used, 1);
        if t == 10 {
            assert_eq!(reason(frame).generated, [activity("job"), activity("walk")]);
            assert_eq!(reason(frame).outcome, Outcome::Retained);
            assert_eq!(frame.interests["walk"].formed_at_revision, 3);
        }
        if t == 11 {
            assert_eq!(reason(frame).outcome, Outcome::InterestTrial);
            assert_eq!(frame.interests["walk"].formed_at_revision, 12);
            assert_eq!(
                reason(frame)
                    .comparison
                    .as_ref()
                    .unwrap()
                    .reason_episode
                    .as_deref(),
                Some("fresh")
            );
        }
    }
}
