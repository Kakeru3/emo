//! The recurrence, readout and objectives use the registered C-030 and C-040 paths.
//! Only the transition module is presented to AdamW.
use super::*;
use burn::{nn::loss::HuberLossConfig, optim::GradientsParams, tensor::activation::log_sigmoid};
use cycle_encoder::{
    model::{Encoder, Mode},
    source::single_request::{Prefix, registered_origin},
};
use emo_training_data::{Kind, Spec, Split, Stream};
use sha2::{Digest, Sha256};

pub(super) struct Example {
    tick: u64,
    state: Tensor<2>,
    now: Observation,
    request: Action,
    targets: [Option<f32>; 30],
    receipt: Option<bool>,
    latent: Option<Tensor<2>>,
}
struct Pair {
    examples: [Example; 2],
    swap: bool,
}
pub(super) struct Family {
    ordinary: Vec<Example>,
    branches: Vec<Pair>,
    pub audit: Value,
    pub controls: Controls,
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Controls {
    pub(super) count: [[u64; 2]; 2],
    pub(super) sum_milli: [[i64; 2]; 2],
}
impl Controls {
    pub(super) fn add(&mut self, other: &Self) {
        for i in 0..2 {
            for j in 0..2 {
                self.count[i][j] += other.count[i][j];
                self.sum_milli[i][j] += other.sum_milli[i][j];
            }
        }
    }
    pub(super) fn means(&self) -> [[Option<f64>; 2]; 2] {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                (self.count[i][j] > 0)
                    .then(|| self.sum_milli[i][j] as f64 / self.count[i][j] as f64 / 1000.)
            })
        })
    }
}
const ACTIONS: [Action; 2] = [Action::Eat, Action::Rest];
fn body(o: &Observation) -> [Option<u16>; 2] {
    [o.nutrition, o.fatigue]
}
fn visible(o: &Observation) -> bool {
    o.nutrition.is_some() || o.fatigue.is_some() || o.project_progress.is_some()
}
fn latent(f: &Forward, o: &Observation) -> Option<Tensor<2>> {
    visible(o).then(|| f.joint().detach())
}
fn step(
    model: &Model,
    d: &Device,
    pass: &RecurrentPass<'_>,
    f: &mut Forward,
    s: &cycle_encoder::Verified,
) -> Result<()> {
    let input = Encoder::encode_with(&model.encoder, s, Mode::MaskCurrentReceipt, d)?;
    f.step_encoded(pass, input.vector());
    Ok(())
}
fn issue(m: &Model, d: &Device, f: &Forward, o: &Observation, a: Action) -> Result<Vec<f32>> {
    let h = f.joint();
    let y = values(bounded::readout(
        m.predictions(h.clone(), m.transition(h, a, d)),
        o,
        d,
    ));
    if !y.iter().all(|v| v.is_finite()) {
        return Err("nonfinite issued forecast".into());
    }
    Ok(y)
}
fn training_source(family: u32) -> Result<Spec> {
    let spec = Spec::standard(Kind::Long, family, 713);
    if spec.split() != Split::Train || family >= 40 {
        return Err("fit requires a registered training family".into());
    }
    Ok(spec)
}

pub(super) fn generate(parent: &Model, models: &[Model; 2], family: u32) -> Result<Family> {
    let spec = training_source(family)?;
    let mut source = Prefix::new(spec)?;
    let mut teachers = Stream::new(spec)?;
    let d = Device::flex();
    let pass = RecurrentPass::inference(parent, &d);
    let mut f = Forward::new(Profile::Full, &d);
    let mut ordinary: Vec<Example> = Vec::new();
    let mut branches = Vec::new();
    let mut trace = Vec::new();
    let mut counts = [0usize; 30];
    let mut positives = [0usize; 30];
    let mut receipt_classes = [0usize; 3];
    let mut row_hash = Sha256::new();
    let mut controls = Controls::default();
    let mut normal_latent = 0;
    let mut branch_latent = 0;
    let mut branch_body = [0usize; 2];
    for t in 1..=799 {
        let (input, snapshot) = source.advance()?;
        step(parent, &d, &pass, &mut f, &snapshot)?;
        if t <= 200 {
            let row = teachers.next().ok_or("short teacher stream")?;
            if row.tick != t || row.input != input {
                return Err("ordinary teacher/source mismatch".into());
            }
            row_hash.update(serde_json::to_vec(&row).map_err(err)?);
            if t > 10 {
                let teacher = latent(&f, &input);
                normal_latent += usize::from(teacher.is_some());
                ordinary[t as usize - 11].latent = teacher;
            }
            let targets = training::targets(&row);
            for (i, target) in targets.iter().enumerate() {
                if let Some(y) = target {
                    counts[i] += 1;
                    positives[i] += usize::from(i % 6 >= 3 && *y == 1.);
                }
            }
            receipt_classes[match input.receipt {
                Some(true) => 0,
                Some(false) => 1,
                None => 2,
            }] += 1;
            ordinary.push(Example {
                tick: t,
                state: f.joint(),
                now: input.clone(),
                request: input.action,
                targets,
                receipt: input.receipt,
                latent: None,
            });
        }
        if !registered_origin(t) {
            continue;
        }
        let state_digest = cycle_encoder::digest(&f.save());
        let mut issued = Vec::new();
        for m in models {
            let forecasts = ACTIONS
                .map(|a| issue(m, &d, &f, &input, a))
                .into_iter()
                .collect::<Result<Vec<_>>>()?;
            issued.push(forecasts);
        }
        let prediction_digest =
            cycle_encoder::digest(&(family, t, &snapshot.snapshot(), &state_digest, &issued));
        let mut outcomes = Vec::new();
        let mut examples = Vec::new();
        for (i, request) in ACTIONS.into_iter().enumerate() {
            let issued_key = cycle_encoder::digest(&(&prediction_digest, t + 1, request));
            let mut world = source.fork(request)?;
            let mut response = Forward::restore(f.save(), Profile::Full, t, &d)?;
            let mut trajectory = Vec::new();
            for offset in 1..=10 {
                let (o, s) = world.advance()?;
                if s.snapshot().sim_ms != (t + offset) * 100 || (offset == 1 && o.action != request)
                {
                    return Err("intervention clock/request mismatch".into());
                }
                step(parent, &d, &pass, &mut response, &s)?;
                trajectory.push(o);
            }
            let end = trajectory.last().ok_or("absent endpoint")?;
            let mut targets = [None; 30];
            for (j, y) in body(end).into_iter().enumerate() {
                targets[j] = y.map(|v| f32::from(v) / 1000.);
                branch_body[j] += usize::from(y.is_some());
                if let Some((x, y)) = body(&input)[j].zip(y) {
                    controls.count[i][j] += 1;
                    controls.sum_milli[i][j] += i64::from(y) - i64::from(x);
                }
            }
            let target = latent(&response, end);
            branch_latent += usize::from(target.is_some());
            let observation_key = cycle_encoder::digest(&(&issued_key, &trajectory));
            outcomes.push(json!({"request":request,"receipt":trajectory[0].receipt,"end_body":body(end),
                "end_progress_observed":end.project_progress.is_some(),"issued_sha256":issued_key,
                "observed_sha256":observation_key,"teacher_sha256":cycle_encoder::digest(&(&observation_key,body(end),
                target.as_ref().map(|h|values(h.clone())))),"subsequent_actions":trajectory[1..].iter().map(|o|o.action).collect::<Vec<_>>() }));
            examples.push(Example {
                tick: t,
                state: f.joint(),
                now: input.clone(),
                request,
                targets,
                receipt: None,
                latent: target,
            });
        }
        let swap = (u64::from(family) + t / 100) % 2 == 1;
        trace.push(json!({"origin":t,"current":body(&input),"action":input.action,"snapshot_sha256":cycle_encoder::digest(snapshot.snapshot()),
            "forward_sha256":state_digest,"forecasts_sha256":prediction_digest,"swap_in_control":swap,"outcomes":outcomes}));
        branches.push(Pair {
            examples: examples.try_into().map_err(|_| "missing branch")?,
            swap,
        });
    }
    let rows_sha = format!("{:x}", row_hash.finalize());
    Ok(Family {
        ordinary,
        branches,
        controls,
        audit: json!({"family":family,"seed":713,"ordinary_rows":200,"prefix_ticks":799,"branch_ticks":320,
      "ordinary_rows_sha256":rows_sha,"ordinary_valid_by_horizon_channel":counts.to_vec(),"ordinary_positive_by_horizon_channel":positives.to_vec(),
            "ordinary_negative_by_horizon_channel":(0..30).map(|i|if i%6>=3 {counts[i]-positives[i]} else {0}).collect::<Vec<_>>(),
      "ordinary_receipt_accepted_rejected_missing":receipt_classes,"ordinary_latent_rows":normal_latent,"branch_latent_rows":branch_latent,"branch_body_observed":branch_body,"origins":trace}),
    })
}

#[test]
fn fit_excludes_reserved_or_aliased_families_before_creating_a_source() {
    for family in 0..80 {
        assert_eq!(
            training_source(family).is_ok(),
            family < 40 && family % 10 <= 7
        );
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Update {
    pub counts: [usize; 6],
    pub sums: [f32; 6],
    pub loss: f32,
    pub fit_target_sha256: String,
}
pub(super) fn update(
    parent: &Model,
    arm: &mut Arm,
    data: &Family,
    swapped: bool,
) -> Result<Update> {
    let d = Device::flex().autodiff();
    let model = parent.clone().train().freeze();
    let mut model = Model {
        transition: arm.transition.clone(),
        ..model
    };
    let mut feed: Vec<_> = data.ordinary.iter().map(|e| (e, e)).collect();
    for pair in &data.branches {
        for i in 0..2 {
            feed.push((
                &pair.examples[i],
                &pair.examples[i ^ usize::from(swapped && pair.swap)],
            ));
        }
    }
    // Stack the exact pre-issue singleton outputs; reduction and AdamW happen once per family.
    let mut forecasts = Vec::new();
    let mut labels = Vec::new();
    let mut masks: [Vec<f32>; 4] = Default::default();
    let mut est = Vec::new();
    let mut actual = Vec::new();
    let mut receipt_logits = Vec::new();
    let mut receipt_y = Vec::new();
    let mut fitted_targets = Sha256::new();
    for (e, teacher) in feed {
        // The tag never enters the model. It binds exactly the observed labels/masks selected below.
        let labels_bits = teacher.targets.map(|v| v.map(f32::to_bits));
        fitted_targets.update(
            serde_json::to_vec(&(
                e.tick,
                e.request,
                teacher.request,
                labels_bits,
                e.receipt,
                teacher.latent.is_some(),
            ))
            .map_err(err)?,
        );
        let h = e.state.clone().autodiff();
        let next = model.transition(h.clone(), e.request, &d);
        if let Some(target) = &teacher.latent {
            est.push(next.clone());
            actual.push(target.clone().autodiff().detach());
        }
        if let Some(v) = e.receipt {
            receipt_logits.push(model.receipt(h.clone()));
            receipt_y.push(f32::from(v));
        }
        forecasts.push(bounded::readout(model.predictions(h, next), &e.now, &d));
        for (i, y) in teacher.targets.iter().enumerate() {
            labels.push(y.unwrap_or(0.));
            for (g, mask) in masks.iter_mut().enumerate() {
                mask.push(f32::from(y.is_some() && [0, 0, 2, 1, 1, 3][i % 6] == g));
            }
        }
    }
    let preds = Tensor::cat(forecasts, 0);
    let shape = preds.dims();
    let y = Tensor::from_data(TensorData::new(labels, shape), &d);
    let huber = HuberLossConfig::new(1.).init();
    let hc = huber.forward_no_reduction(preds.clone(), y.clone());
    let binary = |z: Tensor<2>, y: Tensor<2>| {
        -(y.clone() * log_sigmoid(z.clone()) + (y.neg() + 1.) * log_sigmoid(-z))
    };
    let bc = binary(preds, y);
    let mut counts = [0; 6];
    let mut totals = vec![];
    for (i, mask) in masks.into_iter().enumerate() {
        counts[i] = mask.iter().filter(|&&x| x != 0.).count();
        let costs = if matches!(i, 0 | 2) {
            hc.clone()
        } else {
            bc.clone()
        };
        totals.push((costs * Tensor::from_data(TensorData::new(mask, shape), &d)).sum());
    }
    counts[4] = receipt_y.len();
    if counts[4] > 0 {
        let y = Tensor::from_data(TensorData::new(receipt_y, [counts[4], 1]), &d);
        totals.push(binary(Tensor::cat(receipt_logits, 0), y).sum());
    } else {
        totals.push(Tensor::zeros([1], &d));
    }
    counts[5] = est.len() * Profile::Full.dims().iter().sum::<usize>();
    if counts[5] > 0 {
        totals.push(
            huber
                .forward_no_reduction(Tensor::cat(est, 0), Tensor::cat(actual, 0))
                .sum(),
        );
    } else {
        totals.push(Tensor::zeros([1], &d));
    }
    let sums = std::array::from_fn(|i| totals[i].clone().into_scalar::<f32>());
    let loss = totals
        .into_iter()
        .zip(training::LOSS_WEIGHTS)
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|((v, w), n)| v * (w / n as f32))
        .reduce(|a, b| a + b)
        .ok_or("no observed loss")?;
    let value = loss.clone().into_scalar::<f32>();
    if !value.is_finite() {
        return Err("nonfinite training loss".into());
    }
    let grads = GradientsParams::from_grads(loss.backward(), &model.transition);
    model.transition = arm.opt.step(training::LR, model.transition, grads);
    arm.transition = model.transition;
    Ok(Update {
        counts,
        sums,
        loss: value,
        fit_target_sha256: format!("{:x}", fitted_targets.finalize()),
    })
}

/// Numerical parity on the original parent through the first slow-pool flush.
/// Includes the complete ordered hidden and pool state and the projection's 512 input values.
pub(super) fn prefix_equivalence(model: &Model) -> Result<Value> {
    use cycle_encoder::source::CycleStream;
    let spec = Spec::standard(Kind::Long, 0, 713);
    let mut standard = CycleStream::new(spec)?;
    let mut study = Prefix::new(spec)?;
    let d = Device::flex();
    let pass = RecurrentPass::inference(model, &d);
    let mut a = Forward::new(Profile::Full, &d);
    let mut b = Forward::new(Profile::Full, &d);
    let mut records = Vec::new();
    for t in 1..=600 {
        let (row, s) = standard.next().ok_or("short registered prefix")??;
        let (now, k) = study.advance()?;
        if row.input != now
            || s.snapshot().source_digest != k.snapshot().source_digest
            || row.sim_ms != t * 100
        {
            return Err("ordinary prefix source or clock differs".into());
        }
        let encode = |p: &cycle_encoder::Verified| {
            Encoder::encode_with(&model.encoder, p, Mode::MaskCurrentReceipt, &d)
                .map(|v| v.vector())
        };
        let x = encode(&s)?;
        let y = encode(&k)?;
        if x.dims() != [1, 512] || values(x.clone()) != values(y.clone()) {
            return Err("prefix 512 input differs".into());
        }
        a.step_encoded(&pass, x);
        b.step_encoded(&pass, y);
        if matches!(t, 1 | 98 | 99 | 399 | 600) {
            let h = cycle_encoder::digest(&a.save());
            if h != cycle_encoder::digest(&b.save()) {
                return Err("recurrent/pool prefix differs".into());
            }
            let ab = ACTIONS.map(|request| issue(model, &d, &a, &now, request));
            let ba = [Action::Rest, Action::Eat].map(|request| issue(model, &d, &b, &now, request));
            if ab[0].as_ref().map_err(err)? != ba[1].as_ref().map_err(err)?
                || ab[1].as_ref().map_err(err)? != ba[0].as_ref().map_err(err)?
            {
                return Err("candidate order changed the issued prediction".into());
            }
            records.push(
                json!({"tick":t,"state_sha256":h,"present_sha256":k.snapshot().source_digest}),
            );
        }
    }
    Ok(json!({"source":spec,"equal_512_inputs":600,"prefix_witnesses":records}))
}

#[cfg(test)]
#[path = "mask_tests.rs"]
mod mask_tests;
