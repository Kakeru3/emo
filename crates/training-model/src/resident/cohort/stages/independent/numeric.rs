//! Scalar checks over the f32 observations and parameters. No calls to
//! Forward::step*, Pool::push, model prediction, or the tensor readout.
use super::{
    H, LAST, Model, Observation, Prediction, Result, SavedForward, WIDTHS, action_index, bounded,
    measurements, need,
};
use crate::Pool;
use burn::nn::Linear;

pub(super) struct Layer {
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Layer {
    pub(super) fn read(layer: &Linear, n: usize, m: usize) -> Result<Self> {
        let weights = layer.weight.val();
        let bias = layer
            .bias
            .as_ref()
            .ok_or("T09w independent: missing bias")?
            .val();
        need(
            weights.dims() == [n, m] && bias.dims() == [m],
            "layer shape",
        )?;
        let weights = weights
            .try_into_data()
            .map_err(|_| "T09w independent: weight read")?
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09w independent: layer weight {e:?}"))?;
        let bias = bias
            .try_into_data()
            .map_err(|_| "T09w independent: bias read")?
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09w independent: layer bias {e:?}"))?;
        need(
            weights.len() == n * m
                && bias.len() == m
                && weights.iter().chain(&bias).all(|v| v.is_finite()),
            "layer values",
        )?;
        Ok(Self { weights, bias })
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        equal(&self.weights, &other.weights) && equal(&self.bias, &other.bias)
    }

    pub(super) fn projection(&self, tokens: &[[u32; 32]], measured: &[u32]) -> Result<()> {
        need(
            tokens.len() <= 5 && measured.len() == 256,
            "event summary size",
        )?;
        if tokens.is_empty() {
            return need(measured.iter().all(|&v| v == 0), "nonempty masked block");
        }
        let mut sum = [0.; 128];
        let mut max = [f64::NEG_INFINITY; 128];
        for row in tokens {
            let mut v = [0.; 128];
            for (dest, &bias) in v.iter_mut().zip(&self.bias) {
                *dest = f64::from(bias);
            }
            for (&bits, weights) in row.iter().zip(self.weights.as_chunks::<128>().0) {
                // Sparse one-hots. All operands are already known finite.
                if bits != 0 {
                    let value = f64::from(f32::from_bits(bits));
                    for (dest, &w) in v.iter_mut().zip(weights) {
                        *dest += value * f64::from(w);
                    }
                }
            }
            for (j, x) in v.into_iter().enumerate() {
                let a = x.tanh();
                sum[j] += a;
                max[j] = max[j].max(a);
            }
        }
        // T09v's independent projection bound applies to the two summaries.
        let mean = sum.into_iter().map(|v| v / tokens.len() as f64);
        for (&bits, expected) in measured.iter().zip(mean.chain(max)) {
            need(
                (f64::from(f32::from_bits(bits)) - expected).abs() <= 2e-6,
                "event projection, tanh or pooling",
            )?;
        }
        Ok(())
    }

    fn affine(&self, inputs: &[f32], measured: &[u32], tanh: bool) -> Result<()> {
        let width = self.bias.len();
        need(
            width > 0 && measured.len() == width && inputs.len() * width == self.weights.len(),
            "affine shape",
        )?;
        let mut y: Vec<_> = self.bias.iter().copied().map(f64::from).collect();
        let mut scale: Vec<_> = y.iter().copied().map(f64::abs).collect();
        for (&x, weights) in inputs.iter().zip(self.weights.chunks_exact(width)) {
            for ((s, a), &w) in y.iter_mut().zip(&mut scale).zip(weights) {
                let term = f64::from(x) * f64::from(w);
                *s += term;
                *a += term.abs();
            }
        }
        // §6.2. The fp32 product/sum allowance is per output. The
        // transition's tanh is 1-Lipschitz. No propagation into other checks.
        let k = (2 * inputs.len() + 1) as f64 / 16_777_216.;
        let gamma = k / (1. - k);
        for (j, ((sum, mass), &bits)) in y.into_iter().zip(scale).zip(measured).enumerate() {
            let expected = if tanh { sum.tanh() } else { sum };
            let delta = (expected - f64::from(f32::from_bits(bits))).abs();
            let limit = gamma * mass + 2e-6;
            if !delta.is_finite() || !limit.is_finite() || delta > limit {
                return Err(format!(
                    "T09w independent: output {j}/{width}, absolute error {delta:e}, bound {limit:e}"
                ));
            }
        }
        Ok(())
    }
}

pub(super) struct Heads {
    transition: Layer,
    short: Layer,
    long: Layer,
}

impl Heads {
    pub(super) fn read(model: &Model) -> Result<Self> {
        Ok(Self {
            transition: Layer::read(&model.transition, 2054, 2048)?,
            short: Layer::read(&model.short, 2048, 18)?,
            long: Layer::read(&model.long, 2048, 12)?,
        })
    }

    pub(super) fn check(&self, state: &SavedForward, p: &Prediction) -> Result<()> {
        let mut joint = state.h.iter().flatten().copied().collect::<Vec<_>>();
        // Match long against h, short against the actual measured T. This
        // keeps the two independent dot-product error limits separate.
        self.long.affine(&joint, &p.raw[18..], false)?;
        let transition = p
            .transition
            .iter()
            .copied()
            .map(f32::from_bits)
            .collect::<Vec<_>>();
        self.short.affine(&transition, &p.raw[..18], false)?;
        joint.extend([0.; 6]);
        joint[2048 + action_index(p.request)] = 1.;
        self.transition.affine(&joint, &p.transition, true)
    }
}

pub(super) fn readout(o: &Observation, p: &Prediction) -> Result<()> {
    bounded(o)?;
    need(p.request == o.action, "wrong contemporaneous action")?;
    need(
        p.transition.len() == 2048 && p.raw.len() == 30 && p.values.len() == 30,
        "prediction shape",
    )?;
    need(
        p.transition.iter().all(|&x| f32::from_bits(x).abs() <= 1.)
            && p.raw
                .iter()
                .chain(&p.values)
                .all(|&x| f32::from_bits(x).is_finite()),
        "transition or prediction range",
    )?;
    let current = measurements(o);
    for (i, (&raw, &actual)) in p.raw.iter().zip(&p.values).enumerate() {
        if let Some(now) = current.get(i % 6) {
            let x = f64::from(f32::from_bits(raw));
            let sigmoid = 0.5 * (1. + (0.5 * x).tanh());
            let expected = now.map_or(sigmoid, |n| {
                let fraction = 1. - (-(H[i / 6] as f64) / 600.).exp();
                let start = f64::from(n) / 1000.;
                start + fraction * (sigmoid - start)
            });
            let got = f64::from(f32::from_bits(actual));
            need((0.0..=1.0).contains(&got), "continuous range")?;
            need((expected - got).abs() <= 1e-6, "bounded prediction")?;
        } else {
            need(actual == raw, "logit bits changed")?;
        }
    }
    Ok(())
}

fn equal(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn zero(a: &[f32]) -> bool {
    a.iter().all(|x| x.to_bits() == 0)
}

pub(super) struct Held {
    previous: [Vec<f32>; 3],
    pub(super) updates: [u64; 3],
}

impl Held {
    pub(super) fn new() -> Self {
        Self {
            previous: WIDTHS.map(|n| vec![0.; n]),
            updates: [0; 3],
        }
    }

    pub(super) fn check(&mut self, t: u64, h: &[Vec<f32>; 3]) -> Result<()> {
        for (i, period) in [1, 10, 600].into_iter().enumerate() {
            let due = t.is_multiple_of(period);
            let unchanged = equal(&self.previous[i], &h[i]);
            if due {
                need(!unchanged && !zero(&h[i]), "missing recurrent update")?;
                self.updates[i] += 1;
                self.previous[i].clone_from(&h[i]);
            } else {
                need(unchanged, "hidden changed between updates")?;
            }
        }
        Ok(())
    }
}

// Explicit completed-position boundaries also cover the unequal quarters
// of the ten-tick summary. Completed pools are cleared before measurement.
fn ends(period: usize) -> [usize; 4] {
    if period == 10 {
        [3, 5, 8, 10]
    } else {
        [150, 300, 450, 600]
    }
}

fn empty(period: usize) -> Pool {
    Pool {
        width: 512,
        period,
        count: 0,
        counts: [0; 4],
        last: vec![0.; 512],
        sum: vec![0.; 512],
        max: vec![0.; 512],
        quarter: std::array::from_fn(|_| vec![0.; 512]),
    }
}

fn layout(p: &Pool, t: u64, period: usize) -> Result<()> {
    let count = t as usize % period;
    let cut = ends(period);
    let mut start = 0;
    let counts = cut.map(|end| {
        let n = count.min(end).saturating_sub(start);
        start = end;
        n
    });
    need(
        p.width == 512 && p.period == period && p.count == count && p.counts == counts,
        "pool clock or quarter support",
    )?;
    for (v, n) in [&p.sum, &p.max, &p.last]
        .into_iter()
        .zip([count; 3])
        .chain(p.quarter.iter().zip(counts))
    {
        need(
            v.len() == 512 && v.iter().all(|x| x.is_finite()),
            "pool shape or finite values",
        )?;
        need(n != 0 || zero(v), "unsupported pool value")?;
    }
    Ok(())
}

pub(super) struct Accumulator {
    pools: [Pool; 2],
    tick: u64,
}

impl Accumulator {
    pub(super) fn empty() -> Self {
        Self {
            pools: [empty(10), empty(600)],
            tick: 0,
        }
    }

    pub(super) fn start(initial: &SavedForward, t: u64) -> Result<Self> {
        need(matches!(t, 0 | 200), "incorrect initial clock")?;
        // For a continued pass, these are the supplied, previously
        // authenticated sums. Re-applying the new encoder would change them.
        let accumulator = Self {
            pools: initial.pools.clone(),
            tick: t,
        };
        accumulator.check(initial, t)?;
        Ok(accumulator)
    }

    pub(super) fn push(&mut self, t: u64, input: &[u32]) -> Result<()> {
        need(t <= LAST && t == self.tick + 1, "input order")?;
        need(
            input.len() == 512 && input.iter().all(|&x| f32::from_bits(x).is_finite()),
            "input shape or finite values",
        )?;
        for p in &mut self.pools {
            let pos = t as usize % p.period;
            if pos == 0 {
                *p = empty(p.period);
                continue;
            }
            let q = ends(p.period).partition_point(|&end| end < pos);
            p.count = pos;
            p.counts[q] += 1;
            for (j, &bits) in input.iter().enumerate() {
                let v = f32::from_bits(bits);
                p.last[j] = v;
                p.sum[j] += v;
                p.quarter[q][j] += v;
                p.max[j] = if pos == 1 { v } else { p.max[j].max(v) };
            }
        }
        self.tick = t;
        Ok(())
    }

    pub(super) fn check(&self, actual: &SavedForward, t: u64) -> Result<()> {
        need(self.tick == t, "forward clock")?;
        for (i, h) in actual.h.iter().enumerate() {
            need(
                h.len() == WIDTHS[i] && h.iter().all(|x| x.is_finite()),
                "hidden layout",
            )?;
            if t < [1, 10, 600][i] {
                need(zero(h), "nonzero hidden before first update")?;
            } else {
                need(!zero(h), "empty hidden after update")?;
            }
        }
        for ((expected, p), period) in self.pools.iter().zip(&actual.pools).zip([10, 600]) {
            layout(p, t, period)?;
            need(
                equal(&expected.sum, &p.sum)
                    && equal(&expected.max, &p.max)
                    && equal(&expected.last, &p.last)
                    && expected
                        .quarter
                        .iter()
                        .zip(&p.quarter)
                        .all(|(a, b)| equal(a, b)),
                "pool arithmetic",
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
impl Layer {
    pub(super) fn blank_projection() -> Self {
        Self {
            weights: vec![0.; 4096],
            bias: vec![0.; 128],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty as observation;
    use super::*;
    use emo_training_data::Action;

    #[test]
    fn absolute_readout_bound_unknown_anchor_and_unchanged_logit_bits() {
        let mut o = observation();
        let mut p = Prediction {
            request: o.action,
            transition: vec![0; 2048],
            raw: vec![0; 30],
            values: [0.5_f32, 0.5, 0.5, 0., 0., 0.].map(f32::to_bits).repeat(5),
        };
        readout(&o, &p).unwrap();
        o.nutrition = Some(0);
        o.project_progress = Some(1000);
        assert!(readout(&o, &p).unwrap_err().contains("bounded prediction"));
        // sigmoid(0) = 1/2. Horizons in seconds, over a 60-second decay.
        for (i, seconds) in [1_f64, 5., 30., 600., 3600.].into_iter().enumerate() {
            let delta = 0.5 * (-seconds / 60.).exp();
            p.values[6 * i] = ((0.5 - delta) as f32).to_bits();
            p.values[6 * i + 2] = ((0.5 + delta) as f32).to_bits();
        }
        readout(&o, &p).unwrap();
        p.values[1] = 0.5000009_f32.to_bits();
        readout(&o, &p).unwrap();
        p.values[1] = 0.5000011_f32.to_bits();
        assert!(readout(&o, &p).unwrap_err().contains("bounded prediction"));
        p.values[1] = 0.5_f32.to_bits();
        p.raw[1] = f32::MAX.to_bits();
        p.values[1] = 1_f32.to_bits() + 1;
        assert!(readout(&o, &p).unwrap_err().contains("continuous range"));
        p.values[1] = 1_f32.to_bits();
        readout(&o, &p).unwrap();
        for i in [3, 4, 5, 27, 28, 29] {
            p.values[i] = (-0_f32).to_bits();
            assert!(readout(&o, &p).unwrap_err().contains("logit bits"));
            p.values[i] = 0;
        }
        p.request = Action::Cooperate;
        assert!(readout(&o, &p).unwrap_err().contains("action"));
        p.request = Action::Work;
        p.transition[2047] = f32::NAN.to_bits();
        assert!(readout(&o, &p).unwrap_err().contains("range"));
        p.transition.pop();
        assert!(readout(&o, &p).unwrap_err().contains("shape"));
    }

    #[test]
    fn affine_orientation_tanh_and_per_output_rounding_budget() {
        let layer = Layer {
            weights: vec![40., 0., -50., 1.],
            bias: vec![10., -1.],
        };
        // Both dots are zero, with absolute masses 100 and 2. The
        // respective tolerances are approximately 31.8e-6 and 2.6e-6.
        let exact = [1., 1.];
        layer.affine(&exact, &[0; 2], false).unwrap();
        layer
            .affine(&exact, &[0.000031_f32.to_bits(), 0], false)
            .unwrap();
        for out in [[0.000032_f32, 0.], [0., 0.000003], [0., f32::NAN]] {
            assert!(
                layer
                    .affine(&exact, &out.map(f32::to_bits), false)
                    .unwrap_err()
                    .contains("absolute error")
            );
        }
        let x = [2., 3.];
        let y = [-60_f32, 2.];
        layer.affine(&x, &y.map(f32::to_bits), false).unwrap();
        layer
            .affine(&x, &y.map(|v| v.tanh().to_bits()), true)
            .unwrap();
        assert!(
            layer
                .affine(&x, &y.map(f32::to_bits), true)
                .unwrap_err()
                .contains("absolute error")
        );
        assert!(
            layer
                .affine(&x, &[0; 1], true)
                .unwrap_err()
                .contains("shape")
        );
    }

    #[test]
    fn masked_zero_and_signed_token_mean_and_max() {
        let mut layer = Layer::blank_projection();
        assert!(layer.same(&Layer::blank_projection()));
        layer.bias[0] = -0.;
        assert!(!layer.same(&Layer::blank_projection()));
        let mut input = [[0; 32]; 2];
        input[0][18] = (-1_f32).to_bits();
        layer.weights[128 * 18 + 127] = 1.;
        let mut measured = [0; 256];
        layer.projection(&[], &measured).unwrap();
        measured[127] = (-0.3807971_f32).to_bits();
        layer.projection(&input, &measured).unwrap();
        assert!(
            layer
                .projection(&[], &measured)
                .unwrap_err()
                .contains("masked")
        );
        measured.swap(127, 255);
        assert!(
            layer
                .projection(&input, &measured)
                .unwrap_err()
                .contains("pooling")
        );
        measured.swap(127, 255);
        measured[255] = f32::INFINITY.to_bits();
        assert!(
            layer
                .projection(&input, &measured)
                .unwrap_err()
                .contains("projection")
        );
    }

    fn forward() -> SavedForward {
        SavedForward {
            h: WIDTHS.map(|n| vec![0.; n]),
            pools: [Pool::new(512, 10), Pool::new(512, 600)],
        }
    }

    #[test]
    fn sparse_dots_use_h_for_long_action_for_transition_and_transition_for_short() {
        // Isolated arrays, with a different nonzero coordinate at each
        // group boundary.
        let layer = |n: usize, m: usize| Layer {
            weights: vec![0.; n * m],
            bias: vec![0.; m],
        };
        let mut heads = Heads {
            transition: layer(2054, 2048),
            short: layer(2048, 18),
            long: layer(2048, 12),
        };
        let mut state = forward();
        state.h[0][0] = 0.25;
        state.h[1][0] = 0.5;
        state.h[2][0] = -0.75;
        heads.transition.weights[2050 * 2048] = 1.; // Ask
        heads.transition.weights[512 * 2048 + 1] = 2.;
        heads.short.weights[18] = 2.;
        heads.short.weights[17] = -3.;
        heads.long.weights[0] = 4.;
        heads.long.weights[1536 * 12 + 11] = 1.;
        let mut p = Prediction {
            request: Action::Ask,
            transition: vec![0; 2048],
            raw: vec![0; 30],
            values: vec![0; 30],
        };
        let a = 1_f32.tanh();
        p.transition[..2].fill(a.to_bits());
        p.raw[0] = (2. * a).to_bits();
        p.raw[17] = (-3. * a).to_bits();
        p.raw[18] = 1_f32.to_bits();
        p.raw[29] = (-0.75_f32).to_bits();
        heads.check(&state, &p).unwrap();
        p.request = Action::Work;
        assert!(heads.check(&state, &p).unwrap_err().contains("0/2048"));
        p.request = Action::Ask;
        p.raw[17] = 0;
        assert!(heads.check(&state, &p).unwrap_err().contains("17/18"));
        p.raw[17] = (-3. * a).to_bits();
        p.raw[29] = 0;
        assert!(heads.check(&state, &p).unwrap_err().contains("11/12"));
    }

    #[test]
    fn old_pool_contract_preserves_first_projection_for_200_rows_and_all_quarters() {
        let mut measured = forward();
        let mut sums = Accumulator::start(&measured, 0).unwrap();
        let mut x = [0_f32; 512];
        for t in 1..=6000 {
            x[0] = if t <= 200 { -1. } else { 1. };
            x[511] = 0.1;
            for pool in &mut measured.pools {
                pool.push(&x);
            }
            for (h, period) in measured.h.iter_mut().zip([1, 10, 600]) {
                if t >= period {
                    h[0] = 0.25;
                }
            }
            sums.push(t, &x.map(f32::to_bits)).unwrap();
            if t <= 10
                || matches!(t, 149..=151 | 199..=201 | 299..=301 | 399..=401 | 449..=451
                | 589..=590 | 599..=601 | 1199..=1201 | 5999..=6000)
            {
                sums.check(&measured, t).unwrap();
            }
            if t == 200 {
                assert_eq!(measured.pools[1].counts, [150, 50, 0, 0]);
                assert_eq!(measured.pools[1].sum[0], -200.);
                sums = Accumulator::start(&measured, t).unwrap();
                measured.pools[1].counts = [149, 51, 0, 0];
                assert!(
                    sums.check(&measured, t)
                        .unwrap_err()
                        .contains("quarter support")
                );
                measured.pools[1].counts = [150, 50, 0, 0];
                measured.pools[1].quarter[2][0] = 1.;
                assert!(
                    sums.check(&measured, t)
                        .unwrap_err()
                        .contains("unsupported")
                );
                measured.pools[1].quarter[2][0] = 0.;
            }
            if t == 400 {
                assert_eq!(measured.pools[1].counts, [150, 150, 100, 0]);
                assert_eq!(measured.pools[1].sum[0], 0.);
                measured.pools[1].sum[0] = 400.;
                assert!(sums.check(&measured, t).unwrap_err().contains("arithmetic"));
                measured.pools[1].sum[0] = 0.;
            }
        }
        assert_eq!(measured.pools.each_ref().map(|p| p.count), [0; 2]);
    }

    #[test]
    fn hidden_holds_bits_until_each_period_and_fails_closed_on_bad_values() {
        let mut actual = forward();
        let mut held = Held::new();
        for t in 1_u64..=1201 {
            for (period, h) in [1, 10, 600].into_iter().zip(&mut actual.h) {
                if t.is_multiple_of(period) {
                    h[0] += 0.0001;
                }
            }
            held.check(t, &actual.h).unwrap();
            if t == 599 {
                assert!(actual.h[2].iter().all(|x| x.to_bits() == 0));
            }
        }
        assert_eq!(held.updates, [1201, 120, 2]);
        actual.h[0][0] += 0.0001;
        actual.h[2][511] = -0.;
        assert!(
            held.check(1202, &actual.h)
                .unwrap_err()
                .contains("between updates")
        );
        let mut initial = forward();
        assert!(
            Held::new()
                .check(1, &initial.h)
                .unwrap_err()
                .contains("missing recurrent")
        );
        initial.pools[1].period = 0;
        assert!(
            Accumulator::start(&initial, 0)
                .err()
                .unwrap()
                .contains("pool clock")
        );
        initial.pools[1].period = 600;
        initial.h[2][511] = -0.;
        assert!(
            Accumulator::start(&initial, 0)
                .err()
                .unwrap()
                .contains("before first")
        );
        initial.h[2][511] = f32::INFINITY;
        assert!(
            Accumulator::start(&initial, 0)
                .err()
                .unwrap()
                .contains("layout")
        );
        initial.h[2].pop();
        assert!(
            Accumulator::start(&initial, 0)
                .err()
                .unwrap()
                .contains("layout")
        );
        let mut sums = Accumulator::empty();
        assert!(sums.push(2, &[0; 512]).unwrap_err().contains("order"));
        assert!(
            sums.push(1, &[f32::NAN.to_bits(); 512])
                .unwrap_err()
                .contains("finite")
        );
    }
}
