use super::*;
use crate::resident::body_delta::fit::Batch;

fn row_bits(row: &Row) -> (u64, Vec<u32>) {
    let bits = row
        .w
        .iter()
        .chain(row.m.iter())
        .chain(row.v.iter())
        .map(|v| v.to_bits())
        .collect();
    (row.k, bits)
}

#[test]
fn raw_huber_gradient_uses_all_valid_scalars_even_with_rejection_or_no_receipt() {
    let mut head = initial();
    for row in &mut head.rows {
        row.k = 1;
    }
    head.rows[0].w[0] = 2.;
    head.rows[3].w[0] = -2.;
    head.rows[2].w[0] = -0.125;
    head.rows[2].m[0] = 0.2;
    head.rows[2].v[0] = 0.1;
    let frozen = row_bits(&head.rows[2]);
    let examples = [
        synthetic(
            &head,
            1,
            [Some(500), Some(250)],
            [[Some(0), Some(0)], [None, Some(500)]],
        ),
        synthetic(
            &head,
            2,
            [None, Some(250)],
            [[Some(0), Some(250)], [Some(500), Some(250)]],
        ),
    ];
    let first = &examples[0];
    assert_eq!(first.traces()[0].observations[0].receipt, Some(false));
    assert_eq!(first.traces()[1].observations[0].receipt, None);
    assert_eq!(first.forecast().predictions[0].values[0], 1.);
    assert_eq!(first.forecast().predictions[1].values[1], 0.);
    // 誤差は順に +2.5, +0.25, -2.25, 0, -2。ゼロ変化を含む5件が分母。
    let batch = Batch::collect(&head, &examples).unwrap();
    for (row, expected) in [
        [0.20, 0.10, 0.20, 0.05, 0.20],
        [0.05, 0.025, 0.05, 0.0125, 0.05],
        [0.; 5],
        [-0.4, -0.1, -0.2, -0.1, -0.4],
    ]
    .into_iter()
    .enumerate()
    {
        for (&actual, target) in batch.gradients[row][..5].iter().zip(expected) {
            near(actual, target);
        }
        near(batch.gradients[row][15], expected[0]);
        assert!(
            batch.gradients[row][5..15]
                .iter()
                .chain(&batch.gradients[row][16..])
                .all(|&q| q == 0.)
        );
    }
    let report = head.update(&examples).unwrap();
    assert_eq!(report.valid, 5);
    near(report.loss_sum, 5.28125);
    near(report.loss_mean.unwrap(), 1.05625);
    assert!(report.updated);
    assert_eq!(report.rows.map(|r| r.valid), [1, 2, 0, 2]);
    assert_eq!(report.rows.map(|r| r.missing_current), [1, 0, 1, 0]);
    assert_eq!(report.rows.map(|r| r.missing_endpoint), [0, 0, 1, 0]);
    assert_eq!(report.rows.map(|r| r.updated), [true, true, false, true]);
    assert_eq!(head.rows.each_ref().map(|r| r.k), [2, 2, 1, 2]);
    assert_eq!(row_bits(&head.rows[2]), frozen);
    for (i, previous, m, v) in [
        (0, 2., 0.02, 0.00004),
        (1, 0., 0.005, 0.0000025),
        (3, -2., -0.04, 0.00016),
    ] {
        let row = &head.rows[i];
        near(row.m[0].into(), m);
        near(row.v[0].into(), v);
        let expected = previous * 0.99999 - 0.001 * m / 0.19 / ((v / 0.001999).sqrt() + 1e-8);
        near(row.w[0].into(), expected);
    }
    assert!(head.rows[0].w[0] < 2.0 && head.rows[3].w[0] > -2.0);
    let later = synthetic(&head, 3, [Some(500), Some(250)], [[None; 2]; 2]);
    let p = &later.forecast().predictions;
    assert!(p[0].change[0].unwrap().raw < 2.5);
    assert!(p[1].change[1].unwrap().raw > -1.75);
}

fn check_zero_batch(head: &mut Head) {
    let original = head.save().unwrap();
    assert_eq!(head.update(&[]).unwrap(), Update::default());
    let missing = [
        synthetic(head, 1, [None; 2], [[Some(0); 2]; 2]),
        synthetic(head, 2, [Some(0); 2], [[None; 2]; 2]),
        synthetic(head, 3, [None; 2], [[None; 2]; 2]),
    ];
    let report = head.update(&missing).unwrap();
    assert_eq!(
        report,
        Update {
            rows: [Counts {
                valid: 0,
                missing_current: 2,
                missing_endpoint: 2,
                updated: false
            }; 4],
            ..Update::default()
        }
    );
    assert_eq!(head.save().unwrap(), original);
}

#[test]
fn two_steps_match_scalar_expectations_with_a_pause_and_identical_resume() {
    let mut head = initial();
    check_zero_batch(&mut head);
    let first = synthetic(&head, 1, [Some(500), None], [[Some(250), None], [None; 2]]);
    let result = head.update(&[first]).unwrap();
    assert_eq!(result.valid, 1);
    near(result.loss_sum, 0.03125);
    let row = &head.rows[0];
    assert_eq!(row.k, 1);
    for (index, m, v) in [
        (0, 0.025, 0.0000625),
        (1, 0.0125, 0.000015625),
        (2, 0.025, 0.0000625),
        (15, 0.025, 0.0000625),
    ] {
        near(row.m[index].into(), m);
        near(row.v[index].into(), v);
        near(row.w[index].into(), -0.001);
    }
    check_zero_batch(&mut head);
    let saved = head.save().unwrap();
    let mut resumed = Head::decode(&head.parent_sha256, &saved.bytes, &saved.sha256).unwrap();
    let second = |h: &Head| synthetic(h, 2, [Some(500), None], [[Some(500), None], [None; 2]]);
    let next = second(&head);
    assert_eq!(next.forecast(), second(&resumed).forecast());
    let examples = [next];
    let report = head.update(&examples).unwrap();
    assert_eq!(report, resumed.update(&examples).unwrap());
    // 1 + 0.5 + 1 + 1 の4成分が残る。同じ現在値のとき誤差は約 -0.0035。
    let row = &head.rows[0];
    assert_eq!(row.k, 2);
    near(report.loss_sum, 0.000006125);
    near(row.m[0].into(), 0.02215);
    near(row.v[0].into(), 0.00006244975);
    near(
        row.w[0].into(),
        -0.00099999 - 0.001 * 0.02215 / 0.19 / ((0.00006244975_f64 / 0.001999).sqrt() + 1e-8),
    );
    assert_eq!(head.save().unwrap(), resumed.save().unwrap());
}

#[test]
fn zero_gradient_is_valid_and_clock_and_decay_advance() {
    let mut head = initial();
    let row = &mut head.rows[0];
    row.k = 2;
    row.w[2063] = 1.;
    let zero = synthetic(&head, 1, [Some(0), None], [[Some(0), None], [None; 2]]);
    let report = head.update(&[zero]).unwrap();
    assert_eq!(report.valid, 1);
    assert_eq!(report.loss_mean, Some(0.));
    assert!(report.rows[0].updated);
    assert_eq!(head.rows[0].k, 3);
    assert_eq!(head.rows[0].w[2063], 0.99999);
}

#[test]
fn bad_examples_or_last_row_overflow_leave_every_row_unchanged() {
    let mut head = initial();
    let example = |h: &Head, tick| synthetic(h, tick, [Some(500); 2], [[Some(250); 2]; 2]);
    let saved = head.save().unwrap();
    assert!(
        head.update(&[example(&head, 1), example(&head, 1)])
            .is_err()
    );
    for case in 0..10 {
        let mut bad = example(&head, 2);
        match case {
            0 => bad.forecast.parent_sha256 = "a".repeat(64),
            1 => bad.forecast.head_sha256 = "b".repeat(64),
            2 => bad.forecast.tick = 0,
            3 => bad.forecast.sim_ms += 1,
            4 => bad.forecast.spec.history = 1000,
            5 => bad.traces[1].observations[9].fatigue = Some(1001),
            6 => bad.traces.swap(0, 1),
            7 => {
                bad.forecast.predictions[1].change[1]
                    .as_mut()
                    .unwrap()
                    .exact_delta = f64::NAN
            }
            8 => bad.forecast.predictions[1].features[2063] = f32::INFINITY,
            _ => bad.forecast.predictions[1].change[1] = None,
        }
        assert!(
            head.update(&[example(&head, 1), bad, example(&head, 3)])
                .is_err()
        );
        assert_eq!(head.save().unwrap(), saved);
    }
    head.rows[3].k = u64::MAX;
    let before = head.save().unwrap();
    assert!(head.update(&[example(&head, 1)]).is_err());
    assert_eq!(head.save().unwrap(), before);
}
