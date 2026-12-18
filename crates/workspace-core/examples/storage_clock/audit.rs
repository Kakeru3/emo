//! Read-only semantic checks over the journal and the actual recovered bytes.
//! No model, recurrent transition or database writer is constructed here.
use crate::state::*;
use anyhow::{Context, Result, ensure};
use burn::tensor::Device;
use emo_training_model::{Forward, Profile, features};
use emo_workspace_core::{Frame, hash};
use serde_json::{Value, json};
use trace_export::sha;
use value_formation::{
    choice::{choose, pressure},
    ledger::AxisDecision,
    update_axis_salience, update_weights,
};

pub(super) fn held(s: &Snapshot, p: Option<&Snapshot>) -> Result<()> {
    ensure!(s.clocks == clocks(s.tick), "latent clock");
    for (group, h) in s.latent.h.iter().enumerate() {
        ensure!(
            h.len() == Profile::Full.dims()[group]
                && h.iter().all(|x| x.is_finite() && x.abs() <= 1.),
            "latent shape/range"
        );
        if s.clocks[group].updated {
            ensure!(h.iter().any(|x| *x != 0.), "empty update");
        } else {
            let prev = p.map(|p| &p.latent.h[group]);
            ensure!(
                h.iter()
                    .enumerate()
                    .all(|(i, x)| x.to_bits() == prev.map_or(0, |v| v[i].to_bits())),
                "latent hold"
            );
        }
    }
    // Existing restore validates every partially filled bin, count and cell
    // without running a transition. Discard the tensors immediately.
    let saved = postcard::from_bytes(&postcard::to_allocvec(&s.latent)?)?;
    Forward::restore(saved, Profile::Full, s.tick.into(), &Device::flex())
        .map_err(anyhow::Error::msg)?;
    Ok(())
}

pub(super) fn ledger(s: &Snapshot, prev: Option<&Snapshot>, sample: &Sample) -> Result<()> {
    let l = s.core.ledger();
    let state = l.state();
    let t = s.tick;
    let outcomes = u64::from((t + 298) / 300);
    let weights = u64::from(t / 6000);
    ensure!(
        l.scope() == &sample.scope()
            && s.core.revision() == u64::from(t)
            && state.last_commit_sim_ms == ms(t)
            && state.last_update_sim_ms == weights * 600_000
            && state.weight_update_count == weights
            && l.weight_journal().len() as u64 == weights
            && state.axis_evidence_counts == [outcomes, 0, 0, 0, 0, 0, 0, 0]
            && state.total_unique_credited_outcomes == outcomes
            && l.record_journal().len() as u64 == outcomes
            && state.confirmed_outcome_count_since_update == outcomes - weights * 20,
        "credit clock"
    );
    let Some(old) = prev else {
        ensure!(
            s.core == genesis_in(sample.scope())? && s.decision.is_null(),
            "invalid birth state"
        );
        return Ok(());
    };
    let prior = old.core.ledger();
    let before = prior.state();
    let (signals, candidates) = sample.scene();
    // Audit C-050 arithmetic against stored pre-choice weights. No execution of
    // ReferenceCore::commit, advance, or learned inference during verification.
    let choice = choose(
        before.learned_weights,
        pressure(&signals, None).map_err(anyhow::Error::msg)?,
        &candidates,
        None,
    )
    .map_err(anyhow::Error::msg)?;
    ensure!(
        s.decision
            == json!({"signals":signals,"target":target(),"candidates":candidates,
        "trace":{"choice":choice,"sim_ms":s.sim_ms,"input_revision":old.core.revision()}}),
        "choice does not match observed scene"
    );
    ensure!(
        l.record_journal().starts_with(prior.record_journal())
            && l.weight_journal().starts_with(prior.weight_journal()),
        "history rewritten"
    );
    let mut salience = before.history_salience;
    if let Some((record, binding)) =
        sample.evidence(s.input_sha256.as_deref().context("input absent")?)
    {
        let entry = l.record_journal().last().context("missing evidence")?;
        let m = record.measurements[0].as_ref().context("missing axis")?;
        ensure!(
            entry.record == record
                && entry.received_sim_ms == ms(t)
                && entry.canonical.as_ref() == Some(&record.outcome_id)
                && entry.counted_outcome
                && entry.decisions[0] == AxisDecision::Applied
                && entry.decisions[1..]
                    .iter()
                    .all(|a| *a == AxisDecision::Missing),
            "evidence mismatch"
        );
        let memory = s
            .core
            .significance(&target())
            .context("missing grounding")?;
        let g = memory.grounding.last().context("missing grounding event")?;
        ensure!(
            memory.grounding.len() as u64 == outcomes
                && memory.evidence_count_by_axis == state.axis_evidence_counts
                && g.axis == 0
                && g.canonical == record.outcome_id
                && g.source_events == binding.episode_events
                && g.record_id == record.record_id
                && g.episode_refs.contains(&binding.episode_ref)
                && g.measurement_ref == m.evidence_ref
                && g.value == m.value
                && g.confidence == 1.
                && g.contract_ref == "unit-energy"
                && g.received_sim_ms == ms(t),
            "grounding mismatch"
        );
        salience[0] = update_axis_salience(salience[0], Some((m.value, m.confidence)))?;
    } else {
        ensure!(
            s.core.significance(&target()) == old.core.significance(&target()),
            "ungrounded memory"
        );
    }
    ensure!(salience == state.history_salience, "incorrect salience");
    let update = update_weights(
        before.learned_weights,
        salience,
        before.confirmed_outcome_count_since_update + u64::from(settling(t)),
        before.last_update_sim_ms,
        ms(t),
    )?;
    if let Some(change) = update {
        let step = l.weight_journal().last().context("missing weight step")?;
        ensure!(
            step.update == change
                && step.sim_ms == ms(t)
                && step.consumed_outcomes == 20
                && step.credit_cursor == l.record_journal().len()
                && state.learned_weights == change.after,
            "weight step"
        );
    } else {
        ensure!(
            state.learned_weights == before.learned_weights,
            "premature weight step"
        );
    }
    Ok(())
}

fn digest<T: serde::Serialize>(v: &T) -> Result<String> {
    hash(v).map_err(|e| anyhow::anyhow!(e.to_string()))
}

pub(super) fn workspace(f: &Frame, prev: Option<&Frame>, t: u32) -> Result<()> {
    workspace_in(f, prev, t, emo_workspace_core::Profile::TwoPass)
}

pub(super) fn workspace_in(
    f: &Frame,
    prev: Option<&Frame>,
    t: u32,
    expected_profile: emo_workspace_core::Profile,
) -> Result<()> {
    let src = &f.source;
    ensure!(
        f.format == emo_workspace_core::FORMAT
            && f.profile == expected_profile
            && f.parent == prev.map(digest).transpose()?
            && f.body_ref
                == digest(&("reference-run.v1.synthetic-energy", &src.agent, &src.branch))?
            && f.calibration.is_none()
            && f.embodiment_epoch == 0
            && f.dt_ms == if t == 0 { 0 } else { 100 }
            && f.source_input_count == u64::from(t != 0)
            && f.new_source_credits == u64::from(settling(t))
            && f.passes.len()
                == if expected_profile == emo_workspace_core::Profile::OnePass {
                    1
                } else {
                    2
                },
        "workspace clock or lineage"
    );
    for (key, blob) in &f.blobs {
        ensure!(digest(blob)? == *key, "workspace blob hash");
    }
    let memory = digest(&f.episodes)?;
    let episodes = prev.map_or(&[][..], |p| p.episodes.as_slice());
    ensure!(
        f.blobs.contains_key(&memory)
            && f.episodes.starts_with(episodes)
            && f.episodes.len() == episodes.len() + usize::from(settling(t)),
        "episode archive"
    );
    if let Some(r) = &src.receipt {
        let episode = f.episodes.last().context("missing episode")?;
        ensure!(
            episode.action == r.intent.selected
                && episode.delta == r.after.energy - r.intent.observation.energy
                && episode.accepted_result_event == id(t)
                && episode.receipt_frame == src.frame_sha256,
            "unrelated episode"
        );
    }
    for (index, pass) in f.passes.iter().enumerate() {
        let intent = src.open.as_ref();
        let actual = pass
            .uses
            .iter()
            .map(|u| u.consumer.as_str())
            .collect::<Vec<_>>();
        let expected: &[&str] = if intent.is_some() {
            &["perception", "memory", "prediction", "action", "self_model"]
        } else if settling(t) {
            &["perception", "prediction", "self_model"]
        } else {
            &["perception", "prediction"]
        };
        let recalled = intent.and_then(|i| episodes.iter().rev().find(|e| e.action == i.selected));
        let should_recall = index == 1 && recalled.is_some();
        ensure!(
            pass.index == index as u8 + 1
                && pass.sim_ms == ms(t)
                && actual == expected
                && pass.slots.len()
                    == 1 + usize::from(selecting(t) || settling(t)) + usize::from(should_recall),
            "pass structure"
        );
        for (i, slot) in pass.slots.iter().enumerate() {
            let (kind, provenance, value) = match i {
                0 => (
                    "body",
                    if t == 0 {
                        "reference_initialization"
                    } else {
                        "observed"
                    },
                    json!({"body":src.body,"source":src.frame_sha256}),
                ),
                1 if selecting(t) => (
                    "intent",
                    "inferred",
                    json!({"intent":intent,"source":src.frame_sha256}),
                ),
                1 => (
                    "receipt",
                    "observed",
                    json!({"receipt":src.receipt,"source":src.frame_sha256}),
                ),
                _ => (
                    "recall",
                    "recalled",
                    json!({"episode":recalled,"cue":intent.map(|i|&i.selected)}),
                ),
            };
            let available: &[&str] = match kind {
                "body" => &["perception", "prediction", "self_model"],
                "intent" => &["memory", "action", "self_model"],
                "receipt" => &["self_model"],
                _ => &["prediction", "action"],
            };
            ensure!(
                slot.id == i as u8
                    && slot.available_to == available
                    && slot.confidence_milli == (provenance == "observed").then_some(1000)
                    && slot.salience == [100, 90, 85][i]
                    && slot.source_revision == src.revision
                    && slot.source_time_ms == ms(t)
                    && slot.kind == kind
                    && slot.provenance == provenance
                    && f.blobs.get(&slot.content_ref) == Some(&value),
                "slot binding"
            );
        }
        for u in &pass.uses {
            let slots: Vec<_> = pass
                .slots
                .iter()
                .filter(|s| s.available_to.contains(&u.consumer))
                .map(|s| (s.id, &s.content_ref))
                .collect();
            ensure!(
                !slots.is_empty()
                    && u.input_slots.iter().copied().eq(slots.iter().map(|s| s.0))
                    && u.local_refs.len()
                        == usize::from(
                            u.consumer == "memory" || (settling(t) && u.consumer == "self_model")
                        )
                    && u.local_refs.iter().all(|r| f.blobs.contains_key(r))
                    && f.blobs.get(&u.input_digest)
                        == Some(&json!({"implementation":f.format,"pass":pass.index,
                    "consumer":u.consumer,"slots":slots,"local_refs":u.local_refs})),
                "consumer binding"
            );
            let output = f.blobs.get(&u.output_ref).context("missing output blob")?;
            match u.consumer.as_str() {
                "perception" => ensure!(*output == json!({"attention":"energy_gap"}), "perception"),
                "prediction" => {
                    let prediction = recalled
                        .filter(|_| should_recall)
                        .map(|e| src.body.energy + e.delta);
                    ensure!(
                        *output
                            == json!({"next_energy_if_recalled_effect_repeats":prediction,
                        "provenance":"inferred","calibrated":false}),
                        "prediction"
                    )
                }
                "action" => ensure!(
                    output["candidate"] == intent.context("intent")?.selected
                        && output["world_dispatched"] == false
                        && output["recommendation"] == "retain",
                    "action misbound"
                ),
                "memory" => ensure!(
                    u.local_refs == [memory.as_str()]
                        && *output
                            == json!({"episode":recalled,
                    "cue":intent.context("memory cue")?.selected}),
                    "episode misbound"
                ),
                "self_model" => {
                    let pending = f.pending.as_ref().context("missing issued forecasts")?;
                    if selecting(t) {
                        ensure!(
                            output == &json!(pending.issued.forecasts),
                            "forecast binding"
                        );
                    } else {
                        let r = src.receipt.as_ref().context("missing receipt")?;
                        ensure!(
                            u.local_refs == [digest(&pending.issued)?]
                                && *output
                                    == json!({
                            "accepted_action":r.intent.message_id,"observed_sequence":r.after.sequence,
                            "observed_energy_change":r.after.energy-r.intent.observation.energy,
                            "selection_frame":pending.issued.source_frame,"receipt_frame":src.frame_sha256,
                            "extra_evidence_credit":false}),
                            "self response"
                        );
                    }
                }
                _ => {}
            }
        }
    }
    ensure!(
        f.recommendation == if selecting(t) { "retain" } else { "no_intent" },
        "recommendation"
    );
    let prior = prev.and_then(|f| f.pending.as_ref());
    let mut feedback = Vec::new();
    if let Some(i) = &src.open {
        let p = f.pending.as_ref().context("missing pending selection")?;
        ensure!(
            p.issued.intent == *i
                && p.issued.source_frame == src.frame_sha256
                && p.issued.body_ref == f.body_ref
                && p.issued.embodiment_epoch == 0
                && p.receipt.is_none()
                && p.receipt_frame.is_none()
                && p.issued.forecasts.len() == 3,
            "pending identity"
        );
        for (forecast, h) in p.issued.forecasts.iter().zip([1000, 5000, 30000]) {
            ensure!(
                forecast.horizon_ms == h
                    && forecast.predicted_energy.is_none()
                    && forecast.model_ref.is_none()
                    && forecast.status == "unavailable",
                "uncalibrated forecast"
            );
            if let Some(old) = prior {
                // Each observation carries its tick sequence. At +30 s its identity differs
                // from the +100 ms receipt even if both energy readings are equal.
                ensure!(old.receipt.is_some(), "open predecessor");
                feedback.push(json!({"action_id":old.issued.intent.message_id,
                    "forecast_revision":old.issued.intent.revision,"forecast_source":old.issued.source_frame,
                    "horizon_ms":h,"elapsed_ms":30000,"observation_energy":null,
                    "observation_frame":null,"receipt_frame":old.receipt_frame,"error":null,
                    "status":"no_observation_at_horizon"}));
            }
        }
    } else {
        let mut expected = prior.cloned();
        if let Some(r) = &src.receipt {
            let pending = expected.as_mut().context("receipt without intent")?;
            ensure!(
                pending.issued.intent == r.intent && pending.receipt.is_none(),
                "intent mismatch"
            );
            pending.receipt = Some(r.clone());
            pending.receipt_frame = Some(src.frame_sha256.clone());
        }
        ensure!(json!(f.pending) == json!(expected), "pending mismatch");
    }
    ensure!(f.feedback == feedback, "self-model feedback");
    Ok(())
}

#[derive(Default)]
pub struct Audit {
    previous: Option<Snapshot>,
    birth_for_gap: Option<Snapshot>,
    previous_sha: Option<String>,
    counts: [u32; 3],
    selections: u32,
    receipts: u32,
    feedback: u32,
    coordinates: u64,
    passes: u32,
    controls: Vec<Value>,
}
impl Audit {
    fn check(&self, agent: &str, plan: &str, s: &Snapshot, payload: Option<&[u8]>) -> Result<()> {
        let p = self.previous.as_ref();
        let w = p.map(|p| &p.workspace);
        ensure!(
            s.tick == p.map_or(0, |prev| prev.tick + 1),
            "missing successor"
        );
        ensure!(s.parent_sha256 == self.previous_sha, "parent mismatch");
        ensure!(
            s.plan_sha256 == plan && s.format == FORMAT && s.sim_ms == ms(s.tick),
            "plan or time"
        );
        let sample = Sample::observe(agent, s.tick, w)?;
        ensure!(
            payload == sample.payload()?.as_deref() && s.input_sha256 == payload.map(sha),
            "journal mismatch"
        );
        ensure!(
            s.row == sample.row()
                && s.input24.map(|x| x.map(f32::to_bits))
                    == s.row.as_ref().map(|r| features(&r.input).map(f32::to_bits)),
            "model input mismatch"
        );
        held(s, p)?;
        ledger(s, p, &sample)?;
        let source = sample.source(w, &s.input_sha256, &s.core, &s.decision)?;
        ensure!(
            json!(source) == json!(s.workspace.source),
            "workspace source mismatch"
        );
        workspace(&s.workspace, w, s.tick)
    }

    fn controls(
        &mut self,
        agent: &str,
        plan: &str,
        bytes: &[u8],
        payload: &[u8],
        t: u32,
    ) -> Result<()> {
        let mut challenge =
            |name: &str, expected: &str, modified: Vec<u8>, raw: &[u8]| -> Result<()> {
                let altered = postcard::from_bytes(&modified)?;
                let reason = self
                    .check(agent, plan, &altered, Some(raw))
                    .err()
                    .context("accepted false evidence")?
                    .to_string();
                ensure!(
                    reason == expected,
                    "{name} failed at {reason} before {expected}"
                );
                self.controls
                    .push(json!({"test":name,"tick":t,"rejection":reason,
                "tested_state_sha256":sha(&modified),"tested_payload_sha256":sha(raw)}));
                Ok(())
            };
        let decode = || postcard::from_bytes::<Snapshot>(bytes);
        if t == 1 {
            let mut altered = decode()?;
            altered.parent_sha256 = Some("0".repeat(64));
            challenge(
                "parent",
                "parent mismatch",
                postcard::to_allocvec(&altered)?,
                payload,
            )?;
            let mut altered = decode()?;
            altered.latent.h[2][511] = -0.;
            challenge(
                "held sign bit",
                "latent hold",
                postcard::to_allocvec(&altered)?,
                payload,
            )?;
            let mut altered = decode()?;
            altered.workspace.passes[1].slots[0].provenance = "inferred".into();
            challenge(
                "source",
                "slot binding",
                postcard::to_allocvec(&altered)?,
                payload,
            )?;
            let mut altered = decode()?;
            altered.input24.as_mut().context("input24")?[0] = 0.;
            challenge(
                "features",
                "model input mismatch",
                postcard::to_allocvec(&altered)?,
                payload,
            )?;
        }
        if t == 2 {
            let mut wrong: Value = serde_json::from_slice(payload)?;
            wrong["receipt"]["intent"]["message_id"] = json!("another-action");
            challenge(
                "input",
                "journal mismatch",
                bytes.to_vec(),
                &serde_json::to_vec(&wrong)?,
            )?;
            // Replace a real SHA in the ledger, leaving the input and all other
            // fields intact. The outer hash is recorded separately on each probe.
            let mut altered = decode()?;
            let mut core = postcard::to_allocvec(&altered.core)?;
            let pin = sha(payload);
            let at = core
                .windows(64)
                .position(|w| w == pin.as_bytes())
                .context("missing evidence pin")?;
            core[at..at + 64].fill(b'0');
            altered.core = postcard::from_bytes(&core)?;
            challenge(
                "outcome",
                "evidence mismatch",
                postcard::to_allocvec(&altered)?,
                payload,
            )?;
            let birth = self
                .birth_for_gap
                .take()
                .context("missing birth for gap control")?;
            let interrupted = Self {
                previous_sha: Some(sha(&postcard::to_allocvec(&birth)?)),
                previous: Some(birth),
                ..Self::default()
            };
            let reason = interrupted
                .check(agent, plan, &decode()?, Some(payload))
                .err()
                .context("accepted a gap")?
                .to_string();
            ensure!(reason == "missing successor", "gap control failed");
            self.controls.push(
                json!({"test":"gap","absent_revision":2,"tested_revision":3,"rejection":reason}),
            );
        }
        Ok(())
    }

    pub fn visit(
        &mut self,
        agent: &str,
        plan: &str,
        t: u32,
        bytes: &[u8],
        payload: Option<&[u8]>,
        pin: &str,
    ) -> Result<()> {
        let (s, rest) = postcard::take_from_bytes::<Snapshot>(bytes)?;
        ensure!(
            rest.is_empty() && postcard::to_allocvec(&s)? == bytes && s.tick == t,
            "noncanonical snapshot"
        );
        ensure!(sha(bytes) == pin, "writer digest mismatch");
        self.check(agent, plan, &s, payload)
            .with_context(|| format!("semantic check tick {t}"))?;
        if matches!(t, 1 | 2) {
            self.controls(agent, plan, bytes, payload.context("missing payload")?, t)?;
        }
        if t > 0 {
            for (total, c) in self.counts.iter_mut().zip(&s.clocks) {
                *total += u32::from(c.updated);
            }
            self.passes += s.workspace.passes.len() as u32;
            self.coordinates += s.latent.h.iter().map(|h| h.len() as u64).sum::<u64>();
            self.selections += u32::from(s.workspace.source.open.is_some());
            self.receipts += u32::from(s.workspace.source.receipt.is_some());
            self.feedback += s.workspace.feedback.len() as u32;
        }
        if t == 1 {
            self.birth_for_gap = self.previous.take();
        }
        self.previous = Some(s);
        self.previous_sha = Some(pin.into());
        Ok(())
    }

    pub fn finish(self, n: u32) -> Result<Value> {
        let s = self.previous.context("empty history")?;
        let credits = s.core.ledger().state();
        ensure!(
            s.tick == n
                && self.counts == [n, n / 10, n / 600]
                && self.passes == 2 * n
                && self.coordinates == u64::from(n) * 2048
                && self.selections == n.div_ceil(300)
                && self.receipts == (n + 298) / 300
                && self.feedback == (self.selections - 1) * 3
                && credits.total_unique_credited_outcomes == u64::from(self.receipts),
            "incomplete totals"
        );
        let pending = s.workspace.pending.as_ref().context("lost self model")?;
        ensure!(
            pending.receipt.is_none() == selecting(n),
            "wrong tail receipt"
        );
        let control = if selecting(n) {
            let mut copy = s.core.clone();
            let sample = Sample::observe(&s.workspace.source.agent, n + 1, Some(&s.workspace))?;
            let raw = sample.payload()?.context("no control sample")?;
            let (_, next) = sample.transition(Some(&s.workspace), &mut copy, &Some(sha(&raw)))?;
            ensure!(
                next.new_source_credits == 1
                    && next.source.credits == u64::from(self.receipts) + 1
                    && next
                        .source
                        .receipt
                        .as_ref()
                        .is_some_and(|r| r.intent == pending.issued.intent)
                    && next.pending.as_ref().is_some_and(|p| p.receipt.is_some()),
                "unresolved control"
            );
            json!({"persisted":false,"included_in_counts":false,"tick":n+1,
                "receipt":next.source.receipt,"new_credits":next.new_source_credits,"record":copy.ledger().record_journal().last()})
        } else {
            Value::Null
        };
        Ok(
            json!({"latest_sim_ms":ms(n),"revisions":n+1,"latent_updates":self.counts,
            "latent_coordinates":self.coordinates,"coordinates_including_birth":self.coordinates+2048,
            "passes":self.passes,"birth_passes":2,"selections":self.selections,
            "receipts":self.receipts,"self_model_comparisons":self.feedback,
            "last_self_model":pending,"awaiting_result":pending.receipt.is_none(),
            "value_state":credits,"weight_journal":s.core.ledger().weight_journal(),
            "negative_controls":self.controls,"in_memory_control":control}),
        )
    }
}
