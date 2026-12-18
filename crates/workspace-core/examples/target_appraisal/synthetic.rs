use super::*;
use body_life::physiology::BodyChange;

fn time(t: u64) -> Time {
    Time {
        ai_ms: 100 * t,
        world_ms: 200 * t,
    }
}
fn change(nutrition: f32) -> f32 {
    BodyChange::from_pairs(Some(0.25), Some(nutrition.into()), Some(0.2), Some(0.4))
        .total()
        .unwrap() as f32
}
fn alternatives(t: u64) -> Alternatives {
    let candidate = |role: Role, prefix: &str, means: [f32; 8]| Candidate {
        role,
        id: format!("{prefix}.{t}"),
        payload_id: format!("payload.{prefix}.{t}"),
        feasible: true,
        permitted: true,
        emergency_allowed: true,
        axes: means.map(|mean| Axis::SyntheticControl {
            mean,
            uncertainty: 0.0625,
        }),
    };
    let mut engage = [change(0.5), 0.5, -0.5, 0., 0.5, -0.5, 1., 0.];
    if t == 12 {
        engage[0] = -0.75;
    }
    Alternatives {
        origin: Origin {
            scope: scope(),
            context: "delivery".into(),
            at: input(t, t * 200).at,
            predictor: profile().predictor,
            horizon: Horizon::Second,
        },
        candidates: vec![
            candidate(Role::Base, "base", [-0.5; 8]),
            candidate(Role::Engage, "offer", engage),
            candidate(Role::Distance, "far", [0.5; 8]),
        ],
        incumbent: Some(format!("offer.{t}")),
        issue: (t == 1).then(|| Issue {
            candidate_id: "offer.1".into(),
            action_id: "go".into(),
            prediction_id: "forecast".into(),
            milestone: "porch".into(),
            distribution: Some(Distribution {
                continuous_mean: 10.,
                probabilities: vec![0.75, 0.25],
            }),
        }),
    }
}
fn observation(id: &str, seq: u64, at: u64) -> Observation {
    Observation {
        scope: scope(),
        provenance: Provenance::Observed,
        event_id: id.into(),
        episode: format!("memory.{id}"),
        stream: Stream {
            source_id: "sensor".into(),
            source_boot_id: "start".into(),
            source_seq: seq,
        },
        evidence_ref: format!("observed.{id}"),
        occurred: time(at),
        measured: time(at),
        received: time(12),
        confidence: 1.,
        importance: 1.,
        body: None,
        response: None,
        feedback: None,
    }
}
fn feedback(nutrition: f32) -> Observation {
    let mut o = observation("seen", 1, 11);
    let sample = |label: &str, t, h, n| Physical {
        scope: scope(),
        evidence_ref: label.into(),
        measured: time(t),
        health_fraction: Some(h),
        nutrition_fraction: Some(n),
    };
    o.body = Some(Pair {
        before: sample("before", 1, 1., 0.25),
        after: sample(&o.evidence_ref, 11, 0.75, nutrition),
    });
    let mut values = std::array::from_fn(|_| None);
    for (i, value) in [change(nutrition), -0.5].into_iter().enumerate() {
        values[i] = Some(Reading {
            value,
            measure: profile().axes[i].clone(),
        });
    }
    o.feedback = Some(Feedback {
        prediction: PredictionRef {
            origin: alternatives(1).origin,
            payload_id: "payload.offer.1".into(),
            candidate_id: "offer.1".into(),
            prediction_id: "forecast".into(),
            action_id: "go".into(),
            milestone: "porch".into(),
        },
        outcome_id: "arrival".into(),
        record_id: "arrival.1".into(),
        evidence_event: o.event_id.clone(),
        attribution: Attribution::OwnConfirmed,
        accepted: Some(time(2)),
        executed: Some(time(3)),
        axes: values,
        continuous: Some(Feature {
            id: "distance".into(),
            value: 14.,
            confidence: 0.75,
        }),
        category: Some(Feature {
            id: "step".into(),
            value: "right".into(),
            confidence: 0.25,
        }),
    });
    o.response = Some(Response {
        key: ResponseKey {
            person: "pat".into(),
            context: "delivery".into(),
            kind: "help".into(),
        },
        evidence_event: o.event_id.clone(),
        outcome_id: "help.1".into(),
        answer: Answer::Negative,
    });
    o
}
fn cycle(t: u64, nutrition: f32) -> Cycle {
    let mut c = input(t, t * 200);
    c.response_kind = Some("help".into());
    c.alternatives = Some(alternatives(t));
    let terms = Terms {
        id: "project".into(),
        revision: 1,
        success: "porch".into(),
        deadline: Some(Deadline {
            time_basis: Basis::AiLogical,
            due_ms: 1800,
        }),
    };
    c.goals.push(ActiveGoal {
        terms: terms.clone(),
        target: Some("pat".into()),
        priority: 0.75,
        project: true,
        expected_duration_ms: 1500,
        prediction: Some(Completion {
            at: c.at,
            predictor: profile().predictor,
            terms,
            payload_id: format!("project.{t}"),
            probability: if t < 12 { 0.875 } else { 0.375 },
        }),
        cause_event: (t == 12).then(|| "delay".into()),
    });
    if t >= 12 {
        c.observations.push(feedback(nutrition));
    }
    if t == 12 {
        c.observations.push(observation("delay", 2, 12));
    }
    if t >= 13 {
        c.recalls.push(Recall {
            scope: scope(),
            key: "remember".into(),
            event_id: "seen".into(),
            episode: "memory.seen".into(),
            at: input(13, 2600).at,
        });
    }
    c
}
fn sequence(nutrition: f32, assume: bool) -> (Value, f32) {
    let mut p = profile();
    if assume {
        p.calibration = Calibration::SyntheticControl {
            assumption_id: "synthetic-only".into(),
        };
    }
    let mut continuous = Appraiser::new(scope(), p.clone()).unwrap();
    let mut restart = continuous.clone();
    let mut rows = vec![];
    let mut anchors = vec![];
    let mut error = 0.;
    for t in 1..=14 {
        let c = cycle(t, nutrition);
        let previous = continuous.state().weights;
        let s = continuous.advance(c.clone()).unwrap();
        restart.advance(c.clone()).unwrap();
        if matches!(t, 1 | 13) {
            let (anchor, bytes) = restart.save().unwrap();
            restart = Appraiser::restore(&anchor, &bytes).unwrap();
            anchors.push(anchor);
        }
        assert_eq!(restart.state(), s);
        assert_eq!(s.at, c.at);
        let v = s.projection.current.values;
        for g in [&s.projection.fast, &s.projection.mid, &s.projection.slow] {
            assert_eq!(g.last_update_sim_time_ms, t * 100);
            for (i, x) in g.values.array().into_iter().enumerate() {
                assert!(((if i < 10 { 0. } else { -1. })..=1.).contains(&x));
            }
        }
        if t == 12 {
            error = v.recent_prediction_error;
            let diff = f64::from(change(nutrition)) - f64::from(change(0.5));
            close(error, (previous[0] * diff - previous[1]) / 2.);
            close(v.self_discrepancy, if assume { 0.3375 } else { 0. });
            assert_eq!(s.issued["go"].self_event.is_some(), assume);
            assert_eq!(v.progress_block, 0.375);
            assert_eq!(
                s.audit.deliveries[0].bodily_signal,
                Some(0.25 + (nutrition - 0.25).abs())
            );
            assert_eq!(v.expected_reciprocity, 0.);
        }
        if t >= 13 {
            close(v.expected_reciprocity, -0.2);
            assert_eq!(s.beliefs[0].count, 1);
            assert!(s.audit.deliveries[0].duplicate);
            assert_eq!(s.audit.impulse[11], 0.);
            assert_eq!(s.audit.impulse[7], 0.);
            if t == 13 {
                close(
                    s.audit.impulse[0],
                    0.2 * f64::from(0.25 + (nutrition - 0.25).abs()),
                );
            } else {
                assert_eq!(s.audit.impulse, [0.; 12]);
            }
        }
        rows.push(json!({"input":c,"projection":s.projection,"audit":s.audit}));
    }
    let (anchor, bytes) = continuous.save().unwrap();
    assert_eq!(restart.save().unwrap().1, bytes);
    (
        json!({"profile":p,"nutrition_before":0.25,"nutrition_after":nutrition,
        "predicted_nutrition":0.5,"fatigue_before":0.2,"fatigue_after":0.4,
        "predicted_body":change(0.5),"measured_body":change(nutrition),
        "rows":rows,"resumed_from":anchors,"same_bytes":true,"final":anchor,
        "issued":continuous.state().issued}),
        error,
    )
}
pub(super) fn run() -> Value {
    let (control, a) = sequence(0.75, true);
    let (changed, b) = sequence(0.5, true);
    let (ordinary, c) = sequence(0.75, false);
    assert!(a > b);
    assert_eq!(a, c);
    json!({"calibration_assumed":control,"different_nutrition":changed,"uncalibrated":ordinary,
        "signed_errors":[a,b,c]})
}
