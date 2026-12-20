//! Handwritten fixtures and arithmetic support tables. No worlds, model
//! initializations, saved examples, inferred training results or rollouts.
use super::*;
use emo_training_data::{Forecast, Notice};

pub(super) fn empty() -> Observation {
    Observation {
        scene: Scene::Work,
        nutrition: None,
        fatigue: None,
        project_progress: None,
        known_promise: Some(Promise::Kept),
        observed_promise_event: None,
        notice: None,
        last_notice: Some(Notice::SawHouse),
        project_epoch: None,
        partner_response: None,
        task_succeeded: None,
        action: Action::Work,
        receipt: None,
        observed_shared_completions: 0,
        observed_replies: 7,
    }
}

fn blank() -> Teacher {
    Teacher {
        nutrition: None,
        fatigue: None,
        goal_progress: None,
        project_epoch: None,
        observed_notice: None,
        promise: None,
        partner_observed_response: None,
        task_succeeded: None,
        observed_receipt: None,
        shared_completions: 0,
    }
}

fn row(t: u64) -> Row {
    Row {
        tick: t,
        sim_ms: 100 * t,
        mid_update: t.is_multiple_of(10),
        slow_update: t.is_multiple_of(600),
        input: empty(),
        future: [10, 50, 300, 6000, 36000].map(|offset_ticks| Forecast {
            offset_ticks,
            observed: (t + offset_ticks <= 216000).then(blank),
        }),
    }
}

#[test]
fn due_ticks_require_the_estimate_inside_the_same_window() {
    architecture().unwrap();
    for (step, first, last, pairs) in [
        (Step::Fast1, 11, 200, 190),
        (Step::Fast, 211, 400, 190),
        (Step::Mid, 20, 6000, 599),
        (Step::Slow, 600, 216000, 360),
    ] {
        let w = Window::for_step(step);
        assert_eq!((w.first, w.end), (step.first(), step.end()));
        let matches: Vec<_> = (0..=216001)
            .filter_map(|due| w.latent_origin(due))
            .collect();
        assert_eq!(matches.len(), pairs);
        assert_eq!(matches.first(), Some(&(first - 10)));
        assert_eq!(matches.last(), Some(&(last - 10)));
        assert_eq!(w.latent_origin(first - 1), None);
        assert_eq!(w.latent_origin(last + 1), None);
    }
    let slow = Window::for_step(Step::Slow);
    for t in [589, 590, 599, 601, 1199, 1201, 5999, 215990] {
        assert_eq!(slow.latent_origin(t), None);
    }
    assert_eq!(slow.latent_origin(1200), Some(1190));
    assert_eq!(slow.latent_origin(6000), Some(5990));
    assert_eq!(Window::for_step(Step::Fast).latent_origin(210), None);
}

#[test]
fn arithmetic_only_all_four_support_tables_include_the_last_current_teacher() {
    // Deliberately identical synthetic scalar fields, no training. Each
    // active origin has a negative receipt even when every future is gone.
    let mut o = empty();
    o.nutrition = Some(0);
    o.fatigue = Some(1000);
    o.project_progress = Some(0);
    o.task_succeeded = Some(false);
    o.observed_promise_event = Some(Promise::Awaiting);
    o.receipt = Some(false);
    let label = Teacher {
        nutrition: Some(0),
        fatigue: Some(1000),
        goal_progress: Some(0),
        task_succeeded: Some(false),
        promise: Some(Promise::Awaiting),
        observed_receipt: Some(false),
        ..blank()
    };
    for (step, first, last, endpoints, receipts, latent) in [
        (Step::Fast1, 1, 200, 1000, 200, 190),
        (Step::Fast, 201, 400, 1000, 200, 190),
        (Step::Mid, 1, 6000, 3000, 600, 599),
        (Step::Slow, 1, 216000, 1727, 360, 360),
    ] {
        let mut support = Support::default();
        for tick in first..=last {
            let mut r = row(tick);
            r.input = o.clone();
            for target in r.future.iter_mut().filter_map(|f| f.observed.as_mut()) {
                target.clone_from(&label);
            }
            let expected =
                [215990, 215950, 215700, 210000, 180000].map(|end| (tick <= end).then_some(&o));
            support
                .check_row(Window::for_step(step), &r, &o, expected)
                .unwrap();
        }
        let counts = [
            2 * endpoints,
            endpoints,
            endpoints,
            0,
            receipts,
            latent * 2048,
        ];
        assert_eq!(support.losses, counts);
        let mut update = training::Update {
            end_tick: last,
            rows: (last + 1 - first) as usize,
            counts,
            loss: Some(0.25),
            optimizer_step: true,
        };
        support.check_update(step, &update).unwrap();
        for i in 0..6 {
            update.counts[i] += 1;
            assert!(
                support
                    .check_update(step, &update)
                    .unwrap_err()
                    .contains("denominators")
            );
            update.counts[i] -= 1;
        }
        for loss in [None, Some(-1.), Some(f32::INFINITY), Some(f32::NAN)] {
            update.loss = loss;
            assert!(
                support
                    .check_update(step, &update)
                    .unwrap_err()
                    .contains("loss")
            );
        }
        update.loss = Some(0.);
        update.optimizer_step = false;
        assert!(
            support
                .check_update(step, &update)
                .unwrap_err()
                .contains("update")
        );
        update.optimizer_step = true;
        support.long_body[1] = 0;
        assert!(
            support
                .check_update(step, &update)
                .unwrap_err()
                .contains("long body")
        );
    }
}

#[test]
fn horizon_edges_missing_inside_is_distinct_from_outside() {
    let w = Window::for_step(Step::Slow);
    let o = empty();
    for (i, last) in [215990, 215950, 215700, 210000, 180000]
        .into_iter()
        .enumerate()
    {
        for t in [last, last + 1, 216000] {
            let mut r = row(t);
            let expected = H.map(|h| (t + h <= LAST).then_some(&o));
            let check = |r: &Row| {
                Support {
                    rows: t - 1,
                    ..Support::default()
                }
                .check_row(w, r, &o, expected)
            };
            check(&r).unwrap();
            assert_eq!(r.future[i].observed.is_some(), t == last);
            r.future[i].observed = (t != last).then(blank);
            assert!(check(&r).unwrap_err().contains("endpoint presence"));
        }
    }
    let mut extra = Support {
        rows: LAST,
        ..Support::default()
    };
    assert!(
        extra
            .check_row(w, &row(216001), &o, [None; 5])
            .unwrap_err()
            .contains("clock")
    );
}

#[test]
fn inactive_rows_also_require_all_ten_observed_fields_and_the_correct_clock() {
    let mut o = empty();
    o.observed_promise_event = Some(Promise::Missed);
    o.partner_response = Some(false);
    o.receipt = Some(false);
    let mut r = row(1);
    let mut label = blank();
    label.promise = Some(Promise::Missed);
    label.partner_observed_response = Some(false);
    label.observed_receipt = Some(false);
    for target in &mut r.future {
        target.observed = Some(label.clone());
    }
    let current = empty();
    let check = |r: &Row| {
        Support::default().check_row(Window::for_step(Step::Mid), r, &current, [Some(&o); 5])
    };
    check(&r).unwrap();
    for i in 0..10 {
        let mut bad = r.clone();
        let y = bad.future[4].observed.as_mut().unwrap();
        match i {
            0 => y.nutrition = Some(0),
            1 => y.fatigue = Some(1001),
            2 => y.goal_progress = Some(500),
            3 => y.project_epoch = Some(1),
            4 => y.observed_notice = o.last_notice,
            5 => y.promise = o.known_promise,
            6 => y.partner_observed_response = None,
            7 => y.task_succeeded = Some(false),
            8 => y.observed_receipt = None,
            _ => y.shared_completions = o.observed_replies,
        }
        assert!(check(&bad).unwrap_err().contains("endpoint fields"));
    }
    for i in 0..5 {
        let mut bad = r.clone();
        match i {
            0 => bad.tick = 2,
            1 => bad.sim_ms = 1,
            2 => bad.mid_update = true,
            3 => bad.slow_update = true,
            _ => bad.input.receipt = Some(false),
        }
        assert!(check(&bad).unwrap_err().contains("clock"));
    }
    r.future[3].offset_ticks = 600;
    assert!(check(&r).unwrap_err().contains("horizon"));
}

#[test]
fn explicit_negatives_awaiting_silence_and_receipt_only_are_distinct() {
    let mut o = empty();
    assert_eq!(observed(&o), [None; 6]);
    o.observed_promise_event = Some(Promise::Awaiting);
    assert_eq!(observed(&o), [None; 6]);
    for (yes, event, scalar) in [(false, Promise::Missed, 0.), (true, Promise::Kept, 1.)] {
        o.task_succeeded = Some(yes);
        o.observed_promise_event = Some(event);
        o.partner_response = Some(yes);
        assert_eq!(&observed(&o)[3..], &[Some(scalar); 3]);
    }
    let mut end = row(LAST);
    for receipt in [None, Some(false), Some(true)] {
        let mut support = Support {
            rows: LAST - 1,
            ..Support::default()
        };
        end.input.receipt = receipt;
        support
            .check_row(Window::for_step(Step::Slow), &end, &end.input, [None; 5])
            .unwrap();
        assert_eq!(
            support.losses,
            [0, 0, 0, 0, usize::from(receipt.is_some()), 0]
        );
    }
    end.input.fatigue = Some(1001);
    let mut support = Support {
        rows: LAST - 1,
        ..Support::default()
    };
    assert!(
        support
            .check_row(Window::for_step(Step::Slow), &end, &end.input, [None; 5])
            .unwrap_err()
            .contains("outside")
    );
}
