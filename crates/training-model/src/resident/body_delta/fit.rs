use super::{Example, HORIZON, Head, REQUESTS, Result, Row, WIDTH, body, checked, fraction, life};
use emo_training_data::Kind;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub valid: usize,
    pub missing_current: usize,
    pub missing_endpoint: usize,
    pub updated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    /// 食事の栄養・疲労、休息の栄養・疲労。両端とも欠測なら両欄へ計上する。
    pub rows: [Counts; 4],
    pub valid: usize,
    pub loss_sum: f64,
    pub loss_mean: Option<f64>,
    pub updated: bool,
}

pub(super) struct Batch {
    pub(super) report: Update,
    pub(super) gradients: [Box<[f64; WIDTH]>; 4],
}

impl Batch {
    // 入力順、要求順、軸順で加算する。受理・拒否・receipt 欠測は分母を変えない。
    fn accumulate(&mut self, example: &Example) -> Result<()> {
        let forecast = &example.forecast;
        for (i, request) in REQUESTS.into_iter().enumerate() {
            let pred = &forecast.predictions[i];
            let trace = &example.traces[i];
            if request != pred.request
                || request != trace.request
                || request != trace.observations[0].action
            {
                return Err("要求の対応が不一致".into());
            }
            let endpoint = body(&trace.observations[HORIZON - 1]);
            for (axis, observation) in endpoint.into_iter().enumerate() {
                let row = 2 * i + axis;
                let counts = &mut self.report.rows[row];
                let x = forecast.current[axis].map(fraction).transpose()?;
                let y = observation.map(fraction).transpose()?;
                let change = pred.change[axis];
                if change.is_some() != x.is_some() {
                    return Err("現在値のマスクが不一致".into());
                }
                counts.missing_current += usize::from(x.is_none());
                counts.missing_endpoint += usize::from(y.is_none());
                let (Some(x), Some(y), Some(change)) = (x, y, change) else {
                    continue;
                };
                let error = change.exact_delta - (f64::from(y) - f64::from(x));
                if !error.is_finite() {
                    return Err("非有限の誤差".into());
                }
                counts.valid += 1;
                self.report.valid += 1;
                self.report.loss_sum += if error.abs() <= 1. {
                    0.5 * error * error
                } else {
                    error.abs() - 0.5
                };
                let slope = error.clamp(-1., 1.);
                for (g, &p) in self.gradients[row].iter_mut().zip(pred.features.iter()) {
                    *g += slope * f64::from(p);
                }
            }
        }
        Ok(())
    }

    pub(super) fn collect(head: &Head, examples: &[Example]) -> Result<Self> {
        let generation = head.save()?.sha256;
        let mut origins = BTreeSet::new();
        let mut batch = Self {
            report: Update::default(),
            gradients: std::array::from_fn(|_| Box::new([0.; WIDTH])),
        };
        for example in examples {
            let f = &example.forecast;
            life::check_origin(f.spec, f.tick, f.sim_ms)?;
            if f.parent_sha256 != head.parent_sha256 || f.head_sha256 != generation {
                return Err("発行時と異なる親または head".into());
            }
            if !origins.insert((f.spec.kind == Kind::Long, f.spec.history, f.tick)) {
                return Err("バッチ内で起点が重複".into());
            }
            batch.accumulate(example)?;
        }
        if !batch.report.loss_sum.is_finite() {
            return Err("非有限の損失".into());
        }
        if batch.report.valid > 0 {
            let n = batch.report.valid as f64;
            batch.report.loss_mean = Some(batch.report.loss_sum / n);
            for row in &mut batch.gradients {
                for g in row.iter_mut() {
                    *g /= n;
                    if !g.is_finite() {
                        return Err("非有限の勾配".into());
                    }
                }
            }
        }
        Ok(batch)
    }
}

impl Row {
    fn adamw(&mut self, gradient: &[f64; WIDTH]) -> Result<()> {
        self.k = self.k.checked_add(1).ok_or("更新回数の上限")?;
        let bias_m = 1. - 0.9_f64.powf(self.k as f64);
        let bias_v = 1. - 0.999_f64.powf(self.k as f64);
        for (i, &q) in gradient.iter().enumerate() {
            let m = 0.9 * f64::from(self.m[i]) + 0.1 * q;
            let v = 0.999 * f64::from(self.v[i]) + 0.001 * q * q;
            let step = (m / bias_m) / ((v / bias_v).sqrt() + 1e-8);
            let w = (1. - 0.001 * 0.01) * f64::from(self.w[i]) - 0.001 * step;
            self.m[i] = checked(m)?;
            self.v[i] = checked(v)?;
            self.w[i] = checked(w)?;
        }
        Ok(())
    }
}

impl Head {
    /// 発行に使った世代の対を、入力順に一度に反映する。
    /// 対象のない行は減衰・時計ともに停止。異常時は全行を元のままにする。
    pub fn update(&mut self, examples: &[Example]) -> Result<Update> {
        let Batch {
            mut report,
            gradients,
        } = Batch::collect(self, examples)?;
        if report.valid == 0 {
            return Ok(report);
        }
        let mut next = self.rows.clone();
        for (i, counts) in report.rows.iter_mut().enumerate() {
            if counts.valid != 0 {
                next[i].adamw(&gradients[i])?;
                counts.updated = true;
            }
        }
        self.rows = next;
        report.updated = true;
        Ok(report)
    }
}
