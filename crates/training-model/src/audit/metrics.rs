use serde::Serialize;
use serde_json::{Value, json};

fn ratio(a: f64, n: u64) -> Option<f64> {
    (n != 0).then(|| a / n as f64)
}
#[derive(Default, Copy, Clone)]
struct Errors {
    n: u64,
    abs: f64,
    squared: f64,
    signed: f64,
}
impl Errors {
    fn add(&mut self, p: f64, y: f64) {
        let e = p - y;
        self.n += 1;
        self.abs += e.abs();
        self.squared += e * e;
        self.signed += e;
    }
    fn report(self) -> Value {
        json!({"n":self.n,"mae":ratio(self.abs,self.n),"rmse":ratio(self.squared,self.n).map(f64::sqrt),"mean_prediction_minus_observation":ratio(self.signed,self.n)})
    }
}
#[derive(Default, Copy, Clone)]
struct Range {
    total: u64,
    missing: u64,
    nonfinite: u64,
    below: u64,
    above: u64,
    min: Option<f64>,
    max: Option<f64>,
}
impl Range {
    fn record(&mut self, p: Option<f64>) {
        self.total += 1;
        match p {
            None => self.missing += 1,
            Some(v) if !v.is_finite() => self.nonfinite += 1,
            Some(v) => {
                self.below += u64::from(v < 0.);
                self.above += u64::from(v > 1.);
                self.min = Some(self.min.map_or(v, |m| m.min(v)));
                self.max = Some(self.max.map_or(v, |m| m.max(v)));
            }
        }
    }
    fn report(self) -> Value {
        json!({"n_all":self.total,"n_missing":self.missing,"missing_rate_all":ratio(self.missing as f64,self.total),"n_nonfinite":self.nonfinite,"nonfinite_rate_all":ratio(self.nonfinite as f64,self.total),"n_below_zero":self.below,"n_above_one":self.above,"outside_rate_of_finite":ratio((self.below+self.above) as f64,self.total-self.nonfinite-self.missing),"finite_min":self.min,"finite_max":self.max})
    }
}
pub type Continuous = ContinuousSet<3>;
#[derive(Copy, Clone)]
pub struct ContinuousSet<const N: usize> {
    total: u64,
    labels: u64,
    x_missing: u64,
    range: [Range; N],
    observed_range: [Range; N],
    all: [Errors; N],
    matched: [Errors; N],
}
impl<const N: usize> Default for ContinuousSet<N> {
    fn default() -> Self {
        Self {
            total: 0,
            labels: 0,
            x_missing: 0,
            range: [Range::default(); N],
            observed_range: [Range::default(); N],
            all: [Errors::default(); N],
            matched: [Errors::default(); N],
        }
    }
}
impl ContinuousSet<3> {
    pub fn report(self) -> Value {
        self.named(&[
            "frozen_resident",
            "persistence_current",
            "train_only_action_ols",
        ])
    }
}
impl<const N: usize> ContinuousSet<N> {
    pub fn add(&mut self, y: Option<f64>, predictions: [Option<f64>; N]) -> Result<(), String> {
        self.total += 1;
        self.x_missing += u64::from(predictions[1].is_none());
        for (r, p) in self.range.iter_mut().zip(predictions) {
            r.record(p);
        }
        if let Some(y) = y {
            if !(0. ..=1.).contains(&y) {
                return Err("target outside calibrated normalized scale".into());
            }
            self.labels += 1;
            let common = predictions.iter().all(|p| p.is_some_and(f64::is_finite));
            for (j, p) in predictions.into_iter().enumerate() {
                self.observed_range[j].record(p);
                if let Some(p) = p.filter(|v| v.is_finite()) {
                    self.all[j].add(p, y);
                    if common {
                        self.matched[j].add(p, y);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn named(self, order: &[&str; N]) -> Value {
        json!({"forecast_origins":self.total,"target_observed":self.labels,"target_missing":self.total-self.labels,"target_missing_rate":ratio((self.total-self.labels) as f64,self.total),"current_missing":self.x_missing,"current_missing_rate":ratio(self.x_missing as f64,self.total),"predictor_order":order.as_slice(),"range_all_origins":self.range.map(Range::report).as_slice(),"range_on_observed_target":self.observed_range.map(Range::report).as_slice(),"each_available":self.all.map(Errors::report).as_slice(),"same_pairs":self.matched.map(Errors::report).as_slice()})
    }
}
#[derive(Default, Copy, Clone, Serialize)]
struct Bin {
    n: u64,
    sum_p: f64,
    positive: u64,
}
#[derive(Default, Copy, Clone)]
struct Cal {
    brier: f64,
    n: u64,
    bins: [Bin; 5],
}
impl Cal {
    fn add(&mut self, p: f64, y: bool) {
        let b = &mut self.bins[((p * 5.) as usize).min(4)];
        b.n += 1;
        b.sum_p += p;
        b.positive += u64::from(y);
        self.n += 1;
        self.brier += (p - f64::from(u8::from(y))).powi(2);
    }
    fn report(self) -> Value {
        json!({"scored":self.n,"brier":ratio(self.brier,self.n),"bins":self.bins.map(|b|json!({"n":b.n,"positive":b.positive,"mean_probability":ratio(b.sum_p,b.n),"observed_frequency":ratio(b.positive as f64,b.n)}))})
    }
}
pub type Binary = BinarySet<2>;
#[derive(Copy, Clone)]
pub struct BinarySet<const N: usize> {
    total: u64,
    positive: u64,
    negative: u64,
    coverage: [Range; N],
    all: [Cal; N],
    matched: [Cal; N],
}
impl<const N: usize> Default for BinarySet<N> {
    fn default() -> Self {
        Self {
            total: 0,
            positive: 0,
            negative: 0,
            coverage: [Range::default(); N],
            all: [Cal::default(); N],
            matched: [Cal::default(); N],
        }
    }
}
pub fn probability(logit: f64) -> f64 {
    if logit.is_finite() {
        1. / (1. + (-logit).exp())
    } else {
        f64::NAN
    }
}
impl BinarySet<2> {
    pub fn report(self) -> Value {
        self.named(&["frozen_resident_sigmoid", "train_only_action_prevalence"])
    }
    pub fn add(
        &mut self,
        target: Option<f64>,
        logit: f64,
        ordinary: Option<f64>,
    ) -> Result<(), String> {
        self.record(target, [Some(probability(logit)), ordinary])
    }
}
impl<const N: usize> BinarySet<N> {
    pub fn record(
        &mut self,
        target: Option<f64>,
        predictions: [Option<f64>; N],
    ) -> Result<(), String> {
        self.total += 1;
        for (r, v) in self.coverage.iter_mut().zip(predictions) {
            r.record(v);
        }
        let Some(target) = target else { return Ok(()) };
        if target != 0. && target != 1. {
            return Err("nonbinary label".into());
        }
        let hit = target == 1.;
        self.positive += u64::from(hit);
        self.negative += u64::from(!hit);
        let common = predictions
            .iter()
            .all(|v| v.is_some_and(|x| (0. ..=1.).contains(&x)));
        for (i, p) in predictions.into_iter().enumerate() {
            if let Some(p) = p.filter(|v| (0. ..=1.).contains(v)) {
                self.all[i].add(p, hit);
                if common {
                    self.matched[i].add(p, hit);
                }
            }
        }
        Ok(())
    }
    pub fn named(self, order: &[&str; N]) -> Value {
        let observed = self.positive + self.negative;
        json!({"forecast_origins":self.total,"observed":observed,"positive":self.positive,"negative":self.negative,"missing":self.total-observed,"missing_rate":ratio((self.total-observed) as f64,self.total),"predictor_order":order.as_slice(),"coverage":self.coverage.map(Range::report).as_slice(),"each_available":self.all.map(Cal::report).as_slice(),"same_pairs":self.matched.map(Cal::report).as_slice(),"bin_edges":[0.,0.2,0.4,0.6,0.8,1.]})
    }
}
