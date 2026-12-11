use super::*;
use burn::nn::loss::HuberLossConfig;
use burn::optim::{GradientsParams, ModuleOptimizer};
use burn::tensor::activation::log_sigmoid;
use emo_training_data::Stream;
use std::collections::VecDeque;

pub const LOSS_NAMES: [&str; 6] = [
    "future_body",
    "observed_task_outcome",
    "goal_progress",
    "partner_observed_response",
    "evidence_reconstruction",
    "latent_transition",
];
pub const LOSS_WEIGHTS: [f32; 6] = [1., 1., 0.5, 0.5, 0.5, 0.25];
pub const LR: f64 = 0.001;
pub fn targets(row: &Row) -> [Option<f32>; 30] {
    let mut y = [None; 30];
    for (i, f) in row.future.iter().enumerate() {
        if let Some(o) = &f.observed {
            let start = i * 6;
            y[start] = o.nutrition.map(|x| x as f32 / 1000.);
            y[start + 1] = o.fatigue.map(|x| x as f32 / 1000.);
            y[start + 2] = o.goal_progress.map(|x| x as f32 / 1000.);
            y[start + 3] = o.task_succeeded.map(|v| u8::from(v) as f32);
            y[start + 4] = o.promise.and_then(|p| match p {
                Promise::Kept => Some(1.),
                Promise::Missed => Some(0.),
                Promise::Awaiting => None,
            });
            y[start + 5] = o.partner_observed_response.map(|v| u8::from(v) as f32);
        }
    }
    y
}
fn huber(pred: Tensor<2>, y: Tensor<2>) -> Tensor<2> {
    HuberLossConfig::new(1.)
        .init()
        .forward_no_reduction(pred, y)
}
fn binary(logits: Tensor<2>, y: Tensor<2>) -> Tensor<2> {
    -(y.clone() * log_sigmoid(logits.clone()) + (y.neg() + 1.) * log_sigmoid(-logits))
}
#[derive(Default)]
struct Masked {
    sum: Option<Tensor<1>>,
    count: usize,
}
impl Masked {
    fn record(&mut self, loss: Tensor<2>, n: usize) {
        if n == 0 {
            return;
        };
        let v = loss.sum();
        self.sum = Some(match self.sum.take() {
            None => v,
            Some(s) => s + v,
        });
        self.count += n;
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Update {
    pub end_tick: u64,
    pub rows: usize,
    pub counts: [usize; 6],
    pub loss: Option<f32>,
    pub optimizer_step: bool,
}
pub fn window(
    m: Model,
    opt: &mut ModuleOptimizer,
    r: &mut Forward,
    s: &mut Stream,
    p: Profile,
    stage: usize,
    d: &Device,
) -> Result<(Model, Update), String> {
    if s.spec().split() != emo_training_data::Split::Train {
        return Err("gradient updates require a training stream".into());
    }
    if stage >= 3 {
        return Err("stage outside 0..3".into());
    }
    let num_ticks = RATES[stage] * p.windows()[stage];
    if s.spec().ticks - s.consumed() < num_ticks as u64 {
        return Err("insufficient stream for requested full gradient window".into());
    }
    train_rows(m, opt, r, s.take(num_ticks), stage, d)
}
fn train_rows(
    m: Model,
    opt: &mut ModuleOptimizer,
    r: &mut Forward,
    rows: impl Iterator<Item = Row>,
    stage: usize,
    d: &Device,
) -> Result<(Model, Update), String> {
    train_prepared(m, opt, r, rows.map(|row| Ok((row, None))), stage, d)
}
pub(crate) type InputCycle = Result<(Row, Option<Tensor<2>>), String>;
pub(crate) fn train_prepared(
    m: Model,
    opt: &mut ModuleOptimizer,
    r: &mut Forward,
    rows: impl Iterator<Item = InputCycle>,
    stage: usize,
    d: &Device,
) -> Result<(Model, Update), String> {
    train_with_readout(m, opt, r, rows, stage, d, |raw, _, _| raw)
}
pub(crate) fn train_with_readout(
    m: Model,
    opt: &mut ModuleOptimizer,
    r: &mut Forward,
    rows: impl Iterator<Item = InputCycle>,
    stage: usize,
    d: &Device,
    readout: fn(Tensor<2>, &Observation, &Device) -> Tensor<2>,
) -> Result<(Model, Update), String> {
    let mut num_ticks = 0;
    let mut end_tick = 0;
    let mut losses: [Masked; 6] = Default::default();
    let mut waiting: VecDeque<(u64, Tensor<2>)> = VecDeque::new();
    let pass = RecurrentPass::training(&m, d, stage);
    for item in rows {
        let (row, encoded) = item?;
        num_ticks += 1;
        end_tick = row.tick;
        if let Some(input) = encoded {
            let input = if stage == 0 { input.autodiff() } else { input };
            r.step_encoded(&pass, input);
        } else {
            r.step(&pass, &row);
        }
        let active = row.tick.is_multiple_of(RATES[stage] as u64);
        let predict = (row.tick + 10).is_multiple_of(RATES[stage] as u64);
        if !active && !predict {
            continue;
        }
        let joint = r.joint();
        let next = m.transition(joint.clone(), row.input.action, d);
        if let Some((tick, _)) = waiting.front()
            && *tick == row.tick
        {
            let (_, est) = waiting.pop_front().unwrap();
            if row.input.nutrition.is_some()
                || row.input.fatigue.is_some()
                || row.input.project_progress.is_some()
            {
                let n = joint.dims()[1];
                losses[5].record(huber(est, joint.clone().detach()), n);
            }
        }
        if predict {
            waiting.push_back((row.tick + 10, next.clone()));
        }
        if !active {
            continue;
        }
        let pred = readout(m.predictions(joint.clone(), next), &row.input, d);
        let y = targets(&row);
        let actual = tensor(&y.map(|v| v.unwrap_or(0.)), d);
        let hc = huber(pred.clone(), actual.clone());
        let bc = binary(pred, actual);
        for (group, l) in losses.iter_mut().enumerate().take(4) {
            let mask: [f32; 30] = std::array::from_fn(|i| {
                u8::from(y[i].is_some() && [0, 0, 2, 1, 1, 3][i % 6] == group) as f32
            });
            let n = mask.iter().filter(|&&v| v != 0.).count();
            if n > 0 {
                let raw = if group == 0 || group == 2 {
                    hc.clone()
                } else {
                    bc.clone()
                };
                l.record(raw * tensor(&mask, d), n);
            }
        }
        if let Some(receipt) = row.input.receipt {
            losses[4].record(
                binary(m.receipt(joint), tensor(&[u8::from(receipt) as f32], d)),
                1,
            );
        }
    }
    r.detached();
    let counts = losses.each_ref().map(|l| l.count);
    let loss = losses
        .into_iter()
        .zip(LOSS_WEIGHTS)
        .filter_map(|(l, w)| l.sum.map(|sum| sum * (w / l.count as f32)))
        .reduce(|a, b| a + b);
    let mut report = Update {
        end_tick,
        rows: num_ticks,
        counts,
        loss: None,
        optimizer_step: false,
    };
    if let Some(t) = loss {
        let v = t.clone().into_scalar::<f32>();
        if !v.is_finite() {
            return Err("nonfinite loss".into());
        }
        let grads = GradientsParams::from_grads(t.backward(), &m);
        report.loss = Some(v);
        report.optimizer_step = true;
        Ok((opt.step(LR, m, grads), report))
    } else {
        Ok((m, report))
    }
}
#[derive(Default, Debug, Serialize)]
pub struct Eval {
    pub rows: u64,
    pub body_pairs: u64,
    pub body_abs_error_sum: f64,
    pub persistence_abs_error_sum: f64,
    pub binary_n: u64,
    pub brier_sum: f64,
    pub bins: [(u64, f64, f64); 5],
}
pub fn evaluate(
    m: &Model,
    p: Profile,
    s: &mut Stream,
    ticks: usize,
    d: &Device,
) -> Result<Eval, String> {
    if s.spec().split() != emo_training_data::Split::Validation
        || ticks == 0
        || ticks as u64 > s.spec().ticks
        || s.consumed() != 0
    {
        return Err("fresh validation stream and supported positive duration required".into());
    }
    evaluate_prepared(m, p, s.take(ticks).map(|row| Ok((row, None))), d)
}
pub(crate) fn evaluate_prepared(
    m: &Model,
    p: Profile,
    rows: impl Iterator<Item = InputCycle>,
    d: &Device,
) -> Result<Eval, String> {
    let device = d.clone().without_autodiff();
    let d = &device;
    let m = m.valid();
    let pass = RecurrentPass::inference(&m, d);
    let mut r = Forward::new(p, d);
    let mut out = Eval::default();
    for item in rows {
        let (row, encoded) = item?;
        if let Some(input) = encoded {
            r.step_encoded(&pass, input);
        } else {
            r.step(&pass, &row);
        }
        let h = r.joint();
        let z = values(
            m.predictions(h.clone(), m.transition(h, row.input.action, d))
                .detach(),
        );
        let y = targets(&row);
        for (i, label) in y.into_iter().enumerate() {
            let Some(v) = label else { continue };
            let v = f64::from(v);
            let pred = f64::from(z[i]);
            if !pred.is_finite() {
                return Err("nonfinite validation prediction".into());
            }
            match i % 6 {
                j @ 0..=1 => {
                    if let Some(base) = [row.input.nutrition, row.input.fatigue][j] {
                        out.body_pairs += 1;
                        out.body_abs_error_sum += (pred - v).abs();
                        out.persistence_abs_error_sum += (f64::from(base) / 1000. - v).abs();
                    }
                }
                3..=5 => {
                    let prob = 1. / (1. + (-pred).exp());
                    out.binary_n += 1;
                    out.brier_sum += (prob - v).powi(2);
                    let b = &mut out.bins[((prob * 5.) as usize).min(4)];
                    b.0 += 1;
                    b.1 += prob;
                    b.2 += v;
                }
                _ => {}
            }
        }
        out.rows += 1;
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::weight_hash;
    use burn::optim::AdamWConfig;
    use emo_training_data::{Kind, Spec};
    #[test]
    fn fully_missing_targets_skip_adamw_including_weight_decay() {
        let d = Device::flex().autodiff();
        let p = Profile::Smoke;
        let m = Model::new(p, &d);
        let before = weight_hash(&m);
        let mut r = Forward::new(p, &d);
        let mut opt = AdamWConfig::new().init();
        let s = Stream::new(Spec {
            kind: Kind::Short,
            history: 2,
            dataset_seed: 1,
            ticks: 30,
        })
        .unwrap();
        let rows = s.take(20).map(|mut row| {
            row.input.nutrition = None;
            row.input.fatigue = None;
            row.input.project_progress = None;
            row.input.receipt = None;
            for f in &mut row.future {
                f.observed = None;
            }
            row
        });
        let (m, u) = train_rows(m, &mut opt, &mut r, rows, 0, &d).unwrap();
        assert_eq!(u.counts, [0; 6]);
        assert!(!u.optimizer_step);
        assert!(u.loss.is_none());
        assert_eq!(weight_hash(&m), before);
    }
    #[test]
    fn recurrent_path_keeps_own_gradient_and_detaches_both_cross_sources_and_previous_window() {
        let d = Device::flex().autodiff();
        let p = Profile::Smoke;
        let m = Model::new(p, &d);
        let mut r = Forward::new(p, &d);
        r.h = r.h.map(|h| h.require_grad());
        let old = r.h.clone();
        let mut stream = Stream::new(Spec {
            kind: Kind::Short,
            history: 13,
            dataset_seed: 5,
            ticks: 30,
        })
        .unwrap();
        r.step(&RecurrentPass::training(&m, &d, 0), &stream.next().unwrap());
        let grads = r.h[0].clone().sum().backward();
        assert!(old[0].grad(&grads).is_some());
        assert!(old[1].grad(&grads).is_none());
        assert!(old[2].grad(&grads).is_none());
        r.detached();
        r.step(&RecurrentPass::training(&m, &d, 0), &stream.next().unwrap());
        let later = r.h[0].clone().sum().backward();
        assert!(old[0].grad(&later).is_none());
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;
    use emo_training_data::{Kind, Spec};
    #[test]
    fn active_stage_keeps_own_gradient_and_frozen_groups_use_plain_parameters() {
        let d = Device::flex().autodiff();
        let m = Model::new(Profile::Smoke, &d);
        let rows = || Stream::new(Spec::standard(Kind::Long, 7, 713)).unwrap();
        for stage in [0, 1, 2] {
            let mut f = Forward::new(Profile::Smoke, &d);
            let pass = RecurrentPass::training(&m, &d, stage);
            for group in 0..3 {
                let (net, device, active) = pass.group(group);
                assert_eq!(active, group == stage);
                assert_eq!(device.is_autodiff(), active);
                assert_eq!(net.cross[group].weight.val().is_autodiff(), active);
            }
            f.h = f.h.map(|h| h.require_grad());
            let initial = f.h.clone();
            for row in rows().take(RATES[stage]) {
                f.step(&pass, &row);
            }
            let grads = f.h[stage].clone().sum().backward();
            assert!(initial[stage].grad(&grads).is_some());
            for (i, old) in initial.iter().enumerate() {
                if i != stage {
                    assert!(old.grad(&grads).is_none());
                }
            }
            assert_eq!(m.encoder.weight.val().grad(&grads).is_some(), stage == 0);
        }
        let plain = d.without_autodiff();
        let m = m.valid();
        let pass = RecurrentPass::inference(&m, &plain);
        let mut f = Forward::new(Profile::Smoke, &plain);
        for row in rows().take(600) {
            f.step(&pass, &row);
        }
        assert!(f.h.iter().all(|h| !h.is_autodiff()));
    }
}
