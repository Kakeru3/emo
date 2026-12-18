use super::*;

#[test]
fn an_unconfirmed_slot_survives_cancel_until_proof_of_nonexecution() {
    let mut clock = job();
    let old = key(&clock);
    let mut cancel = cycle(&clock, &["job", "replacement"]);
    cancel.current.conditions[1].plan.activity = activity("job");
    offer(&mut cancel, "replacement", 1.);
    push(&mut cancel, "cancel", Change::Cancel(old.chosen.clone()));
    let mut invalid = cancel.clone();
    invalid.records[0].occurred = old.opened;
    reject(&mut clock, invalid);
    let mut invalid = cancel.clone();
    report(
        &mut invalid,
        old.clone(),
        "start",
        Execution::Start(action("job")),
    );
    reject(&mut clock, invalid);
    let frame = clock.apply(cancel).unwrap();
    assert_eq!(
        frame.dispositions["q.replacement.2"],
        Disposition::SameEffect
    );
    assert_eq!(reason(frame).reasons, [Reason::Cancelled("cancel".into())]);
    assert!(frame.after.selected.is_none());
    assert!(frame.after.slot.as_ref().unwrap().start.is_none());
    let mut retry = cycle(&clock, &["replacement"]);
    retry.current.conditions[0].plan.activity = activity("job");
    offer(&mut retry, "replacement", 1.);
    interrupt(&mut retry);
    assert_eq!(
        clock.apply(retry).unwrap().dispositions["q.replacement.3"],
        Disposition::SameEffect
    );
    let mut c = cycle(&clock, &["job"]);
    report(&mut c, old.clone(), "never", Execution::NeverStarted);
    offer(&mut c, "job", 1.);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.dispositions["q.job.4"], Disposition::Retired);
    assert_eq!(frame.after.head.goal_epoch, 2);
    assert!(frame.after.slot.is_none());
    let mut c = cycle(&clock, &["replacement"]);
    c.current.conditions[0].plan.activity = activity("job");
    interrupt(&mut c);
    offer(&mut c, "replacement", 1.);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.after.head.goal_epoch, 3);
    assert_ne!(frame.after.slot.as_ref().unwrap().key.id, old.id);
}

#[test]
fn start_before_cancel_in_the_same_batch_is_retained_but_cannot_be_denied() {
    let mut clock = job();
    let old = key(&clock);
    let mut c = cycle(&clock, &[]);
    report(
        &mut c,
        old.clone(),
        "start",
        Execution::Start(action("job")),
    );
    push(&mut c, "cancel", Change::Cancel(old.chosen.clone()));
    let frame = clock.apply(c).unwrap();
    let slot = frame.after.slot.as_ref().unwrap();
    assert!(slot.start.is_some() && slot.stop_requested_at.is_some());
    assert!(frame.after.selected.is_none());
    let mut c = cycle(&clock, &[]);
    report(&mut c, old, "never", Execution::NeverStarted);
    reject(&mut clock, c);
}

#[test]
fn unknown_does_not_forget_a_late_start_or_resurrect_the_old_policy() {
    let mut clock = job();
    let old = key(&clock);
    let active = clock
        .apply(cycle(&clock, &["job"]))
        .unwrap()
        .after
        .head
        .point;
    let mut c = cycle(&clock, &["job", "next"]);
    report(&mut c, old.clone(), "unknown", Execution::Unknown(None));
    offer(&mut c, "job", 1.);
    offer(&mut c, "next", 0.);
    let frame = clock.apply(c).unwrap();
    let revoked = frame.after.head.point;
    assert_eq!(frame.dispositions["q.job.3"], Disposition::Retired);
    let next = frame.after.selected.clone();
    assert_eq!(next.as_ref().unwrap().plan.id, "next");
    assert_eq!(next.as_ref().unwrap().goal_epoch, 2);
    let mut late = cycle(&clock, &["next"]);
    report(
        &mut late,
        old.clone(),
        "late",
        Execution::Start(action("job")),
    );
    for point in [old.opened, revoked, late.current.at] {
        late.records[0].occurred = point;
        reject(&mut clock, late.clone());
    }
    late.records[0].occurred = active;
    let frame = clock.apply(late).unwrap();
    assert!(frame.review.is_none());
    let slot = frame.after.slot.as_ref().unwrap();
    assert_eq!(slot.start.as_ref().unwrap().occurred, active);
    assert_eq!(slot.unknown_record.as_deref(), Some("unknown"));
    assert_eq!(slot.stop_requested_at, Some(revoked));
    assert_eq!(frame.after.selected, next);
    let mut fake = cycle(&clock, &["next"]);
    let mut fake_key = old.clone();
    fake_key.chosen = next.clone().unwrap();
    report(
        &mut fake,
        fake_key,
        "fake",
        Execution::Start(action("next")),
    );
    reject(&mut clock, fake);
    let mut c = cycle(&clock, &["next"]);
    report(&mut c, old, "end", end("job"));
    let repeated = c.records[0].clone();
    let frame = clock.apply(c).unwrap();
    assert_eq!(
        reason(frame).outcome,
        Outcome::DeferredMissingCurrentForecast
    );
    assert_eq!(frame.after.selected, next);
    assert!(frame.after.slot.is_none());
    let mut c = cycle(&clock, &["next"]);
    c.records.push(repeated.clone());
    offer(&mut c, "next", 1.);
    let frame = clock.apply(c).unwrap();
    assert!(frame.review.is_none() && frame.after.slot.is_none());
    let mut c = cycle(&clock, &["next"]);
    interrupt(&mut c);
    offer(&mut c, "next", 1.);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.after.selected, next);
    let new = frame.after.slot.clone();
    assert_eq!(new.as_ref().unwrap().key.opened.core_step, 7);
    let mut c = cycle(&clock, &["next"]);
    c.records.push(repeated);
    let frame = clock.apply(c).unwrap();
    assert!(frame.receipts[0].duplicate && frame.review.is_none());
    assert_eq!(frame.after.slot, new);
}

#[test]
fn reject_misbound_starts_terminals_relabels_and_recycled_action_or_step_ids() {
    let mut clock = job();
    let old = key(&clock);
    for case in 0..13 {
        let mut c = cycle(&clock, &["job"]);
        let mut k = old.clone();
        match case {
            0 => k.series.agent = "other".into(),
            1 => k.series.embodiment_epoch += 1,
            2 => k.series.writer_epoch += 1,
            3 => k.chosen.goal_epoch += 1,
            4 => k.chosen.plan.activity.skill = "other".into(),
            5 => k.chosen.plan.id = "wrong".into(),
            6 => k.chosen.id = "other".into(),
            7 => k.id = "other".into(),
            8 => k.opened.world_ms += 1,
            9 => k.series.world_boot = "other".into(),
            10 => k.series.branch = "other".into(),
            11 => k.series.run = "other".into(),
            _ => k.series.body = "other".into(),
        }
        report(&mut c, k, "start", Execution::Start(action("old")));
        reject(&mut clock, c);
    }
    clock.apply(cycle(&clock, &["job"])).unwrap();
    let mut c = cycle(&clock, &["job"]);
    report(
        &mut c,
        old.clone(),
        "start",
        Execution::Start(action("old")),
    );
    let first = c.records[0].clone();
    let frame = clock.apply(c).unwrap();
    assert!(frame.review.is_none());
    let mut c = cycle(&clock, &["job"]);
    c.records.push(first.clone());
    c.records[0].id = "other.start".into();
    c.records[0].evidence = "other.evidence".into();
    reject(&mut clock, c);
    for case in 0..8 {
        let mut c = cycle(&clock, &["job"]);
        let mut wrong = action("old");
        if case == 0 {
            wrong.action_id = "other".into();
        } else {
            wrong.step_id = "other".into();
        }
        let invalid = match case {
            0 | 1 => Execution::End {
                action: wrong,
                delay: None,
            },
            2 => Execution::Unknown(Some(wrong)),
            3 => Execution::Unknown(None),
            4 => Execution::NeverStarted,
            5 => end("old"),
            6 => Execution::End {
                action: action("old"),
                delay: Some(MeasuredDelay {
                    ms: LIMIT + 1,
                    evidence: "watch".into(),
                }),
            },
            _ => Execution::End {
                action: action("old"),
                delay: Some(MeasuredDelay {
                    ms: 1,
                    evidence: first.evidence.clone(),
                }),
            },
        };
        report(&mut c, old.clone(), "invalid", invalid);
        if case == 5 {
            c.records[0].occurred = clock.history()[1].after.head.point;
        }
        reject(&mut clock, c);
    }
    let mut c = cycle(&clock, &["next"]);
    report(&mut c, old.clone(), "end", end("old"));
    offer(&mut c, "next", 0.);
    let mut bad = c.clone();
    report(&mut bad, old.clone(), "alias", end("old"));
    reject(&mut clock, bad);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.after.head.goal_epoch, 2);
    let new = key(&clock);
    for mut a in [action("new"), action("old")] {
        a.step_id = if a.action_id == "a.new" {
            "s.old".into()
        } else {
            "s.new".into()
        };
        let mut c = cycle(&clock, &["next"]);
        report(&mut c, new.clone(), "bad", Execution::Start(a));
        reject(&mut clock, c);
    }
    let mut c = cycle(&clock, &["next"]);
    c.records.push(first);
    report(&mut c, new, "start.next", Execution::Start(action("new")));
    let frame = clock.apply(c).unwrap();
    assert!(frame.receipts[0].duplicate);
    assert_eq!(
        frame
            .after
            .slot
            .as_ref()
            .unwrap()
            .start
            .as_ref()
            .unwrap()
            .action,
        action("new")
    );
}

#[test]
fn plan_deadline_is_inclusive_for_occurrence_even_if_start_arrives_after_expiry() {
    let mut clock = clock();
    let mut c = cycle(&clock, &["job"]);
    c.current.conditions[0].plan.valid_through_ai_ms = 200;
    offer(&mut c, "job", 0.);
    clock.apply(c).unwrap();
    let mut c = cycle(&clock, &["job"]);
    c.current.conditions[0].plan.valid_through_ai_ms = 200;
    let last_valid = clock.apply(c).unwrap().after.head.point;
    let mut c = cycle(&clock, &["job"]);
    c.current.conditions[0].plan.valid_through_ai_ms = 200;
    let mut invalid = c.clone();
    report(
        &mut invalid,
        key(&clock),
        "start",
        Execution::Start(action("job")),
    );
    reject(&mut clock, invalid);
    assert!(clock.apply(c).unwrap().after.selected.is_none());
    let mut c = cycle(&clock, &[]);
    report(
        &mut c,
        key(&clock),
        "start",
        Execution::Start(action("job")),
    );
    c.records[0].occurred = last_valid;
    let frame = clock.apply(c).unwrap();
    assert!(frame.receipts[0].late && frame.review.is_none());
    let old = frame.after.slot.as_ref().unwrap();
    assert_eq!(old.start.as_ref().unwrap().occurred.ai_ms, 200);
    assert_eq!(old.stop_requested_at.unwrap().ai_ms, 300);
    assert!(frame.after.selected.is_none());
}
