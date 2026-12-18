//! The synthetic body, measured inputs, value transition and private storage envelope.
use anyhow::{Result, anyhow, ensure};
use emo_training_data::{Action, Forecast, HORIZONS, Observation, Row, STEP_MS};
use emo_training_model::{Forward, RATES, RecurrentPass, SavedForward, features};
use emo_workspace_core::{
    Frame, Profile, advance,
    source::{Body, Intent, Receipt, Source},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use trace_export::sha;
use value_formation::{
    choice::{Candidate, ContextSignals},
    ledger::*,
    meaning::{Binding, BindingRule, Context, ReferenceCore, Scene, TargetContext},
};

pub const FORMAT: &str = "emo.synthetic-storage-clock.v1";
pub const BRANCH: &str = "clock";
pub fn ms(t: u32) -> u64 {
    u64::from(t) * STEP_MS
}
pub fn selecting(t: u32) -> bool {
    t % 300 == 1
}
pub fn settling(t: u32) -> bool {
    t % 300 == 2
}
pub fn id(t: u32) -> String {
    format!("input-{t}")
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Clock {
    pub updates: u32,
    pub updated: bool,
    pub last_update_ms: u64,
}
pub fn clocks(t: u32) -> [Clock; 3] {
    RATES.map(|n| {
        let period = n as u32;
        Clock {
            updates: t / period,
            updated: t > 0 && t.is_multiple_of(period),
            last_update_ms: ms(t - t % period),
        }
    })
}

// The public Workspace contains serde_json::Value. Preserve those bytes within
// the binary snapshot instead of asking postcard to deserialize_any.
mod json_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
    pub fn serialize<S: Serializer, T: Serialize>(v: &T, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&serde_json::to_vec(v).map_err(serde::ser::Error::custom)?)
    }
    pub fn deserialize<'de, D: Deserializer<'de>, T: DeserializeOwned>(
        d: D,
    ) -> Result<T, D::Error> {
        serde_json::from_slice(<&[u8]>::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub format: String,
    pub plan_sha256: String,
    pub parent_sha256: Option<String>,
    pub tick: u32,
    pub sim_ms: u64,
    pub input_sha256: Option<String>,
    pub row: Option<Row>,
    pub input24: Option<[f32; 24]>,
    pub clocks: [Clock; 3],
    pub latent: SavedForward,
    pub core: ReferenceCore,
    #[serde(with = "json_bytes")]
    pub decision: Value,
    #[serde(with = "json_bytes")]
    pub workspace: Frame,
}

#[derive(Serialize)]
pub struct Sample {
    agent: String,
    branch: String,
    tick: u32,
    sim_ms: u64,
    source: String,
    pub body: Body,
    pub receipt: Option<Receipt>,
}

impl Sample {
    pub fn observe(agent: &str, t: u32, prev: Option<&Frame>) -> Result<Self> {
        Self::observe_in(agent, BRANCH, t, prev)
    }

    pub fn observe_in(agent: &str, branch: &str, t: u32, prev: Option<&Frame>) -> Result<Self> {
        let mut energy = prev.map_or(500, |p| p.source.body.energy);
        let open = prev.and_then(|p| p.source.open.as_ref());
        ensure!(settling(t) == open.is_some(), "unmatched synthetic action");
        if let Some(i) = open {
            energy += match i.selected.as_str() {
                "recover" => 1,
                "spend" => -1,
                _ => anyhow::bail!("unknown action"),
            };
        }
        ensure!((0..=1000).contains(&energy), "energy out of bounds");
        let body = Body {
            sequence: u64::from(t),
            energy,
        };
        let receipt = if let Some(i) = open {
            Some(Receipt {
                intent: i.clone(),
                after: body.clone(),
                intent_sha256: sha(&serde_json::to_vec(i)?),
            })
        } else {
            None
        };
        Ok(Self {
            agent: agent.into(),
            branch: branch.into(),
            tick: t,
            sim_ms: ms(t),
            source: "energy".into(),
            body,
            receipt,
        })
    }

    pub fn payload(&self) -> Result<Option<Vec<u8>>> {
        Ok((self.tick > 0)
            .then(|| serde_json::to_vec(self))
            .transpose()?)
    }

    pub fn row(&self) -> Option<Row> {
        let t = self.tick;
        (t > 0).then(|| Row {
            tick: t.into(),
            sim_ms: ms(t),
            mid_update: t.is_multiple_of(10),
            slow_update: t.is_multiple_of(600),
            input: Observation {
                scene: emo_training_data::Scene::Recovery,
                action: Action::Rest,
                nutrition: Some(self.body.energy as u16),
                fatigue: None,
                project_progress: None,
                known_promise: None,
                observed_promise_event: None,
                notice: None,
                last_notice: None,
                project_epoch: None,
                partner_response: None,
                task_succeeded: None,
                receipt: None,
                observed_shared_completions: 0,
                observed_replies: 0,
            },
            future: HORIZONS.map(|offset_ticks| Forecast {
                offset_ticks,
                observed: None,
            }),
        })
    }

    pub fn scene(&self) -> (ContextSignals, Vec<Candidate>) {
        let signals = ContextSignals {
            nutrition_fraction: Some(f64::from(self.body.energy) / 1000.),
            ..Default::default()
        };
        let mut options = Vec::new();
        if selecting(self.tick) {
            for (name, effect) in [("recover", 1.), ("spend", -1.)] {
                let mut q = [0.; 8];
                q[0] = effect;
                options.push(Candidate {
                    id: name.into(),
                    q,
                    predicted_uncertainty: 0.,
                    interruption_cost: 0.,
                    feasible: true,
                    permitted: true,
                    emergency_allowed: true,
                });
            }
        }
        (signals, options)
    }

    pub fn evidence(&self, payload_sha256: &str) -> Option<(Outcome, Binding)> {
        let r = self.receipt.as_ref()?;
        let event = id(self.tick);
        let events = BTreeSet::from([event.clone()]);
        let mut measurements = std::array::from_fn(|_| None);
        measurements[0] = Some(AxisMeasurement {
            method: method(),
            source_events: events.clone(),
            evidence_ref: payload_sha256.into(),
            value: f64::from(r.after.energy - r.intent.observation.energy),
            confidence: 1.,
        });
        let outcome = Outcome {
            scope: self.scope(),
            record_id: event.clone(),
            outcome_id: format!("result-{}", self.tick),
            milestone_id: Some(r.intent.message_id.clone()),
            measured_at_sim_ms: self.sim_ms,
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
            eligible: std::array::from_fn(|i| i == 0),
            revision: Revision::Original,
        };
        let binding = Binding {
            record_id: event.clone(),
            axis: 0,
            destination: target(),
            episode_ref: format!("episode-{event}"),
            episode_events: events,
        };
        Some((outcome, binding))
    }

    pub fn scope(&self) -> Scope {
        Scope {
            instance: self.agent.clone(),
            branch: self.branch.clone(),
        }
    }

    pub fn commit_evidence(
        &self,
        core: &mut ReferenceCore,
        evidence: Option<(Outcome, Binding)>,
    ) -> Result<Value> {
        let (signals, candidates) = self.scene();
        let (outcomes, bindings): (Vec<_>, Vec<_>) = evidence.into_iter().unzip();
        let target = target();
        let scene = Scene {
            context: &target.context,
            relevant_targets: std::slice::from_ref(&target.target),
            signals: &signals,
            candidates: &candidates,
            incumbent: None,
        };
        let trace = core.commit(self.sim_ms, &outcomes, &bindings, scene)?;
        ensure!(
            trace.choice.selected.is_some() == selecting(self.tick),
            "unexpected choice phase"
        );
        Ok(json!({"target":target,"signals":signals,"candidates":candidates,"trace":trace}))
    }

    pub fn source(
        &self,
        prev: Option<&Frame>,
        input: &Option<String>,
        core: &ReferenceCore,
        decision: &Value,
    ) -> Result<Source> {
        let revision = u64::from(self.tick) + 1;
        let open = decision["trace"]["choice"]["selected"]
            .as_str()
            .map(|name| Intent {
                agent: self.agent.clone(),
                branch: self.branch.clone(),
                message_id: format!("action-{}", self.tick),
                request: id(self.tick),
                revision,
                sim_ms: self.sim_ms,
                observation: self.body.clone(),
                selected: name.into(),
            });
        let phase = if self.tick == 0 {
            "initial"
        } else if open.is_some() {
            "selected"
        } else if self.receipt.is_some() {
            "settled"
        } else {
            "observed"
        };
        let mut source = Source {
            agent: self.agent.clone(),
            branch: self.branch.clone(),
            revision,
            sim_ms: self.sim_ms,
            phase: phase.into(),
            body: self.body.clone(),
            open,
            receipt: self.receipt.clone(),
            inputs: input.iter().map(|_| id(self.tick)).collect(),
            previous_frame_sha256: prev.map(|p| p.source.frame_sha256.clone()),
            frame_sha256: String::new(),
            credits: core.ledger().state().total_unique_credited_outcomes,
        };
        source.frame_sha256 = sha(&postcard::to_allocvec(&(
            &source,
            input,
            core,
            serde_json::to_vec(decision)?,
        ))?);
        Ok(source)
    }

    // Also used by the non-persistent, post-recovery receipt control. That path
    // has no Forward, Store or message sender.
    pub fn transition(
        &self,
        prev: Option<&Frame>,
        core: &mut ReferenceCore,
        input: &Option<String>,
    ) -> Result<(Value, Frame)> {
        let decision = match input {
            None => Value::Null,
            Some(hash) => self.commit_evidence(core, self.evidence(hash))?,
        };
        let source = self.source(prev, input, core, &decision)?;
        let workspace =
            advance(prev, source, Profile::TwoPass, None).map_err(|e| anyhow!(e.to_string()))?;
        Ok((decision, workspace))
    }

    pub fn step(&self, run: &mut Run<'_>, input_sha256: Option<String>) -> Result<Snapshot> {
        let row = self.row();
        if let Some(row) = &row {
            run.forward.step(&run.pass, row);
        }
        let prev = run.previous.as_ref();
        let mut core = match prev {
            Some(p) => p.core.clone(),
            None => genesis(&self.agent)?,
        };
        let (decision, workspace) =
            self.transition(prev.map(|p| &p.workspace), &mut core, &input_sha256)?;
        Ok(Snapshot {
            format: FORMAT.into(),
            plan_sha256: run.plan_sha256.clone(),
            parent_sha256: run.parent_sha256.clone(),
            tick: self.tick,
            sim_ms: self.sim_ms,
            input_sha256,
            input24: row.as_ref().map(|r| features(&r.input)),
            row,
            clocks: clocks(self.tick),
            latent: run.forward.save(),
            core,
            decision,
            workspace,
        })
    }
}

pub struct Run<'a> {
    pub forward: Forward,
    pub pass: RecurrentPass<'a>,
    pub previous: Option<Snapshot>,
    pub parent_sha256: Option<String>,
    pub plan_sha256: String,
}

fn method() -> Method {
    Method {
        id: "observed-unit-energy-change".into(),
        version: "1".into(),
        normalization_version: "1".into(),
    }
}
pub fn target() -> TargetContext {
    TargetContext {
        target: "energy".into(),
        context: Context {
            id: "recovery".into(),
            version: "1".into(),
        },
    }
}
pub fn scope(agent: &str) -> Scope {
    Scope {
        instance: agent.into(),
        branch: BRANCH.into(),
    }
}
pub fn genesis(agent: &str) -> Result<ReferenceCore> {
    genesis_in(scope(agent))
}
pub fn genesis_in(scope: Scope) -> Result<ReferenceCore> {
    let methods = std::array::from_fn(|axis| {
        if axis == 0 {
            BTreeSet::from([method()])
        } else {
            BTreeSet::new()
        }
    });
    let ledger = CreditLedger::new(scope, 0, methods)?;
    Ok(ReferenceCore::new(
        ledger,
        BTreeSet::from([BindingRule {
            attribution_target: "energy".into(),
            contract_ref: "unit-energy".into(),
            axis: 0,
            destination: target(),
        }]),
    )?)
}
