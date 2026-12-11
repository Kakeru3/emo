use emo_interests::*;
fn example() -> Scenario {
    serde_json::from_str(include_str!("../fixtures/evening.json")).unwrap()
}
fn experiment() -> Scenario {
    let mut x = example();
    x.events.pop();
    x
}
fn edit_review(s: &mut Scenario) -> &mut Review {
    match &mut s.events[3].input {
        Input::Review(r) => r,
        _ => unreachable!(),
    }
}
fn read(s: &Scenario) -> Trace {
    replay(s)
        .unwrap()
        .frames
        .into_iter()
        .filter_map(|f| f.review)
        .next()
        .unwrap()
}
#[test]
fn goals_arise_after_grounded_interest_and_ablation_preserves_general_memory() {
    let report = replay(&example()).unwrap();
    assert_eq!(report.empirical_status, "reference_only_synthetic");
    assert_eq!(report.frames[0].interests["river"].formed_at_revision, 1);
    assert!(report.frames[0].review.is_none());
    let tr = report.frames[3].review.as_ref().unwrap();
    assert_eq!(tr.ordinary_recall, ["memory.return"]);
    assert_eq!(tr.attention_topics, ["river"]);
    assert_eq!(tr.retrieved_episodes, ["memory.visit"]);
    assert_eq!(tr.generated_without_interest.len(), 1);
    assert_eq!(tr.generated_with_interest.len(), 2);
    assert_eq!(tr.generated_with_interest[1].skill, "observe-sunset");
    let mut control = experiment();
    if let Input::Episode(ep) = &mut control.events[0].input {
        ep.self_chosen = false;
    }
    let neutral = read(&control);
    assert!(neutral.retrieved_episodes.is_empty());
    assert_eq!(neutral.ordinary_recall, tr.ordinary_recall);
    assert_eq!(
        neutral.generated_with_interest,
        neutral.generated_without_interest
    );
    assert_eq!(
        neutral.fixed_with_interest.selected,
        neutral.fixed_without_interest.selected
    );
}
#[test]
fn fixed_pool_and_rank_are_identical_but_prospective_choice_can_change() {
    let report = replay(&example()).unwrap();
    let t = report.frames[3].review.as_ref().unwrap();
    let (on, off) = (&t.fixed_with_interest, &t.fixed_without_interest);
    assert_eq!(on.weights, off.weights);
    assert_eq!(on.ranking, off.ranking);
    assert_eq!(on.baseline, off.selected);
    assert_eq!(off.selected.as_ref().unwrap().topic, "plot");
    assert_eq!(on.selected.as_ref().unwrap().topic, "river");
    assert_eq!(on.reason_episode.as_deref(), Some("memory.visit"));
    assert_eq!(on.ranking[1].predicted_self_delay_ms, Some(24000));
    assert_eq!(on.ranking[1].predicted_lateness_ms, Some(14000));
    assert_eq!(
        on.ranking[1].cost_episode_refs,
        ["memory.visit", "memory.return"]
    );
    assert_eq!(
        t.decision_inputs.promise.as_ref().unwrap().terms_revision,
        1
    );
    assert!(report.frames[3].outcome.is_none());
    assert_eq!(
        report.frames[4].outcome.as_ref().unwrap().observed_delay_ms,
        Some(27000)
    );
    assert_eq!(report.frames[3].interests["river"].trials_used, 1);
    let mut free = experiment();
    edit_review(&mut free).promise = None;
    let without_promise = read(&free);
    assert_eq!(without_promise.fixed_with_interest.selected, on.selected);
    assert_eq!(
        without_promise.fixed_with_interest.ranking[1].predicted_lateness_ms,
        None
    );
}
#[test]
fn duration_loss_feasibility_and_consumed_trials_can_each_prevent_detour() {
    for axis in 0..5 {
        let mut s = experiment();
        let r = edit_review(&mut s);
        match axis {
            0 => r.forecasts[1].permitted = false,
            1 => r.forecasts[1].emergency_allowed = false,
            2 => r.forecasts[1].feasible = false,
            3 => r.forecasts[1].q = [-0.8; 8],
            4 => {
                if let Input::Episode(e) = &mut s.events[0].input {
                    e.duration_ms = 40000;
                }
            }
            _ => unreachable!(),
        }
        assert_eq!(read(&s).fixed_with_interest.selected.unwrap().topic, "plot");
    }
    let mut s = experiment();
    let mut second = s.events[3].clone();
    second.id = "second".into();
    second.revision = 5;
    s.events.push(second);
    let frames = replay(&s).unwrap().frames;
    assert_eq!(
        frames[4]
            .review
            .as_ref()
            .unwrap()
            .fixed_with_interest
            .selected
            .as_ref()
            .unwrap()
            .topic,
        "plot"
    );
    assert_eq!(frames[4].interests["river"].trials_used, 1);
}
#[test]
fn exact_expiry_and_withdrawal_keep_old_episodes_and_allow_new_grounding() {
    let mut s = experiment();
    s.config.lifetime_ms = 5001;
    assert_eq!(
        read(&s).fixed_with_interest.selected.unwrap().topic,
        "river"
    );
    s.config.lifetime_ms = 5000;
    assert_eq!(read(&s).fixed_with_interest.selected.unwrap().topic, "plot");
    assert_eq!(
        replay(&s).unwrap().frames[3].interests["river"].status,
        Status::Expired
    );
    let mut s = experiment();
    s.events[3].revision = 5;
    s.events.insert(
        3,
        Event {
            id: "withdraw".into(),
            revision: 4,
            sim_ms: 14000,
            input: Input::Withdraw {
                topic: "river".into(),
                evidence: "memory.return".into(),
            },
        },
    );
    let t = read(&s);
    assert_eq!(t.ordinary_recall, ["memory.return"]);
    assert_eq!(t.fixed_with_interest.selected.unwrap().topic, "plot");
    assert_eq!(
        replay(&s).unwrap().frames[4].interests["river"].status,
        Status::Withdrawn
    );
    let mut new = s.events[0].clone();
    new.id = "new-visit".into();
    new.revision = 6;
    new.sim_ms = 16000;
    s.events.push(new);
    let frames = replay(&s).unwrap().frames;
    assert_eq!(frames[5].interests["river"].formed_at_revision, 6);
    assert_eq!(frames[5].interests["river"].evidence, ["new-visit"]);
    assert_eq!(frames[0].interests["river"].evidence, ["memory.visit"]);
}
#[test]
fn replay_collision_reordering_duplicate_ids_and_prospective_evidence() {
    let s = example();
    let expected = replay(&s).unwrap();
    let encoded = serde_json::to_string(&s).unwrap();
    assert_eq!(
        expected,
        replay(&serde_json::from_str(&encoded).unwrap()).unwrap()
    );
    let mut dup = s.clone();
    dup.events.push(s.events[0].clone());
    assert_eq!(expected, replay(&dup).unwrap());
    dup.events.last_mut().unwrap().sim_ms += 1;
    assert!(replay(&dup).is_err());
    let mut bad = experiment();
    bad.events.swap(0, 1);
    assert!(replay(&bad).is_err());
    let mut bad = experiment();
    let r = edit_review(&mut bad);
    r.forecasts.push(r.forecasts[1].clone());
    assert!(replay(&bad).is_err());
    let mut bad = experiment();
    edit_review(&mut bad)
        .promise
        .as_mut()
        .unwrap()
        .known_at_revision = 5;
    assert!(replay(&bad).is_err());
    let mut bad = experiment();
    edit_review(&mut bad).self_allocated_time_ms += 1;
    assert!(replay(&bad).is_err());
    let mut bad = experiment();
    bad.profile = "trained".into();
    assert!(replay(&bad).is_err());
}
#[test]
fn hearsay_and_imagination_supply_no_interest_or_duration_evidence() {
    for origin in [Origin::Asserted, Origin::Simulated] {
        let mut x = experiment();
        if let Input::Episode(ep) = &mut x.events[0].input {
            ep.origin = origin;
        }
        let t = read(&x);
        assert!(t.retrieved_episodes.is_empty());
        assert_eq!(
            t.fixed_with_interest.ranking[1].cost_episode_refs,
            ["memory.return"]
        );
        assert_eq!(
            t.fixed_with_interest.ranking[1].predicted_self_delay_ms,
            Some(28000)
        );
    }
}
#[test]
fn natural_choice_does_not_consume_experimental_trials_and_unknown_result_stays_unknown() {
    let mut x = example();
    edit_review(&mut x).forecasts[1].q = [0.8; 8];
    if let Input::Result {
        observed_delay_ms, ..
    } = &mut x.events[4].input
    {
        *observed_delay_ms = None;
    }
    let report = replay(&x).unwrap();
    let t = report.frames[3].review.as_ref().unwrap();
    assert_eq!(t.remaining_interest_ms["river"], 195000);
    assert_eq!(
        t.fixed_without_interest.selected,
        t.fixed_with_interest.selected
    );
    assert_eq!(t.fixed_with_interest.reason_episode, None);
    assert_eq!(report.frames[3].interests["river"].trials_used, 0);
    assert!(
        report.frames[4]
            .outcome
            .as_ref()
            .unwrap()
            .observed_delay_ms
            .is_none()
    );
}

#[test]
fn exact_score_loss_precedes_trace_rounding_and_fractional_duration_cannot_bypass_budget() {
    let mut x = experiment();
    if let Input::PlanBudget { max_score_loss, .. } = &mut x.events[2].input {
        *max_score_loss = 0.;
    }
    let r = edit_review(&mut x);
    r.forecasts[0].q = [1.; 8];
    r.forecasts[1].q = [1.; 8];
    r.forecasts[1].uncertainty = f64::EPSILON / 8.;
    r.max_reference_score_loss = 0.;
    let t = read(&x);
    assert_eq!(
        t.fixed_with_interest.ranking[0].score,
        t.fixed_with_interest.ranking[1].score
    );
    assert_eq!(t.fixed_with_interest.selected.unwrap().topic, "plot");
    let mut x = experiment();
    if let Input::Episode(ep) = &mut x.events[0].input {
        ep.duration_ms = 32001;
    }
    let t = read(&x);
    assert_eq!(
        t.fixed_with_interest.ranking[1].predicted_self_delay_ms,
        Some(30001)
    );
    assert_eq!(t.fixed_with_interest.selected.unwrap().topic, "plot");
}
