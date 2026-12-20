//! The predictions are already issued. Inspect their numeric constraints
//! and compare their *origins* to the observation-only prefix. Never use
//! a rollout, the other request, or its endpoint to build a prediction.
use super::super::audit::{Input, Outcome, Pair, Prediction, Sample};
use super::{Check, INTERVALS, require, series::History};
use emo_training_data::{Action, Observation};
use serde::Serialize;
use serde_json::{Value, json};

fn predicted(p: &Prediction, request: Action, o: &Observation) -> Check<f64> {
    require(
        p.request == request
            && p.transition.len() == 2048
            && p.raw.len() == 30
            && p.values.len() == 30
            && p.transition
                .iter()
                .chain(&p.raw)
                .chain(&p.values)
                .all(|&v| f32::from_bits(v).is_finite()),
        "request, dimensions or finite prediction",
    )?;
    let mut error = 0_f64;
    let anchors = [o.nutrition, o.fatigue, o.project_progress];
    for (j, (&raw, &actual)) in p.raw.iter().zip(&p.values).enumerate() {
        if let Some(current) = anchors.get(j % 6) {
            let x = f64::from(f32::from_bits(raw));
            // Independent logistic formula avoids relying on Burn or the
            // affine readout being audited. Unknown current gives no anchor.
            let sigmoid = 0.5 + 0.5 * (x / 2.).tanh();
            let reference = current.map_or(sigmoid, |v| {
                let left = (-(INTERVALS[j / 6] as f64) / 600.).exp();
                sigmoid + left * (f64::from(v) / 1000. - sigmoid)
            });
            let diff = (reference - f64::from(f32::from_bits(actual))).abs();
            require(diff <= 1e-6, "bounded continuous prediction")?;
            error = error.max(diff);
        } else {
            require(raw == actual, "binary logit changed")?;
        }
    }
    Ok(error)
}

#[derive(Default, Serialize)]
struct Axis {
    present_both: u32,
    missing_current: u32,
    missing_endpoint: u32,
    missing_both: u32,
    outside_given_current: u32,
    saturated_steps: u32,
    saturated_branches: u32,
}

impl Axis {
    fn record(&mut self, current: Option<u16>, end: Option<u16>, saturated: u32) -> Option<bool> {
        self.saturated_steps += saturated;
        self.saturated_branches += u32::from(saturated > 0);
        match (current, end) {
            (Some(c), Some(e)) => {
                self.present_both += 1;
                // Observed endpoint of the corresponding one-second
                // forecast, in body units. Not a bound on paired changes.
                let left = (-1_f64 / 60.).exp();
                let low = f64::from(c) * left;
                let high = low + 1000. * (1. - left);
                let outside = !(low..=high).contains(&f64::from(e));
                self.outside_given_current += u32::from(outside);
                Some(outside)
            }
            (None, Some(_)) => {
                self.missing_current += 1;
                None
            }
            (Some(_), None) => {
                self.missing_endpoint += 1;
                None
            }
            (None, None) => {
                self.missing_both += 1;
                None
            }
        }
    }

    fn total(&self) -> u32 {
        self.present_both + self.missing_current + self.missing_endpoint + self.missing_both
    }
}

#[derive(Default, Serialize)]
struct Receipts {
    accepted: u32,
    rejected: u32,
    unknown: u32,
}

impl Receipts {
    fn observe(&mut self, receipt: Option<bool>) {
        match receipt {
            None => self.unknown += 1,
            Some(true) => self.accepted += 1,
            Some(false) => self.rejected += 1,
        }
    }
    fn total(&self) -> u32 {
        self.unknown + self.accepted + self.rejected
    }
}

#[derive(Default, Serialize)]
struct Branches {
    first: Receipts,
    all: Receipts,
    physical_admissions: u32,
    effects_from_first: u32,
    other_effects: u32,
    axes: [Axis; 2],
    progress: Axis,
}

fn body(s: &Sample) -> [Option<u16>; 2] {
    [s.obs.nutrition, s.obs.fatigue]
}

impl Branches {
    fn account(&mut self, root: &Sample, rows: &[Sample]) -> Check<Value> {
        require(rows.len() == 10, "incomplete branch")?;
        let start = &rows[0];
        let end = &rows[9];
        let mut applied = None;
        let mut other = Vec::new();
        self.first.observe(start.obs.receipt);
        self.physical_admissions += u32::from(start.audit.accepted);
        for row in rows {
            self.all.observe(row.obs.receipt);
            if let Some((origin, action)) = row.audit.effect {
                if origin == start.tick {
                    require(
                        action == start.obs.action
                            && applied.is_none()
                            && row.tick == root.tick + 4,
                        "duplicated, swapped or mistimed effect",
                    )?;
                    applied = Some(row.tick);
                    self.effects_from_first += 1;
                } else {
                    self.other_effects += 1;
                    other.push((origin, action, row.tick));
                }
            }
        }
        require(
            applied.is_some() == start.audit.accepted,
            "undelivered or unearned request effect",
        )?;
        let now = body(root);
        let final_body = body(end);
        let mut outside = [None; 2];
        let mut clipping = [0_u32; 2];
        for (i, axis) in self.axes.iter_mut().enumerate() {
            clipping[i] = rows.iter().map(|r| u32::from(r.audit.saturated[i])).sum();
            outside[i] = axis.record(now[i], final_body[i], clipping[i]);
        }
        // Progress is another continuous output, but uses rollover, not
        // body saturation, and cannot satisfy the physical-pair gate.
        let progress = self
            .progress
            .record(root.obs.project_progress, end.obs.project_progress, 0);
        Ok(json!({
            "request":start.obs.action, "issued_at":root.tick, "request_tick":start.tick,
            "observed_receipt":start.obs.receipt, "simulator_accepted":start.audit.accepted,
            "effect_tick":applied, "other_effects":other, "saturated_steps":clipping,
            "current":now,"endpoint":final_body,"endpoint_tick":end.tick,
            "outside_one_second_bounds":outside,
            "progress_outside":progress
        }))
    }

    fn complete(&self) -> bool {
        self.first.total() == 12
            && self.all.total() == 120
            && self.axes.iter().all(|x| x.total() == 12)
            && self.progress.total() == 12
            && self.physical_admissions == self.effects_from_first
    }
}

fn contrast(current: [Option<u16>; 2], a: [Option<u16>; 2], b: [Option<u16>; 2]) -> Option<bool> {
    current
        .into_iter()
        .chain(a)
        .chain(b)
        .all(|x| x.is_some())
        .then_some(a != b)
}

// Read h from the replay-compared raw trace, independently of the tensor
// used when issuing the prediction. Reject a different origin or group size.
fn hidden(raw: &[u8], source: &Sample) -> Check<Vec<u32>> {
    let trace: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    require(
        trace["input"]["chain"] == source.chain
            && trace["input"]["tick"] == source.tick
            && trace["forward"]["tick"] == source.tick,
        "prediction hidden state origin",
    )?;
    let groups: [Vec<u32>; 3] = serde_json::from_value(trace["forward"]["state"]["h"].clone())
        .map_err(|e| e.to_string())?;
    require(
        groups.each_ref().map(Vec::len) == [512, 1024, 512]
            && groups
                .iter()
                .flatten()
                .all(|&bits| f32::from_bits(bits).is_finite()),
        "prediction hidden state shape or nonfinite",
    )?;
    Ok(groups.into_iter().flatten().collect())
}

#[derive(Default)]
struct Errors {
    count: usize,
    absolute: f64,
    limit: f64,
    fraction: f64,
}

impl Errors {
    fn summary(&self, expected: usize) -> Check<Value> {
        require(self.count == expected, "number of verified scalar outputs")?;
        Ok(
            json!({"count":self.count,"max_abs_f64_bits":self.absolute.to_bits(),
            "max_bound_f64_bits":self.limit.to_bits(),"max_fraction_f64_bits":self.fraction.to_bits()}),
        )
    }
}

struct Layer {
    weights: Vec<f32>,
    bias: Vec<f32>,
    errors: Errors,
}

impl Layer {
    fn read(layer: &burn::nn::Linear, n: usize, m: usize) -> Check<Self> {
        let w = layer.weight.val();
        let b = layer
            .bias
            .as_ref()
            .ok_or("T09v oracle: missing affine bias")?
            .val();
        require(
            w.dims() == [n, m] && b.dims() == [m],
            "affine parameter shape",
        )?;
        let weights = w
            .into_data()
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09v oracle: affine weights {e:?}"))?;
        let bias = b
            .into_data()
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09v oracle: affine bias {e:?}"))?;
        require(
            weights.len() == n * m
                && bias.len() == m
                && weights.iter().chain(&bias).all(|x| x.is_finite()),
            "affine parameter values",
        )?;
        Ok(Self {
            weights,
            bias,
            errors: Errors::default(),
        })
    }

    fn compare(&mut self, x: &[u32], measured: &[u32], squash: bool) -> Check<()> {
        let m = self.bias.len();
        require(
            m > 0 && measured.len() == m && x.len() * m == self.weights.len(),
            "affine dimensions",
        )?;
        let mut dot: Vec<_> = self.bias.iter().copied().map(f64::from).collect();
        let mut mass: Vec<_> = dot.iter().copied().map(f64::abs).collect();
        for (&bits, row) in x.iter().zip(self.weights.chunks_exact(m)) {
            let value = f64::from(f32::from_bits(bits));
            for ((sum, scale), &weight) in dot.iter_mut().zip(&mut mass).zip(row) {
                let product = value * f64::from(weight);
                *sum += product;
                *scale += product.abs();
            }
        }
        // At most n multiplies, n additions and one extra rounding.
        // tanh has slope at most 1. Add the original 2e-6 floor for
        // nonlinearity and minor rounding effects. Never use this bound
        // for trace identity, order reversal or comparing saved bits.
        let ku = (2 * x.len() + 1) as f64 * 2_f64.powi(-24);
        let gamma = ku / (1. - ku);
        for (j, ((value, scale), &bits)) in dot.into_iter().zip(mass).zip(measured).enumerate() {
            let reference = if squash { value.tanh() } else { value };
            let diff = (reference - f64::from(f32::from_bits(bits))).abs();
            let bound = gamma * scale + 2e-6;
            if !diff.is_finite() || diff > bound {
                return Err(format!(
                    "T09v oracle: {m}-wide output {j}, error {diff:e}, bound {bound:e}"
                ));
            }
            self.errors.count += 1;
            self.errors.absolute = self.errors.absolute.max(diff);
            self.errors.limit = self.errors.limit.max(bound);
            self.errors.fraction = self.errors.fraction.max(diff / bound);
        }
        Ok(())
    }
}

pub(super) fn verify(
    inputs: &[Input],
    pairs: &[Pair],
    outcomes: &[Outcome],
    reversed: &[Pair],
    frozen: &crate::Model,
    traces: &[Vec<u8>],
) -> Check<Value> {
    let mut history = History::known(5)?;
    let mut transition = Layer::read(&frozen.transition, 2054, 2048)?;
    let mut short = Layer::read(&frozen.short, 2048, 18)?;
    let mut long = Layer::read(&frozen.long, 2048, 12)?;
    let mut by_request: [Branches; 2] = Default::default();
    let mut evidence = Vec::with_capacity(12);
    let mut worst = 0_f64;
    let mut valid = 0;
    let mut differences = 0;
    let mut short_changes = 0;
    let mut reissued = 0;
    for current in inputs {
        let root = &current.sample;
        let t = root.tick;
        history.read(root, None)?;
        if !(1191..=1202).contains(&t) {
            continue;
        }
        let i = (t - 1191) as usize;
        let issued = pairs.get(i).ok_or("T09v oracle: missing pair")?;
        let actual = outcomes.get(i).ok_or("T09v oracle: missing outcome")?;
        require(issued.tick == t && actual.tick == t, "paired origin")?;
        let [a, b] = &issued.predictions;
        worst = worst.max(predicted(a, Action::Eat, &root.obs)?);
        worst = worst.max(predicted(b, Action::Rest, &root.obs)?);
        let h = hidden(&traces[t as usize - 1], root)?;
        for (p, index) in [(a, 4), (b, 5)] {
            let mut x = h.clone();
            x.extend([0; 6]);
            x[2048 + index] = 1_f32.to_bits();
            let origin = |e: String| format!("{e} at {t} request {:?}", p.request);
            transition
                .compare(&x, &p.transition, true)
                .map_err(origin)?;
            short
                .compare(&p.transition, &p.raw[..18], false)
                .map_err(origin)?;
            long.compare(&h, &p.raw[18..], false).map_err(origin)?;
        }
        require(
            a.transition != b.transition
                && a.raw[18..] == b.raw[18..]
                && a.values[18..] == b.values[18..],
            "transition equality or long-horizon dependence on request",
        )?;
        let changed = a.values[..18] != b.values[..18];
        short_changes += u32::from(changed);
        if t > 1197 {
            let replay = reversed
                .get(reissued)
                .ok_or("T09v oracle: missing reverse issuance")?;
            require(
                replay.tick == t && replay.predictions[0] == *b && replay.predictions[1] == *a,
                "replay order or prediction bits",
            )?;
            reissued += 1;
        }
        let [eat, rest] = &actual.branches;
        history.branch(Action::Eat, eat)?;
        history.branch(Action::Rest, rest)?;
        let matched = contrast(body(root), body(&eat[9]), body(&rest[9]));
        valid += u32::from(matched.is_some());
        differences += u32::from(matched == Some(true));
        let x = by_request[0].account(root, eat)?;
        let y = by_request[1].account(root, rest)?;
        evidence.push(
            json!({"origin":t,"short_change":changed,"fully_observed_change":matched,
            "eat":x,"rest":y}),
        );
    }
    require(
        evidence.len() == 12 && reissued == 5 && by_request.iter().all(Branches::complete),
        "incomplete pair accounting",
    )?;
    if short_changes == 0 || differences == 0 {
        return Err(format!(
            "T09v oracle: inadequate contrast, short changes {short_changes}, observed pairs {valid}, differing endpoints {differences}"
        ));
    }
    Ok(
        json!({"pairs":evidence, "short_differences":short_changes, "reverse_pairs":reissued,
        "fully_observed":valid, "fully_observed_differences":differences,
        "axes":["nutrition","fatigue"], "eat":by_request[0],"rest":by_request[1],
        "max_readout_error_f64_bits":worst.to_bits(),
        "transition":transition.errors.summary(49152)?,
        "short":short.errors.summary(432)?,"long":long.errors.summary(288)?}),
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty;
    use super::*;

    #[test]
    fn endpoint_support_counts_missing_causes_and_absolute_reach() {
        let mut check = Axis::default();
        assert_eq!(check.record(None, None, 0), None);
        assert_eq!(check.record(None, Some(580), 0), None);
        assert_eq!(check.record(Some(580), None, 1), None);
        // c=.580 gives approximately [.5704,.5869].
        assert_eq!(check.record(Some(580), Some(570), 0), Some(true));
        assert_eq!(check.record(Some(580), Some(571), 0), Some(false));
        assert_eq!(check.record(Some(580), Some(586), 0), Some(false));
        assert_eq!(check.record(Some(580), Some(587), 0), Some(true));
        assert_eq!(check.total(), 7);
        assert_eq!(
            [
                check.present_both,
                check.outside_given_current,
                check.saturated_steps
            ],
            [4, 2, 1]
        );
        let x = [Some(580), Some(0)];
        assert_eq!(contrast(x, x, [None, Some(1)]), None);
        assert_eq!(contrast(x, x, [Some(580), Some(1)]), Some(true));
        assert_eq!(contrast(x, x, x), Some(false));
    }

    #[test]
    fn continuous_anchor_and_binary_logit_are_distinct() {
        let mut layer = Layer {
            weights: vec![1., 2., -3., 4.],
            bias: vec![0., 1.],
            errors: Errors::default(),
        };
        let x = [3_f32, 1.].map(f32::to_bits);
        let linear = [0_f32, 11.].map(f32::to_bits);
        layer.compare(&x, &linear, false).unwrap();
        assert!(layer.compare(&x, &linear, true).is_err());
        assert!(layer.compare(&x, &[11_f32.to_bits(), 0], false).is_err());
        let mut o = empty(1).input;
        let mut p = Prediction {
            request: Action::Rest,
            transition: vec![1_f32.to_bits(); 2048],
            raw: vec![0; 30],
            values: [0.5_f32, 0.5, 0.5, 0., 0., 0.].map(f32::to_bits).repeat(5),
        };
        predicted(&p, Action::Rest, &o).unwrap();
        o.nutrition = Some(0);
        assert!(predicted(&p, Action::Rest, &o).is_err());
        o.nutrition = Some(500);
        predicted(&p, Action::Rest, &o).unwrap();
        p.values[3] = 0.5_f32.to_bits();
        assert!(predicted(&p, Action::Rest, &o).is_err());
        p.values[3] = 0;
        p.transition[2047] = f32::INFINITY.to_bits();
        assert!(predicted(&p, Action::Rest, &o).is_err());
    }
}
