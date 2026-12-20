//! Handwritten observation fragments. No Registry, live models or files.
use super::*;
use emo_training_data::Observation;

pub(super) fn sample(tick: u64) -> Sample {
    Sample {
        tick,
        obs: Observation {
            scene: Scene::Work,
            nutrition: Some(0),
            fatigue: None,
            project_progress: None,
            known_promise: None,
            observed_promise_event: None,
            notice: None,
            last_notice: None,
            project_epoch: None,
            partner_response: None,
            task_succeeded: None,
            action: Action::Work,
            receipt: None,
            observed_shared_completions: 0,
            observed_replies: 0,
        },
        facts: Default::default(),
        audit: Default::default(),
        chain: String::new(),
    }
}

fn seal(s: &mut Sample, previous: &str) {
    s.chain = digest(json!([DATA, previous, s.tick, s.obs, s.facts]));
}

#[test]
fn actor_promise_and_observation_chain_are_separate_checks() {
    let history = History::start(0).unwrap();
    let mut s = sample(1);
    s.facts.cue = [Some(Action::Work), Some(Action::Cooperate)];
    s.facts.agreement = Some((1, 66));
    s.obs.known_promise = Some(Promise::Awaiting);
    s.obs.observed_promise_event = Some(Promise::Awaiting);
    seal(&mut s, &history.chain);
    history.clone().read(&s, None).unwrap();
    // A false private trace cannot supply an observation or affect its chain.
    s.audit.nutrition = 900;
    history.clone().read(&s, None).unwrap();
    let err = |v: &Sample| history.clone().read(v, None).unwrap_err();
    s.obs.receipt = Some(false);
    assert!(err(&s).contains("observation chain"));
    s.obs.action = Action::Eat;
    seal(&mut s, &history.chain);
    assert!(err(&s).contains("action or request"));
    s.obs.action = Action::Work;
    s.obs.observed_promise_event = Some(Promise::Missed);
    seal(&mut s, &history.chain);
    assert!(err(&s).contains("initial agreement"));
    assert!(History::start(6).is_err());
}

pub(super) fn origin() -> History {
    History {
        tick: 1191,
        chain: digest(json!("synthetic origin")),
        ..History::default()
    }
}

pub(super) fn branch(request: Action) -> Vec<Sample> {
    let mut previous = digest(json!([DATA, origin().chain, 1191, request]));
    (1192..=1201)
        .map(|t| {
            let mut s = sample(t);
            s.facts.cue = [Some(Action::Ask), Some(Action::Explore)];
            if t == 1192 {
                s.obs.action = request;
                if request == Action::Eat {
                    s.obs.receipt = Some(false);
                }
            }
            if t == 1201 {
                s.obs.scene = Scene::Shared;
                s.obs.nutrition = Some(20);
                s.facts.cue = [Some(Action::Rest), Some(Action::Eat)];
                s.facts.agreement = Some((1201, 1266));
                s.obs.known_promise = Some(Promise::Awaiting);
                s.obs.observed_promise_event = Some(Promise::Awaiting);
            }
            seal(&mut s, &previous);
            previous.clone_from(&s.chain);
            s
        })
        .collect()
}

#[test]
fn request_must_be_first_only_and_bound_to_the_same_prefix() {
    let mut samples = branch(Action::Eat);
    let verify = |b: &[Sample]| origin().branch(Action::Eat, b);
    verify(&samples).unwrap();
    assert!(verify(&samples[..9]).unwrap_err().contains("branch length"));
    assert!(
        verify(&branch(Action::Rest))
            .unwrap_err()
            .contains("action or request")
    );
    let mut wrong = origin();
    wrong.chain = digest(json!("other"));
    assert!(
        wrong
            .branch(Action::Eat, &samples)
            .unwrap_err()
            .contains("observation chain")
    );
    samples[9].tick = 1202;
    assert!(verify(&samples).unwrap_err().contains("observation time"));
    samples[9].tick = 1201;
    samples[1].obs.action = Action::Eat;
    assert!(verify(&samples).unwrap_err().contains("action or request"));
}
