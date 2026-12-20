use super::*;

#[test]
fn only_adjacent_observed_changes_reset_age_and_ten_expires() {
    let mut history = Recent::default();
    let phi = |h: Recent| h.features(&[0.; HIDDEN]).unwrap();
    let first = phi(history);
    assert_eq!(&first[..5], &[1., 0., 0., 0., 0.]);
    assert_eq!(first[15], 1.);
    history.observe([Some(0), None]);
    assert_eq!(history.age, None);
    assert_eq!(&phi(history)[..5], &[1., 0., 1., 0., 0.]);
    history.observe([None, Some(23)]);
    history.observe([Some(10), Some(23)]);
    assert_eq!(history.age, None);
    history.observe([None, Some(24)]);
    assert_eq!(history.age, Some(0));
    for t in 0..10 {
        let features = phi(history);
        assert_eq!(features[5 + t], 1.);
        assert_eq!(features[5..16].iter().sum::<f32>(), 1.);
        history.observe([Some(20), None]);
    }
    assert_eq!(history.age, None);
    assert_eq!(phi(history)[15], 1.);
    history.observe([Some(0), None]);
    assert_eq!(history.age, Some(0));
    history.observe([None, None]);
    history.observe([Some(1), None]);
    assert_eq!(history.age, Some(2));
    let mut other = Recent::default();
    other.observe(history.current);
    assert_eq!(other.age, None);
    assert_ne!(phi(history), phi(other));
}

#[test]
fn transition_and_age_have_separate_paths_to_each_request() {
    let mut head = initial();
    let recent = Recent {
        current: [Some(500), Some(500)],
        age: Some(2),
    };
    let absent = Recent {
        age: None,
        ..recent
    };
    let mut t = [0.; HIDDEN];
    t[2047] = -0.25;
    for i in 0..2 {
        let sign = if i == 0 { 1. } else { -1. };
        head.rows[2 * i].w[7] = 0.125 * sign;
        head.rows[2 * i + 1].w[2063] = 1024. * sign;
        let out = |h: Recent, t: &[f32; HIDDEN]| head.predict(i, h, t, [0.; 30]).unwrap();
        let both = out(recent, &t);
        assert_eq!(&both.features[..5], &[1., 0.5, 1., 0.5, 1.]);
        assert_eq!(both.features[2063], -0.25 / 2048.);
        assert_eq!(&both.values[..2], &[0.5 + sign * 0.125, 0.5 - sign * 0.125]);
        assert_eq!(&out(absent, &t).values[..2], &[0.5, 0.5 - sign * 0.125]);
        assert_eq!(
            &out(recent, &[0.; HIDDEN]).values[..2],
            &[0.5 + sign * 0.125, 0.5]
        );
    }
}

#[test]
fn known_axes_can_cross_old_bounds_and_saturate_while_other_bits_stay_exact() {
    let mut head = initial();
    let mut parent = std::array::from_fn(|i| i as f32 / 32. - 0.3);
    parent[0] = -0.;
    parent[17] = -0.;
    for i in 0..2 {
        for (x, d, value, position) in [
            (500, 0., 0.5, Position::Inside),
            (500, 0.02, 0.52, Position::Inside),
            (500, -0.02, 0.48, Position::Inside),
            (500, -0.5, 0., Position::Zero),
            (500, 0.5, 1., Position::One),
            (500, -1., 0., Position::Below),
            (500, 1., 1., Position::Above),
            (0, 0.25, 0.25, Position::Inside),
            (1000, -0.25, 0.75, Position::Inside),
            (0, 0., 0., Position::Zero),
            (1000, 0., 1., Position::One),
        ] {
            head.rows[2 * i].w[0] = d;
            head.rows[2 * i + 1].w[0] = d;
            for current in [[Some(x); 2], [Some(x), None], [None, Some(x)], [None; 2]] {
                let recent = Recent { current, age: None };
                let pred = head.predict(i, recent, &[0.; HIDDEN], parent).unwrap();
                assert_eq!(pred.parent.map(f32::to_bits), parent.map(f32::to_bits));
                assert_eq!(
                    &pred.values.map(f32::to_bits)[2..],
                    &parent.map(f32::to_bits)[2..]
                );
                for (axis, x) in current.into_iter().enumerate() {
                    if let Some(n) = x {
                        let change = pred.change[axis].unwrap();
                        assert_eq!(change.position, position);
                        assert_eq!(change.delta, d);
                        near(change.raw.into(), f64::from(n) / 1000. + f64::from(d));
                        let p = f64::from(pred.values[axis]);
                        near(p, value);
                        if d.abs() == 0.02 {
                            let lower = 0.5 * (-1_f64 / 60.).exp();
                            assert!(if d > 0. { p > 1. - lower } else { p < lower });
                        }
                    } else {
                        assert!(pred.change[axis].is_none());
                        assert_eq!(pred.values[axis].to_bits(), parent[axis].to_bits());
                    }
                }
            }
        }
    }
}

#[test]
fn nonfinite_values_and_f32_overflow_cannot_be_hidden_by_clipping() {
    for i in 0..2 {
        for axis in 0..2 {
            let mut recent = Recent::default();
            recent.current[axis] = Some(1000);
            let mut head = initial();
            let row = 2 * i + axis;
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(head.predict(i, recent, &[bad; HIDDEN], [0.; 30]).is_err());
                assert!(head.predict(i, recent, &[0.; HIDDEN], [bad; 30]).is_err());
                head.rows[row].w[0] = bad;
                assert!(head.predict(i, recent, &[0.; HIDDEN], [0.; 30]).is_err());
                head.rows[row].w[0] = 0.;
            }
            head.rows[row].w[0] = f32::MAX;
            head.rows[row].w[1 + 2 * axis] = f32::MAX;
            assert!(head.predict(i, recent, &[0.; HIDDEN], [0.; 30]).is_err());
        }
    }
    assert!(
        Recent {
            current: [Some(1001), None],
            age: None
        }
        .features(&[0.; HIDDEN])
        .is_err()
    );
}
