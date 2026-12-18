use burn::module::Module;
use burn::nn::{Gru, GruConfig, Linear, LinearConfig};
use burn::tensor::{Device, Tensor, TensorData};
use emo_training_data::{Action, Observation, Promise, Row, Scene};
use serde::{Deserialize, Serialize};
pub mod bounded;
pub mod campaign;
pub mod checkpoint;
pub mod resident;
pub mod training;
pub const INPUT: usize = 24;
pub const RATES: [usize; 3] = [1, 10, 600];
pub const TAU_SECONDS: [f64; 3] = [2., 60., 3600.];
pub const INPUT_PROFILE: &str = "emo-c040-synthetic-v1/input24-v1";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Full,
    Smoke,
}
impl Profile {
    pub fn dims(self) -> [usize; 3] {
        match self {
            Self::Full => [512, 1024, 512],
            Self::Smoke => [4, 8, 4],
        }
    }
    pub fn width(self) -> usize {
        match self {
            Self::Full => 512,
            Self::Smoke => 8,
        }
    }
    pub fn windows(self) -> [usize; 3] {
        match self {
            Self::Full => [200, 600, 360],
            Self::Smoke => [20, 3, 2],
        }
    }
}
#[derive(Module, Debug)]
pub struct Model {
    encoder: Linear,
    pools: [Linear; 2],
    cross: [Linear; 3],
    cells: [Gru; 3],
    transition: Linear,
    short: Linear,
    long: Linear,
    receipt: Linear,
}
impl Model {
    pub fn new(p: Profile, d: &Device) -> Self {
        Self::with_encoder(p, LinearConfig::new(INPUT, p.width()).init(d), d)
    }
    fn with_encoder(p: Profile, encoder: Linear, d: &Device) -> Self {
        let h = p.dims();
        let width = p.width();
        let sum = h.iter().sum::<usize>();
        let linear = |a, b| LinearConfig::new(a, b).init(d);
        let model = Self {
            encoder,
            pools: std::array::from_fn(|_| linear(width * 7, width)),
            cross: std::array::from_fn(|i| linear(sum - h[i], width)),
            cells: std::array::from_fn(|i| GruConfig::new(width, h[i], true).init(d)),
            transition: linear(sum + 6, sum),
            short: linear(sum, 18),
            long: linear(sum, 12),
            receipt: linear(sum, 1),
        };
        if d.is_autodiff() {
            model.train()
        } else {
            model.valid()
        }
    }
}
pub fn action_index(a: Action) -> usize {
    match a {
        Action::Work => 0,
        Action::Cooperate => 1,
        Action::Ask => 2,
        Action::Explore => 3,
        Action::Eat => 4,
        Action::Rest => 5,
    }
}
pub fn features(o: &Observation) -> [f32; INPUT] {
    let mut x = [0.; INPUT];
    for (i, v) in [o.nutrition, o.fatigue, o.project_progress]
        .into_iter()
        .enumerate()
    {
        if let Some(n) = v {
            x[2 * i] = n as f32 / 1000.;
            x[2 * i + 1] = 1.;
        }
    }
    let scene = match o.scene {
        Scene::Work => 0,
        Scene::Shared => 1,
        Scene::Uncertain => 2,
        Scene::Explore => 3,
        Scene::Recovery => 4,
    };
    x[6 + scene] = 1.;
    x[11 + action_index(o.action)] = 1.;
    if let Some(p) = o.known_promise {
        x[17 + match p {
            Promise::Awaiting => 0,
            Promise::Kept => 1,
            Promise::Missed => 2,
        }] = 1.;
    }
    if let Some(r) = o.partner_response {
        x[20] = u8::from(r) as f32;
        x[21] = 1.;
    }
    x[22] = (o.observed_shared_completions as f32).ln_1p() / 16.;
    x[23] = (o.observed_replies as f32).ln_1p() / 16.;
    // Current action receipt is masked for the evidence reconstruction task.
    x
}
pub fn tensor(v: &[f32], d: &Device) -> Tensor<2> {
    Tensor::from_data(TensorData::new(v.to_vec(), [1, v.len()]), d)
}
pub fn values(t: Tensor<2>) -> Vec<f32> {
    t.into_data().try_to_vec::<f32>().expect("Flex f32")
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pool {
    width: usize,
    period: usize,
    count: usize,
    sum: Vec<f32>,
    max: Vec<f32>,
    last: Vec<f32>,
    quarter: [Vec<f32>; 4],
    counts: [usize; 4],
}
impl Pool {
    fn new(width: usize, period: usize) -> Self {
        let z = vec![0.; width];
        Self {
            width,
            period,
            count: 0,
            sum: z.clone(),
            max: z.clone(),
            last: z.clone(),
            quarter: std::array::from_fn(|_| z.clone()),
            counts: [0; 4],
        }
    }
    fn push(&mut self, x: &[f32]) -> Option<Vec<f32>> {
        let q = self.count * 4 / self.period;
        self.counts[q] += 1;
        for (i, &v) in x.iter().enumerate() {
            self.sum[i] += v;
            self.max[i] = if self.count == 0 {
                v
            } else {
                self.max[i].max(v)
            };
            self.quarter[q][i] += v;
        }
        self.last.copy_from_slice(x);
        self.count += 1;
        if self.count != self.period {
            return None;
        }
        let mut out = Vec::with_capacity(self.width * 7);
        out.extend(self.sum.iter().map(|v| v / self.period as f32));
        out.extend(&self.max);
        out.extend(&self.last);
        for (i, block) in self.quarter.iter().enumerate() {
            out.extend(block.iter().map(|v| v / self.counts[i] as f32));
        }
        *self = Self::new(self.width, self.period);
        Some(out)
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct SavedForward {
    pub h: [Vec<f32>; 3],
    pub pools: [Pool; 2],
}
/// A reusable execution context for one fixed-parameter window or evaluation.
pub struct RecurrentPass<'a> {
    frozen: std::borrow::Cow<'a, Model>,
    plain: Device,
    training: Option<(&'a Model, &'a Device, usize)>,
}
impl<'a> RecurrentPass<'a> {
    pub fn training(model: &'a Model, device: &'a Device, stage: usize) -> Self {
        Self {
            frozen: std::borrow::Cow::Owned(model.valid()),
            plain: device.clone().without_autodiff(),
            training: Some((model, device, stage)),
        }
    }
    pub fn inference(plain_model: &'a Model, plain_device: &Device) -> Self {
        debug_assert!(!plain_device.is_autodiff());
        Self {
            frozen: std::borrow::Cow::Borrowed(plain_model),
            plain: plain_device.clone(),
            training: None,
        }
    }
    fn group(&self, group: usize) -> (&Model, &Device, bool) {
        if let Some((model, device, active)) = self.training
            && active == group
        {
            return (model, device, true);
        }
        (&self.frozen, &self.plain, false)
    }
}
pub struct Forward {
    pub h: [Tensor<2>; 3],
    pools: [Pool; 2],
}
impl Forward {
    pub fn new(p: Profile, d: &Device) -> Self {
        Self {
            h: p.dims().map(|n| Tensor::zeros([1, n], d)),
            pools: std::array::from_fn(|i| Pool::new(p.width(), RATES[i + 1])),
        }
    }
    pub fn save(&self) -> SavedForward {
        SavedForward {
            h: self.h.clone().map(values),
            pools: self.pools.clone(),
        }
    }
    pub fn restore(s: SavedForward, p: Profile, tick: u64, d: &Device) -> Result<Self, String> {
        for (v, dim) in s.h.iter().zip(p.dims()) {
            if v.len() != dim || !v.iter().all(|x| x.is_finite()) {
                return Err("bad hidden state".into());
            }
        }
        for (i, pool) in s.pools.iter().enumerate() {
            let period = RATES[i + 1];
            let count = (tick % period as u64) as usize;
            // Replay only the positional support of the bounded partial period.
            // A completed period resets before serialization.
            let mut expected = [0; 4];
            for position in 0..count {
                expected[position * 4 / period] += 1;
            }
            if pool.width != p.width()
                || pool.period != period
                || pool.count != count
                || pool.counts != expected
                || [&pool.sum, &pool.max, &pool.last]
                    .into_iter()
                    .chain(pool.quarter.iter())
                    .any(|v| v.len() != pool.width || !v.iter().all(|x| x.is_finite()))
                || pool
                    .quarter
                    .iter()
                    .zip(expected)
                    .any(|(bin, n)| n == 0 && bin.iter().any(|&value| value != 0.))
                || (count == 0
                    && [&pool.sum, &pool.max, &pool.last]
                        .into_iter()
                        .flatten()
                        .any(|&value| value != 0.))
            {
                return Err("bad pool state".into());
            }
        }
        Ok(Self {
            h: s.h.map(|v| tensor(&v, d)),
            pools: s.pools,
        })
    }
    /// One transition from the previous committed states. Frozen groups and
    /// evaluation use matching plain tensors, parameters and device.
    pub fn step(&mut self, pass: &RecurrentPass<'_>, row: &Row) {
        let (encoder_model, encoder_device, _) = pass.group(0);
        let encoded = encoder_model
            .encoder
            .forward(tensor(&features(&row.input), encoder_device))
            .tanh();
        self.step_encoded(pass, encoded);
    }
    fn step_encoded(&mut self, pass: &RecurrentPass<'_>, encoded: Tensor<2>) {
        let sample = values(encoded.clone().without_autodiff());
        let previous = self.h.clone();
        for group in 0..3 {
            let (model, device, active) = pass.group(group);
            let input = if group == 0 {
                encoded.clone()
            } else {
                let Some(summary) = self.pools[group - 1].push(&sample) else {
                    continue;
                };
                model.pools[group - 1].forward(tensor(&summary, device))
            };
            let peers = previous
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != group)
                .map(|(_, h)| {
                    if active {
                        h.clone().detach()
                    } else {
                        h.clone().without_autodiff()
                    }
                })
                .collect();
            let input = input + model.cross[group].forward(Tensor::cat(peers, 1));
            let own = if active {
                previous[group].clone()
            } else {
                previous[group].clone().without_autodiff()
            };
            let update = model.cells[group]
                .forward(input.unsqueeze_dim(1), Some(own.clone()))
                .squeeze_dim(1);
            let alpha = 1. - (-(RATES[group] as f64 * 0.1) / TAU_SECONDS[group]).exp();
            let h = own * (1. - alpha) + update.tanh() * alpha;
            // The heads concatenate all groups on the training device. Only
            // the selected group's own recurrent history participates in BPTT.
            self.h[group] = if !active && pass.training.is_some() {
                h.autodiff()
            } else {
                h
            };
        }
    }
    pub fn detached(&mut self) {
        self.h = self.h.clone().map(|h| h.detach());
    }
    pub fn joint(&self) -> Tensor<2> {
        Tensor::cat(self.h.to_vec(), 1)
    }
}
impl Model {
    pub fn transition(&self, h: Tensor<2>, a: Action, d: &Device) -> Tensor<2> {
        let mut act = [0.; 6];
        act[action_index(a)] = 1.;
        self.transition
            .forward(Tensor::cat(vec![h, tensor(&act, d)], 1))
            .tanh()
    }
    pub fn predictions(&self, h: Tensor<2>, transition: Tensor<2>) -> Tensor<2> {
        Tensor::cat(
            vec![self.short.forward(transition), self.long.forward(h)],
            1,
        )
    }
    pub fn receipt(&self, h: Tensor<2>) -> Tensor<2> {
        self.receipt.forward(h)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pool_uses_mean_max_endpoint_and_four_time_ordered_submeans() {
        let mut p = Pool::new(1, 10);
        for i in 1..10 {
            assert!(p.push(&[i as f32]).is_none());
        }
        assert_eq!(p.push(&[10.]).unwrap(), [5.5, 10., 10., 2., 4.5, 7., 9.5]);
        assert_eq!(p.count, 0);
        for _ in 0..9 {
            assert!(p.push(&[-2.]).is_none());
        }
        assert_eq!(p.push(&[-2.]).unwrap(), [-2.; 7]);
    }
    #[test]
    fn restores_legacy_pool_prefixes_and_rejects_unreachable_quarter_support() {
        let p = Profile::Smoke;
        let device = Device::flex();
        let mut f = Forward::new(p, &device);
        for t in 0..=600u64 {
            // Independent bin boundaries, including the unequal quarters of a ten-tick pool.
            for (pool, ends) in f.pools.iter().zip([[3, 5, 8, 10], [150, 300, 450, 600]]) {
                let n = t as usize % ends[3];
                let starts = [0, ends[0], ends[1], ends[2]];
                let actual = std::array::from_fn(|k| n.min(ends[k]).saturating_sub(starts[k]));
                assert_eq!(pool.counts, actual);
            }
            let saved = f.save();
            assert!(
                Forward::restore(saved, p, t, &device).is_ok(),
                "valid tick {t}"
            );
            if t == 200 {
                let mut saved = f.save();
                saved.pools[1].counts = [0, 200, 0, 0];
                assert!(Forward::restore(saved, p, t, &device).is_err());
                let mut overflow = f.save();
                overflow.pools[1].counts = [usize::MAX, 201, 0, 0];
                assert!(Forward::restore(overflow, p, t, &device).is_err());
                let mut unsupported = f.save();
                unsupported.pools[1].quarter[3][0] = 1.;
                assert!(Forward::restore(unsupported, p, t, &device).is_err());
            }
            for pool in &mut f.pools {
                pool.push(&[0.25; 8]);
            }
        }
        let initial = Forward::new(p, &device);
        for component in 0..3 {
            let mut saved = initial.save();
            let pool = &mut saved.pools[1];
            [&mut pool.sum, &mut pool.max, &mut pool.last][component][0] = 1.;
            assert!(Forward::restore(saved, p, 0, &device).is_err());
        }
        assert!(Forward::restore(initial.save(), p, 216000, &device).is_ok());
        assert!(Forward::restore(initial.save(), p, 216600, &device).is_ok());
        assert!(Forward::restore(initial.save(), p, u64::MAX, &device).is_err());
    }
}

pub mod single_request;
