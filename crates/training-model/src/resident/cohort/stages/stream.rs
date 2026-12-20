//! The observation callback completes before the teacher cursor advances.
//! Restoration walks both canonical streams without a feature projection.
use super::super::{
    DATA_SEED, Entry, GENERATION, Rows, Sample, audit::Input, contract::Purpose, evidence,
    input::History, stream::Cursor,
};
use super::{Grant, Registry, Result, Step, encode, hash, sha};
use crate::{Profile, RATES, training};
use burn::{
    nn::Linear,
    tensor::{Device, Tensor},
};
use emo_training_data::{HORIZONS, Kind, Row, STEP_MS, Split};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) const T: u64 = 216000;
const ROSTER: &str = "sha256:8a2e60af870d8a60db32b409d9cad9bb380907e4e23e67218d67a4a2e65fc794";
const INPUT: &str = "sha256:414221a90a6273fab7a35d0f1f80da4fd4aacb5615e2c122ddd084faccff1de8";
pub(super) const SAMPLE_AT: [u64; 17] = [
    1, 10, 199, 200, 201, 399, 400, 590, 599, 600, 601, 1199, 1200, 1201, 6000, 215990, T,
];

pub(super) fn group(step: Step) -> usize {
    match step {
        Step::Fast1 | Step::Fast => 0,
        Step::Mid => 1,
        Step::Slow => 2,
    }
}

pub(super) fn due(t: u64) -> [u64; 3] {
    RATES.map(|n| t / n as u64)
}

pub(super) fn hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|s| hex(s, 64))
}

fn authorized(registry: &Registry, entry: &Entry) -> Result<()> {
    if registry.digest() != ROSTER
        || registry.input_schema_digest() != INPUT
        || entry != registry.entry(Kind::Long, 0)?
        || entry.split != Split::Train
        || entry.family != 0
        || entry.seed != DATA_SEED
        || entry.generation != GENERATION
        || entry.ticks != T
        || entry.rule.is_none()
    {
        return Err("stages require canonical Train Long 0".into());
    }
    Ok(())
}

// Only the validated publication plan can construct a Grant. No public
// entry, Survey ticket, Row or checkpoint can be exchanged for this pair.
pub(super) struct Scope<'a> {
    registry: &'a Registry,
    entry: &'a Entry,
}

impl<'a> Scope<'a> {
    pub(super) fn new(registry: &'a Registry, grant: &Grant) -> Result<Self> {
        if !hex(&grant.run, 32) || !digest(&grant.binding) {
            return Err("invalid run grant".into());
        }
        let entry = registry.entry(Kind::Long, 0)?;
        authorized(registry, entry)?;
        Ok(Self { registry, entry })
    }

    pub(super) fn observe(&self) -> Result<Cursor> {
        Cursor::open(self.registry.issue(self.entry, Purpose::Observe)?)
    }

    pub(super) fn fresh(&self) -> Result<Pair> {
        Ok(Pair {
            observe: self.observe()?,
            rows: self.registry.rows(self.entry)?,
            chain: String::new(),
        })
    }
}

pub(super) struct Pair {
    observe: Cursor,
    rows: Rows,
    chain: String,
}

pub(super) struct Projected {
    pub input: Input,
    pub tensor: Tensor<2>,
    pub raw: Value,
}

pub(super) fn project(
    history: &History,
    sample: &Sample,
    encoder: &Linear,
    device: &Device,
) -> Result<Projected> {
    let (input, tensor) = history.project(sample, history.slots(sample)?, encoder, device)?;
    if input.sample != *sample
        || tensor.dims() != [1, 512]
        || tensor.is_autodiff() != device.is_autodiff()
    {
        return Err("projection clock, device or width".into());
    }
    let raw = evidence::input(&input, history)?;
    Ok(Projected { input, tensor, raw })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Position {
    pub tick: u64,
    pub next: Option<u64>,
    pub chain: String,
    pub observe_state: String,
    pub ahead: [u64; 5],
    pub rows_pin: String,
}

impl Position {
    pub(super) fn check(&self, scope: &Scope<'_>, step: Step, raw: &[u8]) -> Result<()> {
        let t = step.end();
        if self.tick != t || self.next != (t < T).then_some(t + 1) || self.ahead != positions(t) {
            return Err("source clocks".into());
        }
        if !digest(&self.chain) || !digest(&self.observe_state) || self.rows_pin != sha(raw) {
            return Err("source fingerprints".into());
        }
        let ticket = scope.registry.issue(scope.entry, Purpose::Survey)?;
        let v: Value = super::decode(raw)?;
        let state = v["state"]
            .as_str()
            .filter(|s| digest(s))
            .ok_or("teacher state")?;
        let consumed: Option<(u64, String)> = None;
        let binding = hash(&(
            "cohort.progress.v1.survey",
            &ticket,
            t,
            &self.chain,
            state,
            &consumed,
        ))?;
        // Fail at the source boundary, before opening the paired worlds,
        // even if a copy of the checkpoint was given a new outer hash.
        let expected = json!({
            "id":format!("normal-{}-{t}",scope.entry.id), "generation":GENERATION,
            "version":1, "scope":super::super::SOFTWARE, "method":"reconstruct-normal",
            "role":Purpose::Survey, "registry":ROSTER, "parent":scope.entry,
            "tick":t,"sim_ms":t*STEP_MS,"limit":T,"ahead":self.ahead,
            "chain":self.chain, "state":state, "consumed":consumed, "binding":binding,
        });
        if expected != v {
            return Err("row position".into());
        }
        Ok(())
    }
}

fn positions(t: u64) -> [u64; 5] {
    HORIZONS.map(|h| (t + h).min(T))
}

fn matching(t: u64, sample: &Sample, paired: &Sample, row: &Row) -> Result<()> {
    if !(1..=T).contains(&t)
        || sample != paired
        || sample.tick != t
        || row.tick != t
        || row.input != sample.obs
        || row.sim_ms != t * STEP_MS
        || row.mid_update != t.is_multiple_of(10)
        || row.slow_update != t.is_multiple_of(600)
        || row.future.iter().zip(HORIZONS).any(|(target, h)| {
            target.offset_ticks != h || target.observed.is_some() != (t + h <= T)
        })
    {
        return Err("observation, group or horizon skew".into());
    }
    Ok(())
}

impl Pair {
    pub(super) fn next<V>(
        &mut self,
        t: u64,
        read: impl FnOnce(&History, &Sample) -> Result<V>,
    ) -> Result<(Row, V)> {
        if self.observe.tick() + 1 != t {
            return Err("out of order source".into());
        }
        let (sample, None, value) = self.observe.advance(read)?.ok_or("end of observations")?
        else {
            return Err("labeled observation cursor".into());
        };
        let (paired, row) = self.rows.read()?.ok_or("end of labels")?;
        matching(t, &sample, &paired, &row)?;
        self.chain = sample.chain;
        Ok((row, value))
    }

    pub(super) fn position(&self) -> Result<(Position, Vec<u8>)> {
        let tick = self.observe.tick();
        let (raw, rows_pin) = self.rows.checkpoint()?;
        let p = Position {
            tick,
            next: (tick < T).then_some(tick + 1),
            chain: self.chain.clone(),
            observe_state: self.observe.state()?,
            ahead: positions(tick),
            rows_pin,
        };
        Ok((p, raw))
    }
}

// A sequence is SHA-256(domain || LE64(first) || (LE64(len) || bytes)*
//                       || LE64(count)). Every domain here is versioned.
pub(super) struct Sequence {
    first: u64,
    count: u64,
    hasher: Sha256,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Span {
    pub first: u64,
    pub count: u64,
    pub sha256: String,
}

impl Sequence {
    pub(super) fn new(domain: &'static str, first: u64) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"emo.c040.cohort.stages.v1/");
        hasher.update(domain.as_bytes());
        hasher.update(first.to_le_bytes());
        Self {
            first,
            count: 0,
            hasher,
        }
    }
    pub(super) fn push(&mut self, tick: u64, raw: &[u8]) -> Result<()> {
        if self.first + self.count != tick || raw.is_empty() {
            return Err("invalid evidence sequence".into());
        }
        self.hasher.update((raw.len() as u64).to_le_bytes());
        self.hasher.update(raw);
        self.count += 1;
        Ok(())
    }
    pub(super) fn span(&self) -> Span {
        let mut h = self.hasher.clone();
        h.update(self.count.to_le_bytes());
        Span {
            first: self.first,
            count: self.count,
            sha256: format!("sha256:{:x}", h.finalize()),
        }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Support {
    pub groups: [u64; 3],
    pub raw_endpoints: [usize; 5],
    pub active_endpoints: [usize; 5],
    pub observed: [[usize; 6]; 5],
    pub latent_issued: usize,
    pub latent_arrived: usize,
    pub denominators: [usize; 6],
}

impl Support {
    fn add(&mut self, step: Step, row: &Row, targets: &[Option<f32>; 30]) -> Result<()> {
        let t = row.tick;
        if !(step.first()..=step.end()).contains(&t)
            || targets.iter().flatten().any(|x| !(0.0..=1.0).contains(x))
        {
            return Err("target or window range".into());
        }
        for (count, due) in self
            .groups
            .iter_mut()
            .zip([true, row.mid_update, row.slow_update])
        {
            *count += u64::from(due);
        }
        let rate = RATES[group(step)] as u64;
        let active = t.is_multiple_of(rate);
        self.latent_issued += usize::from((t + 10).is_multiple_of(rate));
        for (k, target) in row.future.iter().enumerate() {
            let in_range = target.observed.is_some();
            self.raw_endpoints[k] += usize::from(in_range);
            self.active_endpoints[k] += usize::from(active && in_range);
            for (i, x) in targets[6 * k..6 * k + 6].iter().enumerate() {
                if x.is_some() {
                    if !in_range {
                        return Err("masked future target".into());
                    }
                    if active {
                        self.observed[k][i] += 1;
                        self.denominators[[0, 0, 2, 1, 1, 3][i]] += 1;
                    }
                }
            }
        }
        if active {
            let o = &row.input;
            self.denominators[4] += usize::from(o.receipt.is_some());
            if t >= step.first() + 10 {
                self.latent_arrived += 1;
                if o.nutrition.or(o.fatigue).or(o.project_progress).is_some() {
                    self.denominators[5] += 2048;
                }
            }
        }
        Ok(())
    }

    pub(super) fn check(&self, step: Step) -> Result<()> {
        let g = group(step);
        let n = Profile::Full.windows()[g];
        let rows = n * RATES[g];
        let slow = step == Step::Slow;
        let all = if slow {
            [215990, 215950, 215700, 210000, 180000]
        } else {
            [rows; 5]
        };
        let active = if slow {
            [359, 359, 359, 350, 300]
        } else {
            [n; 5]
        };
        if self.groups != due(rows as u64)
            || self.raw_endpoints != all
            || self.active_endpoints != active
            || self.latent_issued != n
            || self.latent_arrived != [190, 599, 360][g]
            || self.observed[3..].iter().any(|h| h[0] == 0 && h[1] == 0)
        {
            return Err("group, latent or long support".into());
        }
        let mut expected = [0; 4];
        for (h, limit) in self.observed.iter().zip(active) {
            for (i, &value) in h.iter().enumerate() {
                if value > limit {
                    return Err("excess mask".into());
                }
                expected[[0, 0, 2, 1, 1, 3][i]] += value;
            }
        }
        if self.denominators[..4] != expected
            || self.denominators[4] > n
            || !self.denominators[5].is_multiple_of(2048)
            || self.denominators[5] / 2048 > self.latent_arrived
        {
            return Err("mask denominators".into());
        }
        Ok(())
    }
}

pub(super) struct Ledger {
    step: Step,
    labels: Sequence,
    support: Support,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Teachers {
    pub support: Support,
    pub labels: Span,
}

impl Ledger {
    pub(super) fn new(step: Step) -> Self {
        Self {
            step,
            labels: Sequence::new("teacher", step.first()),
            support: Support::default(),
        }
    }

    pub(super) fn add(&mut self, row: &Row) -> Result<Value> {
        let targets = training::targets(row);
        self.support.add(self.step, row, &targets)?;
        let t = row.tick;
        let rate = RATES[group(self.step)] as u64;
        let active = t.is_multiple_of(rate);
        let latent = (t >= self.step.first() + 10 && active).then_some(t.saturating_sub(10));
        let raw = json!({
            "row":row,"targets":targets.map(|x|x.map(f32::to_bits)),"active":active,
            "future_ticks":HORIZONS.map(|h|(t+h<=T).then_some(t+h)),
            "latent_prediction_for":(t+10).is_multiple_of(rate).then_some(t+10),
            "latent_from":latent,
            "latent_known":latent.is_some() && row.input.nutrition.or(row.input.fatigue).or(row.input.project_progress).is_some(),
        });
        self.labels.push(row.tick, &encode(&raw)?)?;
        Ok(raw)
    }

    pub(super) fn finish(self) -> Result<Teachers> {
        self.support.check(self.step)?;
        Ok(Teachers {
            support: self.support,
            labels: self.labels.span(),
        })
    }
}

// A retained point is comparison data only. Rebuild its observation, usage,
// event tokens and every local block without opening a projection. The
// learned block is covered by the original point and sequence receipts.
fn original_input(history: &History, s: &Sample, record: &Value) -> Result<Value> {
    use cycle_encoder::{BLOCKS, Content, model::Read};
    let slots = history.slots(s)?;
    let mut tokens = Vec::new();
    let mut reads = Vec::new();
    let mut vector = vec![0; 512];
    let now = s.tick * STEP_MS;
    for slot in &slots {
        let (role, start, width) = BLOCKS[slot.content.block()];
        match &slot.content {
            Content::Events(events) => {
                for event in events.iter().filter(|e| e.kind != "task_receipt") {
                    tokens.push(event.token(now)?.map(f32::to_bits));
                }
                if tokens.is_empty() {
                    continue;
                }
                let v = record["vector"].as_array().ok_or("expected vector")?;
                if v.len() != 512 {
                    return Err("wrong vector width".into());
                }
                for (x, bits) in vector[..width].iter_mut().zip(v) {
                    *x = bits
                        .as_u64()
                        .and_then(|b| u32::try_from(b).ok())
                        .ok_or("wrong projected bits")?;
                    if !f32::from_bits(*x).is_finite() {
                        return Err("nonfinite projection".into());
                    }
                }
            }
            Content::Recall(items) if items.is_empty() => continue,
            content => {
                for (x, v) in vector[start..start + width]
                    .iter_mut()
                    .zip(content.local(now)?)
                {
                    *x = v.to_bits();
                }
            }
        }
        reads.push(Read {
            slot_id: slot.id,
            pass: slot.pass,
            source_ref: slot.source_ref.clone(),
            role,
            authorized_input: slot.prediction_use.clone().ok_or("missing usage")?,
            content_sha256: cycle_encoder::digest(&slot.content),
        });
    }
    evidence::input(
        &Input {
            sample: s.clone(),
            slots,
            reads,
            tokens,
            vector,
        },
        history,
    )
}

// Reconstruct every transition, not just the rows in the last window. This
// is equivalent to registry.restore_rows plus replaying the Observe cursor,
// with the additional comparison of the actual labels and masks.
pub(super) fn reconstruct(
    scope: &Scope<'_>,
    step: Step,
    expected: &Position,
    raw: &[u8],
    teachers: &Teachers,
    originals: &super::engine::Files,
) -> Result<Pair> {
    let mut source = scope.fresh()?;
    let mut ledger = Ledger::new(step);
    for t in 1..=step.end() {
        let keep = t >= step.first() && SAMPLE_AT.contains(&t);
        let (row, point) = source.next(t, |h, s| Ok(keep.then(|| (h.clone(), s.clone()))))?;
        if t >= step.first() {
            let teacher = ledger.add(&row)?;
            if let Some((prior, sample)) = point {
                let bytes = originals
                    .get(&format!("train-{t}.json"))
                    .ok_or("missing training point")?;
                let v: Value = super::decode(bytes)?;
                let input = original_input(&prior, &sample, &v["input"])?;
                if &encode(&json!({"input":input,"teacher":teacher}))? != bytes {
                    return Err("recorded observation, teacher or prior differs".into());
                }
            }
        }
    }
    let (rebuilt, bytes) = source.position()?;
    if &rebuilt != expected || bytes != raw || ledger.finish()? != *teachers {
        return Err("reconstructed source or mask differs".into());
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::super::super::{Facts, Trace, stream::usage};
    use super::*;
    use emo_training_data::{Action, Forecast, Observation, Promise, Scene, Teacher};

    fn sample(t: u64) -> Sample {
        Sample {
            tick: t,
            chain: sha(b"sample"),
            facts: Facts::default(),
            audit: Trace::default(),
            obs: Observation {
                scene: Scene::Work,
                action: Action::Work,
                receipt: Some(false),
                nutrition: Some(400),
                fatigue: Some(733),
                project_progress: None,
                known_promise: Some(Promise::Kept),
                observed_promise_event: None,
                notice: None,
                last_notice: None,
                project_epoch: None,
                partner_response: None,
                task_succeeded: None,
                observed_shared_completions: 0,
                observed_replies: 3,
            },
        }
    }

    fn row(t: u64) -> Row {
        Row {
            tick: t,
            sim_ms: t * 100,
            input: sample(t).obs,
            mid_update: t.is_multiple_of(10),
            slow_update: t.is_multiple_of(600),
            future: HORIZONS.map(|offset_ticks| Forecast {
                offset_ticks,
                observed: (t + offset_ticks <= T).then_some(Teacher {
                    nutrition: Some(200),
                    fatigue: None,
                    goal_progress: Some(500),
                    promise: Some(Promise::Awaiting),
                    project_epoch: None,
                    observed_notice: None,
                    partner_observed_response: Some(false),
                    task_succeeded: None,
                    observed_receipt: Some(true),
                    shared_completions: 8,
                }),
            }),
        }
    }

    #[test]
    fn grant_rejects_every_other_allocation_and_modified_identity_before_use() {
        let (raw, pin) = Registry::manifest().unwrap();
        let registry = Registry::open(&raw, &pin).unwrap();
        let before = usage();
        let entries = registry.entries();
        assert_eq!(entries.len(), 1040);
        for entry in entries {
            let only = entry.kind == Kind::Long && entry.history == 0;
            assert_eq!(authorized(&registry, entry).is_ok(), only);
        }
        let id = registry.entry(Kind::Long, 0).unwrap();
        for i in 0..6 {
            let mut changed = id.clone();
            match i {
                0 => changed.seed += 1,
                1 => changed.generation = "old".into(),
                2 => changed.split = Split::Test,
                3 => changed.ticks -= 1,
                4 => changed.family = 3,
                _ => changed.rule = None,
            }
            assert!(authorized(&registry, &changed).is_err());
        }
        let mut fake = registry.entry(Kind::Long, 32).unwrap().clone();
        fake.rule = id.rule;
        fake.split = Split::Train;
        assert!(authorized(&registry, &fake).is_err());
        let mut grant = Grant {
            run: "e".repeat(32),
            step: Step::Fast1,
            binding: sha(b"fixture"),
        };
        Scope::new(&registry, &grant).unwrap();
        grant.binding = "".into();
        assert!(Scope::new(&registry, &grant).is_err());
        grant.binding = sha(b"fixture");
        grant.run = "E".repeat(32);
        assert!(Scope::new(&registry, &grant).is_err());
        assert_eq!(before, usage());
    }

    #[test]
    fn clock_and_input_identity_bind_rows_to_both_samples_and_five_cutoffs() {
        for t in [
            1, 9, 10, 199, 200, 201, 399, 400, 589, 590, 599, 600, 601, 1199, 1200, 1201, 5999,
            6000, T,
        ]
        .into_iter()
        .chain(
            [10, 50, 300, 6000, 36000]
                .into_iter()
                .flat_map(|h| [T - h, T - h + 1]),
        ) {
            let s = sample(t);
            let r = row(t);
            matching(t, &s, &s, &r).unwrap();
            let mut other = s.clone();
            other.audit.rng_end += 1;
            assert!(matching(t, &s, &other, &r).is_err());
            let mut bad = r.clone();
            bad.input.receipt = None;
            assert!(matching(t, &s, &s, &bad).is_err());
            bad = r.clone();
            bad.mid_update = !bad.mid_update;
            assert!(matching(t, &s, &s, &bad).is_err());
            bad = r.clone();
            bad.slow_update = !bad.slow_update;
            assert!(matching(t, &s, &s, &bad).is_err());
            for (i, h) in [10, 50, 300, 6000, 36000].into_iter().enumerate() {
                assert_eq!(positions(t)[i], (t + h).min(T));
                assert_eq!(r.future[i].observed.is_some(), t <= T - h);
                bad = r.clone();
                bad.future[i].offset_ticks = 600;
                assert!(matching(t, &s, &s, &bad).is_err());
                bad = r.clone();
                bad.future[i].observed = if t <= T - h {
                    None
                } else {
                    row(1).future[0].observed.clone()
                };
                assert!(matching(t, &s, &s, &bad).is_err());
            }
        }
        for t in [0, T + 1, u64::MAX] {
            let s = sample(1);
            assert!(matching(t, &s, &s, &row(1)).is_err());
        }
    }

    #[test]
    fn slow_clock_ends_and_all_latent_queues_by_arithmetic_only() {
        let before = usage();
        for (step, arrivals, rows, origins) in [
            (Step::Fast1, 190, 200, 200),
            (Step::Fast, 190, 200, 200),
            (Step::Mid, 599, 6000, 600),
            (Step::Slow, 360, 216000, 360),
        ] {
            let mut counts = Support::default();
            let mut r = row(1);
            let target = r.future[0].observed.clone();
            for t in step.first()..=step.end() {
                r.tick = t;
                r.sim_ms = t * 100;
                r.mid_update = t.is_multiple_of(10);
                r.slow_update = t.is_multiple_of(600);
                for f in &mut r.future {
                    f.observed = if t + f.offset_ticks <= 216000 {
                        target.clone()
                    } else {
                        None
                    };
                }
                counts.add(step, &r, &training::targets(&r)).unwrap();
                if step == Step::Slow && matches!(t, 589 | 590 | 599 | 600 | 215990 | T) {
                    assert_eq!(counts.latent_issued, (t as usize + 10) / 600);
                    assert_eq!(counts.latent_arrived, t as usize / 600);
                }
                if step == Step::Fast && t == 210 {
                    assert_eq!(counts.latent_arrived, 0);
                }
            }
            counts.check(step).unwrap();
            assert_eq!(counts.groups[0], rows);
            assert_eq!(counts.latent_arrived, arrivals);
            let supported = if step == Step::Slow {
                359 + 359 + 359 + 350 + 300
            } else {
                origins * 5
            };
            assert_eq!(
                counts.denominators,
                [supported, 0, supported, supported, origins, arrivals * 2048]
            );
        }
        assert_eq!(before, usage());
    }

    #[test]
    fn absent_receipt_awaiting_and_unobserved_outcomes_have_no_label() {
        let mut r = row(1);
        for (i, p) in [Promise::Awaiting, Promise::Kept, Promise::Missed]
            .into_iter()
            .enumerate()
        {
            r.future[i].observed.as_mut().unwrap().promise = Some(p);
        }
        r.future[1]
            .observed
            .as_mut()
            .unwrap()
            .partner_observed_response = Some(true);
        r.future[2]
            .observed
            .as_mut()
            .unwrap()
            .partner_observed_response = None;
        let y = training::targets(&r);
        assert_eq!([y[4], y[10], y[16]], [None, Some(1.), Some(0.)]);
        assert_eq!([y[5], y[11], y[17]], [Some(0.), Some(1.), None]);
        let mut support = Support::default();
        support.add(Step::Fast1, &r, &y).unwrap();
        assert_eq!(support.denominators, [5, 2, 5, 4, 1, 0]);
        r.input.receipt = None;
        support.add(Step::Fast1, &r, &y).unwrap();
        assert_eq!(support.denominators, [10, 4, 10, 8, 1, 0]);
        let mut wrong = y;
        for value in [f32::NAN, f32::INFINITY, 1.001, -0.001] {
            wrong[0] = Some(value);
            assert_eq!(
                support.add(Step::Fast1, &r, &wrong).unwrap_err(),
                "target or window range"
            );
        }
        r.future[0].observed = None;
        assert_eq!(
            support.add(Step::Fast1, &r, &y).unwrap_err(),
            "masked future target"
        );
    }

    #[test]
    fn sequence_pins_domain_order_and_record_lengths() {
        let mut a = Sequence::new("input", 201);
        let mut b = Sequence::new("input", 201);
        let mut c = Sequence::new("teacher", 201);
        assert!(a.push(200, b"x").is_err());
        a.push(201, b"xy").unwrap();
        assert!(a.push(201, b"x").is_err());
        a.push(202, b"z").unwrap();
        b.push(201, b"x").unwrap();
        b.push(202, b"yz").unwrap();
        c.push(201, b"xy").unwrap();
        c.push(202, b"z").unwrap();
        assert_ne!(a.span(), b.span());
        assert_ne!(a.span(), c.span());
    }
}
