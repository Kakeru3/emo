//! Independent checks over PG observations. No calls to the body, relevance,
//! Workspace or value transitions. This yields the row for numerical control.
use super::{
    Branch, FORMAT,
    cycle::{Observation, State},
    worker::{self, Reply},
};
use crate::{
    audit,
    state::{Sample, id, ms, target},
};
use anyhow::{Context, Result, ensure};
use body_life::physiology::{Body, Motion, Rest, UpdateMask, Work};
use emo_training_data::{Action, Forecast, HORIZONS, Row, Scene};
use emo_workspace_core::{
    Frame, Profile,
    appraisal::{self, Applied, Delivery, Event, Signal, Update},
};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use trace_export::sha;
use value_formation::{
    UNIFORM_WEIGHTS,
    ledger::{Method, MethodRegistry, WeightEntry},
    meaning::{BindingRule, Grounding, Significance},
};

fn same(a: &impl Serialize, b: &impl Serialize) -> Result<bool> {
    Ok(postcard::to_allocvec(a)? == postcard::to_allocvec(b)?)
}

fn past(t: u32, schedule: [u32; 3]) -> Vec<u32> {
    schedule.into_iter().filter(|&x| x <= t).collect()
}

fn observation(scope: Branch<'_>, t: u32, obs: &Observation) -> Result<()> {
    let energy = 500 + past(t, [2, 302, 602]).len() as i32;
    ensure!(
        obs.event == id(t)
            && obs.agent == scope.agent
            && obs.dt_ms == 100
            && obs.sim_ms == ms(t)
            && obs.energy.sequence == u64::from(t)
            && obs.energy.energy == energy,
        "synthetic observation"
    );
    if matches!(t, 2 | 302 | 602) {
        let executed = obs.execution.as_ref().context("missing executed action")?;
        ensure!(
            executed.selected == "recover"
                && executed.request == id(t - 1)
                && executed.message == format!("action-{}", t - 1)
                && executed.before.sequence == u64::from(t - 1)
                && executed.before.energy == energy - 1
                && executed.revision == u64::from(t)
                && executed.sim_ms == ms(t - 1),
            "synthetic execution"
        );
    } else {
        ensure!(obs.execution.is_none(), "spurious execution");
    }
    ensure!(
        obs.replay == (t == 303).then(|| (id(2), "recall-301".to_string())),
        "wrong replay"
    );
    let a = &obs.activity;
    let comparisons = [1, 301, 601]
        .into_iter()
        .filter(|&x| x < t && t <= x + 10)
        .count() as u32;
    let results = [2, 302, 602]
        .into_iter()
        .filter(|&x| x <= t && t < x + 10)
        .count() as u32;
    ensure!(
        a.motion == Some(Motion::Stationary)
            && a.work == Some(Work::None)
            && a.rest == Some(Rest::Standing)
            && a.threat == Some(false)
            && a.comparisons_per_s == Some(comparisons)
            && a.relevant_events_per_s == Some(results)
            && a.active_goals == Some(1)
            && obs.loss.is_none()
            && obs.error.is_none()
            && obs.conflict.is_none(),
        "activity window"
    );
    Ok(())
}

// Same f64 rounding order, including expm1 for the small load increment.
fn body(s: &State, prev: Option<&State>, obs: Option<&Observation>) -> Result<Body> {
    let mut expected = Body {
        fatigue: 0.1,
        fatigue_complete: true,
        rest_quality: Some(0.),
        arousal: 0.2,
        load_trace: 0.,
    };
    let mask = if let Some(obs) = obs {
        let old = &prev.context("activity without predecessor")?.body;
        let a = &obs.activity;
        let comparisons = f64::from(a.comparisons_per_s.context("comparisons")?);
        let events = f64::from(a.relevant_events_per_s.context("relevant events")?);
        let dt = obs.dt_ms as f64 / 1000.;
        let target = 0.5 / 8. + 0.2 * (events / 8.);
        expected.rest_quality = Some(0.5);
        expected.fatigue =
            (old.fatigue + dt * (0.2 * (comparisons / 12.) / 3600. - 0.5 / 900.)).clamp(0., 1.);
        expected.arousal = old.arousal + (0.2 - old.arousal) * (-(-dt / 10.).exp_m1());
        expected.load_trace = old.load_trace + (target - old.load_trace) * (-(-dt / 120.).exp_m1());
        Some(UpdateMask {
            load_observed: true,
            fatigue_interval_observed: true,
            loss_observed: false,
            error_observed: false,
            conflict_observed: false,
        })
    } else {
        None
    };
    ensure!(same(&s.mask, &mask)?, "body mask");
    ensure!(same(&s.body, &expected)?, "body integration");
    Ok(expected)
}

fn row(s: &State, body: &Body, obs: Option<&Observation>) -> Result<Option<Row>> {
    let t = s.frame.tick;
    let mut expected = None;
    let mut features = None;
    if let Some(obs) = obs {
        let fatigue = (1000. * body.fatigue).round() as u16;
        let energy = u16::try_from(obs.energy.energy)?;
        expected = Some(Row {
            tick: t.into(),
            sim_ms: ms(t),
            mid_update: t.is_multiple_of(10),
            slow_update: t.is_multiple_of(600),
            input: emo_training_data::Observation {
                scene: Scene::Recovery,
                action: Action::Rest,
                nutrition: Some(energy),
                fatigue: Some(fatigue),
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
        });
        let mut x = [0_f32; 24];
        x[0] = f32::from(energy) / 1000.;
        x[2] = f32::from(fatigue) / 1000.;
        for i in [1, 3, 10, 16] {
            x[i] = 1.;
        }
        features = Some(x);
    }
    ensure!(
        s.frame.row == expected && same(&s.frame.input24, &features)?,
        "model input"
    );
    for (i, n) in [1, 10, 600].into_iter().enumerate() {
        let clock = &s.frame.clocks[i];
        ensure!(
            clock.last_update_ms == ms(t / n * n)
                && clock.updates == t / n
                && clock.updated == (t != 0 && t.is_multiple_of(n))
                && s.elapsed_ms[i] == ms(t % n),
            "latent elapsed"
        );
    }
    Ok(expected)
}

fn relevance(
    scope: Branch<'_>,
    s: &State,
    prev: Option<&State>,
    obs: Option<&Observation>,
) -> Result<()> {
    let t = s.frame.tick;
    let signal = Signal {
        intensity: 1.,
        importance: 1.,
        confidence: 1.,
    };
    let mut applied = Vec::new();
    let mut deliveries = Vec::new();
    let mut impulse = [0.; 3];
    for n in [2, 301, 302, 601, 602].into_iter().filter(|&n| n <= t) {
        let observed = matches!(n, 2 | 302 | 602);
        let event = if observed {
            let record = s
                .frame
                .core
                .ledger()
                .record_journal()
                .iter()
                .find(|e| e.record.record_id == id(n))
                .context("missing observed record")?;
            let m = record.record.measurements[0]
                .as_ref()
                .context("missing measurement")?;
            Event::Observed {
                event_id: id(n),
                episode: format!("episode-input-{n}"),
                evidence_ref: m.evidence_ref.clone(),
                signal: signal.clone(),
            }
        } else {
            Event::Recalled {
                key: format!("recall-{n}"),
                event_id: id(n - 299),
                episode: format!("episode-input-{}", n - 299),
                signal: signal.clone(),
            }
        };
        applied.push(Applied {
            first_ms: ms(n),
            event: event.clone(),
        });
        if n == t || (t == 303 && matches!(n, 2 | 301)) {
            if n == t {
                let scale = if observed { 1. } else { 0.2 };
                impulse = [0.2, 0.05, 0.01].map(|gain| gain * scale);
            }
            deliveries.push(Delivery {
                event,
                first_ms: ms(n),
                duplicate: t != n,
                impulse,
            });
        }
    }
    let recalled = applied
        .iter()
        .rev()
        .find(|a| matches!(a.event, Event::Recalled { .. }))
        .map(|a| &a.event);
    ensure!(s.history.recall.as_ref() == recalled, "recall history");
    let trace = &s.relevance;
    ensure!(
        trace.scope == scope.target()
            && trace.format == appraisal::FORMAT
            && trace.sim_ms == ms(t)
            && same(&trace.applied, &applied)?,
        "impulse cursor"
    );
    if let Some(obs) = obs {
        let before = prev.context("missing relevance history")?.relevance.values;
        let rho = [2., 120., 7200.].map(|tau| (-0.1_f64 / tau).exp());
        let continuous = f64::from((800 - obs.energy.energy).max(0)) / 800.;
        let after = std::array::from_fn(|i| {
            (rho[i] * before[i] + (1. - rho[i]) * continuous + impulse[i]).clamp(0., 1.)
        });
        let expected = Update {
            dt_ms: 100,
            continuous,
            rho,
            before,
            deliveries,
            after,
        };
        ensure!(
            same(&s.update, &Some(expected))? && same(&trace.values, &after)?,
            "relevance integration"
        );
    } else {
        ensure!(
            s.update.is_none() && trace.values.map(f64::to_bits) == [0; 3],
            "birth relevance"
        );
    }
    Ok(())
}

// Check private cursor maps as well as the public evidence journal. The
// postcard v1 field order is intentionally pinned here. No ledger replay.
fn authority(s: &State) -> Result<()> {
    let f = &s.frame;
    let ledger = f.core.ledger();
    let state = ledger.state();
    let mut methods: MethodRegistry = Default::default();
    methods[0].insert(Method {
        id: "observed-unit-energy-change".into(),
        version: "1".into(),
        normalization_version: "1".into(),
    });
    let mut index = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut credited = BTreeMap::new();
    let mut meaning = Significance::default();
    for (i, entry) in ledger.record_journal().iter().enumerate() {
        let t = [2, 302, 602][i];
        let key = id(t);
        let canonical = format!("result-{t}");
        let r = &entry.record;
        ensure!(
            r.record_id == key
                && r.outcome_id == canonical
                && r.milestone_id == Some(format!("action-{}", t - 1))
                && r.measured_at_sim_ms == ms(t)
                && r.event_ids == BTreeSet::from([key.clone()]),
            "credit identity"
        );
        let m = r.measurements[0].as_ref().context("missing credit")?;
        ensure!(
            m.value == 1. && m.confidence == 1. && methods[0].contains(&m.method),
            "method or measurement"
        );
        index.insert(key.clone(), i);
        aliases.insert(canonical.clone(), canonical.clone());
        owners.insert(
            (&r.event_ids, &r.milestone_id, 0usize, &m.method.id),
            canonical.clone(),
        );
        credited.insert(
            canonical.clone(),
            [true, false, false, false, false, false, false, false],
        );
        meaning.predicted_outcome[0] = 0.95 * meaning.predicted_outcome[0] + 0.05;
        meaning.confidence_by_axis[0] = meaning.predicted_outcome[0];
        meaning.observed_axis_mask[0] = true;
        meaning.evidence_count_by_axis[0] += 1;
        meaning.last_update_sim_ms = Some(ms(t));
        meaning.grounding.push(Grounding {
            canonical,
            record_id: key.clone(),
            axis: 0,
            source_events: r.event_ids.clone(),
            measurement_ref: m.evidence_ref.clone(),
            contract_ref: "unit-energy".into(),
            episode_refs: BTreeSet::from([format!("episode-{key}")]),
            received_sim_ms: ms(t),
            value: 1.,
            confidence: 1.,
        });
    }
    let rules = BTreeSet::from([BindingRule {
        attribution_target: "energy".into(),
        contract_ref: "unit-energy".into(),
        axis: 0,
        destination: target(),
    }]);
    let mut records = BTreeMap::new();
    ensure!(
        state.history_salience == meaning.predicted_outcome
            && state.learned_weights == UNIFORM_WEIGHTS,
        "credit arithmetic"
    );
    if !meaning.grounding.is_empty() {
        records.insert(target(), meaning);
    }
    ensure!(
        f.core.significance(&target()) == records.get(&target()),
        "significance"
    );
    let empty: Vec<WeightEntry> = Vec::new();
    let fields = (
        ledger.scope(),
        methods,
        state,
        ledger.record_journal(),
        index,
        empty,
        aliases,
        owners,
        credited,
    );
    ensure!(
        same(&f.core, &(fields, rules, records, u64::from(f.tick)))?,
        "credit authority"
    );
    Ok(())
}

fn ledger(s: &State, p: Option<&State>, sample: &Sample) -> Result<()> {
    let f = &s.frame;
    let history = &s.history;
    audit::ledger(f, p.map(|x| &x.frame), sample)?;
    authority(s)?;
    let submitted = if f.tick == 303 {
        Some(
            p.and_then(|x| x.history.first.clone())
                .context("absent original")?,
        )
    } else {
        sample.evidence(f.input_sha256.as_deref().unwrap_or_default())
    };
    ensure!(same(&s.submitted, &submitted)?, "wrong submitted credit");
    let first = if f.tick == 2 {
        submitted
    } else {
        p.and_then(|x| x.history.first.clone())
    };
    ensure!(
        same(&history.first, &first)?
            && history.comparisons == past(f.tick, [1, 301, 601])
            && history.results == past(f.tick, [2, 302, 602]),
        "execution history"
    );
    Ok(())
}

fn workspace(f: &Frame, prev: Option<&Frame>, t: u32, profile: Profile) -> Result<()> {
    ensure!(f.passes.len() <= 2, "pass capacity");
    let mut union = BTreeSet::new();
    for pass in &f.passes {
        let ids = pass.slots.iter().map(|s| s.id).collect::<BTreeSet<_>>();
        union.extend(ids.iter().copied());
        ensure!(
            pass.slots.len() <= 16
                && ids.len() == pass.slots.len()
                && ids.iter().all(|&id| id < 16)
                && union.len() <= 16,
            "slot capacity"
        );
    }
    audit::workspace_in(f, prev, t, profile)?;
    let memory =
        emo_workspace_core::hash(&f.episodes).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let mut referenced = BTreeSet::from([&memory]);
    for pass in &f.passes {
        for slot in &pass.slots {
            referenced.insert(&slot.content_ref);
        }
        for usage in &pass.uses {
            referenced.extend(&usage.local_refs);
            referenced.insert(&usage.input_digest);
            referenced.insert(&usage.output_ref);
            if usage.consumer == "action" {
                ensure!(
                    f.blobs[&usage.output_ref]
                        == json!({"recommendation":"retain","candidate":"recover","world_dispatched":false}),
                    "action output"
                );
            }
        }
    }
    ensure!(
        referenced.into_iter().eq(f.blobs.keys()),
        "extra workspace blob"
    );
    if matches!(t, 301 | 601) && profile == Profile::TwoPass {
        let output = &f.passes[0].uses[1].output_ref;
        let pass = &f.passes[1];
        ensure!(
            pass.slots[2].content_ref == *output
                && pass.uses[2].input_slots == [0, 2]
                && pass.uses[3].input_slots == [1, 2],
            "recurrence link"
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub struct ContextAt<'a> {
    pub scope: Branch<'a>,
    pub t: u32,
    pub prev: Option<&'a State>,
    pub parent: Option<&'a str>,
    pub payload: Option<&'a [u8]>,
    pub response: Option<&'a Reply>,
}

impl ContextAt<'_> {
    pub fn check(&self, s: &State) -> Result<Option<Row>> {
        let Self {
            scope,
            t,
            prev,
            parent,
            payload,
            response,
        } = *self;
        let f = &s.frame;
        ensure!(
            f.format == FORMAT
                && f.plan_sha256 == scope.plan
                && f.parent_sha256.as_deref() == parent
                && f.tick == t
                && f.sim_ms == ms(t)
                && t == prev.map_or(0, |p| p.frame.tick + 1),
            "recurrence lineage"
        );
        let obs = payload
            .map(serde_json::from_slice::<Observation>)
            .transpose()?;
        let old = prev.map(|p| &p.frame.workspace);
        let sample = Sample::observe_in(scope.agent, scope.name, t, old)?;
        ensure!(
            obs.is_some() == (t != 0)
                && payload == obs.as_ref().map(serde_json::to_vec).transpose()?.as_deref()
                && f.input_sha256 == payload.map(sha),
            "journal binding"
        );
        if let Some(o) = &obs {
            observation(scope, t, o)?;
            ensure!(sample.body == o.energy, "event effect");
        }
        let expected = body(s, prev, obs.as_ref())?;
        let expected_row = row(s, &expected, obs.as_ref())?;
        ledger(s, prev, &sample)?;
        relevance(scope, s, prev, obs.as_ref())?;
        let source = sample.source(old, &f.input_sha256, &f.core, &f.decision)?;
        ensure!(json!(source) == json!(f.workspace.source), "source lineage");
        workspace(&f.workspace, old, t, scope.profile)?;
        ensure!(s.request == worker::request(scope, 500), "worker request");
        let result = if t >= 302 {
            Some(worker::assess(
                scope,
                &s.request,
                response.context("missing reply")?,
                30200,
                502,
            )?)
        } else {
            None
        };
        ensure!(
            result == s.result
                && result.is_none_or(|v| v.expired && v.dependency_changed && !v.eligible),
            "expired assessment"
        );
        Ok(expected_row)
    }
}

pub fn compare(a: &State, b: &State) -> Result<()> {
    let common = |s: &State| -> Result<Vec<u8>> {
        let f = &s.frame;
        let mut trace = s.relevance.clone();
        trace.scope.branch.clear(); // the only scope difference in these fields
        Ok(postcard::to_allocvec(&(
            &s.body,
            &s.mask,
            trace,
            &s.update,
            &s.history.comparisons,
            &s.history.results,
            &f.clocks,
            &f.row,
            f.input24,
            serde_json::to_vec(&f.decision)?,
            f.workspace.dt_ms,
            &f.workspace.source.body,
            f.core.ledger().state(),
            f.core.significance(&target()),
        ))?)
    };
    ensure!(common(a)? == common(b)?, "different branch effects");
    Ok(())
}
