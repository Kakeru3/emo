//! Version 1 of the synthetic observation, intent, receipt and durable frame.
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use value_formation::{choice::*, ledger::*, meaning::*};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub sequence: i64,
    pub energy: i32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub agent: String,
    pub branch: String,
    pub request: String,
    pub message_id: String,
    pub revision: i64,
    pub sim_ms: u64,
    pub observation: Observation,
    pub selected: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub intent: Intent,
    pub intent_sha256: String,
    pub after: Observation,
}
impl Receipt {
    pub fn expected(intent: &Intent) -> Result<Self> {
        let delta = match intent.selected.as_str() {
            "recover" => 1,
            "avoid-loss" => -1,
            _ => return Err("unrecognized fixture action".into()),
        };
        let energy = intent
            .observation
            .energy
            .checked_add(delta)
            .filter(|v| (0..=1000).contains(v))
            .ok_or("infeasible energy transition")?;
        Ok(Self {
            intent: intent.clone(),
            intent_sha256: hash(&serde_json::to_vec(intent)?),
            after: Observation {
                sequence: intent
                    .observation
                    .sequence
                    .checked_add(1)
                    .ok_or("world counter exhausted")?,
                energy,
            },
        })
    }
}
pub fn hash(bytes: &[u8]) -> String {
    hex::encode(persistence::digest(bytes))
}
fn context() -> TargetContext {
    TargetContext {
        target: "shelter".into(),
        context: Context {
            id: "recovery".into(),
            version: "1".into(),
        },
    }
}
fn method() -> Method {
    Method {
        id: "energy-change".into(),
        version: "1".into(),
        normalization_version: "1".into(),
    }
}
pub fn genesis(agent: &str, branch: &str) -> Result<ReferenceCore> {
    let methods = std::array::from_fn(|_| BTreeSet::from([method()]));
    let ledger = CreditLedger::new(
        Scope {
            instance: agent.into(),
            branch: branch.into(),
        },
        0,
        methods,
    )?;
    Ok(ReferenceCore::new(
        ledger,
        BTreeSet::from([BindingRule {
            attribution_target: "energy".into(),
            contract_ref: "unit-energy".into(),
            axis: 0,
            destination: context(),
        }]),
    )?)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format: String,
    pub mode: String,
    pub agent: String,
    pub branch: String,
    pub revision: i64,
    pub sim_ms: u64,
    pub phase: String,
    pub request: Option<String>,
    pub input_ids: Vec<String>,
    pub previous_frame_sha256: Option<String>,
    pub trace: Option<Value>,
    pub state_summary: Value,
    pub observation: Observation,
    pub open: Option<Intent>,
    pub core_sha256: String,
    pub core_postcard_hex: String,
}
impl Snapshot {
    pub fn initial(agent: &str, branch: &str) -> Result<Self> {
        let mut s = Self {
            format: "emo.reference-run.v1".into(),
            mode: "REFERENCE_ONLY".into(),
            agent: agent.into(),
            branch: branch.into(),
            revision: 1,
            sim_ms: 0,
            phase: "initial".into(),
            request: None,
            input_ids: vec![],
            previous_frame_sha256: None,
            trace: None,
            state_summary: Value::Null,
            observation: Observation {
                sequence: 0,
                energy: 900,
            },
            open: None,
            core_sha256: String::new(),
            core_postcard_hex: String::new(),
        };
        s.store_core(&genesis(agent, branch)?)?;
        Ok(s)
    }
    fn store_core(&mut self, core: &ReferenceCore) -> Result<()> {
        let bytes = postcard::to_allocvec(core)?;
        self.core_sha256 = hash(&bytes);
        self.core_postcard_hex = hex::encode(bytes);
        self.state_summary = json!({"value_state":core.ledger().state(),"shelter_recovery_v1":core.significance(&context())});
        Ok(())
    }
    pub fn restore(&self) -> Result<ReferenceCore> {
        if self.format != "emo.reference-run.v1" || self.mode != "REFERENCE_ONLY" {
            return Err("unknown reference snapshot format".into());
        }
        let bytes = hex::decode(&self.core_postcard_hex)?;
        if hash(&bytes) != self.core_sha256 {
            return Err("core snapshot digest mismatch".into());
        }
        let (core, remainder) = postcard::take_from_bytes::<ReferenceCore>(&bytes)?;
        if !remainder.is_empty()
            || postcard::to_allocvec(&core)? != bytes
            || core.ledger().scope().instance != self.agent
            || core.ledger().scope().branch != self.branch
            || self.revision < 1
            || u64::try_from(self.revision - 1)? != core.revision()
            || core.ledger().state().last_commit_sim_ms != self.sim_ms
        {
            return Err("invalid canonical snapshot or logical clock".into());
        }
        Ok(core)
    }
}

fn candidates(o: &Observation) -> [Candidate; 2] {
    [
        ("recover", 0, 0.98, o.energy < 1000),
        ("avoid-loss", 1, 1.0, o.energy > 0),
    ]
    .map(|(id, i, v, feasible)| {
        let mut q = [0.; 8];
        q[i] = v;
        Candidate {
            id: id.into(),
            q,
            predicted_uncertainty: 0.,
            interruption_cost: 0.,
            feasible,
            permitted: true,
            emergency_allowed: true,
        }
    })
}

pub fn select(
    previous: &Snapshot,
    parent_hash: &str,
    request: &str,
    observation: &Observation,
) -> Result<Snapshot> {
    if previous.open.is_some() || observation != &previous.observation {
        return Err("world observation and last settled frame disagree".into());
    }
    let mut core = previous.restore()?;
    let signals = ContextSignals {
        nutrition_fraction: Some(f64::from(observation.energy) / 1000.),
        fatigue: Some(0.5),
        predicted_health_loss: Some(0.1),
        ..Default::default()
    };
    let choices = candidates(observation);
    let target = context();
    let now = previous
        .sim_ms
        .checked_add(30_000)
        .ok_or("logical clock exhausted")?;
    let trace = core.commit(
        now,
        &[],
        &[],
        Scene {
            context: &target.context,
            relevant_targets: std::slice::from_ref(&target.target),
            signals: &signals,
            candidates: &choices,
            incumbent: None,
        },
    )?;
    let selected = trace
        .choice
        .selected
        .clone()
        .ok_or("fixture produced no feasible choice")?;
    let mut s = previous.clone();
    s.revision += 1;
    s.sim_ms = now;
    s.phase = "selected".into();
    s.request = Some(request.into());
    s.previous_frame_sha256 = Some(parent_hash.into());
    s.trace = Some(serde_json::to_value(trace)?);
    s.input_ids = vec![format!("scene.{request}")];
    s.open = Some(Intent {
        agent: s.agent.clone(),
        branch: s.branch.clone(),
        request: request.into(),
        message_id: format!("action.{request}"),
        revision: s.revision,
        sim_ms: now,
        observation: observation.clone(),
        selected,
    });
    s.store_core(&core)?;
    Ok(s)
}

pub fn settle(previous: &Snapshot, parent_hash: &str, receipt: &Receipt) -> Result<Snapshot> {
    let intent = previous.open.as_ref().ok_or("no unresolved action")?;
    if &Receipt::expected(intent)? != receipt {
        return Err("receipt does not match the exact intended effect".into());
    }
    let mut core = previous.restore()?;
    let id = format!("result.{}", intent.request);
    let events = BTreeSet::from([id.clone()]);
    let mut measurements = std::array::from_fn(|_| None);
    let mut eligible = [false; 8];
    eligible[0] = true;
    measurements[0] = Some(AxisMeasurement {
        method: method(),
        source_events: events.clone(),
        evidence_ref: format!("world.{}", intent.request),
        value: f64::from(receipt.after.energy - intent.observation.energy),
        confidence: 1.,
    });
    let outcome = Outcome {
        scope: Scope {
            instance: intent.agent.clone(),
            branch: intent.branch.clone(),
        },
        record_id: id.clone(),
        outcome_id: format!("outcome.{}", intent.request),
        milestone_id: Some(intent.message_id.clone()),
        measured_at_sim_ms: intent.sim_ms,
        status: Status::Confirmed,
        provenance: Provenance::Observed,
        evidence_provenance: Some(Provenance::Observed),
        event_ids: events.clone(),
        attribution: Attribution::Grounded {
            basis: AttributionBasis::BodyChange,
            target_ref: "energy".into(),
            contract_ref: "unit-energy".into(),
            causal_events: events.clone(),
        },
        new_evidence_credit: true,
        measurements,
        eligible,
        revision: Revision::Original,
    };
    let target = context();
    let binding = Binding {
        record_id: id.clone(),
        axis: 0,
        destination: target.clone(),
        episode_ref: format!("episode.{}", intent.request),
        episode_events: events,
    };
    let signals = ContextSignals::default();
    core.commit(
        intent.sim_ms,
        &[outcome],
        &[binding],
        Scene {
            context: &target.context,
            relevant_targets: &[],
            signals: &signals,
            candidates: &[],
            incumbent: None,
        },
    )?;
    let mut s = previous.clone();
    s.revision += 1;
    s.phase = "settled".into();
    s.previous_frame_sha256 = Some(parent_hash.into());
    s.trace = None;
    s.open = None;
    s.input_ids = vec![id];
    s.observation = receipt.after.clone();
    s.store_core(&core)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_snapshot_restores_private_credit_identity_and_signed_records() {
        let initial = Snapshot::initial("sample", "run").unwrap();
        let pending = select(&initial, "initial", "one", &initial.observation).unwrap();
        let observed = Receipt::expected(pending.open.as_ref().unwrap()).unwrap();
        let settled = settle(&pending, "pending", &observed).unwrap();
        let mut restored = settled.restore().unwrap();
        let bytes = postcard::to_allocvec(&restored).unwrap();
        assert_eq!(hex::encode(&bytes), settled.core_postcard_hex);
        let original = restored.ledger().record_journal()[0].record.clone();
        let mut alias = original.clone();
        alias.record_id = "renamed-record".into();
        alias.outcome_id = "renamed-outcome".into();
        let mut late = alias.clone();
        late.record_id = "late".into();
        late.measurements.swap(0, 1);
        late.eligible.swap(0, 1);
        let ctx = context();
        let signals = ContextSignals::default();
        restored
            .commit(
                30_001,
                &[alias, late],
                &[],
                Scene {
                    context: &ctx.context,
                    relevant_targets: &[],
                    signals: &signals,
                    candidates: &[],
                    incumbent: None,
                },
            )
            .unwrap();
        assert_eq!(restored.ledger().state().total_unique_credited_outcomes, 1);
        assert_eq!(
            restored.ledger().state().axis_evidence_counts,
            [1, 1, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            restored.significance(&ctx).unwrap().predicted_outcome[0],
            -0.05
        );
        let mut invalid = settled.clone();
        invalid.core_sha256 = "00".repeat(32);
        assert!(invalid.restore().is_err());
        invalid = settled;
        invalid.format = "future".into();
        assert!(invalid.restore().is_err());
    }
}
