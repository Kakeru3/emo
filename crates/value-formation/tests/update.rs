use value_formation::*;

fn gated(history: Axes<f64>) -> WeightUpdate {
    update_weights(UNIFORM_WEIGHTS, history, 20, 1234, 601234)
        .unwrap()
        .unwrap()
}

#[test]
fn count_and_elapsed_time_are_independent_gates() {
    for (count, elapsed, due) in [
        (19, 599999, false),
        (19, 600000, false),
        (20, 599999, false),
        (20, 600000, true),
        (21, 600001, true),
    ] {
        let start = 8_000_000;
        let result =
            update_weights(UNIFORM_WEIGHTS, [0.0; 8], count, start, start + elapsed).unwrap();
        assert_eq!(result.is_some(), due);
    }
    let zero = gated([0.0; 8]);
    assert_eq!(zero.after, zero.before);
    assert_eq!(zero.step_fraction, 0.0);
    assert_eq!(zero.lambda, 0.0);
}

#[test]
fn capped_axis_matches_the_analytic_projection_and_l1_step() {
    let result = gated([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    let other = 0.65 / 7.0;
    let lambda = 1.0 / (2.0_f64.exp() + 7.0) - other;
    assert!((result.lambda - lambda).abs() < 1e-14);
    assert_eq!(result.target[0], 0.35);
    assert!(result.target[1..].iter().all(|w| (w - other).abs() < 1e-14));
    assert!((result.step_fraction - 0.02 / 0.45).abs() < 1e-14);
    assert!((f64::from(result.after[0]) - 0.135).abs() < 2e-8);
    assert!(result.after[1..].iter().all(|w| *w == result.after[1]));
    assert!((f64::from(result.after[1]) - (0.125 - 0.01 / 7.0)).abs() < 1e-8);
    let l1: f64 = result
        .after
        .map(|v| (f64::from(v) - 0.125).abs())
        .into_iter()
        .sum();
    assert!(l1 <= 0.02);
    assert!(l1 > 0.0199998);
}

#[test]
fn asymmetric_history_matches_closed_form_for_uncapped_target() {
    let h = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7];
    let update = gated(h);
    // Geometric series with common ratio exp(0.2).
    let ratio = 0.2_f64.exp();
    let total = (ratio.powi(8) - 1.0) / (ratio - 1.0);
    for (i, target) in update.target.iter().enumerate() {
        assert!((target - ratio.powi(i as i32) / total).abs() < 1e-14);
    }
    let nearby = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.001];
    assert_eq!(gated(nearby).step_fraction, 1.0);
}

#[test]
fn rejects_invalid_values_even_when_gate_is_closed() {
    for bad in [f64::NAN, f64::NEG_INFINITY, f64::INFINITY, -0.001, 1.0001] {
        let mut h = [0.0; 8];
        h[6] = bad;
        assert_eq!(
            update_weights(UNIFORM_WEIGHTS, h, 0, 0, 0),
            Err(UpdateError::SalienceOutsideRange(6))
        );
    }
    for bad in [f32::NAN, f32::INFINITY, 0.02_f32, 0.35_f32.next_up()] {
        let mut w = UNIFORM_WEIGHTS;
        w[1] = bad;
        assert_eq!(
            update_weights(w, [0.0; 8], 0, 0, 0),
            Err(UpdateError::WeightOutsideBounds(1))
        );
    }
    assert_eq!(
        update_weights([0.1; 8], [0.0; 8], 0, 0, 0),
        Err(UpdateError::InvalidWeightSum)
    );
    assert_eq!(
        update_weights(UNIFORM_WEIGHTS, [0.0; 8], 20, 200, 199),
        Err(UpdateError::ClockRegression)
    );
}

#[test]
fn stored_limits_hold_across_repeated_commits() {
    let mut before = UNIFORM_WEIGHTS;
    for cycle in 0..320 {
        let mut h = [0.0; 8];
        h[cycle / 40] = 1.0;
        let next = update_weights(before, h, 20, 0, 600000)
            .unwrap()
            .unwrap()
            .after;
        let promoted = next.map(f64::from);
        let l1: f64 = promoted
            .iter()
            .zip(before)
            .map(|(a, b)| (a - f64::from(b)).abs())
            .sum();
        assert!(l1 <= 0.02);
        assert!(promoted.iter().all(|w| (0.02..=0.35).contains(w)));
        assert!((promoted.iter().sum::<f64>() - 1.0).abs() <= STORAGE_SUM_TOLERANCE);
        if cycle == 39 {
            assert_eq!(next[0], 0.35_f32);
        }
        before = next;
    }
}

#[test]
fn measured_zero_decays_salience_while_missing_preserves_it() {
    let first = update_axis_salience(0.0, Some((-0.8, 1.0))).unwrap();
    assert!((first - 0.04).abs() < 1e-14);
    assert!((update_axis_salience(first, Some((0.0, 0.5))).unwrap() - 0.038).abs() < 1e-14);
    assert_eq!(update_axis_salience(first, None).unwrap(), first);
    assert_eq!(
        update_axis_salience(first, Some((1.0, 0.0))).unwrap(),
        first
    );
    assert!((update_axis_salience(0.0, Some((0.8, 0.5))).unwrap() - 0.02).abs() < 1e-14);
    for bad in [
        (f64::NAN, 1.0),
        (0.1, f64::INFINITY),
        (1.01, 0.3),
        (0.1, -0.01),
    ] {
        assert!(update_axis_salience(0.0, Some(bad)).is_err());
    }
    assert!(update_axis_salience(f64::NEG_INFINITY, None).is_err());
}
