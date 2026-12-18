use crate::*;
pub mod single_request;
use emo_training_data::{Action, Kind, Notice, Observation, Promise, Spec, Stream};
use serde_json::Value;
use std::collections::VecDeque;

pub const SEED: u64 = 713;
pub const ARCHIVE: &[u8] = include_bytes!("../fixtures/workspace-r4.json");
pub const RECEIPT: &[u8] = include_bytes!("../fixtures/receipt-r3.json");
pub const RECEIPT_SHA: &str = "47c22457e04f7eb03b22b27dc09ffdb85d5bc9cc7bb87c4eb798f2b1f45ccac7";
pub const ARCHIVE_SHA: &str = "d9d5164f33bbff48320849d430fc0082b4f1392b2ffee6750bb46fa3ac564f93";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    kind: Kind,
    history: u32,
    tick: u64,
    previous: String,
    queue: EventQueue,
    recall: VecDeque<Memory>,
    action: Option<Action>,
    since: u64,
    previous_body: Option<f32>,
    action_effects: [(f64, u32); 6],
}
impl History {
    pub(crate) fn native_validation(rules: &str, seed: u64) -> Self {
        let mut h = Self::new(0);
        h.previous = digest(&("native_c040_validation.v1", rules, seed));
        h
    }
    pub fn new(history: u32) -> Self {
        Self {
            kind: Kind::Short,
            history,
            tick: 0,
            previous: digest(&(emo_training_data::FORMAT, history, SEED, "short")),
            queue: EventQueue::default(),
            recall: VecDeque::new(),
            action: None,
            since: 0,
            previous_body: None,
            action_effects: [(0., 0); 6],
        }
    }
    pub fn observe(&mut self, tick: u64, now: u64, o: &Observation) -> Result<Verified> {
        if tick != self.tick + 1 || now != tick * 100 {
            return Err("nonconsecutive observation".into());
        }
        let source = digest(&(&self.previous, tick, now, o));
        let fraction = |v: Option<u16>| v.map(|n| f32::from(n) / 1000.);
        let nutrition = fraction(o.nutrition);
        let fatigue = fraction(o.fatigue);
        let progress = fraction(o.project_progress);
        let delta = nutrition.zip(self.previous_body).map(|(n, p)| n - p);
        let mut events = Vec::new();
        let mut add = |kind: &str, target: Option<Target>, change: Option<f32>, urgent| {
            events.push(Event {
                id: format!("{source}/{}", events.len()),
                source: source.clone(),
                kind: kind.into(),
                target,
                resource_delta: change,
                confidence: None,
                time_ms: now,
                origin: Origin::Simulated,
                relevance: None,
                urgent,
            });
        };
        if let Some(n) = nutrition {
            add(
                if n < 0.15 {
                    "body_emergency"
                } else {
                    "body_observed"
                },
                Some(Target::SelfBody),
                delta,
                n < 0.15,
            );
        }
        if progress.is_some() {
            add("work_progress", Some(Target::Project), None, false);
        }
        if let Some(p) = o.observed_promise_event {
            add(
                match p {
                    Promise::Awaiting => "promise_awaiting",
                    Promise::Kept => "promise_kept",
                    Promise::Missed => "promise_missed",
                },
                Some(Target::Person),
                None,
                false,
            );
        }
        if o.partner_response.is_some() {
            add("partner_reply", Some(Target::Person), None, false);
        }
        if o.receipt.is_some() {
            // The source establishes receipt and action, not an external target identity.
            add("task_receipt", None, None, false);
        }
        if let Some(n) = o.notice {
            let (kind, target) = match n {
                Notice::HeardRiver => ("heard_notice", Target::River),
                Notice::HeardHouse => ("heard_notice", Target::House),
                Notice::SawRiver => ("saw_notice", Target::River),
                Notice::SawHouse => ("saw_notice", Target::House),
            };
            add(kind, Some(target), None, false);
        }
        let selected = self.queue.advance(events, now)?;
        // This source alone mints IDs from the strictly advancing observation chain.
        // Future rows cannot redeliver an admitted ID. Keep generic queue dedup intact.
        for event in &selected {
            self.queue.seen.remove(&event.id);
        }
        let mut body = [None; 16];
        body[0] = nutrition;
        body[7] = fatigue;
        if nutrition.is_some() || fatigue.is_some() {
            body[15] = Some(0.);
        }
        let mut goals = [[None; 4]; 8];
        goals[7][1] = progress;
        goals[5][1] = match o.known_promise {
            Some(Promise::Kept) => Some(1.),
            Some(Promise::Missed) => Some(0.),
            _ => None,
        };
        if self.action != Some(o.action) {
            self.action = Some(o.action);
            self.since = now;
        }
        let mut action = [None; 16];
        action[..9].fill(Some(0.));
        let action_index = match o.action {
            Action::Work => 0,
            Action::Cooperate => 1,
            Action::Ask => 2,
            Action::Explore => 3,
            Action::Eat => 4,
            Action::Rest => 5,
        };
        action[action_index] = Some(1.);
        action[9] = Some((now - self.since) as f32);
        action[14] = o.receipt.map(f32::from);
        let (sum, count) = self.action_effects[action_index];
        if count > 0 {
            action[11] = Some((sum / f64::from(count)) as f32);
        }
        if o.receipt == Some(true)
            && let Some(change) = delta
        {
            self.action_effects[action_index] = (sum + f64::from(change), count + 1);
        }
        goals[5][0] = o.known_promise.map(|p| f32::from(p == Promise::Awaiting));
        let contents = [
            Content::Events(selected),
            Content::Body(body),
            Content::Goals(goals),
            Content::Recall(self.recall.iter().cloned().collect()),
            Content::Action(action),
        ];
        let slots = contents
            .into_iter()
            .map(|content| {
                let role = content.block();
                let source_ref = digest(&(&source, role, &content));
                let origin = if role == 3 {
                    Origin::Recalled
                } else {
                    Origin::Simulated
                };
                Slot {
                    id: role as u8,
                    pass: 1,
                    prediction_use: Some(digest(&("prediction", &source_ref))),
                    attention_use: (role <= 1).then(|| digest(&("attention", &source_ref))),
                    original_ms: now,
                    source_ref,
                    origin,
                    content,
                }
            })
            .collect();
        if [nutrition, fatigue, progress].iter().any(Option::is_some) {
            self.recall.push_front(Memory {
                source: source.clone(),
                time_ms: Some(now),
                original_origin: Origin::Simulated,
                nutrition,
                fatigue,
                progress,
                signed_delta: delta,
            });
            self.recall.truncate(8);
        }
        self.previous_body = nutrition;
        self.previous = source.clone();
        self.tick = tick;
        Ok(Verified(Snapshot {
            profile_sha256: sha(PROFILE),
            source: match self.kind {
                Kind::Short => SourceKey::C040 {
                    history: self.history,
                    tick,
                },
                Kind::Long => SourceKey::C040Long {
                    history: self.history,
                    tick,
                },
            },
            source_digest: source,
            sim_ms: now,
            slots,
            pending: self.queue.pending().to_vec(),
        }))
    }
}
pub fn at(history: u32, tick: u64) -> Result<Verified> {
    let spec = Spec::standard(Kind::Short, history, SEED);
    if tick == 0 || tick > spec.ticks {
        return Err("tick outside short history".into());
    }
    let mut state = History::new(history);
    for row in Stream::new(spec)?.take(tick as usize) {
        let s = state.observe(row.tick, row.sim_ms, &row.input)?;
        if row.tick == tick {
            return Ok(s);
        }
    }
    Err("missing tick".into())
}
fn string(v: &Value) -> Result<String> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| "missing source reference".into())
}
fn blob<'a>(frame: &'a Value, key: &Value) -> Result<&'a Value> {
    let k = string(key)?;
    let v = frame["blobs"].get(&k).ok_or("missing source blob")?;
    if digest(v) != k {
        return Err("invalid source blob hash".into());
    }
    Ok(v)
}
pub fn workspace() -> Result<Verified> {
    if sha(ARCHIVE) != ARCHIVE_SHA || sha(RECEIPT) != RECEIPT_SHA {
        return Err("workspace source digest mismatch".into());
    }
    let root: Value = serde_json::from_slice(ARCHIVE).map_err(|e| e.to_string())?;
    let f = &root["frame"];
    let pass = &f["passes"][1];
    let now = f["source"]["sim_ms"].as_u64().ok_or("source clock")?;
    let upstream = |consumer: &str, slot: &Value| -> Result<String> {
        let u = pass["uses"]
            .as_array()
            .and_then(|us| us.iter().find(|u| u["consumer"] == consumer))
            .ok_or("missing consumer")?;
        if !slot["available_to"]
            .as_array()
            .is_some_and(|a| a.iter().any(|r| r == consumer))
            || !u["input_slots"]
                .as_array()
                .is_some_and(|a| a.contains(&slot["id"]))
        {
            return Err("unauthorized workspace input".into());
        }
        let input = blob(f, &u["input_digest"])?;
        blob(f, &u["output_ref"])?;
        if !input["slots"]
            .as_array()
            .is_some_and(|a| a.contains(&serde_json::json!([slot["id"], slot["content_ref"]])))
        {
            return Err("input evidence excludes slot".into());
        }
        string(&u["input_digest"])
    };
    let body = &pass["slots"][0];
    let b = blob(f, &body["content_ref"])?;
    let mut values = [None; 16];
    values[4] = Some(b["body"]["energy"].as_u64().ok_or("body energy")? as f32 / 1000.);
    values[14] = Some(body["confidence_milli"].as_u64().ok_or("confidence")? as f32 / 1000.);
    values[15] = Some((now - body["source_time_ms"].as_u64().ok_or("source clock")?) as f32);
    let rec = &pass["slots"][2];
    let r = &blob(f, &rec["content_ref"])?["episode"];
    let receipt: Value = serde_json::from_slice(RECEIPT).map_err(|e| e.to_string())?;
    let accepted = &receipt["inputs"][0];
    if receipt["frame_sha256"] != r["receipt_frame"]
        || receipt["snapshot"]["phase"] != "settled"
        || receipt["snapshot"]["mode"] != "REFERENCE_ONLY"
        || accepted["id"] != r["accepted_result_event"]
        || accepted["value"]["intent"]["selected"] != r["action"]
        || accepted["value"]["after"]["energy"]
            .as_i64()
            .zip(accepted["value"]["intent"]["observation"]["energy"].as_i64())
            .map(|(n, p)| n - p)
            != r["delta"].as_i64()
    {
        return Err("recalled event does not match the accepted source receipt".into());
    }
    let original_ms = receipt["snapshot"]["sim_ms"]
        .as_u64()
        .filter(|t| *t < now)
        .ok_or("invalid receipt time")?;
    let m = Memory {
        source: string(&r["receipt_frame"])?,
        time_ms: Some(original_ms),
        original_origin: Origin::Observed,
        nutrition: None,
        fatigue: None,
        progress: None,
        signed_delta: Some(r["delta"].as_i64().ok_or("episode delta")? as f32 / 1000.),
    };
    let slots = vec![
        Slot {
            id: 0,
            pass: 2,
            source_ref: string(&body["content_ref"])?,
            original_ms: now,
            origin: Origin::Observed,
            content: Content::Body(values),
            prediction_use: Some(upstream("prediction", body)?),
            attention_use: Some(upstream("perception", body)?),
        },
        Slot {
            id: 2,
            pass: 2,
            source_ref: string(&rec["content_ref"])?,
            original_ms: now,
            origin: Origin::Recalled,
            content: Content::Recall(vec![m]),
            prediction_use: Some(upstream("prediction", rec)?),
            attention_use: None,
        },
    ];
    Ok(Verified(Snapshot {
        profile_sha256: sha(PROFILE),
        source: SourceKey::WorkspaceReferenceR4,
        source_digest: ARCHIVE_SHA.into(),
        sim_ms: now,
        slots,
        pending: vec![],
    }))
}

/// Cursor over one standard C-040 source. Its lookahead labels stay in Row,
/// while the verified adapter sees only the present observation.
pub struct CycleStream {
    stream: Stream,
    history: History,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CursorRecord {
    format: String,
    stream: Vec<u8>,
    history: History,
}
fn bounded_history(spec: Spec) -> Result<History> {
    let eligible = match spec.kind {
        Kind::Short => matches!(spec.history, 11 | 12 | 23),
        Kind::Long => matches!(spec.history, 3 | 16 | 18 | 28),
    };
    if !eligible || spec != Spec::standard(spec.kind, spec.history, 420771) {
        return Err("unsupported bounded study history".into());
    }
    let mut history = History::new(spec.history);
    history.kind = spec.kind;
    history.previous = digest(&("bounded-resident-source-v1", spec));
    Ok(history)
}

fn encode_present(
    history: &mut History,
    spec: Spec,
    tick: u64,
    observation: &Observation,
) -> Result<Verified> {
    let mut snapshot = history.observe(tick, tick * emo_training_data::STEP_MS, observation)?;
    if spec == campaign_validation_spec_v1() {
        snapshot.0.source = SourceKey::C040CampaignValidationV1 { tick };
    } else if spec.dataset_seed != SEED {
        snapshot.0.source = SourceKey::C040BoundedStudy {
            kind: spec.kind,
            history: spec.history,
            seed: spec.dataset_seed,
            tick,
        };
    }
    Ok(snapshot)
}

/// Genuine bounded-study history. A caller can fork the world at the last
/// observed tick; no future/outcome channel participates in encoding.
pub struct BoundedPrefix {
    history: History,
    spec: Spec,
    world: emo_training_data::ObservedWorld,
}
impl BoundedPrefix {
    pub fn new(spec: Spec) -> Result<Self> {
        Ok(Self {
            history: bounded_history(spec)?,
            spec,
            world: emo_training_data::ObservedWorld::new(spec)?,
        })
    }
    pub fn world(&self) -> &emo_training_data::ObservedWorld {
        &self.world
    }
    pub fn advance(&mut self) -> Result<(Observation, Verified)> {
        let input = self.world.advance(None).ok_or("bounded source exhausted")?;
        let source = encode_present(&mut self.history, self.spec, self.world.tick(), &input)?;
        Ok((input, source))
    }
}

pub fn campaign_validation_spec_v1() -> Spec {
    Spec::standard(Kind::Long, 8, 930829)
}
impl CycleStream {
    pub fn new(spec: Spec) -> Result<Self> {
        if spec != Spec::standard(spec.kind, spec.history, SEED) {
            return Err("standard seed/duration required".into());
        }
        let mut history = History::new(spec.history);
        history.kind = spec.kind;
        if spec.kind == Kind::Long {
            history.previous = digest(&(emo_training_data::FORMAT, spec.history, SEED, "long"));
        }
        Ok(Self {
            stream: Stream::new(spec)?,
            history,
        })
    }
    pub fn bounded_study(spec: Spec) -> Result<Self> {
        Ok(Self {
            stream: Stream::new(spec)?,
            history: bounded_history(spec)?,
        })
    }
    /// Fixed held-out simulation. The training API cannot use or restore this source.
    pub fn campaign_validation_v1(
        spec: Spec,
    ) -> Result<impl Iterator<Item = Result<(emo_training_data::Row, Verified)>>> {
        if spec != campaign_validation_spec_v1()
            || spec.split() != emo_training_data::Split::Validation
        {
            return Err("unregistered campaign validation source".into());
        }
        let mut history = History::new(spec.history);
        history.kind = spec.kind;
        history.previous = digest(&("c040-campaign-32-validation-v1", spec));
        Ok(Self {
            stream: Stream::new(spec)?,
            history,
        })
    }
    pub fn spec(&self) -> Spec {
        self.stream.spec()
    }
    pub fn consumed(&self) -> u64 {
        self.stream.consumed()
    }
    pub fn snapshot(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&serde_json::json!({"format":if self.spec().dataset_seed==SEED {"emo.c040-cycle-cursor.v1"}else{"emo.bounded-cycle-cursor.v1"},"stream":self.stream.checkpoint()?,"history":&self.history})).map_err(|e|e.to_string())
    }
    pub fn restore(bytes: &[u8]) -> Result<Self> {
        Self::restore_variant(bytes, false)
    }
    pub fn restore_bounded(bytes: &[u8]) -> Result<Self> {
        Self::restore_variant(bytes, true)
    }
    fn restore_variant(bytes: &[u8], bounded: bool) -> Result<Self> {
        let rec: CursorRecord = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let stream = Stream::restore(&rec.stream)?;
        let h = rec.history;
        let spec = stream.spec();
        if rec.format
            != (if bounded {
                "emo.bounded-cycle-cursor.v1"
            } else {
                "emo.c040-cycle-cursor.v1"
            })
            || spec != Spec::standard(spec.kind, spec.history, if bounded { 420771 } else { SEED })
            || h.kind != spec.kind
            || h.history != spec.history
            || h.tick != stream.consumed()
            || h.recall.len() > 8
            || !h.queue.pending().is_empty()
            || !h.queue.seen.is_empty()
            || h.queue.last_ms != (h.tick > 0).then_some(h.tick * 100)
            || h.previous.len() != 64
            || h.since > h.tick * 100
            || h.action_effects.iter().any(|(sum, n)| {
                !sum.is_finite() || sum.abs() > f64::from(*n) || u64::from(*n) > h.tick
            })
        {
            return Err("source cursor/clock mismatch".into());
        }
        // Every yielded Snapshot is source-verified, including after import of
        // a caller-supplied cursor. Reconstruct the finite standard prefix
        // to authenticate both observed history and the independent teacher RNGs.
        let mut canonical = if bounded {
            Self::bounded_study(spec)?
        } else {
            Self::new(spec)?
        };
        for _ in 0..stream.consumed() {
            canonical.next().ok_or("missing canonical cycle")??;
        }
        if digest(&canonical.history) != digest(&h)
            || canonical.stream.checkpoint()? != stream.checkpoint()?
        {
            return Err("source cursor differs from its causal history".into());
        }
        Ok(canonical)
    }
}
impl Iterator for CycleStream {
    type Item = Result<(emo_training_data::Row, Verified)>;
    fn next(&mut self) -> Option<Self::Item> {
        let row = self.stream.next()?;
        Some(
            encode_present(&mut self.history, self.stream.spec(), row.tick, &row.input)
                .map(|source| (row, source)),
        )
    }
}
pub fn at_long(history: u32, tick: u64) -> Result<Verified> {
    let spec = Spec::standard(Kind::Long, history, SEED);
    if tick == 0 || tick > spec.ticks {
        return Err("outside long source".into());
    }
    let mut rows = CycleStream::new(spec)?;
    rows.nth(tick as usize - 1)
        .ok_or("missing tick")?
        .map(|(_, frame)| frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_and_missing_receipts_and_replies_stay_distinct() {
        let mut h = History::new(71);
        let mut rejected = false;
        let mut declined = false;
        for row in Stream::new(Spec::standard(Kind::Short, 71, SEED)).unwrap() {
            let frame = h.observe(row.tick, row.sim_ms, &row.input).unwrap();
            let Content::Events(events) = &frame.0.slots[0].content else {
                panic!("events")
            };
            let receipt = events.iter().find(|e| e.kind == "task_receipt");
            assert_eq!(receipt.is_some(), row.input.receipt.is_some());
            assert!(receipt.is_none_or(|e| e.target.is_none()));
            assert_eq!(
                events.iter().any(|e| e.kind == "partner_reply"),
                row.input.partner_response.is_some()
            );
            let Content::Action(a) = &frame.0.slots[4].content else {
                panic!("action")
            };
            assert_eq!(a[14], row.input.receipt.map(f32::from));
            rejected |= row.input.receipt == Some(false);
            declined |= row.input.partner_response == Some(false);
            if declined && rejected {
                break;
            }
        }
        assert!(rejected && declined);
    }
}

#[cfg(test)]
mod resident_tests {
    use super::*;
    use crate::model::{Encoder, Mode};
    use burn::tensor::Device;
    #[test]
    fn current_receipt_cannot_copy_its_own_reconstruction_label() {
        let spec = Spec::standard(Kind::Short, 71, SEED);
        let mut rows = Stream::new(spec).unwrap();
        let mut left = History::new(71);
        let mut right = History::new(71);
        let first = rows.next().unwrap();
        left.observe(first.tick, first.sim_ms, &first.input)
            .unwrap();
        right
            .observe(first.tick, first.sim_ms, &first.input)
            .unwrap();
        let row = rows.next().unwrap();
        let mut present = row.input.clone();
        present.receipt = Some(false);
        let mut missing = row.input;
        missing.receipt = None;
        let a = left.observe(row.tick, row.sim_ms, &present).unwrap();
        let b = right.observe(row.tick, row.sim_ms, &missing).unwrap();
        let d = Device::flex();
        let m = Encoder::new(&d);
        let vector = |s: &Verified, mode| {
            m.encode(s, mode, &d)
                .unwrap()
                .vector()
                .into_data()
                .try_to_vec::<f32>()
                .unwrap()
        };
        assert_ne!(vector(&a, Mode::Full), vector(&b, Mode::Full));
        assert_eq!(
            vector(&a, Mode::MaskCurrentReceipt),
            vector(&b, Mode::MaskCurrentReceipt)
        );
        assert_eq!(&vector(&a, Mode::MaskCurrentReceipt)[508..510], &[0., 0.]);
    }
    #[test]
    fn cursor_restores_the_same_long_sources_across_slow_boundary() {
        let mut rows = CycleStream::new(Spec::standard(Kind::Long, 7, SEED)).unwrap();
        for _ in 0..599 {
            rows.next().unwrap().unwrap();
        }
        let bytes = rows.snapshot().unwrap();
        assert!(bytes.len() < 50_000);
        let mut forged: Value = serde_json::from_slice(&bytes).unwrap();
        forged["history"]["recall"][0]["nutrition"] = serde_json::json!(0.123456);
        assert!(CycleStream::restore(&serde_json::to_vec(&forged).unwrap()).is_err());
        let mut restored = CycleStream::restore(&bytes).unwrap();
        for _ in 0..4 {
            let (ra, a) = rows.next().unwrap().unwrap();
            let (rb, b) = restored.next().unwrap().unwrap();
            assert_eq!(ra, rb);
            assert_eq!(a.snapshot(), b.snapshot());
        }
    }
}

#[cfg(test)]
mod prospective_tests {
    use super::*;
    #[test]
    fn observed_only_prefix_matches_existing_bounded_source_at_each_clock_boundary() {
        let spec = Spec::standard(Kind::Long, 18, 420771);
        let mut old = CycleStream::bounded_study(spec).unwrap();
        let mut present = BoundedPrefix::new(spec).unwrap();
        for tick in 1..=600 {
            let (row, a) = old.next().unwrap().unwrap();
            let (o, b) = present.advance().unwrap();
            assert_eq!(row.tick, tick);
            assert_eq!(row.input, o);
            assert_eq!(a.snapshot(), b.snapshot());
            assert_eq!(present.world().tick(), tick);
        }
    }
}

#[cfg(test)]
mod campaign_origin_tests {
    use super::*;
    #[test]
    fn campaign_validation_and_source_seek_require_the_exact_registration() {
        let spec = campaign_validation_spec_v1();
        assert!(CycleStream::new(spec).is_err());
        for other in [
            Spec::standard(Kind::Short, 8, 930829),
            Spec::standard(Kind::Long, 8, 713),
            Spec::standard(Kind::Long, 9, 930829),
            Spec {
                ticks: spec.ticks - 1,
                ..spec
            },
        ] {
            assert!(CycleStream::campaign_validation_v1(other).is_err());
        }
        let (_, verified) = CycleStream::campaign_validation_v1(spec)
            .unwrap()
            .nth(9)
            .unwrap()
            .unwrap();
        let mut saved = verified.snapshot().clone();
        assert!(crate::verify(&saved).is_ok());
        for tick in [0, 9, spec.ticks + 1] {
            saved.source = SourceKey::C040CampaignValidationV1 { tick };
            assert!(crate::verify(&saved).is_err());
        }
    }
}
