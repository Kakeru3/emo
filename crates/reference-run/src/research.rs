//! Prospective immediate-result forecasts on the local synthetic body. The
//! independent head journal and provider remain operator-controlled read sets.
use super::{Result, id};
use crate::model::{Observation, Receipt};
use body_life::physiology::body_outcome;
use emo_online_head::{Action, Setup, State, hash, journal};
use persistence::Scope;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, path::PathBuf};
use value_formation::choice::Candidate;

pub const FORMAT: &str = "emo.research-learned-life.v1";
pub const INPUT: &str = "research.enrollment";
pub const METHOD: &str = "nutrition-deficit-energy-per-thousand";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum InitialScene {
    Standard,
    HalfDeficit,
}
impl InitialScene {
    pub fn energy(self) -> i32 {
        match self {
            Self::Standard => 900,
            Self::HalfDeficit => 400,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub profile: String,
    pub agent: String,
    pub branch: String,
    pub scene: InitialScene,
    pub sources: Setup,
    pub training_revision: u64,
    pub training_tip: String,
    pub provider_sha256: String,
    pub feature_sha256: String,
    pub prior: String,
    pub adopted: String,
    pub adopted_candidate: String,
    pub adoption_revision: u64,
    pub adoption_ms: u64,
    pub asof_ms: u64,
}
pub struct Study {
    pub pin: Pin,
    pub state: State,
}
impl Study {
    pub fn load(scope: Scope, scene: InitialScene, expected: Option<&Pin>) -> Result<Self> {
        id(scope.agent_id)?;
        id(scope.branch_id)?;
        // Never execute a path taken from a saved frame or journal.
        let dir =
            PathBuf::from(env::var_os("EMO_RESEARCH_JOURNAL").ok_or("set EMO_RESEARCH_JOURNAL")?);
        let bin = PathBuf::from(
            env::var_os("EMO_RESEARCH_PROVIDER")
                .ok_or("set EMO_RESEARCH_PROVIDER to an authorized executable")?,
        );
        let (state, tip, provider) =
            journal::verified_prefix(&dir, &bin, expected.map(|p| p.training_revision))?;
        if state.setup.fresh.agent != scope.agent_id || state.setup.fresh.branch == scope.branch_id
        {
            return Err("use the fresh individual's separate research branch".into());
        }
        let decision = state
            .decisions
            .iter()
            .rev()
            .find(|d| d.applied_in_research)
            .ok_or("no separately adopted research head")?;
        if decision.after != state.active
            || decision.prior == decision.after
            || !decision.evaluation_passed
            || !decision.research_application_requested
        {
            return Err("active head is not the verified accepted candidate".into());
        }
        let pin = Pin {
            profile: FORMAT.into(),
            agent: scope.agent_id.into(),
            branch: scope.branch_id.into(),
            scene,
            sources: state.setup.clone(),
            training_revision: state.revision,
            training_tip: tip,
            provider_sha256: provider,
            feature_sha256: hash(&state.features)?,
            prior: decision.prior.clone(),
            adopted: decision.after.clone(),
            adopted_candidate: decision.candidate.clone(),
            adoption_revision: decision.commit,
            adoption_ms: decision.sim_ms,
            asof_ms: state.now_ms,
        };
        if expected.is_some_and(|old| old != &pin) {
            return Err("pinned branch, head or original evidence differs".into());
        }
        Ok(Self { pin, state })
    }
    pub fn forecasts(
        &self,
        before: &Observation,
        digest: &str,
    ) -> Result<([Candidate; 2], Vec<Value>)> {
        let mut provenance = Vec::new();
        let make = |id: &str,
                    action: Action,
                    feasible: bool,
                    provenance: &mut Vec<Value>|
         -> Result<Candidate> {
            let (features, raw) = self.state.predict_action(digest, action)?;
            if !raw.is_finite() || !(-1.0..=1.0).contains(&raw) {
                return Err("forecast outside supported one-step energy domain".into());
            }
            // Do not clip a model output into a valid measurement.
            let after = f64::from(before.energy) + raw;
            let body = if feasible {
                Some(measure(f64::from(before.energy), after)?)
            } else {
                None
            };
            let mut available = [None; 8];
            available[0] = body;
            provenance.push(json!({"action":id,"feasible":feasible,"input_features":features,"head_sha256":digest,
                "predicted_energy_delta":raw,"predicted_body_q":available,"nutrition_before":fraction(f64::from(before.energy))?,
                "predicted_nutrition_after":if feasible {Some(fraction(after)?)}else{None},"predicted_fatigue_after":null,
                "uncertainty_calibration":null,"source":"T09h_one_action_until_received","time_horizon_ms":null}));
            Ok(Candidate {
                id: id.into(),
                q: available.map(|v| v.unwrap_or(0.)),
                predicted_uncertainty: 0.,
                interruption_cost: 0.,
                feasible,
                permitted: true,
                emergency_allowed: true,
            })
        };
        let recover = make(
            "recover",
            Action::Recover,
            before.energy < 1000,
            &mut provenance,
        )?;
        let avoid = make(
            "avoid-loss",
            Action::AvoidLoss,
            before.energy > 0,
            &mut provenance,
        )?;
        Ok(([recover, avoid], provenance))
    }
}
fn fraction(energy: f64) -> Result<f64> {
    if !(0. ..=1000.).contains(&energy) {
        return Err("energy outside reference register".into());
    }
    Ok(energy / 1000.)
}
pub fn measure(before: f64, after: f64) -> Result<f64> {
    body_outcome(Some(fraction(before)?), Some(fraction(after)?), None, None)
        .ok_or_else(|| "no paired nutrition observation".into())
}
pub fn feedback(selected: &Value, receipt: &Receipt, parent: &str) -> Result<Value> {
    let trace = selected
        .get("adopted_forecasts")
        .and_then(Value::as_array)
        .ok_or("missing frozen forecasts")?;
    let issued = trace
        .iter()
        .find(|f| f["action"] == receipt.intent.selected)
        .ok_or("missing issued forecast")?;
    let estimate = issued["predicted_energy_delta"]
        .as_f64()
        .ok_or("missing issued energy forecast")?;
    let body_estimate = issued["predicted_body_q"][0]
        .as_f64()
        .ok_or("missing issued nutrition outcome")?;
    let before = receipt.intent.observation.energy;
    let after = receipt.after.energy;
    let body = measure(f64::from(before), f64::from(after))?;
    let other: Vec<_> = trace
        .iter()
        .filter(|f| f["action"] != receipt.intent.selected)
        .map(
            |f| json!({"action":f["action"],"status":"unchosen_counterfactual","measurement":null}),
        )
        .collect();
    Ok(
        json!({"selection_frame":parent,"read_set":selected["read_set"],"head_sha256":issued["head_sha256"],"status":"observed",
        "action":receipt.intent.selected,"message_id":receipt.intent.message_id,"receipt_input":format!("result.{}",receipt.intent.request),
        "issued_energy_delta":estimate,"observed_energy_delta":after-before,"signed_energy_error":f64::from(after-before)-estimate,
        "issued_body_balance":body_estimate,"observed_body_balance":body,"signed_body_error":body-body_estimate,
        "unmeasured_fatigue":true,"other_candidates":other}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deficit_is_signed_nutrition_only_and_preserves_flat_region() {
        assert_eq!(measure(900., 901.).unwrap(), 0.);
        assert_eq!(measure(900., 899.).unwrap(), 0.);
        assert!(measure(400., 401.).unwrap() > 0.);
        assert!(measure(400., 399.).unwrap() < 0.);
        assert_eq!(measure(400., 401.).unwrap(), -measure(401., 400.).unwrap());
        let expected = 0.6 * (0.5_f64.powi(2) - (399_f64 / 800.).powi(2));
        assert!((measure(400., 401.).unwrap() - expected).abs() < 1e-15);
        assert!(measure(1000., 1001.).is_err());
        assert!(measure(0., -1.).is_err());
        assert!(measure(400., f64::NAN).is_err());
    }
}
