//! Four prescribed optimizer steps. Only the fast continuation retains a
//! running world pair, recurrent state and optimizer. A switch of pass starts
//! both streams at zero, carrying the entire updated model to the next pass.
mod negative;
#[cfg(test)]
mod tests;

pub(super) use negative::negatives;

use super::super::stream::{Usage, count, usage};
use super::{
    Grant, Registry, Result, Step, decode, encode, hash, independent,
    packs::{self, Changes, Ids, Moments, Weights},
    sha,
    stream::{
        self, Ledger, Pair, Position, SAMPLE_AT, Scope, Sequence, Span, Teachers, due, group,
    },
};
use crate::{Forward, Model, Pool, Profile, RATES, SavedForward, bounded, training};
use burn::{
    module::Module,
    optim::{AdamWConfig, ModuleOptimizer},
    tensor::Device,
};
use emo_training_data::HORIZONS;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub(super) type Files = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolBits {
    width: usize,
    period: usize,
    count: usize,
    counts: [usize; 4],
    sum: Vec<u32>,
    max: Vec<u32>,
    last: Vec<u32>,
    quarter: [Vec<u32>; 4],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    h: [Vec<u32>; 3],
    pools: [PoolBits; 2],
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn floats(v: Vec<u32>) -> Vec<f32> {
    v.into_iter().map(f32::from_bits).collect()
}

impl Frame {
    pub(super) fn capture(s: &SavedForward) -> Self {
        Self {
            h: s.h.each_ref().map(|v| bits(v)),
            pools: s.pools.each_ref().map(|p| PoolBits {
                width: p.width,
                period: p.period,
                count: p.count,
                counts: p.counts,
                sum: bits(&p.sum),
                max: bits(&p.max),
                last: bits(&p.last),
                quarter: p.quarter.each_ref().map(|v| bits(v)),
            }),
        }
    }

    fn restore(self, tick: u64, device: &Device) -> Result<Forward> {
        for (h, rate) in self.h.iter().zip(RATES) {
            if tick < rate as u64 && h.iter().any(|&x| x != 0) {
                return Err("hidden before first update".into());
            }
        }
        // Test zero bits too. +0 and -0 must not be interchangeable when a
        // subgroup has not yet been written.
        for p in &self.pools {
            if p.quarter
                .iter()
                .zip(p.counts)
                .any(|(v, n)| n == 0 && v.iter().any(|&x| x != 0))
                || (p.count == 0
                    && [&p.sum, &p.max, &p.last]
                        .into_iter()
                        .flatten()
                        .any(|&x| x != 0))
            {
                return Err("unwritten pool values".into());
            }
        }
        let saved = SavedForward {
            h: self.h.map(floats),
            pools: self.pools.map(|p| Pool {
                width: p.width,
                period: p.period,
                count: p.count,
                counts: p.counts,
                sum: floats(p.sum),
                max: floats(p.max),
                last: floats(p.last),
                quarter: p.quarter.map(floats),
            }),
        };
        Forward::restore(saved, Profile::Full, tick, device)
    }

    fn remaining(&self) -> [usize; 2] {
        self.pools.each_ref().map(|p| p.count)
    }
}

fn forward(raw: &[u8], tick: u64, device: &Device) -> Result<Forward> {
    let frame: Frame = decode(raw)?;
    let restored = frame.restore(tick, device)?;
    if encode(&Frame::capture(&restored.save()))? != raw {
        return Err("forward re-export".into());
    }
    Ok(restored)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolOrigin {
    inputs: Span,
    projection: String,
    pools: String,
    remaining: [usize; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    first: u64,
    last: u64,
    stage: usize,
    groups_to_date: [u64; 3],
    lr_f64_bits: u64,
    coefficients: [u32; 6],
    adam_before: u64,
    adam_after: u64,
    continues_pass: bool,
}

impl Metadata {
    fn for_step(step: Step) -> Self {
        let continues_pass = step == Step::Fast;
        let adam_before = u64::from(continues_pass);
        Self {
            first: step.first(),
            last: step.end(),
            stage: group(step),
            groups_to_date: due(step.end()),
            lr_f64_bits: training::LR.to_bits(),
            coefficients: training::LOSS_WEIGHTS.map(f32::to_bits),
            adam_before,
            adam_after: adam_before + 1,
            continues_pass,
        }
    }
}

// The data portion contains no random parameter IDs, invocation IDs, paths
// on disk or process times. All slot values are keyed by parameter path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    schedule: Metadata,
    pub position: Position,
    pub inputs: Span,
    teachers: Teachers,
    originals: BTreeMap<String, String>,
    loss_bits: u32,
    optimizer_step: bool,
    pub before: Weights,
    pub after: Weights,
    changed: Changes,
    moments: Moments,
    pub forward: String,
    pool_history: Vec<PoolOrigin>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    pub run: String,
    pub binding: String,
    pub step: Step,
    pub ids: Ids,
    pub window: Window,
}

fn order(grant: &Grant, previous: Option<&Summary>) -> Result<()> {
    let expected = match grant.step {
        Step::Fast1 => None,
        Step::Fast => Some(Step::Fast1),
        Step::Mid => Some(Step::Fast),
        Step::Slow => Some(Step::Mid),
    };
    if previous.map(|p| p.step) != expected
        || previous.is_some_and(|p| p.run != grant.run || p.binding == grant.binding)
    {
        return Err("missing or different predecessor".into());
    }
    Ok(())
}

fn pool_history(
    step: Step,
    previous: Option<&Summary>,
    inputs: &Span,
    before: &Weights,
    frame: &Frame,
) -> Result<Vec<PoolOrigin>> {
    let mut records = if step == Step::Fast {
        previous
            .ok_or("missing fast origin")?
            .window
            .pool_history
            .clone()
    } else {
        Vec::new()
    };
    records.push(PoolOrigin {
        inputs: inputs.clone(),
        projection: before.projection.clone(),
        pools: hash(&frame.pools)?,
        remaining: frame.remaining(),
    });
    Ok(records)
}

impl Summary {
    pub(super) fn same(&self, other: &Self) -> Result<()> {
        if self.run == other.run
            || self.binding == other.binding
            || self.step != other.step
            || !matches!(self.step, Step::Fast1 | Step::Fast)
            || self.window != other.window
        {
            return Err("resumed and continuous runs differ".into());
        }
        Ok(())
    }

    pub(super) fn identity(&self, grant: &Grant) -> Result<()> {
        if self.run != grant.run || self.binding != grant.binding || self.step != grant.step {
            return Err("different publication".into());
        }
        Ok(())
    }

    fn check(&self, grant: &Grant, previous: Option<&Self>) -> Result<()> {
        self.identity(grant)?;
        order(grant, previous)?;
        let w = &self.window;
        if previous.is_some_and(|p| p.ids != self.ids || p.window.after != w.before) {
            return Err("changed inherited weights or parameter IDs".into());
        }
        if w.schedule != Metadata::for_step(self.step) || !w.optimizer_step {
            return Err("update clock".into());
        }
        let loss = f32::from_bits(w.loss_bits);
        if !loss.is_finite() || loss < 0. {
            return Err("invalid loss".into());
        }
        for span in [&w.inputs, &w.teachers.labels] {
            if span.first != self.step.first()
                || span.count != self.step.end() - self.step.first() + 1
                || !stream::digest(&span.sha256)
            {
                return Err("training sequence length or order".into());
            }
        }
        w.teachers.support.check(self.step)?;
        Ok(())
    }
}

// This inner binding covers all semantic fields, including the loss and
// labels that cannot be recalculated merely by restoring model weights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    schema: String,
    run: String,
    step: Step,
    publication: String,
    observe_role: String,
    teacher_role: String,
    position: Position,
    summary: String,
}

impl Source {
    fn for_window(s: &Summary) -> Result<Self> {
        Ok(Self {
            schema: "emo.c040.cohort.stages.v1/source".into(),
            run: s.run.clone(),
            step: s.step,
            publication: s.binding.clone(),
            observe_role: "observe".into(),
            teacher_role: "survey".into(),
            position: s.window.position.clone(),
            summary: hash(s)?,
        })
    }

    fn check(&self, scope: &Scope<'_>, s: &Summary, rows: &[u8]) -> Result<()> {
        self.position.check(scope, s.step, rows)?;
        if self != &Self::for_window(s)? {
            return Err("source binding".into());
        }
        Ok(())
    }
}

fn originals(step: Step, files: &Files) -> Result<BTreeMap<String, String>> {
    SAMPLE_AT
        .into_iter()
        .filter(|t| (step.first()..=step.end()).contains(t))
        .map(|t| {
            let name = format!("train-{t}.json");
            let pin = sha(files.get(&name).ok_or("missing training point")?);
            Ok((name, pin))
        })
        .collect()
}

pub(super) struct State {
    model: Model,
    opt: ModuleOptimizer,
    forward: Forward,
    source: Pair,
    pub frozen: Model,
    pub summary: Summary,
}

fn check_usage(mut expected: Usage, step: Step, fitting: bool) -> Result<()> {
    let resume = fitting && step == Step::Fast;
    let n = if resume { 200 } else { step.end() };
    expected.labeled += n;
    expected.observed += n;
    if resume {
        expected.steps += 7 * n;
    } else {
        expected.initialized += 7;
        expected.lookahead += 5;
        expected.steps += 2 * n
            + HORIZONS
                .into_iter()
                .map(|h| (n + h).min(stream::T))
                .sum::<u64>();
    }
    if fitting {
        // The independent auditor has its own single Observe reader.
        let extent = (step.end() + 36000).min(stream::T);
        expected.initialized += 1;
        expected.observed += extent;
        expected.steps += extent;
        expected.projected += n;
        expected.gradient_steps += 1;
    }
    if expected != usage() {
        return Err("unplanned training or reconstruction use".into());
    }
    Ok(())
}

// The only path to the optimizer. The input value returned by History's
// projection goes straight to the existing trainer, including its graph.
pub(super) fn train(
    registry: &Registry,
    grant: &Grant,
    previous: Option<State>,
) -> Result<(State, Files, Summary)> {
    let scope = Scope::new(registry, grant)?;
    order(grant, previous.as_ref().map(|p| &p.summary))?;
    let start = usage();
    let step = grant.step;
    let device = &Device::flex().autodiff();
    let (model, ids, before, parent, continuation) = match previous {
        Some(p) => {
            let continuation = (step == Step::Fast).then_some((p.opt, p.forward, p.source));
            let ids = p.summary.ids.clone();
            let before = p.summary.window.after.clone();
            (p.model, ids, before, Some(p.summary), continuation)
        }
        None => {
            let seed = packs::seeded(device)?;
            (seed.model, seed.ids, seed.weights, None, None)
        }
    };
    let initial = packs::model_bytes(&model)?;
    if packs::current(&model, initial.clone(), &ids, &before)? != before {
        return Err("initial or inherited weights".into());
    }
    let (mut opt, mut recurrent, mut source) = match continuation {
        Some(live) => live,
        None => (
            AdamWConfig::new().init(),
            Forward::new(Profile::Full, device),
            scope.fresh()?,
        ),
    };
    let mut ledger = Ledger::new(step);
    let mut inputs = Sequence::new("input", step.first());
    let mut audit = independent::Training::new(registry, step)?;
    audit.start(&recurrent.save())?;
    let plain = device.clone().without_autodiff();
    let fixed = model.encoder.valid();
    let (projection, d) = if group(step) == 0 {
        (&model.encoder, device)
    } else {
        (&fixed, &plain)
    };
    let mut files = Files::new();
    let iter = (step.first()..=step.end()).map(|t| {
        let (row, projected) = source.next(t, |h, s| stream::project(h, s, projection, d))?;
        audit.tick(&projected.input, &row, projection)?;
        let teacher = ledger.add(&row)?;
        inputs.push(t, &encode(&projected.raw)?)?;
        if SAMPLE_AT.contains(&t) {
            files.insert(
                format!("train-{t}.json"),
                encode(&json!({"input":projected.raw,"teacher":teacher}))?,
            );
        }
        Ok((row, Some(projected.tensor)))
    });
    let (model, update) = training::train_with_readout(
        model.clone(),
        &mut opt,
        &mut recurrent,
        iter,
        group(step),
        device,
        bounded::readout,
    )?;
    count(|u| u.gradient_steps += u64::from(update.optimizer_step));
    let frozen = model.valid();
    let saved = recurrent.save();
    audit.finish(&update, &saved)?;
    check_usage(start, step, true)?;
    let teachers = ledger.finish()?;
    if update.end_tick != step.end()
        || update.rows as u64 != step.end() - step.first() + 1
        || update.counts != teachers.support.denominators
        || !update.optimizer_step
    {
        return Err("incomplete or unsupported optimizer step".into());
    }
    let loss_bits = update.loss.ok_or("no actual loss")?.to_bits();
    let output = packs::model_bytes(&model)?;
    let adam = packs::adam_bytes(&opt)?;
    let after = packs::current(&model, output.clone(), &ids, &before)?;
    let changed = packs::changes(step, &before, &after)?;
    let moments = packs::moments(adam.clone(), step, &ids, &after)?;
    independent::packs(step, &initial, &output, &adam)?;
    let frame = Frame::capture(&saved);
    let raw = encode(&frame)?;
    forward(&raw, step.end(), device)?;
    let (position, rows) = source.position()?;
    let inputs = inputs.span();
    let window = Window {
        schedule: Metadata::for_step(step),
        originals: originals(step, &files)?,
        pool_history: pool_history(step, parent.as_ref(), &inputs, &before, &frame)?,
        position,
        inputs,
        teachers,
        loss_bits,
        optimizer_step: update.optimizer_step,
        before,
        after,
        changed,
        moments,
        forward: sha(&raw),
    };
    let summary = Summary {
        run: grant.run.clone(),
        binding: grant.binding.clone(),
        step,
        ids,
        window,
    };
    summary.check(grant, parent.as_ref())?;
    let seal = Source::for_window(&summary)?;
    seal.check(&scope, &summary, &rows)?;
    files.insert("source.json".into(), encode(&seal)?);
    files.insert("rows.json".into(), rows);
    files.insert("forward.json".into(), raw);
    files.insert("model.bpk".into(), output.to_vec());
    files.insert("adam.bpk".into(), adam.to_vec());
    let state = State {
        frozen,
        model,
        opt,
        forward: recurrent,
        source,
        summary: summary.clone(),
    };
    Ok((state, files, summary))
}

fn payload<'a>(files: &'a Files, key: &str) -> Result<&'a [u8]> {
    files
        .get(key)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing {key}"))
}

// Every caller first authenticates all prefix bytes against external pins.
// The live stream on return is the exact pair that reproduced the archive.
pub(super) fn restore(
    registry: &Registry,
    grant: &Grant,
    files: &Files,
    summary: &Summary,
    previous: Option<&Summary>,
) -> Result<State> {
    let scope = Scope::new(registry, grant)?;
    summary.check(grant, previous)?;
    let start = usage();
    let w = &summary.window;
    let step = grant.step;
    let rows = payload(files, "rows.json")?;
    let seal: Source = decode(payload(files, "source.json")?)?;
    seal.check(&scope, summary, rows)?;
    if files.len() != w.originals.len() + 5 || w.originals != originals(step, files)? {
        return Err("training evidence set".into());
    }
    let device = &Device::flex().autodiff();
    let raw = payload(files, "forward.json")?;
    let recurrent = forward(raw, step.end(), device)?;
    let frame = Frame::capture(&recurrent.save());
    if sha(raw) != w.forward
        || w.pool_history != pool_history(step, previous, &w.inputs, &w.before, &frame)?
    {
        return Err("forward digest or pool history".into());
    }
    let seed = packs::seeded(device)?;
    if previous.is_none() && seed.weights != w.before {
        return Err("different initial seed".into());
    }
    // Check against known shapes before trusting any externally given
    // per-path summaries or using their dimensions as tensor sizes.
    let (model, opt) = packs::load(
        &seed,
        step,
        &summary.ids,
        &w.after,
        &w.moments,
        payload(files, "model.bpk")?,
        payload(files, "adam.bpk")?,
    )?;
    if w.changed != packs::changes(step, &w.before, &w.after)? {
        return Err("update history".into());
    }
    let source = stream::reconstruct(&scope, step, &w.position, rows, &w.teachers, files)?;
    check_usage(start, step, false)?;
    Ok(State {
        frozen: model.valid(),
        model,
        opt,
        forward: recurrent,
        source,
        summary: summary.clone(),
    })
}
