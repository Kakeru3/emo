//! C-053 context pressure and C-050 fixed-candidate reference selection.

use crate::{Axes, validate_weights};
use num_rational::BigRational;
use num_traits::ToPrimitive;
use std::collections::BTreeSet;

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, Default)]
pub struct ContextSignals {
    pub nutrition_fraction: Option<f64>,
    pub fatigue: Option<f64>,
    pub predicted_health_loss: Option<f64>,
    pub skill_goal_priority: Option<f64>,
    pub mastery_opportunity: Option<f64>,
    pub heldout_improvement: Option<f64>,
    pub load: Option<f64>,
    pub interaction_opportunity: Option<f64>,
    pub approach_pull: Option<f64>,
    pub obligation_gap: Option<f64>,
    pub commitment_urgency: Option<f64>,
    pub goal_disruption: Option<f64>,
    pub lost_options: Option<f64>,
    pub project_urgency: Option<f64>,
    pub project_block: Option<f64>,
}

#[cfg_attr(feature = "reference-snapshot", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq)]
pub struct Pressure {
    pub values: Axes<f64>,
    pub missing_terms: Axes<Vec<&'static str>>,
}

/// All terms refer to the previously committed state. The optional relationship
/// term is the largest relevant positive signed prediction times its quality.
pub fn pressure(s: &ContextSignals, relationship: Option<f64>) -> Result<Pressure, &'static str> {
    let mut missing: Axes<Vec<&'static str>> = Default::default();
    let mut read = |axis: usize, name: &'static str, term: Option<f64>| match term {
        Some(v) if (0.0..=1.0).contains(&v) => Ok(v),
        Some(_) => Err("context terms must be finite and in [0, 1]"),
        None => {
            missing[axis].push(name);
            Ok(0.0)
        }
    };
    let n = read(0, "nutrition_fraction", s.nutrition_fraction)?;
    let nutrition_deficit = if s.nutrition_fraction.is_some() {
        ((0.8 - n) / 0.8).max(0.).powi(2)
    } else {
        0.
    };
    let fatigue = read(0, "fatigue", s.fatigue)?;
    let values: Axes<f64> = [
        2. * (0.6 * nutrition_deficit + 0.4 * fatigue.powi(2)) - 0.2,
        2. * read(1, "predicted_health_loss", s.predicted_health_loss)? - 0.2,
        0.5 * read(2, "skill_goal_priority", s.skill_goal_priority)?
            + 0.5 * read(2, "mastery_opportunity", s.mastery_opportunity)?
            - 0.25,
        0.75 * read(3, "heldout_improvement", s.heldout_improvement)?
            - 0.5 * read(3, "load", s.load)?,
        read(4, "relationship_prediction", relationship)?
            * read(4, "interaction_opportunity", s.interaction_opportunity)?
            + read(4, "approach_pull", s.approach_pull)?
            - 0.25,
        read(5, "obligation_gap", s.obligation_gap)?
            + read(5, "commitment_urgency", s.commitment_urgency)?
            - 0.25,
        read(6, "goal_disruption", s.goal_disruption)? + read(6, "lost_options", s.lost_options)?
            - 0.25,
        read(7, "project_urgency", s.project_urgency)? + read(7, "project_block", s.project_block)?
            - 0.25,
    ];
    Ok(Pressure {
        values: values.map(|v| v.clamp(-0.5, 1.)),
        missing_terms: missing,
    })
}

#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: String,
    pub q: Axes<f64>,
    pub predicted_uncertainty: f64,
    pub interruption_cost: f64,
    pub feasible: bool,
    pub permitted: bool,
    pub emergency_allowed: bool,
}
#[cfg_attr(
    feature = "reference-snapshot",
    derive(serde::Serialize, serde::Deserialize)
)]
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub q: Axes<f64>,
    pub predicted_uncertainty: f64,
    pub interruption_cost: f64,
    pub id: String,
    pub score: f64,
    pub admissible: bool,
}
#[cfg_attr(feature = "reference-snapshot", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub previous_weights: Axes<f32>,
    pub current_weights: Axes<f64>,
    pub pressure: Pressure,
    pub ranking: Vec<Score>,
    pub selected: Option<String>,
}

// Finite binary64 inputs and represented exponentials define the reference
// calculation. Only values returned for display round to binary64.
fn exact(value: f64) -> BigRational {
    BigRational::from_float(value).expect("validated finite operand")
}

/// Equal scores preserve the supplied candidate order. An absent or infeasible
/// incumbent cannot block the highest admissible candidate.
pub fn choose(
    previous: Axes<f32>,
    pressure: Pressure,
    candidates: &[Candidate],
    incumbent: Option<&str>,
) -> Result<Choice, &'static str> {
    Ok(assess(previous, pressure, candidates, incumbent, None)?.0)
}

/// Includes admissible IDs whose exact utility loss relative to the selected
/// baseline fits the supplied budget, before rounding the report for display.
pub fn choose_with_loss_allowance(
    previous: Axes<f32>,
    pressure: Pressure,
    candidates: &[Candidate],
    incumbent: Option<&str>,
    allowance: f64,
) -> Result<(Choice, BTreeSet<String>), &'static str> {
    if !allowance.is_finite() || allowance < 0.0 {
        return Err("invalid loss allowance");
    }
    assess(
        previous,
        pressure,
        candidates,
        incumbent,
        Some(exact(allowance)),
    )
}

fn assess(
    previous: Axes<f32>,
    pressure: Pressure,
    candidates: &[Candidate],
    incumbent: Option<&str>,
    allowance: Option<BigRational>,
) -> Result<(Choice, BTreeSet<String>), &'static str> {
    validate_weights(previous).map_err(|_| "invalid previous long-term weights")?;
    if !pressure.values.iter().all(|p| (-0.5..=1.0).contains(p)) {
        return Err("context pressure is outside its clipped range");
    }
    let raw: Axes<BigRational> =
        std::array::from_fn(|i| exact(f64::from(previous[i])) * exact(pressure.values[i].exp()));
    let total: BigRational = raw.iter().sum();
    let weights = raw.map(|w| w / &total);
    let current_weights = weights
        .each_ref()
        .map(|w| w.to_f64().expect("bounded weight"));
    let mut ids = BTreeSet::new();
    let mut ranking = Vec::new();
    for c in candidates {
        if c.id.trim().is_empty() || !ids.insert(&c.id) {
            return Err("candidates require distinct nonempty IDs");
        }
        if !c.q.iter().all(|v| (-1.0..=1.0).contains(v))
            || !(0.0..=1.0).contains(&c.predicted_uncertainty)
            || !(0.0..=1.0).contains(&c.interruption_cost)
        {
            return Err("invalid candidate prediction or cost");
        }
        let utility: BigRational = weights.iter().zip(c.q).map(|(w, q)| w * exact(q)).sum();
        let score = utility
            - exact(0.10) * exact(c.predicted_uncertainty)
            - exact(0.08) * exact(c.interruption_cost);
        let trace = Score {
            q: c.q,
            predicted_uncertainty: c.predicted_uncertainty,
            interruption_cost: c.interruption_cost,
            id: c.id.clone(),
            score: score.to_f64().expect("bounded candidate score"),
            admissible: c.feasible && c.permitted && c.emergency_allowed,
        };
        ranking.push((score, trace));
    }
    ranking.sort_by(|a, b| b.0.cmp(&a.0));
    let mut selected = ranking.iter().find(|(_, s)| s.admissible);
    if let Some((best_score, _)) = selected
        && let Some(old) = ranking
            .iter()
            .find(|(_, s)| s.admissible && Some(s.id.as_str()) == incumbent)
        && best_score - &old.0 < exact(0.05)
    {
        selected = Some(old);
    }
    let mut within_allowance = BTreeSet::new();
    if let (Some((baseline, _)), Some(limit)) = (selected, allowance) {
        for (score, s) in &ranking {
            if s.admissible && baseline - score <= limit {
                within_allowance.insert(s.id.clone());
            }
        }
    }
    let selected = selected.map(|(_, s)| s.id.clone());
    let ranking = ranking.into_iter().map(|(_, s)| s).collect();
    Ok((
        Choice {
            previous_weights: previous,
            current_weights,
            pressure,
            selected,
            ranking,
        },
        within_allowance,
    ))
}
