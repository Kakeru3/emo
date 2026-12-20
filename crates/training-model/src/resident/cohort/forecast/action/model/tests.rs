//! Small, synthetic observations only. No world, controller, real model
//! or training run is opened from a unit test.
use super::*;
use crate::resident::cohort::audit::Prediction;
use emo_training_data::{Action, Scene};
use head::{Example, Recent};

pub(super) fn sample(tick: u64) -> Sample {
    Sample {
        tick,
        obs: Observation {
            scene: Scene::Work,
            nutrition: Some(500),
            fatigue: Some(500),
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
        chain: sha(b"synthetic"),
    }
}

pub(super) fn pair() -> Pair {
    Pair {
        tick: START,
        predictions: ORDER.map(|request| {
            let sign = if request == Action::Eat { 1f32 } else { -1f32 };
            let mut raw = vec![(-1.5f32).to_bits(); 30];
            raw[0] = sign.to_bits();
            let mut values = raw.clone();
            values[0] = 0.25f32.to_bits();
            values[1] = 0.75f32.to_bits();
            Prediction {
                request,
                transition: vec![sign.to_bits(); 2048],
                raw,
                values,
            }
        }),
    }
}

fn recent(current: Body) -> Recent {
    Recent { current, age: None }
}

fn collect(reading: &Reading, current: Body, endpoints: [Body; 2]) -> Stats {
    Stats::collect([Example {
        current,
        reading,
        endpoints,
    }])
    .unwrap()
}

fn supported() -> Stats {
    let x = [Some(500); 2];
    let initial = Head::zero().first(&pair(), recent(x)).unwrap();
    collect(
        &initial,
        x,
        [[Some(550), Some(480)], [Some(490), Some(475)]],
    )
}

#[test]
fn missing_intervals_age_nine_to_unknown_and_change_on_either_axis() {
    let mut r = Recent::default();
    for x in [[Some(1), None], [None, None], [Some(0), Some(50)]] {
        r.observe(x);
        assert_eq!(r.age, None);
    }
    r.observe([Some(0), Some(51)]);
    assert_eq!(r.age, Some(0));
    let h = Head::zero();
    for age in 1..=9 {
        r.observe([Some(0), None]);
        assert_eq!(r.age, Some(age));
        let result = h.first(&pair(), r).unwrap();
        assert_eq!(result.phi[0][5 + usize::from(age)], 1f32.to_bits());
    }
    r.observe([Some(0), Some(77)]);
    assert_eq!(r.age, None);
    r.observe([Some(2), None]);
    assert_eq!(r.age, Some(0));
}

#[test]
fn features_distinguish_zero_and_missing_and_retain_parent_logits() {
    let h = Head::zero();
    let p = pair();
    let measured = h.first(&p, recent([Some(0), None])).unwrap();
    for (i, phi) in measured.phi.iter().enumerate() {
        assert_eq!(phi.len(), 2064);
        assert_eq!(phi[0..5], [1f32.to_bits(), 0, 1f32.to_bits(), 0, 0]);
        assert!(phi[5..15].iter().all(|&b| b == 0));
        assert_eq!(phi[15], 1f32.to_bits());
        let last = if i == 0 { 1f32 / 2048. } else { -1f32 / 2048. };
        assert!(phi[16..].iter().all(|&b| b == last.to_bits()));
        assert_eq!(measured.values[i][0], 0);
        assert_eq!(measured.values[i][1..], p.predictions[i].values[1..]);
        assert_eq!(measured.values[i][3], (-1.5f32).to_bits());
        assert!(measured.changes[i][1].is_none());
    }
    assert!(h.first(&p, recent([Some(1001), None])).is_err());
    let mut bad = p.clone();
    bad.predictions[1].transition[5] = f32::NAN.to_bits();
    assert!(h.first(&bad, recent([None, None])).is_err());
}

#[test]
fn change_position_precedes_rounding_at_both_endpoints() {
    let h = Head::zero();
    let mut row = h.rows[0].clone();
    let mut phi = vec![0; WIDTH];
    phi[0] = 1f32.to_bits();
    phi[1] = 1f32.to_bits();
    for (bias, position) in [
        (-0.75f32, "below"),
        (-0.5, "zero"),
        (0., "inside"),
        (0.5, "one"),
        (0.75, "above"),
    ] {
        row.w[0] = bias.to_bits();
        let c = row.change(500, &phi).unwrap();
        assert_eq!(c.position, position);
        assert_eq!(f64::from_bits(c.raw), 0.5 + f64::from(bias));
        assert_eq!(
            f64::from_bits(c.clipped),
            (0.5 + f64::from(bias)).clamp(0., 1.)
        );
    }
    row.w[0] = 0.5f32.to_bits();
    row.w[1] = 2f32.powi(-27).to_bits();
    let c = row.change(500, &phi).unwrap();
    assert_eq!(c.position, "above");
    assert_eq!(f64::from_bits(c.raw) as f32, 1.);
    row.w[0] = (-0.5f32).to_bits();
    row.w[1] = (-2f32.powi(-27)).to_bits();
    assert_eq!(row.change(500, &phi).unwrap().position, "below");
}

#[test]
fn synthetic_intercepts_reach_outside_one_second_parent_support() {
    let p = pair();
    let current = [Some(500); 2];
    let first = Head::zero().first(&p, recent(current)).unwrap();
    let mut h = Head::zero();
    h.rows[0].w[0] = 0.02f32.to_bits();
    h.rows[1].w[0] = (-0.02f32).to_bits();
    let read = h.again(&p, current, &first).unwrap();
    let left = (-1f64 / 60.).exp();
    assert!(f64::from(f32::from_bits(read.values[0][0])) > 1. - 0.5 * left);
    assert!(f64::from(f32::from_bits(read.values[0][1])) < 0.5 * left);
    assert_eq!(read.values[0][2..], p.predictions[0].values[2..]);
    assert_eq!(first.values[0][0..2], [0.5f32.to_bits(); 2]);
    assert_eq!(first.phi, read.phi);
}

#[test]
fn first_step_envelope_is_distinct_from_the_stored_prediction() {
    // With all transition magnitudes equal to one this attains the
    // feature L1 upper bound for the known body values.
    let p = pair();
    let current = [Some(617), Some(427)];
    let initial = Head::zero();
    let first = initial.first(&p, recent(current)).unwrap();
    let s = collect(
        &first,
        current,
        [[Some(628), Some(428)], [Some(616), Some(417)]],
    );
    let trained = initial.candidate(&s).unwrap();
    let second = trained.again(&p, current, &first).unwrap();
    let report = first_step(&first, &second);
    for (i, axis) in [0, 1].into_iter().enumerate() {
        let limit = f64::from_bits(
            report["ideal_abs_delta_limit_f64_bits"][i]
                .as_u64()
                .unwrap(),
        );
        assert!((limit - 0.006044).abs() < 1e-9);
        assert!(limit < [0.011, 0.010][axis]);
        let measured = report["measured_delta_f64_bits"][i][axis].as_u64().unwrap();
        assert_eq!(measured, second.changes[i][axis].unwrap().delta);
    }
}

#[test]
fn observed_zero_missing_left_right_and_both_have_distinct_support() {
    let x = [Some(0), None];
    let first = Head::zero().first(&pair(), recent(x)).unwrap();
    let s = collect(&first, x, [[Some(0), Some(1)], [None, None]]);
    assert_eq!(s.valid, [1, 0, 0, 0]);
    assert_eq!(s.missing_x, [0, 1, 0, 1]);
    assert_eq!(s.missing_y, [0, 0, 1, 1]);
    assert_eq!(s.n, 1);
    assert_eq!(s.mean, Some(0));
    let mismatched = Example {
        current: [None, None],
        reading: &first,
        endpoints: [[None; 2]; 2],
    };
    assert!(Stats::collect([mismatched]).is_err());
}

#[test]
fn loss_uses_unclipped_error_and_one_global_denominator() {
    let x = [Some(0), None];
    let mut h = Head::zero();
    h.rows[0].w[0] = 2f32.to_bits();
    h.rows[2].w[0] = (-2f32).to_bits();
    let reading = h.first(&pair(), recent(x)).unwrap();
    let s = collect(&reading, x, [[Some(0), None], [Some(1000), None]]);
    assert_eq!(s.valid, [1, 0, 1, 0]);
    assert_eq!(s.n, 2);
    assert_eq!(s.mean, Some(2f64.to_bits()));
    assert_eq!(s.q[0][0], 0.5f64.to_bits());
    assert_eq!(s.q[2][0], (-0.5f64).to_bits());
    assert_eq!(s.q[2][16], (0.5f64 / 2048.).to_bits());
    assert_eq!(reading.values[0][0], 1f32.to_bits());
    assert_eq!(reading.values[1][0], 0);
}

#[test]
fn empty_and_unsupported_rows_preserve_weights_moments_and_clocks() {
    let h = Head::zero().candidate(&supported()).unwrap();
    let p = pair();
    let empty = [None; 2];
    let missing = h.first(&p, recent(empty)).unwrap();
    let before = usage();
    let stats = collect(&missing, empty, [empty; 2]);
    assert_eq!(stats.n, 0);
    assert!(stats.mean.is_none());
    assert_eq!(stats.missing_x, [1; 4]);
    assert_eq!(stats.missing_y, [1; 4]);
    assert_eq!(h.candidate(&stats).unwrap(), h);
    assert_eq!(usage(), before);
    let x = [Some(500); 2];
    let reading = h.first(&p, recent(x)).unwrap();
    let stats = collect(&reading, x, [empty, [Some(470), None]]);
    let next = h.candidate(&stats).unwrap();
    assert_eq!(next.clocks(), [1, 1, 2, 1]);
    for i in [0, 1, 3] {
        assert_eq!(next.rows[i], h.rows[i]);
    }
    assert_ne!(next.rows[2].m, h.rows[2].m);
}

#[test]
fn tiny_gradient_nonzero_second_moment_epsilon_and_decay_are_effective() {
    let mut s = supported();
    let q = 1e-11f64;
    s.q[0][0] = q.to_bits();
    let mut h = Head::zero().candidate(&s).unwrap();
    assert_eq!(h.rows[0].m[0], ((q / 10.) as f32).to_bits());
    assert_eq!(h.rows[0].v[0], ((q * q / 1000.) as f32).to_bits());
    assert_ne!(h.rows[0].v[0], 0);
    let expected = (-0.001 * q / (q + 1e-8)) as f32;
    assert_eq!(h.rows[0].w[0], expected.to_bits());
    h.rows[0].w[0] = 0.5f32.to_bits();
    h.rows[0].m[0] = 0;
    h.rows[0].v[0] = 0;
    s.q[0][0] = 0;
    let next = h.candidate(&s).unwrap();
    assert_eq!(next.rows[0].w[0], 0.499995f32.to_bits());
    assert_eq!(next.rows[0].k, 2);
}

#[test]
fn final_row_failure_cannot_commit_any_earlier_candidate() {
    for (case, expected) in [
        "head clock overflow",
        "negative second moment",
        "bad head shape or value",
        "nonfinite or unrepresentable value",
        "nonfinite or unrepresentable value",
        "gradient dimension",
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = supported();
        let mut h = Head::zero().candidate(&s).unwrap();
        match case {
            0 => h.rows[3].k = u64::MAX,
            1 => h.rows[3].v[0] = (-1f32).to_bits(),
            2 => h.rows[3].m[1] = f32::NAN.to_bits(),
            3 => s.q[3][WIDTH - 1] = f64::INFINITY.to_bits(),
            4 => s.q[3][WIDTH - 1] = 1e26f64.to_bits(),
            _ => s.q[3].truncate(WIDTH - 1),
        }
        let before = encode(&h).unwrap();
        assert_eq!(h.candidate(&s).unwrap_err(), expected);
        assert_eq!(encode(&h).unwrap(), before);
    }
}

#[test]
fn head_reload_requires_exact_generation_origin_and_ordered_proof() {
    let initial = Head::zero();
    let trained = initial.candidate(&supported()).unwrap();
    let id = json!({"run":"a","parent":"p","generation":GENERATION});
    let proof = json!({"initial":"i","records":[1191,1192],"update":"u"});
    let zero = initial.snapshot(&id, None).unwrap();
    let one = trained.snapshot(&id, Some(&proof)).unwrap();
    assert_eq!(Head::load(&zero, &id, None).unwrap(), initial);
    assert_eq!(Head::load(&one, &id, Some(&proof)).unwrap(), trained);
    assert!(Head::load(&one, &id, None).is_err());
    assert!(Head::load(&zero, &id, Some(&proof)).is_err());
    for key in ["run", "parent", "generation"] {
        let mut other = id.clone();
        other[key] = json!("other");
        assert!(Head::load(&one, &other, Some(&proof)).is_err());
        assert!(Head::load(&zero, &other, None).is_err());
    }
    let mut swapped = proof.clone();
    swapped["records"] = json!([1192, 1191]);
    assert!(Head::load(&one, &id, Some(&swapped)).is_err());
    let mut wire: Value = decode(&zero).unwrap();
    wire["rows"][1]["m"][0] = json!(1);
    assert_eq!(
        Head::load(&encode(&wire).unwrap(), &id, None).unwrap_err(),
        "nonzero initial row"
    );
}

#[test]
fn canonical_head_rejects_changed_inner_values_even_after_outer_rehash() {
    let trained = Head::zero().candidate(&supported()).unwrap();
    let id = json!({"run":"local","parent":"one"});
    let proof = json!({"uses":1});
    let snapshot = trained.snapshot(&id, Some(&proof)).unwrap();
    for case in 0..9 {
        let mut wire: Value = decode(&snapshot).unwrap();
        match case {
            0 => wire["rows"][0]["w"][0] = json!(trained.rows[0].w[0] ^ 1),
            1 => wire["rows"][2]["k"] = json!(2),
            2 => wire["rows"][3]["v"][5] = json!((-0.1f32).to_bits()),
            3 => wire["rows"][2]["m"][8] = json!(f32::INFINITY.to_bits()),
            4 => wire["rows"][1]["w"] = json!([0]),
            5 => wire["order"] = json!(["EN", "EF", "RF", "RN"]),
            6 => wire["shape"] = json!([4, 2047]),
            7 => wire["extra"] = json!(1),
            _ => wire["rows"][0]["extra"] = json!(1),
        }
        let invalid = encode(&wire).unwrap();
        let new_pin = sha(&invalid);
        assert_ne!(new_pin, sha(&snapshot));
        assert!(Head::load(&invalid, &id, Some(&proof)).is_err());
    }
}
