//! Candidate construction. Only a journaled observation, previous committed
//! state and (at most once) a journaled prediction enter this path. No IPC.
use super::{Branch, FORMAT, worker};
use crate::state::{self, Sample, Snapshot, id, ms};
use anyhow::{Context, Result, ensure};
use body_life::physiology::{Activity, Body, Motion, Rest, UpdateMask, Work};
use emo_training_model::{Forward, RecurrentPass, SavedForward, features};
use emo_workspace_core::{
    Episode, advance,
    appraisal::{self, Event, Relevance, Signal},
    source::{self, Intent},
};
use serde::{Deserialize, Serialize};
use trace_export::sha;
use value_formation::{ledger::Outcome, meaning::Binding};

// Branch-bound Intent and its digest are recovered separately and checked in
// each Workspace. The bytes on the input journal are identical across scopes.
#[derive(Serialize, Deserialize, Debug)]
pub struct Execution {
    pub message: String,
    pub request: String,
    pub revision: u64,
    pub sim_ms: u64,
    pub selected: String,
    pub before: source::Body,
}

impl From<&Intent> for Execution {
    fn from(i: &Intent) -> Self {
        Self {
            message: i.message_id.clone(),
            request: i.request.clone(),
            revision: i.revision,
            sim_ms: i.sim_ms,
            selected: i.selected.clone(),
            before: i.observation.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Observation {
    pub agent: String,
    pub event: String,
    pub sim_ms: u64,
    pub dt_ms: u64,
    pub energy: source::Body,
    pub execution: Option<Execution>,
    pub activity: Activity,
    pub loss: Option<f64>,
    pub error: Option<f64>,
    pub conflict: Option<f64>,
    // References to a prior, committed submission and a prior recall. These
    // are redeliveries. They are not a current action receipt or a new cue.
    pub replay: Option<(String, String)>,
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct History {
    pub comparisons: Vec<u32>,
    pub results: Vec<u32>,
    pub first: Option<(Outcome, Binding)>,
    pub recall: Option<Event>,
}

#[derive(Serialize, Deserialize)]
pub struct State {
    pub frame: Snapshot,
    pub elapsed_ms: [u64; 3],
    pub history: History,
    pub body: Body,
    pub mask: Option<UpdateMask>,
    pub relevance: appraisal::Snapshot,
    pub update: Option<appraisal::Update>,
    pub submitted: Option<(Outcome, Binding)>,
    pub request: worker::Request,
    pub result: Option<worker::Assessment>,
}

pub struct Input {
    pub sample: Sample,
    pub observation: Option<Observation>,
}

pub fn observe(scope: Branch<'_>, t: u32, prev: Option<&State>) -> Result<Input> {
    let sample = Sample::observe_in(scope.agent, scope.name, t, prev.map(|p| &p.frame.workspace))?;
    let observation = if let Some(prev) = prev {
        let h = &prev.history;
        let activity = Activity {
            motion: Some(Motion::Stationary),
            work: Some(Work::None),
            rest: Some(Rest::Standing),
            threat: Some(false),
            active_goals: Some(1),
            comparisons_per_s: Some(h.comparisons.iter().filter(|&&n| t - n <= 10).count() as u32),
            relevant_events_per_s: Some(
                h.results.iter().filter(|&&n| t - n < 10).count() as u32
                    + u32::from(sample.receipt.is_some()),
            ),
        };
        Some(Observation {
            agent: scope.agent.into(),
            event: id(t),
            sim_ms: ms(t),
            dt_ms: ms(t) - prev.frame.sim_ms,
            energy: sample.body.clone(),
            execution: sample.receipt.as_ref().map(|r| Execution::from(&r.intent)),
            activity,
            loss: None,
            error: None,
            conflict: None,
            replay: (t == 303).then(|| (id(2), "recall-301".to_string())),
        })
    } else {
        None
    };
    Ok(Input {
        sample,
        observation,
    })
}

impl Input {
    pub fn payload(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .observation
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()?)
    }
}

fn observed(outcome: &Outcome, binding: &Binding) -> Result<Event> {
    let measurement = outcome.measurements[0].as_ref().context("missing energy")?;
    Ok(Event::Observed {
        event_id: outcome.record_id.clone(),
        episode: binding.episode_ref.clone(),
        evidence_ref: measurement.evidence_ref.clone(),
        signal: Signal {
            intensity: measurement.value,
            importance: 1.,
            confidence: measurement.confidence,
        },
    })
}

pub struct Run {
    pub forward: Forward,
    pub previous: Option<State>,
    pub parent: Option<String>,
}

impl Run {
    pub fn candidate(
        &mut self,
        scope: Branch<'_>,
        pass: &RecurrentPass<'_>,
        input: Input,
        response: Option<&worker::Reply>,
    ) -> Result<State> {
        build(
            scope,
            self.previous.as_ref(),
            self.parent.clone(),
            input,
            response,
            |row| {
                if let Some(row) = row {
                    self.forward.step(pass, row);
                }
                self.forward.save()
            },
        )
    }
}

// Separate the fixed learned inference from the transitions that construct
// and consume the row. The callback is invoked exactly once, also on birth.
pub(super) fn build(
    scope: Branch<'_>,
    prev: Option<&State>,
    parent_sha256: Option<String>,
    input: Input,
    response: Option<&worker::Reply>,
    save: impl FnOnce(Option<&emo_training_data::Row>) -> SavedForward,
) -> Result<State> {
    let previous = prev.map(|p| &p.frame.workspace);
    let t = prev.map_or(0, |p| p.frame.tick + 1);
    let hash = input.payload()?.as_deref().map(sha);
    let sample = input.sample;
    let mut core = match prev {
        Some(p) => p.frame.core.clone(),
        None => state::genesis_in(sample.scope())?,
    };
    let mut body = prev.map(|p| p.body.clone()).unwrap_or_default();
    let mut history = prev.map(|p| p.history.clone()).unwrap_or_default();
    let mut relevance = match prev {
        Some(p) => Relevance::restore(&scope.target(), p.relevance.clone())?,
        None => Relevance::new(scope.target(), 0)?,
    };
    let request = prev.map_or_else(
        || worker::request(scope, sample.body.energy),
        |p| p.request.clone(),
    );
    let result = if let Some(reply) = response {
        ensure!(t == 302, "unexpected worker input");
        let assessment = worker::assess(scope, &request, reply, ms(t), sample.body.energy)?;
        ensure!(
            assessment.expired && !assessment.eligible,
            "worker result was not expired"
        );
        Some(assessment)
    } else {
        prev.and_then(|p| p.result.clone())
    };
    let mut row = sample.row();
    let mut mask = None;
    if let Some(obs) = &input.observation {
        let dt = obs.dt_ms as f64 / 1000.;
        mask = Some(
            body.advance(&obs.activity, dt, obs.loss, obs.error, obs.conflict)
                .map_err(|e| anyhow::anyhow!(e.to_string()))?,
        );
        let row = row.as_mut().context("missing row")?;
        row.input.fatigue = Some((body.fatigue * 1000.).round() as u16);
    }
    let latent = save(row.as_ref());
    let mut submitted = None;
    let mut decision = serde_json::Value::Null;
    let mut events = Vec::new();
    if let Some(obs) = &input.observation {
        submitted = sample.evidence(hash.as_deref().context("missing payload")?);
        if submitted.is_some() {
            history.results.push(t);
            if history.first.is_none() {
                history.first = submitted.clone();
            }
        }
        if let Some((event, _)) = &obs.replay {
            let first = history
                .first
                .clone()
                .context("missing original submission")?;
            ensure!(
                submitted.is_none() && first.0.record_id == *event,
                "invalid redelivery"
            );
            submitted = Some(first);
        }
        if let Some((outcome, binding)) = &submitted {
            events.push(observed(outcome, binding)?);
        }
        decision = sample.commit_evidence(&mut core, submitted.clone())?;
    }
    let source = sample.source(previous, &hash, &core, &decision)?;
    let workspace = advance(previous, source, scope.profile, None)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    if workspace.source.open.is_some() {
        ensure!(
            decision["trace"]["choice"]["ranking"]
                .as_array()
                .is_some_and(|r| r.len() == 2),
            "comparison"
        );
        history.comparisons.push(t);
        // Consume the actual first-pass output, independent of whether
        // there is a second pass. No second retrieval on redelivery.
        let memory = workspace.passes[0]
            .uses
            .iter()
            .find(|u| u.consumer == "memory")
            .context("memory use")?;
        let retrieved: Option<Episode> =
            serde_json::from_value(workspace.blobs[&memory.output_ref]["episode"].clone())?;
        if let Some(e) = retrieved {
            ensure!(
                previous.is_some_and(|p| p.episodes.contains(&e)),
                "uncommitted recall"
            );
            let recall = Event::Recalled {
                key: format!("recall-{t}"),
                episode: format!("episode-{}", e.accepted_result_event),
                event_id: e.accepted_result_event,
                signal: Signal {
                    intensity: f64::from(e.delta),
                    importance: 1.,
                    confidence: 1.,
                },
            };
            history.recall = Some(recall.clone());
            events.push(recall);
        }
    }
    if let Some((_, key)) = input.observation.as_ref().and_then(|o| o.replay.as_ref()) {
        let prior = history.recall.as_ref().context("unseen recall")?;
        ensure!(
            matches!(prior,Event::Recalled{key:k,..} if k==key),
            "recall redelivery"
        );
        events.push(prior.clone());
    }
    let update = if t > 0 {
        let continuous = (f64::from(800 - sample.body.energy) / 800.).max(0.);
        Some(relevance.advance(ms(t), continuous, &events)?)
    } else {
        None
    };
    let clocks = state::clocks(t);
    let elapsed_ms = clocks.each_ref().map(|c| ms(t) - c.last_update_ms);
    Ok(State {
        frame: Snapshot {
            format: FORMAT.into(),
            plan_sha256: scope.plan.into(),
            parent_sha256,
            tick: t,
            sim_ms: ms(t),
            input_sha256: hash,
            input24: row.as_ref().map(|r| features(&r.input)),
            row,
            clocks,
            latent,
            core,
            decision,
            workspace,
        },
        elapsed_ms,
        body,
        mask,
        history,
        relevance: relevance.snapshot().clone(),
        update,
        submitted,
        request,
        result,
    })
}
