//! The frozen parent's request-specific T and the two observed endpoints
//! are the only numerical sources. Do not derive q from the issued changes,
//! w from the logged q, or H1 predictions from the saved w.
use super::{Action, Head, History, Input, Outcome, Pair, Reading, Result, Stats, check};
use crate::resident::cohort::{Sample, audit::Prediction};
use serde_json::{Value, json};

const WIDTH: usize = 2064;
const REQUESTS: [Action; 2] = [Action::Eat, Action::Rest];

fn body(sample: &Sample) -> [Option<u16>; 2] {
    [sample.obs.nutrition, sample.obs.fatigue]
}

fn age(prefix: &[Input]) -> Option<u8> {
    // Search backwards from the origin, considering only ten adjacent
    // comparisons. A value on the other side of a gap cannot be a baseline.
    prefix
        .windows(2)
        .rev()
        .take(10)
        .position(|w| {
            body(&w[0].sample)
                .into_iter()
                .zip(body(&w[1].sample))
                .any(|(a, b)| a.zip(b).is_some_and(|(a, b)| a != b))
        })
        .map(|n| n as u8)
}

fn scaled(s: &Sample) -> [Option<f32>; 2] {
    body(s).map(|x| x.map(|n| f32::from(n) / 1000.))
}

fn features(x: [Option<f32>; 2], age: Option<u8>, transition: &[u32]) -> Vec<f32> {
    let mut phi = vec![1.];
    for value in x {
        phi.push(value.unwrap_or(0.));
        phi.push(f32::from(value.is_some()));
    }
    phi.extend((0..=10).map(|j| f32::from(j == age.unwrap_or(10))));
    phi.extend(transition.iter().map(|&u| f32::from_bits(u) / 2048.));
    phi
}

// One immutable item per request. Keep the two axes together so a shared
// denominator can be formed before evaluating individual columns.
struct Case {
    x: [Option<f32>; 2],
    y: [Option<f32>; 2],
    phi: Vec<f32>,
}

impl Case {
    fn residual(&self, axis: usize) -> Option<f64> {
        // At H0 the unconstrained prediction is x. For observations in
        // [0,1], every present pair is on the quadratic part of Huber(1).
        Some(f64::from(self.x[axis]?) - f64::from(self.y[axis]?))
    }
}

#[derive(Default)]
struct Batch {
    cases: Vec<Case>,
    valid: [u64; 4],
    missing_x: [u64; 4],
    missing_y: [u64; 4],
    receipts: [[u64; 3]; 2],
    sum: f64,
}

impl Batch {
    fn collect(
        &mut self,
        input: &Input,
        pair: &Pair,
        result: &Outcome,
        view: &Reading,
        history: &History,
        elapsed: Option<u8>,
    ) -> Result<()> {
        check(
            pair.tick == history.tick && result.tick == history.tick && view.tick == history.tick,
            "pair, branch or reading origin",
        )?;
        check(view.age == elapsed, "last observed change")?;
        let x = scaled(&input.sample);
        for (i, request) in REQUESTS.into_iter().enumerate() {
            let parent = &pair.predictions[i];
            check(parent.request == request, "request order")?;
            check(
                parent.transition.len() == 2048
                    && parent.raw.len() == 30
                    && parent.values.len() == 30
                    && parent
                        .transition
                        .iter()
                        .chain(&parent.raw)
                        .chain(&parent.values)
                        .all(|&u| f32::from_bits(u).is_finite()),
                "parent shape or finite value",
            )?;
            let phi = features(x, elapsed, &parent.transition);
            check(
                phi.iter()
                    .copied()
                    .map(f32::to_bits)
                    .eq(view.phi[i].iter().copied()),
                "feature or mask bits",
            )?;
            let branch = &result.branches[i];
            history.branch(request, branch)?;
            self.receipts[i][match branch[0].obs.receipt {
                Some(false) => 0,
                Some(true) => 1,
                None => 2,
            }] += 1;
            let case = Case {
                x,
                y: scaled(&branch[9]),
                phi,
            };
            for (axis, current) in x.into_iter().enumerate() {
                let row = i * 2 + axis;
                self.missing_x[row] += u64::from(current.is_none());
                self.missing_y[row] += u64::from(case.y[axis].is_none());
                if let Some(e) = case.residual(axis) {
                    check(e.abs() <= 1., "H0 Huber domain")?;
                    self.sum += e * e / 2.;
                    self.valid[row] += 1;
                }
            }
            self.cases.push(case);
        }
        Ok(())
    }

    // Compute one element down the column, using observations only.
    fn gradient(&self, row: usize, column: usize, n: u64) -> f64 {
        self.cases
            .iter()
            .skip(row / 2)
            .step_by(2)
            .filter_map(|case| Some(case.residual(row % 2)? * f64::from(case.phi[column])))
            .sum::<f64>()
            / n as f64
    }

    fn stats(&self, actual: &Stats, n: u64, errors: &mut Errors) -> Result<()> {
        check(
            actual.valid == self.valid
                && actual.missing_x == self.missing_x
                && actual.missing_y == self.missing_y
                && actual.n == n,
            "valid or missing endpoints",
        )?;
        let loss = f64::from_bits(actual.mean.ok_or("T09y oracle: absent loss")?);
        check(loss >= 0., "negative or invalid loss")?;
        errors.loss.small(loss, self.sum / n as f64, "Huber mean")
    }
}

#[derive(Default)]
struct Metric {
    count: usize,
    max: f64,
}

impl Metric {
    fn compare(&mut self, got: f64, expected: f64, field: &str) -> Result<()> {
        let error = (got - expected).abs();
        check(error <= 1e-6, field)?;
        self.max = self.max.max(error);
        self.count += 1;
        Ok(())
    }

    // One micro-unit alone would miss almost every erased second moment.
    // Also require agreement at f32 precision, allowing subnormal rounding.
    fn small(&mut self, got: f64, expected: f64, field: &str) -> Result<()> {
        self.compare(got, expected, field)?;
        let scale = f64::from(f32::EPSILON) * expected.abs();
        check(
            (got - expected).abs() <= 2. * scale + f64::from(f32::from_bits(1)),
            field,
        )
    }

    fn report(&self) -> Value {
        json!({"count":self.count, "max_abs_f64_bits":self.max.to_bits()})
    }
}

#[derive(Default)]
struct Errors {
    loss: Metric,
    q: Metric,
    w: Metric,
    m: Metric,
    v: Metric,
    delta: Metric,
    raw: Metric,
    clipped: Metric,
    output: Metric,
    retained: usize,
    unknown: usize,
    changed: usize,
    nonzero: [usize; 3],
}

fn first_step(q: f64) -> [f64; 3] {
    // The first bias-corrected moments in real arithmetic are q and q².
    // H0 is exactly zero, so the decayed term is zero as well.
    [-q / (q.abs() + 1e-8) / 1000., q / 10., q.powi(2) / 1000.]
}

impl Errors {
    fn weights(
        &mut self,
        batch: &Batch,
        stats: Option<&Stats>,
        head: &Head,
        n: u64,
    ) -> Result<[Vec<f32>; 4]> {
        let mut reference = std::array::from_fn(|_| vec![0.; WIDTH]);
        for (row, line) in head.rows.iter().enumerate() {
            check(line.k == u64::from(stats.is_some()), "row clock")?;
            check(
                [line.w.len(), line.m.len(), line.v.len()] == [WIDTH; 3]
                    && stats.is_none_or(|s| s.q[row].len() == WIDTH),
                "gradient or optimizer shape",
            )?;
            for (col, weight) in reference[row].iter_mut().enumerate() {
                let bits = [line.w[col], line.m[col], line.v[col]];
                let expected = if let Some(actual) = stats {
                    let q = batch.gradient(row, col, n);
                    self.q
                        .small(f64::from_bits(actual.q[row][col]), q, "gradient")?;
                    first_step(q)
                } else {
                    check(bits == [0; 3], "H0 nonzero bits")?;
                    [0.; 3]
                };
                *weight = expected[0] as f32;
                let [w, m, v] = bits.map(|u| f64::from(f32::from_bits(u)));
                check(v >= 0., "negative or invalid second moment")?;
                self.w.small(w, expected[0], "weight")?;
                self.m.small(m, expected[1], "first moment")?;
                self.v.small(v, expected[2], "second moment")?;
                for (count, value) in self.nonzero.iter_mut().zip([w, m, v]) {
                    *count += usize::from(value != 0.);
                }
            }
        }
        if stats.is_some() {
            check(!self.nonzero.contains(&0), "no optimizer change")?;
        }
        Ok(reference)
    }

    fn prediction(
        &mut self,
        case: &Case,
        parent: &Prediction,
        reading: &Reading,
        request: usize,
        rows: &[Vec<f32>],
        initial: bool,
    ) -> Result<()> {
        let output = &reading.values[request];
        check(
            output.len() == 30 && parent.values.len() == 30,
            "readout shape",
        )?;
        check(output[2..] == parent.values[2..], "retained parent bits")?;
        self.retained += 28;
        for (axis, current) in case.x.into_iter().enumerate() {
            let change = reading.changes[request][axis].as_ref();
            let Some(x) = current else {
                check(
                    change.is_none() && output[axis] == parent.values[axis],
                    "unknown axis",
                )?;
                self.unknown += 1;
                continue;
            };
            let observed = change.ok_or("T09y oracle: missing change")?;
            let delta = rows[axis]
                .iter()
                .zip(&case.phi)
                .map(|(&w, &phi)| f64::from(w) * f64::from(phi))
                .sum::<f64>();
            let raw = f64::from(x) + delta;
            let bounded = raw.clamp(0., 1.);
            let got = f64::from_bits(observed.raw);
            let logged_delta = f64::from_bits(observed.delta);
            let clipped = f64::from_bits(observed.clipped);
            self.delta.compare(logged_delta, delta, "dot product")?;
            check(
                got == f64::from(x) + logged_delta,
                "delta to raw correspondence",
            )?;
            self.raw.compare(got, raw, "raw value")?;
            self.clipped.compare(clipped, bounded, "clipped value")?;
            check(
                position(raw) == observed.position && position(got) == observed.position,
                "position before rounding",
            )?;
            check(
                clipped.to_bits() == got.clamp(0., 1.).to_bits()
                    && output[axis] == (clipped as f32).to_bits(),
                "clipping or rounding",
            )?;
            self.output.compare(
                f64::from(f32::from_bits(output[axis])),
                bounded,
                "known readout",
            )?;
            if initial {
                check(
                    logged_delta == 0. && got == f64::from(x) && output[axis] == x.to_bits(),
                    "H0 current value",
                )?;
            }
            self.changed += usize::from(output[axis] != x.to_bits());
        }
        Ok(())
    }
}

fn position(raw: f64) -> &'static str {
    if raw < 0. {
        "below"
    } else if raw == 0. {
        "zero"
    } else if raw < 1. {
        "inside"
    } else if raw == 1. {
        "one"
    } else {
        "above"
    }
}

pub(super) fn compare(
    inputs: &[Input],
    pairs: &[Pair],
    outcomes: &[Outcome],
    stats: Option<&Stats>,
    head: &Head,
    readings: &[Reading],
) -> Result<Value> {
    check(
        inputs.len() == 1212 && pairs.len() == 12 && outcomes.len() == 12 && readings.len() == 12,
        "normal, pair, outcome or reading count",
    )?;
    let mut batch = Batch::default();
    let mut history = History::start(5)?;
    for (i, input) in inputs.iter().enumerate() {
        history
            .read(&input.sample, None)
            .map_err(|e| format!("{e} at Long 5 tick {}", i + 1))?;
        if (1191..=1202).contains(&history.tick) {
            let j = i - 1190;
            batch
                .collect(
                    input,
                    &pairs[j],
                    &outcomes[j],
                    &readings[j],
                    &history,
                    age(&inputs[..=i]),
                )
                .map_err(|e| format!("{e} at origin {}", i + 1))?;
        }
    }
    let n = batch.valid.iter().sum::<u64>();
    check(
        batch.valid == [12, 11, 12, 11] && n == 46,
        "effective support",
    )?;
    let mut errors = Errors::default();
    if let Some(actual) = stats {
        batch.stats(actual, n, &mut errors)?;
    }
    let weights = errors.weights(&batch, stats, head, n)?;
    for (index, case) in batch.cases.iter().enumerate() {
        let i = index / 2;
        let j = index % 2;
        errors
            .prediction(
                case,
                &pairs[i].predictions[j],
                &readings[i],
                j,
                &weights[2 * j..2 * j + 2],
                stats.is_none(),
            )
            .map_err(|e| format!("{e} at {} {:?}", pairs[i].tick, REQUESTS[j]))?;
    }
    check(
        errors.retained == 672 && errors.unknown + errors.output.count == 48,
        "reading coverage",
    )?;
    check(
        stats.is_none() || errors.changed > 0,
        "no H1 reading changed",
    )?;
    Ok(json!({
        "generation": if stats.is_some() { "H1" } else { "H0" },
        "normal_actions_and_chains": history.tick, "branch_actions_and_chains": batch.cases.len() * 10,
        "normal_end": history.chain, "origins": pairs.len(), "ages": readings.len(),
        "receipt_false_true_missing": batch.receipts, "valid": batch.valid, "n": n,
        "missing_x": batch.missing_x, "missing_y": batch.missing_y,
        "features": batch.cases.len() * WIDTH, "positions": errors.raw.count,
        "retained": errors.retained, "unknown_retained": errors.unknown,
        "changed_known": errors.changed, "clocks": head.rows.each_ref().map(|line| line.k),
        "nonzero_w_m_v": errors.nonzero, "exact_max_abs_f64_bits": 0,
        "loss_sum_f64_bits": batch.sum.to_bits(), "mean": errors.loss.report(),
        "q": errors.q.report(), "w": errors.w.report(), "m": errors.m.report(), "v": errors.v.report(),
        "delta": errors.delta.report(), "raw": errors.raw.report(),
        "clipped": errors.clipped.report(), "known_output": errors.output.report(),
    }))
}

#[cfg(test)]
mod tests {
    use super::super::super::model::{Change, Line};
    use super::super::tests::{branch, origin, sample};
    use super::*;

    fn input(tick: u64) -> Input {
        Input {
            sample: sample(tick),
            slots: Vec::new(),
            reads: Vec::new(),
            vector: Vec::new(),
            tokens: Vec::new(),
        }
    }

    fn prediction(request: Action) -> Prediction {
        Prediction {
            request,
            transition: vec![0; 2048],
            raw: vec![0; 30],
            values: vec![0; 30],
        }
    }

    fn reading() -> Reading {
        let mut phi = vec![0; WIDTH];
        // Observed zero nutrition, unknown fatigue and unknown change time.
        for i in [0, 2, 15] {
            phi[i] = 1_f32.to_bits();
        }
        Reading {
            tick: 1191,
            age: None,
            phi: [phi.clone(), phi],
            changes: std::array::from_fn(|_| {
                [
                    Some(Change {
                        delta: 0,
                        raw: 0,
                        position: "zero",
                        clipped: 0,
                    }),
                    None,
                ]
            }),
            values: std::array::from_fn(|_| vec![0; 30]),
        }
    }

    #[test]
    fn age_uses_adjacent_known_values_and_expires_after_nine() {
        let mut rows: Vec<_> = (1..=12).map(input).collect();
        assert_eq!(age(&rows), None);
        rows[0].sample.obs.nutrition = Some(1);
        assert_eq!(age(&rows[..2]), Some(0));
        assert_eq!(age(&rows[..11]), Some(9));
        assert_eq!(age(&rows), None);
        rows[9].sample.obs.nutrition = None;
        rows[10].sample.obs.nutrition = Some(7);
        rows[11].sample.obs.nutrition = Some(7);
        assert_eq!(age(&rows), None);
        rows[10].sample.obs.fatigue = Some(0);
        rows[11].sample.obs.fatigue = Some(1);
        assert_eq!(age(&rows), Some(0));
    }

    #[test]
    fn refusal_and_unobserved_receipt_preserve_examples_and_both_missing_counts() {
        let pair = Pair {
            tick: 1191,
            predictions: REQUESTS.map(prediction),
        };
        let outcomes = Outcome {
            tick: 1191,
            branches: REQUESTS.map(branch),
        };
        let mut view = reading();
        let verify = |p: &Pair, v: &Reading| {
            let mut batch = Batch::default();
            batch.collect(&input(1191), p, &outcomes, v, &origin(), None)?;
            Ok::<_, String>(batch)
        };
        let batch = verify(&pair, &view).unwrap();
        assert_eq!(batch.receipts, [[1, 0, 0], [0, 0, 1]]);
        assert_eq!(batch.valid, [1, 0, 1, 0]);
        assert_eq!(batch.missing_x, [0, 1, 0, 1]);
        assert_eq!(batch.missing_y, [0, 1, 0, 1]);
        assert_eq!(batch.gradient(2, 0, 2), -f64::from(0.02_f32) / 2.);
        let mut wrong = pair.clone();
        wrong.predictions.swap(0, 1);
        assert!(matches!(verify(&wrong, &view), Err(e) if e.contains("request order")));
        view.age = Some(0);
        assert!(matches!(verify(&pair, &view), Err(e) if e.contains("observed change")));
        view.age = None;
        view.phi[1][2063] ^= 1;
        assert!(matches!(verify(&pair, &view), Err(e) if e.contains("feature or mask")));
        view.phi[1][2063] ^= 1;
        view.phi[0][2] = 0;
        assert!(matches!(verify(&pair, &view), Err(e) if e.contains("feature or mask")));
    }

    #[test]
    fn pre_rounding_position_unknown_axis_and_retained_logits_are_exact() {
        let mut parent = prediction(Action::Eat);
        parent.values[29] = (-3_f32).to_bits();
        let mut reading = reading();
        reading.values[0].clone_from(&parent.values);
        reading.values[0][0] = 1_f32.to_bits();
        let small = 2_f32.powi(-27);
        let d = 0.5 + f64::from(small);
        reading.changes[0][0] = Some(Change {
            delta: d.to_bits(),
            raw: (0.5 + d).to_bits(),
            position: "above",
            clipped: 1_f64.to_bits(),
        });
        let case = Case {
            x: [Some(0.5), None],
            y: [None; 2],
            phi: vec![1., 1.],
        };
        let rows = [vec![0.5, small], vec![1., 1.]];
        let verify = |v: &Reading| Errors::default().prediction(&case, &parent, v, 0, &rows, false);
        verify(&reading).unwrap();
        reading.values[0][29] ^= 1;
        assert!(
            verify(&reading)
                .unwrap_err()
                .contains("retained parent bits")
        );
        reading.values[0][29] ^= 1;
        reading.values[0][1] = (-0_f32).to_bits();
        assert!(verify(&reading).unwrap_err().contains("unknown axis"));
        reading.values[0][1] = 0;
        reading.changes[0][0].as_mut().unwrap().position = "one";
        assert!(
            verify(&reading)
                .unwrap_err()
                .contains("position before rounding")
        );
        assert_eq!(
            [-0.01, 0., 0.5, 1., 1.01].map(position),
            ["below", "zero", "inside", "one", "above"]
        );
    }

    #[test]
    fn tiny_gradient_and_second_moment_cannot_be_replaced_with_zero() {
        let mut head = Head {
            rows: std::array::from_fn(|_| Line {
                w: vec![0; WIDTH],
                m: vec![0; WIDTH],
                v: vec![0; WIDTH],
                k: 0,
            }),
        };
        // Four scalars, one observation per row. e=-1/4 and q_bias=-1/16.
        let mut phi = vec![0.; WIDTH];
        phi[0] = 1.;
        phi[2063] = 2_f32.powi(-21);
        let mut batch = Batch {
            valid: [1; 4],
            sum: 0.125,
            ..Batch::default()
        };
        for _ in 0..2 {
            batch.cases.push(Case {
                x: [Some(0.5); 2],
                y: [Some(0.75); 2],
                phi: phi.clone(),
            });
        }
        let mut stats = Stats {
            valid: [1; 4],
            missing_x: [0; 4],
            missing_y: [0; 4],
            n: 4,
            mean: Some(0.03125_f64.to_bits()),
            q: std::array::from_fn(|_| vec![0; WIDTH]),
        };
        let mut errors = Errors::default();
        batch.stats(&stats, 4, &mut errors).unwrap();
        stats.missing_y[0] = 1;
        assert!(
            batch
                .stats(&stats, 4, &mut errors)
                .unwrap_err()
                .contains("missing endpoints")
        );
        stats.missing_y[0] = 0;
        stats.mean = Some(0.125_f64.to_bits());
        assert!(
            batch
                .stats(&stats, 4, &mut errors)
                .unwrap_err()
                .contains("Huber mean")
        );
        stats.mean = Some(0.03125_f64.to_bits());
        errors.weights(&batch, None, &head, 4).unwrap();
        head.rows[0].m[2063] = (-0_f32).to_bits();
        assert!(
            errors
                .weights(&batch, None, &head, 4)
                .unwrap_err()
                .contains("H0 nonzero bits")
        );
        for (row, g) in head.rows.iter_mut().zip(&mut stats.q) {
            row.k = 1;
            for (j, q) in [(0, -0.0625_f64), (2063, -2_f64.powi(-25))] {
                g[j] = q.to_bits();
                row.w[j] = ((-0.001 * q / (q.abs() + 1e-8)) as f32).to_bits();
                row.m[j] = ((0.1 * q) as f32).to_bits();
                row.v[j] = ((0.001 * q * q) as f32).to_bits();
            }
        }
        let verify = |s: &Stats, h: &Head| Errors::default().weights(&batch, Some(s), h, 4);
        verify(&stats, &head).unwrap();
        head.rows[3].k = 2;
        assert!(verify(&stats, &head).unwrap_err().contains("row clock"));
        head.rows[3].k = 1;
        let saved = stats.q[3][2063];
        stats.q[3][2063] = 0;
        assert!(verify(&stats, &head).unwrap_err().contains("gradient"));
        stats.q[3][2063] = saved;
        let weight = head.rows[3].w[2063];
        head.rows[3].w[2063] = f32::NAN.to_bits();
        assert!(verify(&stats, &head).unwrap_err().contains("weight"));
        head.rows[3].w[2063] = weight;
        let m = head.rows[3].m[2063];
        head.rows[3].m[2063] = 0;
        assert!(verify(&stats, &head).unwrap_err().contains("first moment"));
        head.rows[3].m[2063] = m;
        let v = head.rows[3].v[2063];
        head.rows[3].v[2063] = 0;
        assert!(verify(&stats, &head).unwrap_err().contains("second moment"));
        head.rows[3].v[2063] = (-1_f32).to_bits();
        assert!(
            verify(&stats, &head)
                .unwrap_err()
                .contains("negative or invalid")
        );
        head.rows[3].v[2063] = v;
        verify(&stats, &head).unwrap();
        assert_eq!(stats.q[3].pop(), Some(saved));
        assert!(
            verify(&stats, &head)
                .unwrap_err()
                .contains("optimizer shape")
        );
    }
}
