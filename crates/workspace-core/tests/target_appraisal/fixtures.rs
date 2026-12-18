use super::*;
pub fn scope() -> Scope {
    Scope {
        agent_id: "me".into(),
        branch_id: "home".into(),
        run_id: "run".into(),
        world_id: "world".into(),
        world_epoch: 3,
        world_boot_id: "boot".into(),
        body_ref: "body".into(),
        embodiment_epoch: 5,
        target_ref: "pat".into(),
        target_kind: TargetKind::Entity,
    }
}
pub fn profile() -> SyntheticProfile {
    SyntheticProfile {
        predictor: Predictor {
            model_sha256: [1; 32],
            input_schema_sha256: [2; 32],
        },
        axes: std::array::from_fn(|i| Measure {
            method: format!("axis.{i}"),
            normalization: "v2".into(),
            composition: if i == 0 {
                "nutrition.fatigue".into()
            } else {
                "total".into()
            },
        }),
        features: FeatureSpec {
            continuous_id: "speed".into(),
            min: 0.,
            max: 20.,
            category_id: "step".into(),
            categories: vec!["left".into(), "right".into()],
        },
        calibration: Calibration::SyntheticControl {
            assumption_id: "assumed".into(),
        },
    }
}
pub fn engine() -> Appraiser {
    Appraiser::new(scope(), profile()).unwrap()
}
pub fn time(step: u64) -> Time {
    Time {
        ai_ms: step * 100,
        world_ms: step * 200,
    }
}
pub fn blank(step: u64) -> Cycle {
    Cycle {
        scope: scope(),
        at: Stamp {
            revision: step + 1,
            core_step: step,
            time: time(step),
        },
        context: "meal".into(),
        response_kind: Some("assist".into()),
        alternatives: None,
        goals: vec![],
        commitments: vec![],
        observations: vec![],
        recalls: vec![],
    }
}
pub const MEANS: [f32; 8] = [1., 0.5, -0.5, 0., 0.5, -0.5, 1., 0.];
pub fn axes(mu: [f32; 8]) -> [Axis; 8] {
    mu.map(|mean| Axis::SyntheticControl {
        mean,
        uncertainty: 0.0625,
    })
}
pub fn candidate(id: &str, role: Role, mu: [f32; 8]) -> Candidate {
    Candidate {
        id: id.into(),
        role,
        feasible: true,
        permitted: true,
        emergency_allowed: true,
        payload_id: format!("p.{id}"),
        axes: axes(mu),
    }
}
pub fn options(step: u64) -> Alternatives {
    let c = blank(step);
    Alternatives {
        origin: Origin {
            scope: scope(),
            context: c.context,
            at: c.at,
            predictor: profile().predictor,
            horizon: Horizon::Second,
        },
        candidates: vec![
            candidate(&format!("b.{step}"), Role::Base, [-0.5; 8]),
            candidate(&format!("e.{step}"), Role::Engage, MEANS),
            candidate(&format!("d.{step}"), Role::Defer, [0.5; 8]),
        ],
        incumbent: Some(format!("e.{step}")),
        issue: None,
    }
}
pub fn issuing(step: u64) -> Cycle {
    let mut c = blank(step);
    let mut a = options(step);
    a.issue = Some(Issue {
        candidate_id: format!("e.{step}"),
        action_id: format!("act.{step}"),
        prediction_id: format!("pred.{step}"),
        milestone: "arrived".into(),
        distribution: Some(Distribution {
            continuous_mean: 10.,
            probabilities: vec![0.75, 0.25],
        }),
    });
    c.alternatives = Some(a);
    c
}
pub fn event(t: u64, id: u64) -> Observation {
    Observation {
        scope: scope(),
        provenance: Provenance::Observed,
        event_id: format!("e{id}"),
        episode: format!("mem{id}"),
        stream: Stream {
            source_id: "sensor".into(),
            source_boot_id: "boot.4".into(),
            source_seq: id,
        },
        evidence_ref: format!("src.{id}"),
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
pub fn body(t: u64, id: u64) -> Observation {
    let mut o = event(t, id);
    let sample = |prefix: &str, m, h, n| Physical {
        scope: scope(),
        evidence_ref: format!("{prefix}.{id}"),
        measured: time(m),
        health_fraction: Some(h),
        nutrition_fraction: Some(n),
    };
    o.body = Some(Pair {
        before: sample("before", t - 1, 1., 0.25),
        after: sample("src", t, 0.75, 0.75),
    });
    o
}
pub fn response(o: &Observation, answer: Answer) -> Response {
    Response {
        key: ResponseKey {
            person: "pat".into(),
            context: "meal".into(),
            kind: "assist".into(),
        },
        evidence_event: o.event_id.clone(),
        outcome_id: format!("reply.{}", o.event_id),
        answer,
    }
}
pub fn recall(t: u64, id: u64) -> Recall {
    Recall {
        scope: scope(),
        key: format!("recall.{id}.{t}"),
        event_id: format!("e{id}"),
        episode: format!("mem{id}"),
        at: blank(t).at,
    }
}
pub fn reading(i: usize, value: f32) -> Option<Reading> {
    Some(Reading {
        value,
        measure: profile().axes[i].clone(),
    })
}
pub fn result(t: u64, issued: u64, id: u64) -> Observation {
    let mut o = event(t, id);
    let origin = options(issued).origin;
    let mut values = std::array::from_fn(|_| None);
    values[0] = reading(0, 0.);
    values[1] = reading(1, -0.5);
    o.feedback = Some(Feedback {
        prediction: PredictionRef {
            origin,
            payload_id: format!("p.e.{issued}"),
            candidate_id: format!("e.{issued}"),
            prediction_id: format!("pred.{issued}"),
            action_id: format!("act.{issued}"),
            milestone: "arrived".into(),
        },
        outcome_id: format!("out.{issued}"),
        record_id: format!("record.{id}"),
        evidence_event: o.event_id.clone(),
        attribution: Attribution::OwnConfirmed,
        accepted: Some(time(issued)),
        executed: Some(time(issued + 1)),
        axes: values,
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
pub fn terms(id: &str, basis: Basis, due_ms: u64) -> Terms {
    Terms {
        id: id.into(),
        revision: 1,
        success: "crate.at.porch".into(),
        deadline: Some(Deadline {
            time_basis: basis,
            due_ms,
        }),
    }
}
pub fn completion(t: u64, terms: &Terms, p: f32) -> Completion {
    Completion {
        at: blank(t).at,
        predictor: profile().predictor,
        terms: terms.clone(),
        payload_id: format!("finish.{}.{t}", terms.id),
        probability: p,
    }
}
pub fn goal(t: u64, p: f32, cause: Option<u64>) -> ActiveGoal {
    let terms = terms("build", Basis::WorldSim, 5000);
    ActiveGoal {
        prediction: Some(completion(t, &terms, p)),
        terms,
        target: Some("pat".into()),
        priority: 0.75,
        project: true,
        expected_duration_ms: 4000,
        cause_event: cause.map(|id| format!("e{id}")),
    }
}
pub fn receipt(id: &str, rev: u64) -> Receipt {
    let t = Time {
        ai_ms: rev,
        world_ms: rev,
    };
    Receipt {
        event_id: id.into(),
        revision: rev,
        occurred: t,
        received: t,
    }
}
pub fn promise(t: u64, terms: Terms, importance: f32, p: Option<f32>) -> Commitment {
    let id = &terms.id;
    Commitment {
        scope: scope(),
        read_at: time(t),
        read_revision: 2,
        promisor: "me".into(),
        counterparties: vec!["pat".into()],
        required_authorizers: vec!["me".into(), "pat".into()],
        agreement: Some(Agreement {
            terms: terms.clone(),
            proposal: receipt(&format!("offer.{id}"), 1),
            proposed_by: "pat".into(),
            assents: vec![Assent {
                by: "me".into(),
                receipt: receipt(&format!("yes.{id}"), 2),
            }],
        }),
        standing: Standing::Active,
        expected_duration_ms: 1000,
        importance,
        prediction: p.map(|v| completion(t, &terms, v)),
        terms,
    }
}
#[track_caller]
pub fn close(x: impl Into<f64>, expected: f64) {
    let x = x.into();
    assert!(
        (x - expected).abs() <= 0.000005,
        "actual {x}, expected {expected}"
    );
}
#[track_caller]
pub fn reject(a: &mut Appraiser, c: Cycle, error: Error) {
    let before = a.save().unwrap();
    assert_eq!(a.advance(c).unwrap_err(), error);
    assert_eq!(a.save().unwrap(), before);
}
#[track_caller]
pub fn reopen(a: &Appraiser) -> Appraiser {
    let (anchor, bytes) = a.save().unwrap();
    let b = Appraiser::restore(&anchor, &bytes).unwrap();
    assert_eq!(a.state(), b.state());
    assert_eq!(a.inputs(), b.inputs());
    assert_eq!(b.save().unwrap(), (anchor, bytes));
    b
}
