//! Synthetic inputs. No files, saved forecasts or external observations.
use super::*;

pub fn identity() -> Identity {
    Identity {
        agent_id: "me".into(),
        branch_id: "home".into(),
        run_id: "run".into(),
        world_id: "world".into(),
        world_epoch: 1,
        world_boot_id: "start".into(),
        body_ref: "body".into(),
        embodiment_epoch: 1,
    }
}
pub fn profile() -> SyntheticProfile {
    SyntheticProfile {
        predictor: Predictor {
            model_sha256: persistence::digest(b"synthetic predictor"),
            input_schema_sha256: persistence::digest(b"speed 0..20, step left/right"),
        },
        axes: value_formation::AXES.map(|name| Measure {
            method: name.into(),
            normalization: "v2".into(),
            composition: "synthetic".into(),
        }),
        features: FeatureSpec {
            continuous_id: "speed".into(),
            min: 0.,
            max: 20.,
            category_id: "step".into(),
            categories: vec!["left".into(), "right".into()],
        },
        calibration: Calibration::SyntheticControl {
            assumption_id: "example.only".into(),
        },
    }
}
fn time(step: u64) -> Time {
    Time {
        world_ms: 200 * step,
        ai_ms: 100 * step,
    }
}
pub fn stamp(step: u64) -> Stamp {
    Stamp {
        revision: step + 1,
        core_step: step,
        time: time(step),
    }
}
fn row(id: &str, t: u64) -> Cycle {
    Cycle {
        scope: identity().scope(id.into(), TargetKind::Entity),
        at: stamp(t),
        context: "meal".into(),
        response_kind: Some("assist".into()),
        alternatives: None,
        goals: vec![],
        commitments: vec![],
        observations: vec![],
        recalls: vec![],
    }
}
fn origin(c: &Cycle) -> Origin {
    Origin {
        scope: c.scope.clone(),
        context: c.context.clone(),
        at: c.at,
        predictor: profile().predictor,
        horizon: Horizon::Second,
    }
}
fn observation(id: &str, t: u64) -> Observation {
    Observation {
        scope: row("pat", t).scope,
        provenance: Provenance::Observed,
        event_id: id.into(),
        episode: "meal.1".into(),
        stream: Stream {
            source_id: "sensor".into(),
            source_boot_id: "boot".into(),
            source_seq: t,
        },
        evidence_ref: format!("source.{id}"),
        occurred: time(t),
        measured: time(t),
        received: time(t),
        confidence: 1.,
        importance: 1.,
        body: None,
        response: None,
        feedback: None,
    }
}
fn first() -> Cycle {
    let mut c = row("pat", 1);
    let mut o = observation("reply", 1);
    let sample = |reference: &str, t, health, nutrition| Physical {
        scope: c.scope.clone(),
        evidence_ref: reference.into(),
        measured: time(t),
        health_fraction: Some(health),
        nutrition_fraction: Some(nutrition),
    };
    o.body = Some(Pair {
        before: sample("initial", 0, 1., 0.25),
        after: sample(&o.evidence_ref, 1, 0.75, 0.75),
    });
    o.response = Some(Response {
        key: ResponseKey {
            person: "pat".into(),
            context: c.context.clone(),
            kind: "assist".into(),
        },
        evidence_event: o.event_id.clone(),
        outcome_id: "answer".into(),
        answer: Answer::Negative,
    });
    c.observations.push(o);
    c.alternatives = Some(Alternatives {
        origin: origin(&c),
        incumbent: Some("offer".into()),
        candidates: vec![candidate(
            "offer",
            Role::Engage,
            [1., 0.5, -0.5, 0., 0.5, -0.5, 1., 0.],
        )],
        issue: Some(Issue {
            candidate_id: "offer".into(),
            action_id: "go".into(),
            prediction_id: "forecast".into(),
            milestone: "arrival".into(),
            distribution: Some(Distribution {
                continuous_mean: 10.,
                probabilities: vec![0.75, 0.25],
            }),
        }),
    });
    c
}
fn candidate(id: &str, role: Role, means: [f32; 8]) -> Candidate {
    Candidate {
        id: id.into(),
        role,
        feasible: true,
        permitted: true,
        emergency_allowed: true,
        payload_id: format!("payload.{id}"),
        axes: means.map(|mean| Axis::SyntheticControl {
            mean,
            uncertainty: 0.0625,
        }),
    }
}
fn result() -> Observation {
    let mut o = observation("measurement", 11);
    o.received = time(12);
    let mut axes = std::array::from_fn(|_| None);
    for (i, value) in [0., -0.5].into_iter().enumerate() {
        axes[i] = Some(Reading {
            value,
            measure: profile().axes[i].clone(),
        });
    }
    o.feedback = Some(Feedback {
        prediction: PredictionRef {
            origin: origin(&row("pat", 1)),
            payload_id: "payload.offer".into(),
            candidate_id: "offer".into(),
            prediction_id: "forecast".into(),
            action_id: "go".into(),
            milestone: "arrival".into(),
        },
        outcome_id: "arrived".into(),
        record_id: "arrival.1".into(),
        evidence_event: o.event_id.clone(),
        attribution: Attribution::OwnConfirmed,
        accepted: Some(time(2)),
        executed: Some(time(3)),
        axes,
        continuous: Some(Feature {
            id: "speed".into(),
            value: 14.,
            confidence: 0.75,
        }),
        category: Some(Feature {
            id: "step".into(),
            value: "right".into(),
            confidence: 0.25,
        }),
    });
    o
}
pub fn rows(t: u64) -> Vec<Cycle> {
    match t {
        1 => vec![first()],
        2 => {
            let mut c = row("pat", t);
            c.recalls.push(Recall {
                scope: c.scope.clone(),
                key: "remember".into(),
                event_id: "reply".into(),
                episode: "meal.1".into(),
                at: c.at,
            });
            vec![c]
        }
        3 => (0..64).map(|i| row(&format!("t{i:02}"), t)).collect(),
        10 => {
            // Change approach on a different target. The effect reaches
            // the common weights at 11 and Pat's comparison at 12.
            let mut c = row("t00", t);
            c.alternatives = Some(Alternatives {
                origin: origin(&c),
                incumbent: None,
                issue: None,
                candidates: vec![
                    candidate("base", Role::Base, [-0.5; 8]),
                    candidate("near", Role::Engage, [0.5; 8]),
                ],
            });
            vec![c]
        }
        12 | 13 => {
            let mut c = row("pat", t);
            c.observations.push(result());
            vec![c]
        }
        _ => vec![],
    }
}
