//! Hand-written cases. No enrollment, corpus, worlds or stored models.
use super::*;
use burn::{optim::AdamWConfig, tensor::Device};
use emo_training_data::{Forecast, Observation};

pub(super) fn empty(tick: u64) -> Row {
    let input = Observation {
        scene: Scene::Work,
        nutrition: None,
        fatigue: None,
        project_progress: None,
        known_promise: Some(Promise::Awaiting),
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
    };
    let teacher = Teacher {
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
    };
    Row {
        tick,
        sim_ms: tick * 100,
        mid_update: tick.is_multiple_of(10),
        slow_update: tick.is_multiple_of(600),
        input,
        future: INTERVALS.map(|offset_ticks| Forecast {
            offset_ticks,
            observed: Some(teacher.clone()),
        }),
    }
}

#[test]
fn roster_id_boundaries_scene_deal_and_unassigned_mechanisms() {
    let scenes = short_scenes();
    assert_eq!(scenes[0][0], Scene::Work);
    assert_eq!(scenes[3][8], Scene::Shared); // 35 is past the first block
    assert_eq!(scenes[3][24], Scene::Recovery);
    let mut row = Entry {
        kind: Kind::Short,
        id: "short-799".into(),
        history: 799,
        family: 31,
        ticks: 1200,
        split: Split::Train,
        scene: Scene::Recovery,
        rule: Some(Rule {
            pair: [Action::Eat, Action::Explore],
            condition: 3,
        }),
        generation: GENERATION.into(),
        seed: 481027,
    };
    entry(&row, 31, Scene::Recovery, 1200).unwrap();
    row.id = "short-0799".into();
    assert!(entry(&row, 31, Scene::Recovery, 1200).is_err());
    row.id = "short-800".into();
    row.history = 800;
    row.family = 32;
    row.scene = Scene::Work;
    row.split = Split::Validation;
    assert!(entry(&row, 32, Scene::Work, 1200).is_err());
    row.rule = None;
    entry(&row, 32, Scene::Work, 1200).unwrap();
    assert!(Stream::new(&row).is_err());
    row.split = Split::Train;
    assert!(Stream::new(&row).is_err());
    row.history = 1000;
    assert!(Stream::new(&row).is_err());
    row.kind = Kind::Long;
    row.history = 40;
    assert!(Stream::new(&row).is_err());
}

#[test]
fn all_denominators_count_observed_zero_and_never_awaiting() {
    let mut rows: Vec<_> = (1..=11).map(empty).collect();
    let first = rows[0].future[4].observed.as_mut().unwrap();
    first.nutrition = Some(0);
    first.fatigue = Some(1000);
    first.goal_progress = Some(0);
    first.task_succeeded = Some(false);
    first.promise = Some(Promise::Awaiting);
    first.partner_observed_response = Some(false);
    rows[1].future[0].observed.as_mut().unwrap().promise = Some(Promise::Missed);
    rows[1].future[2].observed.as_mut().unwrap().promise = Some(Promise::Kept);
    rows[1].input.receipt = Some(false);
    rows[9].input.nutrition = Some(0);
    rows[10].input.project_progress = Some(0);
    assert_eq!(denominators(&rows[..10]).unwrap().1, [2, 3, 1, 1, 1, 0]);
    let (measured, support) = denominators(&rows).unwrap();
    assert_eq!(measured[4], [1, 1, 1, 1, 0, 1]);
    assert_eq!(measured[0], [0, 0, 0, 0, 1, 0]);
    assert_eq!(support, [2, 3, 1, 1, 1, 2048]);
    let mut damaged = rows.clone();
    damaged[0].future[0].observed = None;
    assert!(denominators(&damaged).is_err());
    rows[0].future.swap(1, 2);
    assert!(denominators(&rows).is_err());
}

// Negative support controls for the actual optimizer and masked loss.
// Smoke dimensions suffice for this case; no Full training claim follows.
fn support_control(receipt: Option<bool>) {
    let mut rows: Vec<_> = (1..=20).map(empty).collect();
    if receipt.is_some() {
        rows[0].future[0].observed.as_mut().unwrap().promise = Some(Promise::Awaiting);
    }
    rows[19].input.receipt = receipt;
    let expected = [0, 0, 0, 0, usize::from(receipt.is_some()), 0];
    assert_eq!(denominators(&rows).unwrap().1, expected);
    let device = Device::flex();
    let d = &device.clone().autodiff();
    let m = crate::Model::new(crate::Profile::Smoke, d);
    let before = crate::checkpoint::weight_hash(&m);
    let weights = crate::values(m.receipt.weight.val());
    let bias = m.receipt.bias.as_ref().unwrap().val().into_scalar::<f32>();
    let mut opt = AdamWConfig::new().init();
    let mut f = crate::Forward::new(crate::Profile::Smoke, d);
    let samples = rows
        .into_iter()
        .map(|row| Ok((row, Some(crate::tensor(&[0.; 8], &device)))));
    let (m, report) =
        training::train_with_readout(m, &mut opt, &mut f, samples, 0, d, crate::bounded::readout)
            .unwrap();
    assert_eq!(report.counts, expected);
    assert_eq!((report.rows, report.end_tick), (20, 20));
    assert_eq!(report.optimizer_step, receipt.is_some());
    assert_eq!(
        before == crate::checkpoint::weight_hash(&m),
        receipt.is_none()
    );
    assert_eq!(opt.to_record().is_empty(), receipt.is_none());
    if let Some(target) = receipt {
        // There was a single label on the final tick. Only its weighted
        // cross entropy can remain. Reconstruct the logit from the prior
        // head and the detached final state, independently of train loss.
        let state = crate::values(f.joint());
        assert_eq!((weights.len(), state.len()), (16, 16));
        let dot = weights
            .into_iter()
            .zip(state)
            .map(|(w, x)| f64::from(w) * f64::from(x))
            .sum::<f64>()
            + f64::from(bias);
        let signed = if target { -dot } else { dot };
        let expected = 0.5 * signed.exp().ln_1p();
        let actual = f64::from(report.loss.unwrap());
        assert!(actual > 0. && (expected - actual).abs() <= 1e-6);
    } else {
        assert!(report.loss.is_none());
    }
}

#[test]
fn no_visible_targets_make_no_adamw_step_or_record() {
    support_control(None);
}

#[test]
fn five_empty_objectives_allow_a_single_negative_receipt() {
    support_control(Some(false));
}
