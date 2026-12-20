//! Frozen replay. No teacher cursor, lookahead, branch or optimizer is
//! available to the pass. The usage delta includes just this invocation.
use super::super::{audit::Prediction, input::bits, stream::usage};
use super::{
    Grant, Registry, Result, Step, encode,
    engine::{Files, Frame, State, Summary},
    hash, independent, packs, sha,
    stream::{self, SAMPLE_AT, Scope, Sequence, Span, T, due},
};
use crate::{Forward, Profile, RecurrentPass, SavedForward, bounded};
use burn::tensor::Device;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    tick: u64,
    groups: [u64; 3],
    remaining: [usize; 2],
    predictions: u64,
    transitions: u64,
    raw: u64,
    readout: u64,
    inputs: Span,
    frames: Span,
    outputs: Span,
    chain: String,
    observe_state: String,
    forward: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Report {
    run: String,
    binding: String,
    step: Step,
    publication: String,
    before: String,
    after: String,
    prefix: Checkpoint,
    intervals: Vec<Checkpoint>,
    originals: BTreeMap<String, String>,
    final_state: Checkpoint,
}

impl Checkpoint {
    fn check(&self, t: u64) -> Result<()> {
        if self.tick != t
            || self.groups != due(t)
            || self.remaining != [t as usize % 10, t as usize % 600]
            || self.predictions != t
            || self.transitions != t * 2048
            || self.raw != 30 * t
            || self.readout != 30 * t
            || !stream::digest(&self.observe_state)
            || !stream::digest(&self.chain)
            || !stream::digest(&self.forward)
            || [&self.inputs, &self.frames, &self.outputs]
                .into_iter()
                .any(|span| span.first != 1 || span.count != t || !stream::digest(&span.sha256))
        {
            return Err("replay checkpoint".into());
        }
        Ok(())
    }
}

impl Report {
    // The child emits individual sample bytes after its header. The
    // supervisor authenticates those bytes against the transport pins.
    // Bind that same set to the records compared across replays.
    pub(super) fn verify_records(
        &self,
        ticks: u64,
        records: &BTreeMap<String, super::protocol::Pin>,
    ) -> Result<()> {
        if self.final_state.tick != ticks
            || self
                .originals
                .iter()
                .ne(records.iter().map(|(name, pin)| (name, &pin.sha256)))
        {
            return Err("inference sample binding".into());
        }
        Ok(())
    }

    fn structure(&self) -> Result<()> {
        let ticks = self.final_state.tick;
        permitted(self.step, ticks)?;
        self.prefix.check(1201)?;
        if self.intervals.len() as u64 != ticks / 1200
            || self.before != self.after
            || !stream::digest(&self.before)
            || !stream::digest(&self.publication)
            || !stream::digest(&self.binding)
            || !stream::hex(&self.run, 32)
        {
            return Err("replay origin or intervals".into());
        }
        for (i, p) in self.intervals.iter().enumerate() {
            p.check((i as u64 + 1) * 1200)?;
        }
        let last = if ticks == 1201 {
            &self.prefix
        } else {
            self.intervals.last().ok_or("missing replay endpoint")?
        };
        let mut count = 0;
        for t in SAMPLE_AT.into_iter().filter(|&t| t <= ticks) {
            let pin = self
                .originals
                .get(&format!("infer-{t}.json"))
                .ok_or("missing replay record")?;
            if !stream::digest(pin) {
                return Err("replay point digest".into());
            }
            count += 1;
        }
        if last != &self.final_state || self.originals.len() != count {
            return Err("replay endpoint or sample set".into());
        }
        Ok(())
    }

    pub(super) fn same_grounding(&self, summary: &Summary) -> Result<()> {
        self.structure()?;
        if self.run != summary.run
            || self.binding != summary.binding
            || self.step != summary.step
            || self.before != summary.window.after.model
            || self.after != self.before
            || self.publication != hash(summary)?
        {
            return Err("candidate identity".into());
        }
        Ok(())
    }

    pub(super) fn same_prefix(&self, other: &Self) -> Result<()> {
        self.structure()?;
        other.structure()?;
        if self.run != other.run
            || self.step != other.step
            || self.binding != other.binding
            || self.publication != other.publication
            || self.before != other.before
            || self.after != other.after
            || self.before != self.after
            || self.prefix.tick != 1201
            || self.prefix != self.final_state
            || self.prefix != other.prefix
            || self.intervals.first() != other.intervals.first()
        {
            return Err("frozen prefix differs".into());
        }
        for t in SAMPLE_AT.into_iter().filter(|&t| t <= 1201) {
            let name = format!("infer-{t}.json");
            if self
                .originals
                .get(&name)
                .is_none_or(|pin| Some(pin) != other.originals.get(&name))
            {
                return Err("different frozen original".into());
            }
        }
        Ok(())
    }

    pub(super) fn same_inputs(&self, other: &Self) -> Result<()> {
        self.structure()?;
        other.structure()?;
        let equal = |a: &Checkpoint, b: &Checkpoint| {
            a.tick == b.tick
                && a.inputs == b.inputs
                && a.chain == b.chain
                && a.observe_state == b.observe_state
        };
        if self.run != other.run
            || self.step == other.step
            || self.after == other.after
            || self.final_state.tick != T
            || !equal(&self.final_state, &other.final_state)
            || !equal(&self.prefix, &other.prefix)
            || self.intervals.len() != 180
            || other.intervals.len() != 180
            || self
                .intervals
                .iter()
                .zip(&other.intervals)
                .any(|(a, b)| !equal(a, b))
        {
            return Err("candidate identity or replay inputs differ".into());
        }
        Ok(())
    }

    // The next stage advances with this candidate's weights right up to
    // its step. Its terminal state therefore matches this frozen prefix.
    pub(super) fn same_window(&self, other: &Summary) -> Result<()> {
        self.structure()?;
        if !matches!(
            (self.step, other.step),
            (Step::Fast, Step::Mid) | (Step::Mid, Step::Slow)
        ) || self.run != other.run
            || self.binding == other.binding
            || self.before != self.after
            || self.after != other.window.before.model
        {
            return Err("wrong predecessor candidate".into());
        }
        let point = self
            .intervals
            .iter()
            .find(|p| p.tick == other.step.end())
            .ok_or("missing boundary for frozen replay")?;
        let window = &other.window;
        if point.forward != window.forward
            || point.inputs != window.inputs
            || point.groups != due(other.step.end())
            || point.chain != window.position.chain
            || point.observe_state != window.position.observe_state
        {
            return Err("next pass input or Forward differs".into());
        }
        Ok(())
    }
}

fn identity(state: &State) -> Result<String> {
    let model = &state.frozen;
    let actual = packs::current(
        model,
        packs::model_bytes(model)?,
        &state.summary.ids,
        &state.summary.window.after,
    )?;
    if model.encoder.weight.val().is_autodiff() || actual != state.summary.window.after {
        return Err("invalid frozen model".into());
    }
    Ok(actual.model)
}

// Fixed digest input, never loaded as a state. Row-major f32 LE in h
// order (512,1024,512), then both pools in rate order. Each pool has seven
// u64 LE metadata fields, then seven vectors of width 512. The complete
// typed JSON is retained separately at the prescribed ticks.
fn frame_bytes(s: &SavedForward, t: u64) -> Result<Vec<u8>> {
    fn append(bytes: &mut Vec<u8>, v: &[f32], width: usize) -> Result<()> {
        if v.len() != width || v.iter().any(|x| !x.is_finite()) {
            return Err("inference state shape or value".into());
        }
        for x in v {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        Ok(())
    }
    let mut bytes = Vec::with_capacity(4 * (2048 + 14 * 512) + 112);
    for (h, width) in s.h.iter().zip(Profile::Full.dims()) {
        append(&mut bytes, h, width)?;
    }
    for (pool, rate) in s.pools.iter().zip([10, 600]) {
        if pool.width != 512 || pool.period != rate || pool.count != t as usize % rate {
            return Err("inference partial pool".into());
        }
        for n in [pool.width, pool.period, pool.count]
            .into_iter()
            .chain(pool.counts)
        {
            bytes.extend_from_slice(&(n as u64).to_le_bytes());
        }
        for v in [&pool.sum, &pool.max, &pool.last]
            .into_iter()
            .chain(pool.quarter.iter())
        {
            append(&mut bytes, v, 512)?;
        }
    }
    Ok(bytes)
}

fn permitted(step: Step, ticks: u64) -> Result<()> {
    match (step, ticks) {
        (Step::Fast | Step::Mid | Step::Slow, 1201 | T) | (Step::Fast, 6000) => Ok(()),
        _ => Err("not a replay boundary".into()),
    }
}

pub(super) fn run(
    registry: &Registry,
    grant: &Grant,
    state: &State,
    ticks: u64,
) -> Result<(Report, Files)> {
    let scope = Scope::new(registry, grant)?;
    state.summary.identity(grant)?;
    permitted(grant.step, ticks)?;
    let mut expected = usage();
    let before = identity(state)?;
    let model = &state.frozen;
    let d = &Device::flex();
    let pass = RecurrentPass::inference(model, d);
    let mut f = Forward::new(Profile::Full, d);
    let mut audit = independent::Inference::new(grant.step, model)?;
    let mut cursor = scope.observe()?;
    let mut files = Files::new();
    let mut inputs = Sequence::new("input", 1);
    let mut frames = Sequence::new("h-pools-le", 1);
    let mut outputs = Sequence::new("current-action-T-raw-bounded", 1);
    let mut intervals = Vec::new();
    let mut prefix = None;
    for t in 1..=ticks {
        let (sample, None, projected) = cursor
            .advance(|h, s| stream::project(h, s, &model.encoder, d))?
            .ok_or("observation stream ended")?
        else {
            return Err("teacher in inference".into());
        };
        if sample.tick != t || sample != projected.input.sample || cursor.tick() != t {
            return Err("inference order".into());
        }
        f.step_encoded(&pass, projected.tensor);
        let saved = f.save();
        let h = f.joint();
        let transition = model.transition(h.clone(), sample.obs.action, d);
        let raw = model.predictions(h, transition.clone());
        let readout = bounded::readout(raw.clone(), &sample.obs, d);
        let prediction = Prediction {
            request: sample.obs.action,
            transition: bits(transition, 2048)?,
            raw: bits(raw, 30)?,
            values: bits(readout, 30)?,
        };
        audit.tick(&projected.input, &saved, &prediction)?;
        inputs.push(t, &encode(&projected.raw)?)?;
        frames.push(t, &frame_bytes(&saved, t)?)?;
        outputs.push(t, &encode(&prediction)?)?;
        if SAMPLE_AT.contains(&t) {
            let raw = encode(
                &json!({"input":projected.raw, "forward":Frame::capture(&saved),
                "action":sample.obs.action,"prediction":prediction}),
            )?;
            files.insert(format!("infer-{t}.json"), raw);
        }
        if t == 1201 || t.is_multiple_of(1200) {
            let point = Checkpoint {
                tick: t,
                groups: due(t),
                remaining: saved.pools.each_ref().map(|p| p.count),
                predictions: t,
                transitions: t * 2048,
                raw: 30 * t,
                readout: 30 * t,
                inputs: inputs.span(),
                frames: frames.span(),
                outputs: outputs.span(),
                chain: sample.chain,
                observe_state: cursor.state()?,
                forward: hash(&Frame::capture(&saved))?,
            };
            if t == 1201 {
                prefix = Some(point);
            } else {
                intervals.push(point);
            }
        }
    }
    audit.finish()?;
    let after = identity(state)?;
    expected.initialized += 1;
    expected.observed += ticks;
    expected.projected += ticks;
    expected.steps += ticks;
    if usage() != expected {
        return Err("unexpected replay usage".into());
    }
    let prefix = prefix.ok_or("missing short replay")?;
    let final_state = if ticks == 1201 {
        prefix.clone()
    } else {
        intervals.last().ok_or("missing replay interval")?.clone()
    };
    if final_state.tick != ticks || intervals.len() as u64 != ticks / 1200 {
        return Err("replay length".into());
    }
    let report = Report {
        run: grant.run.clone(),
        binding: grant.binding.clone(),
        step: grant.step,
        publication: hash(&state.summary)?,
        before,
        after,
        prefix,
        intervals,
        originals: files.iter().map(|(k, v)| (k.clone(), sha(v))).collect(),
        final_state,
    };
    report.same_grounding(&state.summary)?;
    Ok((report, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(t: u64) -> Checkpoint {
        let span = Span {
            first: 1,
            count: t,
            sha256: sha(&t.to_le_bytes()),
        };
        Checkpoint {
            tick: t,
            groups: [t, t / 10, t / 600],
            remaining: [t as usize % 10, t as usize % 600],
            predictions: t,
            transitions: t * 2048,
            raw: t * 30,
            readout: t * 30,
            inputs: span.clone(),
            frames: span.clone(),
            outputs: span,
            chain: sha(b"chain"),
            observe_state: sha(b"observer"),
            forward: sha(b"forward"),
        }
    }

    // Metadata only. No world, live weights, training or inference.
    fn fixture(step: Step, ticks: u64) -> Report {
        let id = sha(step.key().as_bytes());
        Report {
            run: "c".repeat(32),
            binding: id.clone(),
            step,
            publication: id.clone(),
            before: id.clone(),
            after: id,
            prefix: point(1201),
            intervals: (1..=ticks / 1200).map(|n| point(n * 1200)).collect(),
            originals: SAMPLE_AT
                .into_iter()
                .filter(|&t| t <= ticks)
                .map(|t| (format!("infer-{t}.json"), sha(&t.to_le_bytes())))
                .collect(),
            final_state: point(ticks),
        }
    }

    #[test]
    fn each_emitted_sample_must_match_the_compared_frozen_record() {
        use super::super::protocol::Pin;
        let report = fixture(Step::Fast, 1201);
        let mut pins: BTreeMap<_, _> = SAMPLE_AT
            .into_iter()
            .filter(|&t| t <= 1201)
            .map(|t| (format!("infer-{t}.json"), Pin::new(&t.to_le_bytes())))
            .collect();
        report.verify_records(1201, &pins).unwrap();
        assert!(report.verify_records(6000, &pins).is_err());
        // A consistent new outer length and checksum still change the
        // sample whose digest is kept independently by the report.
        let altered = 202_u64.to_le_bytes();
        let pin = Pin::new(&altered);
        pin.check(&altered).unwrap();
        pins.insert("infer-201.json".into(), pin);
        assert_eq!(
            report.verify_records(1201, &pins).unwrap_err(),
            "inference sample binding"
        );
        pins.remove("infer-201.json");
        assert!(report.verify_records(1201, &pins).is_err());
    }

    #[test]
    fn replay_times_and_prefix_cover_each_retained_point_and_value() {
        for step in [Step::Fast1, Step::Fast, Step::Mid, Step::Slow] {
            for ticks in [0, 1, 1200, 1201, 1202, 6000, T - 1, T, T + 1] {
                let valid = match step {
                    Step::Fast1 => false,
                    Step::Fast => [1201, 6000, T].contains(&ticks),
                    Step::Mid | Step::Slow => [1201, T].contains(&ticks),
                };
                assert_eq!(permitted(step, ticks).is_ok(), valid);
            }
        }
        let direct = fixture(Step::Fast, 1201);
        let restored = fixture(Step::Fast, 6000);
        direct.same_prefix(&restored).unwrap();
        let mut bad = restored.clone();
        bad.prefix.outputs.sha256 = sha(b"other output");
        assert_eq!(
            direct.same_prefix(&bad).unwrap_err(),
            "frozen prefix differs"
        );
        bad = restored.clone();
        bad.originals
            .insert("infer-201.json".into(), sha(b"other point"));
        assert_eq!(
            direct.same_prefix(&bad).unwrap_err(),
            "different frozen original"
        );
        bad = restored.clone();
        bad.prefix.remaining = [1, 0];
        assert_eq!(bad.structure().unwrap_err(), "replay checkpoint");
        bad = restored;
        bad.intervals[0].transitions += 1;
        assert_eq!(bad.structure().unwrap_err(), "replay checkpoint");
    }

    #[test]
    fn full_replay_metadata_needs_three_distinct_candidates_and_common_observations() {
        let fast = fixture(Step::Fast, T);
        let mid = fixture(Step::Mid, T);
        let slow = fixture(Step::Slow, T);
        fast.same_inputs(&mid).unwrap();
        mid.same_inputs(&slow).unwrap();
        assert!(fast.same_inputs(&fast).is_err());
        let mut bad = slow.clone();
        bad.before = mid.before.clone();
        bad.after = mid.after.clone();
        assert!(mid.same_inputs(&bad).is_err());
        bad = slow;
        bad.intervals[159].observe_state = sha(b"different history");
        assert!(fast.same_inputs(&bad).is_err());
        bad.intervals.remove(120);
        assert_eq!(bad.structure().unwrap_err(), "replay origin or intervals");
        assert!(encode(&fast).unwrap().len() <= 512 * 1024);
    }

    #[test]
    fn every_forward_bit_is_in_the_ordered_stream_including_pool_quarters() {
        let f = Forward::new(Profile::Full, &Device::flex());
        let mut s = f.save();
        let baseline = frame_bytes(&s, 0).unwrap();
        assert_eq!(baseline.len(), 4 * (2048 + 14 * 512) + 2 * 7 * 8);
        s.h[2][511] = -0.0;
        let signed = frame_bytes(&s, 0).unwrap();
        assert_eq!(&signed[2047 * 4..2048 * 4], &(-0.0_f32).to_le_bytes());
        assert_ne!(baseline, signed);
        s.pools[1].quarter[3][511] = 0.5;
        let changed = frame_bytes(&s, 0).unwrap();
        assert_eq!(&changed[changed.len() - 4..], &0.5_f32.to_le_bytes());
        s.pools[0].max[5] = f32::NAN;
        assert_eq!(
            frame_bytes(&s, 0).unwrap_err(),
            "inference state shape or value"
        );
    }
}
