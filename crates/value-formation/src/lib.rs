//! C-057 long-term weight arithmetic over caller-supplied, credited history.

pub mod choice;
pub mod ledger;
pub mod meaning;

use std::fmt::{self, Display};

pub const AXES: [&str; 8] = [
    "body_balance",
    "safety",
    "mastery",
    "learning_progress",
    "relationship",
    "commitment",
    "agency",
    "project",
];
pub type Axes<T> = [T; AXES.len()];
pub const UNIFORM_WEIGHTS: Axes<f32> = [0.125; AXES.len()];
pub const MIN_WEIGHT: f64 = 0.02;
pub const MAX_WEIGHT: f64 = 0.35;
pub const MAX_L1_CHANGE: f64 = 0.02;
pub const MIN_CONFIRMED_OUTCOMES: u64 = 20;
pub const MIN_INTERVAL_SIM_MS: u64 = 600_000;
/// Absolute tolerance for the sum of eight stored binary32 weights.
pub const STORAGE_SUM_TOLERANCE: f64 = 2.0 * f32::EPSILON as f64;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum UpdateError {
    SalienceOutsideRange(usize),
    WeightOutsideBounds(usize),
    InvalidWeightSum,
    ClockRegression,
    InvalidMeasurement,
    InvalidStoredStep,
}
impl Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::SalienceOutsideRange(i) => {
                write!(f, "{} salience must be finite and within [0, 1]", AXES[i])
            }
            Self::WeightOutsideBounds(i) => write!(
                f,
                "{} weight must be finite and within [0.02, 0.35]",
                AXES[i]
            ),
            Self::InvalidWeightSum => write!(
                f,
                "sum of stored weights differs from one by more than {STORAGE_SUM_TOLERANCE}"
            ),
            Self::InvalidMeasurement => write!(
                f,
                "history and confidence must be finite in [0, 1], outcome in [-1, 1]"
            ),
            Self::ClockRegression => write!(f, "logical time precedes the last update"),
            Self::InvalidStoredStep => write!(
                f,
                "no adjacent f32 rounding satisfies the storage bounds, sum and L1 change"
            ),
        }
    }
}
impl std::error::Error for UpdateError {}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct WeightUpdate {
    pub lambda: f64,
    pub target: Axes<f64>,
    pub step_fraction: f64,
    pub before: Axes<f32>,
    pub after: Axes<f32>,
}

fn validate_weights(weights: Axes<f32>) -> Result<(), UpdateError> {
    let mut sum = 0.0;
    for (i, weight) in weights.into_iter().map(f64::from).enumerate() {
        if !(MIN_WEIGHT..=MAX_WEIGHT).contains(&weight) {
            return Err(UpdateError::WeightOutsideBounds(i));
        }
        sum += weight;
    }
    if (sum - 1.0).abs() > STORAGE_SUM_TOLERANCE {
        return Err(UpdateError::InvalidWeightSum);
    }
    Ok(())
}

fn project(normalized: Axes<f64>) -> (Axes<f64>, f64) {
    let clip = |shift: f64| normalized.map(|v| (v - shift).clamp(MIN_WEIGHT, MAX_WEIGHT));
    // Preserve exact feasible inputs, including the zero-distance uniform case.
    if normalized
        .iter()
        .all(|v| (MIN_WEIGHT..=MAX_WEIGHT).contains(v))
        && normalized.iter().sum::<f64>() == 1.0
    {
        return (normalized, 0.0);
    }
    let mut lo = normalized.into_iter().fold(f64::INFINITY, f64::min) - MAX_WEIGHT;
    let mut hi = normalized.into_iter().fold(f64::NEG_INFINITY, f64::max) - MIN_WEIGHT;
    for _ in 0..80 {
        let mid = (lo + hi) / 2.0;
        let sum = clip(mid).iter().sum::<f64>();
        if sum == 1.0 {
            return (clip(mid), mid);
        } else if sum > 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let lambda = (lo + hi) / 2.0;
    (clip(lambda), lambda)
}

/// EMA for a measured axis to which the caller has granted new credit.
/// Missing axes and zero-confidence measurements leave history unchanged.
pub fn update_axis_salience(
    history: f64,
    measurement: Option<(f64, f64)>,
) -> Result<f64, UpdateError> {
    if !(0.0..=1.0).contains(&history) {
        return Err(UpdateError::InvalidMeasurement);
    }
    let Some((outcome, confidence)) = measurement else {
        return Ok(history);
    };
    if !(-1.0..=1.0).contains(&outcome) || !(0.0..=1.0).contains(&confidence) {
        return Err(UpdateError::InvalidMeasurement);
    }
    if confidence == 0.0 {
        return Ok(history);
    }
    Ok(0.95 * history + 0.05 * outcome.abs() * confidence)
}

fn stored_step(before: Axes<f32>, ideal: Axes<f64>) -> Result<Axes<f32>, UpdateError> {
    // Each axis has at most two adjacent binary32 representations. Preserve
    // equal-axis symmetry when feasible, then minimize the sum residual and
    // squared roundoff. Fixed mask order resolves equal scores.
    let neighbors: [[f32; 2]; 8] = ideal.map(|v| {
        let r = v as f32;
        match f64::from(r).total_cmp(&v) {
            std::cmp::Ordering::Less => [r, r.next_up()],
            std::cmp::Ordering::Greater => [r.next_down(), r],
            std::cmp::Ordering::Equal => [r, r],
        }
    });
    let mut best = None;
    let mut best_score = (true, f64::INFINITY, f64::INFINITY);
    for mask in 0usize..256 {
        let candidate = std::array::from_fn(|i| neighbors[i][(mask >> i) & 1]);
        if validate_weights(candidate).is_err() {
            continue;
        }
        let stored = candidate.map(f64::from);
        let distance: f64 = stored
            .iter()
            .zip(before)
            .map(|(a, b)| (a - f64::from(b)).abs())
            .sum();
        if distance > MAX_L1_CHANGE {
            continue;
        }
        let breaks_tie = (0..8).any(|i| {
            (0..i).any(|j| {
                ideal[i] == ideal[j] && before[i] == before[j] && candidate[i] != candidate[j]
            })
        });
        let sum_error = (stored.iter().sum::<f64>() - 1.0).abs();
        let squared_error = stored.iter().zip(ideal).map(|(a, b)| (a - b).powi(2)).sum();
        let score = (breaks_tie, sum_error, squared_error);
        if score < best_score {
            best_score = score;
            best = Some(candidate);
        }
    }
    best.ok_or(UpdateError::InvalidStoredStep)
}
/// Evaluate one commit with the uniform design prior. `Ok(None)` preserves
/// the caller's counters. Every `Some`, including a zero-distance update,
/// consumes the gate and starts the next interval at `now_sim_ms`.
pub fn update_weights(
    before: Axes<f32>,
    history_salience: Axes<f64>,
    new_confirmed_outcomes: u64,
    last_update_sim_ms: u64,
    now_sim_ms: u64,
) -> Result<Option<WeightUpdate>, UpdateError> {
    validate_weights(before)?;
    for (i, h) in history_salience.into_iter().enumerate() {
        if !(0.0..=1.0).contains(&h) {
            return Err(UpdateError::SalienceOutsideRange(i));
        }
    }
    let elapsed = now_sim_ms
        .checked_sub(last_update_sim_ms)
        .ok_or(UpdateError::ClockRegression)?;
    if new_confirmed_outcomes < MIN_CONFIRMED_OUTCOMES || elapsed < MIN_INTERVAL_SIM_MS {
        return Ok(None);
    }

    let raw = history_salience.map(|h| 0.125 * (2.0 * h).exp());
    let total: f64 = raw.iter().sum();
    let (target, lambda) = project(raw.map(|v| v / total));
    let delta: Axes<f64> = std::array::from_fn(|i| target[i] - f64::from(before[i]));
    let distance: f64 = delta.iter().map(|d| d.abs()).sum();
    let step_fraction = if distance == 0.0 {
        0.0
    } else {
        (MAX_L1_CHANGE / distance).min(1.0)
    };
    let ideal: Axes<f64> = std::array::from_fn(|i| f64::from(before[i]) + step_fraction * delta[i]);

    let after = stored_step(before, ideal)?;
    Ok(Some(WeightUpdate {
        lambda,
        target,
        step_fraction,
        before,
        after,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_saturates_both_bounds_and_uses_one_shift_on_free_axes() {
        let normalized = [0.50, 0.485, 0.008, 0.003, 0.002, 0.001, 0.001, 0.0];
        let (p, lambda) = project(normalized);
        assert_eq!(p[0], MAX_WEIGHT);
        assert_eq!(p[1], MAX_WEIGHT);
        assert!((p.iter().sum::<f64>() - 1.0).abs() < 1e-14);
        for i in 2..8 {
            assert!((p[i] - (normalized[i] - lambda)).abs() < 1e-14);
        }
        let normalized = [0.0, 0.0, 0.0, 0.0, 0.25, 0.25, 0.25, 0.25];
        let (p, lambda) = project(normalized);
        assert_eq!(&p[..4], &[MIN_WEIGHT; 4]);
        assert!((lambda - 0.02).abs() < 1e-14);
        assert!((p[4] - 0.23).abs() < 1e-14);
    }
}
