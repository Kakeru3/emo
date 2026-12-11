//! C-020 updates over an explicitly measured interval of uniform activity.
use crate::Result;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    Stationary,
    Walk,
    Sprint,
}
impl Motion {
    fn load(self) -> f64 {
        match self {
            Self::Stationary => 0.,
            Self::Walk => 0.25,
            Self::Sprint => 1.,
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    None,
    Build,
    Mine,
}
impl Work {
    fn load(self) -> f64 {
        match self {
            Self::None => 0.,
            Self::Build => 0.6,
            Self::Mine => 0.8,
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Rest {
    Off,
    Standing,
    Confirmed,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub motion: Option<Motion>,
    pub work: Option<Work>,
    pub rest: Option<Rest>,
    pub threat: Option<bool>,
    /// Model comparisons in each logical second of this homogeneous interval.
    pub comparisons_per_s: Option<u32>,
    pub active_goals: Option<u32>,
    pub relevant_events_per_s: Option<u32>,
}
impl Activity {
    fn quality(&self) -> Option<f64> {
        if self.motion.is_some_and(|v| v != Motion::Stationary)
            || self.work.is_some_and(|v| v != Work::None)
            || self.rest == Some(Rest::Off)
            || self.threat == Some(true)
        {
            return Some(0.);
        }
        match (self.motion, self.work, self.threat, self.rest) {
            (Some(Motion::Stationary), Some(Work::None), Some(false), Some(Rest::Standing)) => {
                Some(0.5)
            }
            (Some(Motion::Stationary), Some(Work::None), Some(false), Some(Rest::Confirmed)) => {
                Some(1.)
            }
            _ => None,
        }
    }
    pub fn project(&self, fatigue: f64, seconds: f64) -> Option<f64> {
        let effort = self.motion?.load()
            + 0.5 * self.work?.load()
            + 0.2 * (f64::from(self.comparisons_per_s?) / 12.).min(1.);
        Some((fatigue + seconds * (effort / 3600. - self.quality()? / 900.)).clamp(0., 1.))
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Body {
    pub fatigue: f64,
    pub fatigue_complete: bool,
    pub arousal: f64,
    pub load_trace: f64,
    pub rest_quality: Option<f64>,
}
impl Default for Body {
    fn default() -> Self {
        Self {
            fatigue: 0.1,
            fatigue_complete: true,
            arousal: 0.2,
            load_trace: 0.,
            rest_quality: Some(0.),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateMask {
    pub load_observed: bool,
    pub fatigue_interval_observed: bool,
    pub loss_observed: bool,
    pub error_observed: bool,
    pub conflict_observed: bool,
}
fn relax(value: f64, target: f64, dt: f64, tau: f64) -> f64 {
    value + (target - value) * (-(-dt / tau).exp_m1())
}
impl Body {
    pub fn advance(
        &mut self,
        activity: &Activity,
        seconds: f64,
        loss: Option<f64>,
        error: Option<f64>,
        conflict: Option<f64>,
    ) -> Result<UpdateMask> {
        if !seconds.is_finite() || !(0.0..=300.).contains(&seconds) || seconds == 0. {
            return Err("invalid observed interval length".into());
        }
        for pressure in [loss, error, conflict].into_iter().flatten() {
            if !(0.0..=1.).contains(&pressure) {
                return Err("invalid pressure".into());
            }
        }
        if activity.active_goals.is_some_and(|n| n > 8) {
            return Err("active goal capacity exceeded".into());
        }
        self.rest_quality = activity.quality();
        let next = activity.project(self.fatigue, seconds);
        if let Some(f) = next {
            self.fatigue = f;
        } else {
            self.fatigue_complete = false;
        }
        let c = conflict.unwrap_or(0.);
        let target =
            (0.2 + 0.4 * loss.unwrap_or(0.) + 0.25 * error.unwrap_or(0.) + 0.15 * c).clamp(0., 1.);
        self.arousal = relax(self.arousal, target, seconds, 10.);
        let pressure = activity
            .active_goals
            .zip(activity.relevant_events_per_s)
            .map(|(goals, events)| {
                0.5 * f64::from(goals) / 8. + 0.3 * c + 0.2 * (f64::from(events) / 8.).min(1.)
            });
        if let Some(p) = pressure {
            self.load_trace = relax(self.load_trace, p, seconds, 120.);
        }
        Ok(UpdateMask {
            fatigue_interval_observed: next.is_some(),
            load_observed: pressure.is_some(),
            loss_observed: loss.is_some(),
            error_observed: error.is_some(),
            conflict_observed: conflict.is_some(),
        })
    }
}
pub fn nutrition_deficit(n: f64) -> f64 {
    0.6 * ((0.8 - n).max(0.) / 0.8).powi(2)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyChange {
    pub nutrition: Option<f64>,
    pub fatigue: Option<f64>,
}
impl BodyChange {
    pub fn from_pairs(n0: Option<f64>, n1: Option<f64>, f0: Option<f64>, f1: Option<f64>) -> Self {
        Self {
            nutrition: n0
                .zip(n1)
                .map(|(a, b)| nutrition_deficit(a) - nutrition_deficit(b)),
            fatigue: f0.zip(f1).map(|(a, b)| 0.4 * (a.powi(2) - b.powi(2))),
        }
    }
    pub fn total(self) -> Option<f64> {
        (self.nutrition.is_some() || self.fatigue.is_some())
            .then(|| self.nutrition.unwrap_or(0.) + self.fatigue.unwrap_or(0.))
    }
    pub fn difference(self, forecast: Self) -> Self {
        Self {
            nutrition: self.nutrition.zip(forecast.nutrition).map(|(a, p)| a - p),
            fatigue: self.fatigue.zip(forecast.fatigue).map(|(a, p)| a - p),
        }
    }
}
pub fn body_outcome(
    n0: Option<f64>,
    n1: Option<f64>,
    f0: Option<f64>,
    f1: Option<f64>,
) -> Option<f64> {
    BodyChange::from_pairs(n0, n1, f0, f1).total()
}
