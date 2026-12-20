use super::*;
use cycle_encoder::source::SEED;
use emo_training_data::{Kind, Scene};

mod fit_checks;
mod forecast;
mod integration;
mod storage;

fn spec() -> Spec {
    Spec::standard(Kind::Short, 61, SEED)
}

fn initial() -> Head {
    Head::zero(&"1".repeat(64))
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() <= 1e-6, "{actual} != {expected}");
}

fn fake_observation(action: Action, receipt: Option<bool>, body: Body) -> Observation {
    Observation {
        scene: Scene::Work,
        nutrition: body[0],
        fatigue: body[1],
        project_progress: None,
        known_promise: None,
        observed_promise_event: None,
        notice: None,
        last_notice: None,
        project_epoch: None,
        partner_response: None,
        task_succeeded: None,
        action,
        receipt,
        observed_shared_completions: 0,
        observed_replies: 0,
    }
}

fn synthetic(head: &Head, tick: u64, current: Body, endpoints: [Body; 2]) -> Example {
    let recent = Recent { current, age: None };
    let predictions =
        std::array::from_fn(|i| head.predict(i, recent, &[0.; HIDDEN], [0.; 30]).unwrap());
    let forecast = Forecast {
        spec: spec(),
        tick,
        sim_ms: tick * 100,
        source_sha256: "2".repeat(64),
        forward_sha256: "3".repeat(64),
        parent_sha256: head.parent_sha256.clone(),
        head_sha256: head.save().unwrap().sha256,
        observed_action: Action::Work,
        current,
        change_age: None,
        predictions,
    };
    let traces = std::array::from_fn(|i| Trace {
        request: REQUESTS[i],
        observations: std::array::from_fn(|step| match step {
            0 => fake_observation(REQUESTS[i], [Some(false), None][i], [None; 2]),
            9 => fake_observation(Action::Work, Some(true), endpoints[i]),
            _ => fake_observation(Action::Work, None, [None; 2]),
        }),
    });
    Example { forecast, traces }
}
