use super::*;

fn continuous() -> Clock {
    let mut clock = interests::budgeted(true, 13, 0.125);
    let mut c = interests::compare(&clock, false);
    c.forecasts[1].prediction.q = [-0.125f64.next_down(); 8];
    let old = key(&clock);
    let frame = clock.apply(c).unwrap();
    assert_eq!(reason(frame).outcome, Outcome::InterestTrial);
    let mut c = cycle(&clock, &["walk"]);
    report(
        &mut c,
        old.clone(),
        "unknown",
        Execution::Unknown(Some(action("job"))),
    );
    offer(&mut c, "walk", 0.);
    let frame = clock.apply(c).unwrap();
    assert_eq!(frame.after.head.goal_epoch, 2);
    assert_eq!(
        frame.after.slot.as_ref().unwrap().unknown_record.as_deref(),
        Some("unknown")
    );
    let mut c = cycle(&clock, &["walk"]);
    report(&mut c, old, "end", end("job"));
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
    clock.apply(cycle(&clock, &["walk"])).unwrap();
    clock.apply(cycle(&clock, &["walk"])).unwrap();
    let mut c = cycle(&clock, &["walk", "other"]);
    forecast(&mut c, "walk", 0.);
    offer(&mut c, "other", 0.05f64.next_down());
    assert_eq!(reason(clock.apply(c).unwrap()).outcome, Outcome::Retained);
    let mut c = cycle(&clock, &[]);
    report(&mut c, key(&clock), "walk.end", end("walk"));
    let frame = clock.apply(c).unwrap();
    assert!(frame.after.slot.is_none());
    assert_eq!(frame.after.head.goal_epoch, 3);
    assert_eq!(frame.interests["walk"].trials_used, 1);
    clock
}

#[test]
fn restore_at_each_cut_including_pending_running_stopping_unknown_resolved_and_before_periodic() {
    let continuous = continuous();
    let reference = continuous.save().unwrap();
    let steps = continuous.history();
    assert_eq!(steps.len(), 11);
    for cut in 0..=steps.len() {
        let mut prefix = clock();
        for f in &steps[..cut] {
            prefix.apply(f.input.clone()).unwrap();
        }
        let before = prefix.save().unwrap();
        let mut restored = Clock::restore(&setup(), prefix.position().head, &before).unwrap();
        assert_eq!(restored.history(), prefix.history());
        assert_eq!(restored.position(), prefix.position());
        assert_eq!(restored.save().unwrap(), before);
        for f in &steps[cut..] {
            assert_eq!(restored.apply(f.input.clone()).unwrap(), f);
        }
        assert_eq!(restored.save().unwrap(), reference);
        assert_eq!(restored.position(), continuous.position());
    }
    println!(
        "12 checkpoints replayed, identical decisions and {} final bytes",
        reference.len()
    );
}

#[test]
fn restoration_requires_the_external_head_series_config_and_exact_reconstruction() {
    let clock = continuous();
    let head = clock.position().head;
    let bytes = clock.save().unwrap();
    let mut other_head = head;
    other_head.point.world_ms += 1;
    assert!(Clock::restore(&setup(), other_head, &bytes).is_err());
    for i in 0..3 {
        let mut s = setup();
        match i {
            0 => s.config.max_trials_per_interest = 2,
            1 => s.series.run = "another".into(),
            _ => s.profile = "another".into(),
        }
        assert!(Clock::restore(&s, head, &bytes).is_err());
    }
    let original = String::from_utf8(bytes).unwrap();
    for (needle, replace) in [
        (r#""format":"urn:"#, r#""format":"wrong:"#),
        (r#""revision":12"#, r#""revision":11"#),
        (r#""goal_epoch":2"#, r#""goal_epoch":3"#),
        (
            r#""revision":1,"core_step":0"#,
            r#""revision":1,"revision":1,"core_step":0"#,
        ),
        (r#""input":{"#, r#""input":{"extra":1,"#),
        (r#""outcome":"interest_trial""#, r#""outcome":"retained""#),
        (r#""last_review_ai_ms":100,"#, ""),
        (
            r#""next_periodic_ai_ms":1000"#,
            r#""next_periodic_ai_ms":2000"#,
        ),
        (r#""unknown_record":"unknown""#, r#""unknown_record":null"#),
        (r#""trials_used":1"#, r#""trials_used":0"#),
        (r#""id":"slot.2""#, r#""id":"slot.3""#),
        (r#""max_score_loss":0.125"#, r#""max_score_loss":1e999"#),
        (r#""context_pressure":[0.0"#, r#""context_pressure":[null"#),
    ] {
        let changed = original.replacen(needle, replace, 1);
        assert_ne!(changed, original, "absent needle {needle}");
        assert!(
            Clock::restore(&setup(), head, changed.as_bytes()).is_err(),
            "{needle}"
        );
    }
    assert!(Clock::restore(&setup(), head, &original.as_bytes()[..original.len() - 1]).is_err());
}
