use body_life::{physiology::*, storage::Input, *};
fn fixture(name: &str) -> Input {
    serde_json::from_slice(
        &std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures")
                .join(format!("{name}.json")),
        )
        .unwrap(),
    )
    .unwrap()
}
fn spawn(name: &str) -> Life {
    let Input::Spawn { scene, .. } = fixture(name) else {
        panic!()
    };
    Life::new(scene).unwrap()
}
fn receipt(name: &str) -> Receipt {
    let Input::Observed { receipt } = fixture(name) else {
        panic!()
    };
    receipt
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}
#[test]
fn exact_c020_decay_clamps_manual_load_and_confirmed_rest() {
    let mut activity = receipt("03-work").activity;
    activity.motion = Some(Motion::Sprint);
    activity.work = Some(Work::Mine);
    activity.comparisons_per_s = Some(20);
    activity.active_goals = Some(8);
    activity.relevant_events_per_s = Some(16);
    let mut body = Body::default();
    body.advance(&activity, 30., Some(1.), Some(0.5), Some(0.75))
        .unwrap();
    near(body.fatigue, 0.1 + 30. * 1.6 / 3600.);
    near(
        body.load_trace,
        (0.5 + 0.3 * 0.75 + 0.2) * (1. - (-0.25f64).exp()),
    );
    near(
        body.arousal,
        0.2 + (0.4 + 0.25 * 0.5 + 0.15 * 0.75) * (1. - (-3f64).exp()),
    );
    activity.rest = Some(Rest::Confirmed);
    body.fatigue = 1.;
    body.advance(&activity, 300., None, None, None).unwrap();
    assert_eq!(body.rest_quality, Some(0.));
    assert_eq!(body.fatigue, 1.);
    activity.motion = Some(Motion::Stationary);
    activity.work = Some(Work::None);
    activity.comparisons_per_s = Some(0);
    body.fatigue = 0.01;
    body.advance(&activity, 30., None, None, None).unwrap();
    assert_eq!(body.fatigue, 0.);
    activity.rest = Some(Rest::Standing);
    body.fatigue = 0.5;
    body.advance(&activity, 30., None, None, None).unwrap();
    near(body.fatigue, 0.5 - 15. / 900.);
    activity.threat = Some(true);
    body.advance(&activity, 30., None, None, None).unwrap();
    assert_eq!(body.rest_quality, Some(0.));
}
#[test]
fn eating_working_and_resting_change_next_choice_and_preserve_masks() {
    let l = spawn("01-spawn");
    assert_eq!(l.decision.selected, Some(Action::Meal));
    let fed = l.next(&receipt("02-meal")).unwrap();
    assert_eq!(fed.decision.selected, Some(Action::ContinueWork));
    let e = &fed.episodes[0];
    near(
        e.actual[0].unwrap(),
        0.6 - 0.6 * (0.2f64 / 0.8).powi(2) + 0.4 * (0.1f64.powi(2) - fed.body.fatigue.powi(2)),
    );
    assert!(e.nutrition_pair);
    let tired = fed.next(&receipt("03-work")).unwrap();
    assert_eq!(tired.decision.selected, Some(Action::Rest));
    let recovered = tired.next(&receipt("04-rest")).unwrap();
    assert!(recovered.body.fatigue < tired.body.fatigue);
    assert!(recovered.scene.nutrition.is_none());
    assert!(!recovered.episodes[2].nutrition_pair);
    assert!(recovered.episodes[2].fatigue_pair);
    assert!(recovered.episodes[2].actual[0].unwrap() > 0.);
    let mut absent = receipt("04-rest");
    absent.activity.motion = None;
    let partial = tired.next(&absent).unwrap();
    assert!(partial.body.rest_quality.is_none());
    assert_eq!(partial.body.fatigue, tired.body.fatigue);
    assert!(!partial.body.fatigue_complete);
    assert!(partial.episodes[2].actual[0].is_none());
}
#[test]
fn missing_unknown_late_positive_words_and_wrong_attribution() {
    let l = spawn("partner-spawn");
    let mut unknown = receipt("partner-helped");
    unknown.confirmed = false;
    unknown.reply = None;
    let branch = l.next(&unknown).unwrap();
    assert!(branch.people.is_empty());
    assert!(branch.episodes[0].actual.iter().all(Option::is_none));
    assert!(!branch.episodes[0].receipt_confirmed);
    unknown.activity.rest = Some(Rest::Standing);
    assert!(l.next(&unknown).is_err());
    let mut wrong = receipt("partner-helped");
    wrong.reply.as_mut().unwrap().person_id = "bystander".into();
    assert!(l.next(&wrong).is_err());
    let mut late = receipt("partner-helped");
    late.end_ms = 30_001;
    let next = l.next(&late).unwrap();
    assert!(next.episodes[0].prediction_deadline_missed);
    assert!(next.episodes[0].recent_prediction_error.is_none());
    let mut invalid = receipt("partner-helped");
    invalid.start_ms = 10;
    assert!(l.next(&invalid).is_err());
}
#[test]
fn counterfactual_same_display_name_and_context_isolation() {
    let l = spawn("partner-spawn");
    let good = l.next(&receipt("partner-helped")).unwrap();
    let bad = l.next(&receipt("partner-declined")).unwrap();
    assert_eq!(
        good.scene.partner.as_ref().unwrap().display_name,
        bad.scene.partner.as_ref().unwrap().display_name
    );
    assert_eq!(good.decision.selected, Some(Action::AskHelp));
    assert_eq!(bad.decision.selected, Some(Action::ContinueWork));
    near(good.people["person.r"]["workshop"].signed(), 0.2);
    near(bad.people["person.r"]["workshop"].signed(), -0.2);
    for other in ["identity", "context"] {
        let mut r = receipt("partner-helped");
        if other == "identity" {
            r.next.partner.as_mut().unwrap().id = "person.other".into();
        } else {
            r.next.context = "other".into();
        }
        let x = l.next(&r).unwrap();
        let ask = x
            .decision
            .ranking
            .iter()
            .find(|f| f.action == Action::AskHelp)
            .unwrap();
        assert_eq!(ask.axis[4], Some(0.));
        assert!(ask.evidence.is_empty());
        assert_eq!(ask.uncertainty, 1.);
    }
    let mut b = Beta::default();
    for _ in 0..120 {
        b.update(true, 1.).unwrap();
    }
    near(b.a, 98.);
    near(b.b, 2.);
    b.update(false, 0.5).unwrap();
    near(b.a + b.b, 100.);
    assert!(b.b > 2.);
}
#[test]
fn meal_history_and_safety_gate_are_causal() {
    let l = spawn("01-spawn");
    let mut r = receipt("02-meal");
    r.next = l.scene.clone();
    r.next.nutrition = Some(0.);
    let x = l.next(&r).unwrap();
    let meal = x
        .decision
        .ranking
        .iter()
        .find(|f| f.action == Action::Meal)
        .unwrap();
    assert_eq!(&meal.evidence, &["event.1"]);
    assert_eq!(meal.axis[0], Some(0.));
    let mut scene = l.scene;
    scene.emergency = true;
    scene.safe_shelter_available = true;
    assert_eq!(
        Life::new(scene.clone()).unwrap().decision.selected,
        Some(Action::Shelter)
    );
    scene.safe_shelter_available = false;
    assert_eq!(Life::new(scene).unwrap().decision.selected, None);
}

#[test]
fn nutrition_only_meal_error_uses_the_issued_weight_even_after_restart() {
    let initial = spawn("01-spawn");
    let mut missing = receipt("02-meal");
    missing.event_id = "missing-fatigue".into();
    missing.activity.motion = None;
    missing.confirmed = false;
    missing.consumed_food_id = None;
    missing.next = initial.scene.clone();
    let partial = initial.next(&missing).unwrap();
    assert!(!partial.body.fatigue_complete);
    let mut meal = receipt("02-meal");
    meal.event_id = "measured-meal".into();
    meal.action_id = partial.decision.action_id.clone();
    meal.start_ms = 30_000;
    meal.end_ms = 60_000;
    meal.next.nutrition = Some(0.3);
    let mut old = serde_json::to_value(&partial).unwrap();
    for forecast in old["decision"]["ranking"].as_array_mut().unwrap() {
        forecast.as_object_mut().unwrap().remove("body_components");
    }
    for read in [partial, serde_json::from_value(old).unwrap()] {
        near(read.decision.weights[0], 0.32304490390488666);
        let after = read.next(&meal).unwrap();
        let e = after.episodes.last().unwrap();
        assert!(e.nutrition_pair);
        assert!(!e.fatigue_pair);
        near(e.predicted[0].unwrap(), 0.5625);
        near(e.actual[0].unwrap(), 0.365625);
        let diff = e.body_prediction_difference.unwrap();
        near(diff.nutrition.unwrap(), -0.196875);
        assert!(diff.fatigue.is_none());
        near(e.recent_prediction_error.unwrap(), -0.031799732728137284);
        near(e.absolute_error.unwrap(), 0.031799732728137284);
        assert!(e.mask.error_observed);
    }
}

#[test]
fn shared_components_survive_asymmetric_measurements_and_disjoint_support_stays_unknown() {
    let initial = spawn("01-spawn");
    let mut r = receipt("02-meal");
    r.next.nutrition = Some(0.3);
    r.activity.motion = None;
    let after = initial.next(&r).unwrap();
    let e = &after.episodes[0];
    assert!(!e.fatigue_pair);
    assert!(e.nutrition_pair);
    near(
        e.body_prediction_difference.unwrap().nutrition.unwrap(),
        -0.196875,
    );
    assert!(e.body_prediction_difference.unwrap().fatigue.is_none());
    near(
        e.recent_prediction_error.unwrap(),
        -0.196875 * initial.decision.weights[0] / 2.,
    );
    r.activity.motion = Some(Motion::Sprint);
    r.next.nutrition = None;
    let after = initial.next(&r).unwrap();
    let e = &after.episodes[0];
    assert!(e.fatigue_pair);
    assert!(!e.nutrition_pair);
    let diff = e.body_prediction_difference.unwrap();
    assert_eq!(diff.nutrition, None);
    assert!(diff.fatigue.unwrap() < 0.);
    near(
        e.recent_prediction_error.unwrap(),
        diff.fatigue.unwrap() * initial.decision.weights[0] / 2.,
    );
    assert!(
        (e.recent_prediction_error.unwrap()
            - (e.actual[0].unwrap() - e.predicted[0].unwrap()) * initial.decision.weights[0] / 2.)
            .abs()
            > 0.01
    );
    let n = BodyChange {
        nutrition: Some(0.3),
        fatigue: None,
    };
    let f = BodyChange {
        nutrition: None,
        fatigue: Some(0.2),
    };
    assert!(n.difference(f).total().is_none());
    assert!(f.difference(n).total().is_none());

    let mut scene = initial.scene;
    scene.meal.as_mut().unwrap().predicted_nutrition_gain = None;
    scene.work_feasible = false;
    scene.safe_shelter_available = false;
    scene.standing_rest_available = false;
    let unknown = Life::new(scene).unwrap();
    assert_eq!(unknown.decision.selected, Some(Action::Meal));
    let e = unknown
        .next(&receipt("02-meal"))
        .unwrap()
        .episodes
        .remove(0);
    assert!(e.actual[0].is_some() && e.predicted[0].is_none());
    assert!(e.recent_prediction_error.is_none() && e.body_prediction_difference.is_none());
}
