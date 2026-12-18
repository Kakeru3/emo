use super::*;
use emo_workspace_core::appraisal::{CAPACITY, GAIN, TAU_SECONDS};
use serde_json::{Value, json};
use std::collections::BTreeSet;

// Only the keywords used in the closed TargetAppraisalState subtree.
fn validate(defs: &Value, s: &Value, v: &Value) {
    if let Some(name) = s["$ref"].as_str() {
        let name = name.strip_prefix("#/$defs/").unwrap();
        assert!(defs[name].is_object());
        validate(defs, &defs[name], v);
    }
    if let Some(schemas) = s["allOf"].as_array() {
        for child in schemas {
            validate(defs, child, v);
        }
    }
    if let Some(choices) = s["anyOf"].as_array() {
        assert_eq!(choices.len(), 2);
        validate(defs, &choices[usize::from(v.is_null())], v);
    }
    if let Some(values) = s["enum"].as_array() {
        assert!(values.contains(v));
    }
    if let Some(constant) = s.get("const") {
        assert_eq!(constant, v);
    }
    if let Some(props) = s["properties"].as_object() {
        for (k, sub) in props {
            validate(defs, sub, v.get(k).unwrap());
        }
    }
    match s["type"].as_str() {
        None => (),
        Some("null") => assert!(v.is_null()),
        Some("object") => {
            let actual = v
                .as_object()
                .unwrap()
                .keys()
                .map(|k| k.as_str())
                .collect::<BTreeSet<_>>();
            let expected = s["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            assert_eq!(actual, expected);
            assert_eq!(s["additionalProperties"], false);
        }
        Some("array") => {
            let xs = v.as_array().unwrap();
            assert!(
                (s["minItems"].as_u64().unwrap()..=s["maxItems"].as_u64().unwrap())
                    .contains(&(xs.len() as u64))
            );
            for x in xs {
                validate(defs, &s["items"], x);
            }
        }
        Some("string") => {
            assert_eq!(s["pattern"], "^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$");
            let text = v.as_str().unwrap();
            assert!(text.len() <= 128 && text.as_bytes()[0].is_ascii_alphanumeric());
            assert!(
                text.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            );
        }
        Some("boolean") => assert!(v.is_boolean()),
        Some(kind @ ("integer" | "number")) => {
            if kind == "integer" {
                assert!(v.is_u64());
            }
            assert!(
                (s["minimum"].as_f64().unwrap()..=s["maximum"].as_f64().unwrap())
                    .contains(&v.as_f64().unwrap())
            );
        }
        other => panic!("unexpected schema {other:?}"),
    }
}

fn inputs(t: u64) -> Cycle {
    let mut c = if t == 1 { issuing(t) } else { blank(t) };
    let mut a = c.alternatives.take().unwrap_or_else(|| options(t));
    if t == 11 {
        a.candidates[1].axes = axes([-0.5; 8]);
    }
    if t == 12 {
        a.candidates[1].axes = axes([-1.; 8]);
    }
    c.alternatives = Some(a);
    let related = goal(t, if t == 1 { 0.875 } else { 0.375 }, (t == 2).then_some(2));
    let mut other = related.clone();
    other.target = Some("lee".into());
    other.priority = 0.25;
    other.terms.id = "unrelated".into();
    other.prediction = None;
    other.cause_event = None;
    c.goals = vec![related, other];
    let mut x = promise(
        t,
        terms("delivery", Basis::AiLogical, 1500),
        0.75,
        Some(0.25),
    );
    x.expected_duration_ms = 2000;
    c.commitments.push(x);
    if t <= 2 {
        let mut o = body(1, 1);
        o.response = Some(response(&o, Answer::Negative));
        c.observations.push(o);
    }
    if t == 2 {
        c.observations.push(event(2, 2));
    }
    if (12..=13).contains(&t) {
        let mut o = result(11, 1, 3);
        o.received = time(12);
        c.observations.push(o);
    }
    if t >= 13 {
        c.recalls.push(recall(13, 1));
    }
    c
}
fn signals(t: u64, w: [f64; 8]) -> [f64; 8] {
    let (pull, gap, urgent, project, block) = if t == 0 {
        (0., 0., 0., 0., 0.)
    } else {
        let (u, _, _, _) = forecast(t, w);
        let urgent = 1. - (1500. - 100. * t as f64) / 2000.;
        (
            (u + 0.5).max(0.) / 2.,
            urgent * 0.75,
            urgent,
            (1. - (5000. - 200. * t as f64) / 4000.).max(0.),
            if t == 2 { 0.375 } else { 0. },
        )
    };
    [
        -0.2,
        -0.2,
        -0.25,
        0.,
        pull - 0.25,
        (gap + urgent - 0.25).min(1.),
        -0.25,
        (project + block - 0.25).min(1.),
    ]
}
fn forecast(t: u64, w: [f64; 8]) -> (f64, f64, f64, f64) {
    let e = match t {
        11 => [-0.5; 8],
        12 => [-1.; 8],
        _ => MEANS.map(f64::from),
    };
    let mut gain = 0.;
    let mut loss = 0.;
    for (x, weight) in e.into_iter().zip(w) {
        gain += weight * x.max(0.);
        loss += weight * (-x).max(0.);
    }
    let u = gain - loss;
    (
        u,
        gain,
        loss,
        (0.5 - u.min(-0.5)) / 2. * (1. - 0.0625 / 0.25),
    )
}
#[test]
fn ac2_ac3_ac4_ac5_ac6_ac7_f64_every_cycle_and_schema() {
    let cfg: Value =
        serde_json::from_str(include_str!("../../../../docs/06_reference_config.json")).unwrap();
    let cfg = &cfg["appraisal"];
    assert_eq!(cfg["components"], json!(COMPONENTS));
    assert_eq!(cfg["tau_s"], json!(TAU_SECONDS.map(|v| v as u64)));
    assert_eq!(cfg["impulse_gain"], json!(GAIN));
    assert_eq!(cfg["event_batch_capacity"], CAPACITY);
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../docs/08_core_payloads.schema.json"
    ))
    .unwrap();
    let defs = &schema["$defs"];
    let mut a = engine();
    let mut continued = engine();
    let mut prior_eval = [0.125; 8];
    let mut nonzero = [false; 12];
    for t in 1..=14 {
        let c = inputs(t);
        let w = a.state().weights;
        let old = a.state().projection.clone();
        let p = signals(t - 1, prior_eval);
        let raw = p.map(|v| 0.125 * v.exp());
        let sum = raw.iter().sum::<f64>();
        let (u, gain, loss, control) = forecast(t, w);
        let pull = (u + 0.5).max(0.) / 2.;
        let b = 0.5 * 0.75 + 0.5 * (1_f64.max((u + 0.5).abs())) / 2.;
        let gap = (1. - (1500. - 100. * t as f64) / 2000.) * (1. - 0.25);
        let beta = if t == 1 { 0. } else { 4. / 5. - 1. };
        let steady = [
            b, gain, loss, control, 0.25, 0., gap, 0., pull, 0.5, beta, 0.,
        ];
        let q = [
            1.,
            1.,
            1.,
            1.,
            1.,
            0.,
            1.,
            0.,
            1.,
            1.,
            if t == 1 { 0. } else { 0.2 },
            0.,
        ];
        let mut impulse = [0.; 12];
        let mut impulse_q = [0.; 12];
        let mut current = steady;
        let mut current_q = q;
        match t {
            1 => {
                current[0] = 0.75;
                impulse[0] = 0.25 + 0.5;
                impulse_q[0] = 1.;
            }
            2 => {
                current[5] = 0.75 * (0.875 - 0.375);
                impulse[5] = current[5];
                impulse_q[5] = 1.;
                current_q[5] = 1.;
            }
            12 => {
                current[7] = 0.75 * (14. - 10.) / 20. + 0.25 * (1. - 0.25);
                current[11] = -(w[0] + w[1]) / 2.;
                for i in [7, 11] {
                    impulse[i] = current[i];
                }
                impulse_q[7] = (0.75 + 0.25) / 2.;
                impulse_q[11] = 2. / 8.;
                current_q[7] = (0.75 + 0.25) / 2.;
                current_q[11] = 2. / 8.;
            }
            13 => {
                impulse[0] = 0.75 * 0.2;
                impulse_q[0] = 0.2;
            }
            _ => (),
        }
        continued.advance(c.clone()).unwrap();
        if [1, 12, 13].contains(&t) {
            continued = reopen(&continued);
        }
        let s = a.advance(c).unwrap();
        assert_eq!(s, continued.state());
        assert_eq!(s.at, blank(t).at);
        let trace = &s.projection;
        validate(defs, &defs["TargetAppraisalState"], &json!(trace));
        let weights = s.audit.weights.as_ref().unwrap();
        assert_eq!(weights.previous_at, blank(t - 1).at);
        assert_eq!(weights.previous, w);
        assert_eq!(weights.learned, [0.125; 8]);
        assert!(weights.missing_terms[4].contains(&"relationship_prediction".to_string()));
        for j in 0..8 {
            close(weights.pressure[j], p[j]);
            close(s.weights[j], raw[j] / sum);
        }
        let mask = trace.current.input_missing_mask.array();
        assert_eq!(
            mask,
            [
                false,
                false,
                false,
                false,
                false,
                t != 2,
                false,
                t != 12,
                false,
                false,
                false,
                true
            ]
        );
        assert_eq!(trace.current.stale_mask.array(), [false; 12]);
        assert_eq!(trace.current.calculated_sim_time_ms, t * 100);
        let last = if t == 1 || t >= 13 {
            "e1"
        } else if t < 12 {
            "e2"
        } else {
            "e3"
        };
        for i in 0..12 {
            close(trace.current.values.array()[i], current[i]);
            close(trace.current.confidence.array()[i], current_q[i]);
            close(s.audit.impulse[i], impulse[i]);
            close(s.audit.confidence_impulse[i], impulse_q[i]);
            nonzero[i] |= current[i] != 0.;
        }
        for (before, next, tau, k) in [
            (&old.fast, &trace.fast, 2., 0.2),
            (&old.mid, &trace.mid, 120., 0.05),
            (&old.slow, &trace.slow, 7200., 0.01),
        ] {
            let rho = (-0.1_f64 / tau).exp();
            assert_eq!(next.last_update_sim_time_ms, t * 100);
            assert_eq!(next.input_missing_mask.array(), mask);
            assert_eq!(next.last_impulse_event_id.as_deref(), Some(last));
            for i in 0..12 {
                let v = rho * f64::from(before.values.array()[i])
                    + (1. - rho) * steady[i]
                    + k * impulse[i];
                let confidence = rho * f64::from(before.confidence.array()[i])
                    + (1. - rho) * q[i]
                    + k * impulse_q[i];
                close(
                    next.values.array()[i],
                    v.clamp(if i >= 10 { -1. } else { 0. }, 1.),
                );
                close(next.confidence.array()[i], confidence.clamp(0., 1.));
            }
        }
        if t == 12 {
            let detail = s.audit.deliveries[0].feedback.as_ref().unwrap();
            assert_eq!(detail.prediction.origin.at, blank(1).at);
            assert!(
                trace
                    .current
                    .source_forecast_payload_ids
                    .contains(&"p.e.1".into())
            );
            assert_eq!(
                trace.current.source_event_ids,
                ["e1", "e3", "offer.delivery", "yes.delivery"]
            );
            assert_eq!(detail.issued_weights, s.issued["act.1"].weights);
            for wrong in [s.weights, detail.issued_weights, [0.125; 8]] {
                assert!((current[11] + (wrong[0] + wrong[1]) / 2.).abs() > 0.000005);
            }
        }
        prior_eval = w;
    }
    assert_eq!(nonzero, [true; 12]);
    assert_eq!(a.save().unwrap(), continued.save().unwrap());
    println!(
        "14 cycles, 168 current and 504 trace values plus confidence, pressures, masks, 3 restores"
    );
}
