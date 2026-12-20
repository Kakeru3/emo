//! Numerical exercises use small synthetic tensors only. No generator,
//! archived model or live stage permission is needed by these fixtures.
use super::*;
use crate::{INPUT, RecurrentPass, checkpoint, tensor, values};
use burn_pack::Reader;
use emo_training_data::{Action, Forecast, Observation, Row, Scene};

fn empty(t: u64) -> Row {
    Row {
        tick: t,
        sim_ms: t * 100,
        mid_update: t.is_multiple_of(10),
        slow_update: t.is_multiple_of(600),
        input: Observation {
            scene: Scene::Work,
            action: Action::Rest,
            nutrition: None,
            fatigue: None,
            project_progress: None,
            known_promise: None,
            observed_promise_event: None,
            notice: None,
            last_notice: None,
            project_epoch: None,
            partner_response: None,
            task_succeeded: None,
            receipt: None,
            observed_shared_completions: 0,
            observed_replies: 0,
        },
        future: HORIZONS.map(|offset_ticks| Forecast {
            offset_ticks,
            observed: None,
        }),
    }
}

fn owners(opt: &ModuleOptimizer) -> Vec<String> {
    Reader::from_bytes(packs::adam_bytes(opt).unwrap())
        .unwrap()
        .metadata()
        .values()
        .cloned()
        .collect()
}

fn empty_step(t: u64) -> training::InputCycle {
    Ok((empty(t), None))
}

#[test]
fn skipped_window_keeps_every_adam_slot_and_advances_hidden_and_pools() {
    let d = &Device::flex().autodiff();
    let m = Model::new(Profile::Smoke, d);
    let mut opt = AdamWConfig::new().init();
    let mut f = Forward::new(Profile::Smoke, d);
    let mut rejection = empty(1);
    rejection.input.receipt = Some(false);
    let (m, u) = training::train_with_readout(
        m,
        &mut opt,
        &mut f,
        [Ok((rejection, None))].into_iter(),
        0,
        d,
        bounded::readout,
    )
    .unwrap();
    assert!(u.optimizer_step);
    assert_eq!(u.counts, [0, 0, 0, 0, 1, 0]);
    assert!(owners(&opt).iter().any(|name| name == "receipt.weight"));
    let before = checkpoint::weight_hash(&m);
    let optimizer = packs::adam_bytes(&opt).unwrap().to_vec();
    let old = Frame::capture(&f.save());
    // The single estimate from the preceding window never contributes to
    // latent support, even with a known value exactly ten rows later.
    let pending = (2..=21).map(|t| {
        let mut row = empty(t);
        if t == 11 {
            row.input.fatigue = Some(17);
        }
        Ok((row, None))
    });
    let (m, u) =
        training::train_with_readout(m, &mut opt, &mut f, pending, 0, d, bounded::readout).unwrap();
    assert_eq!(u.counts, [0; 6]);
    assert_eq!(u.loss, None);
    assert!(!u.optimizer_step);
    assert_eq!(checkpoint::weight_hash(&m), before);
    assert_eq!(packs::adam_bytes(&opt).unwrap().to_vec(), optimizer);
    let new = Frame::capture(&f.save());
    assert_ne!(old.h[0], new.h[0]);
    assert_ne!(old.h[1], new.h[1]);
    assert_eq!(old.h[2], new.h[2]);
    assert_eq!(new.remaining(), [1, 21]);
}

#[test]
fn latent_only_prediction_owns_gradients_and_the_target_is_detached() {
    let d = &Device::flex().autodiff();
    for at in [1, 11] {
        let m = Model::new(Profile::Smoke, d);
        let mut opt = AdamWConfig::new().init();
        let mut f = Forward::new(Profile::Smoke, d);
        let original = values(m.encoder.weight.val());
        let rows = (1..=11).map(|t| {
            let mut row = empty(t);
            if t == 11 {
                row.input.nutrition = Some(400);
            }
            let x = if t == at {
                m.encoder.forward(tensor(&[0.25; INPUT], d)).tanh()
            } else {
                tensor(&[0.33; 8], d)
            };
            Ok((row, Some(x)))
        });
        let (after, u) =
            training::train_with_readout(m.clone(), &mut opt, &mut f, rows, 0, d, bounded::readout)
                .unwrap();
        assert_eq!(u.counts, [0, 0, 0, 0, 0, 16]);
        assert!(u.optimizer_step && u.loss.is_some_and(|v| v > 0. && v.is_finite()));
        let paths = owners(&opt);
        assert!(paths.iter().any(|p| p == "transition.weight"));
        assert_eq!(paths.iter().any(|p| p == "encoder.weight"), at == 1);
        assert_eq!(original != values(after.encoder.weight.val()), at == 1);
    }
}

#[test]
fn each_active_group_passes_its_own_gradient_but_stops_peers_and_old_window() {
    let d = &Device::flex().autodiff();
    for (stage, rate) in RATES.into_iter().enumerate() {
        let model = Model::new(Profile::Smoke, d);
        let pass = RecurrentPass::training(&model, d, stage);
        let mut f = Forward::new(Profile::Smoke, d);
        f.h = f.h.map(|h| h.require_grad());
        let initial = f.h.clone();
        for t in 1..=rate {
            f.step(&pass, &empty(t as u64));
        }
        let gradients = f.h[stage].clone().sum().backward();
        for (i, h) in initial.iter().enumerate() {
            assert_eq!(h.grad(&gradients).is_some(), i == stage);
            assert_eq!(
                model.cross[i].weight.val().grad(&gradients).is_some(),
                i == stage
            );
        }
        assert_eq!(
            model.encoder.weight.val().grad(&gradients).is_some(),
            stage == 0
        );
        for (i, pool) in model.pools.iter().enumerate() {
            assert_eq!(pool.weight.val().grad(&gradients).is_some(), stage == i + 1);
        }
        f.detached();
        for t in rate + 1..=2 * rate {
            f.step(&pass, &empty(t as u64));
        }
        let gradients = f.h[stage].clone().sum().backward();
        assert!(initial.iter().all(|h| h.grad(&gradients).is_none()));
    }
}

fn snapshot(m: &Model) -> BTreeMap<String, String> {
    Reader::from_bytes(packs::model_bytes(m).unwrap())
        .unwrap()
        .into_tensors()
        .unwrap()
        .into_iter()
        .map(|t| (t.name.clone(), sha(&t.into_bytes().unwrap())))
        .collect()
}

#[test]
fn each_stage_updates_its_cell_and_projection_and_preserves_every_frozen_tensor() {
    let d = &Device::flex().autodiff();
    let mut m = Model::new(Profile::Smoke, d);
    for (stage, rate) in RATES.into_iter().enumerate() {
        let mut f = Forward::new(Profile::Smoke, d);
        let mut opt = AdamWConfig::new().init();
        let before = snapshot(&m);
        let rows = (1..=rate).map(|i| {
            let mut r = empty(i as u64);
            if i == rate {
                r.input.receipt = Some(true);
            }
            Ok((r, None))
        });
        let (next, u) =
            training::train_with_readout(m, &mut opt, &mut f, rows, stage, d, bounded::readout)
                .unwrap();
        assert_eq!(u.counts, [0, 0, 0, 0, 1, 0]);
        let paths = owners(&opt);
        let after = snapshot(&next);
        let projection = ["encoder.weight", "pools.0.weight", "pools.1.weight"][stage];
        assert_ne!(before[projection], after[projection]);
        assert!(paths.iter().any(|p| p == projection));
        let own = format!("cells.{stage}.");
        assert!(
            paths
                .iter()
                .any(|p| p.starts_with(&own) && before[p] != after[p])
        );
        for (name, value) in before {
            if !paths.contains(&name) {
                assert_eq!(value, after[&name], "{name}");
            }
            if name.starts_with("cells.") && !name.starts_with(&own) {
                assert!(!paths.contains(&name));
            }
        }
        m = next;
    }
}

#[test]
fn partial_pool_support_and_empty_bins_follow_both_real_clocks() {
    let d = &Device::flex();
    let mut f = Forward::new(Profile::Full, d);
    for tick in 1_usize..=6000 {
        for p in &mut f.pools {
            p.push(&[0.25; 512]);
        }
        if !matches!(
            tick,
            1 | 9
                | 10
                | 199
                | 200
                | 201
                | 399
                | 400
                | 589
                | 590
                | 599
                | 600
                | 601
                | 1199
                | 1200
                | 1201
                | 5999
                | 6000
        ) {
            continue;
        }
        let frame = Frame::capture(&f.save());
        for (p, bins) in frame
            .pools
            .iter()
            .zip([[3, 5, 8, 10], [150, 300, 450, 600]])
        {
            let n = tick % bins[3];
            let from = [0, bins[0], bins[1], bins[2]];
            let counts: [usize; 4] =
                std::array::from_fn(|i| n.min(bins[i]).saturating_sub(from[i]));
            assert_eq!(p.counts, counts);
        }
        forward(&encode(&frame).unwrap(), tick as u64, d).unwrap();
        if tick == 200 || tick == 400 {
            let mut wrong = frame.clone();
            wrong.pools[1].counts[0] -= 1;
            wrong.pools[1].counts[1] += 1;
            assert_eq!(
                wrong.restore(tick as u64, d).err().unwrap(),
                "bad pool state"
            );
            let mut wrong = frame.clone();
            wrong.h[2][7] = 1;
            assert_eq!(
                wrong.restore(tick as u64, d).err().unwrap(),
                "hidden before first update"
            );
            let mut wrong = frame.clone();
            wrong.pools[1].quarter[3][4] = (-0.0_f32).to_bits();
            assert_eq!(
                wrong.restore(tick as u64, d).err().unwrap(),
                "unwritten pool values"
            );
        }
    }
}

#[test]
fn nonfinite_loss_stops_the_trainer() {
    let d = &Device::flex().autodiff();
    let m = Model::new(Profile::Smoke, d);
    let mut opt = AdamWConfig::new().init();
    let mut f = Forward::new(Profile::Smoke, d);
    let mut row = empty(1);
    row.input.receipt = Some(true);
    let invalid = Ok((row, Some(tensor(&[f32::NAN; 8], d))));
    let reason = training::train_with_readout(
        m,
        &mut opt,
        &mut f,
        [invalid].into_iter(),
        0,
        d,
        bounded::readout,
    )
    .err()
    .unwrap();
    assert_eq!(reason, "nonfinite loss");
}

#[test]
fn empty_initial_window_preserves_the_model_and_skips_adamw() {
    let d = &Device::flex().autodiff();
    let m = Model::new(Profile::Smoke, d);
    let mut opt = AdamWConfig::new().init();
    let mut f = Forward::new(Profile::Smoke, d);
    let before = checkpoint::weight_hash(&m);
    let (after, u) = training::train_with_readout(
        m,
        &mut opt,
        &mut f,
        (1..=20).map(empty_step),
        0,
        d,
        bounded::readout,
    )
    .unwrap();
    assert_eq!(before, checkpoint::weight_hash(&after));
    assert_eq!(u.counts, [0; 6]);
    assert!(!u.optimizer_step);
    assert!(u.loss.is_none());
}
