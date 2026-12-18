//! C-030-v2 candidate encoder for bounded, causal, source-verified cycles.
pub mod experiment;
pub mod model;
pub mod native_family;
pub mod source;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub type Result<T> = std::result::Result<T, String>;
pub fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn digest<T: Serialize>(v: &T) -> String {
    sha(&serde_json::to_vec(v).expect("finite typed inputs"))
}
pub const PROFILE: &[u8] = include_bytes!("../profiles/cycle512-v1.json");
pub const VOCAB: [&str; 12] = [
    "UNKNOWN",
    "body_observed",
    "work_progress",
    "promise_awaiting",
    "promise_kept",
    "promise_missed",
    "partner_reply",
    "task_receipt",
    "heard_notice",
    "saw_notice",
    "body_emergency",
    "action_result",
];
pub const BLOCKS: [(&str, usize, usize); 5] = [
    ("events", 0, 256),
    ("body", 256, 32),
    ("goals", 288, 64),
    ("recall", 352, 128),
    ("action", 480, 32),
];
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Observed,
    Asserted,
    Predicted,
    Recalled,
    Inferred,
    Simulated,
}
impl Origin {
    fn index(&self) -> usize {
        match self {
            Self::Observed => 0,
            Self::Asserted => 1,
            Self::Predicted => 2,
            Self::Recalled => 3,
            Self::Inferred => 4,
            Self::Simulated => 5,
        }
    }
}
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub source: String,
    pub kind: String,
    pub target: Option<Target>,
    pub resource_delta: Option<f32>,
    pub confidence: Option<f32>,
    pub time_ms: u64,
    pub origin: Origin,
    pub relevance: Option<f32>,
    pub urgent: bool,
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    SelfBody,
    Person,
    River,
    House,
    Project,
}
impl Target {
    fn index(self) -> usize {
        match self {
            Self::SelfBody => 0,
            Self::Person => 1,
            Self::River => 2,
            Self::House => 3,
            Self::Project => 4,
        }
    }
}
fn pair(out: &mut [f32], i: usize, v: Option<f32>, denom: f32, lo: f32) {
    if let Some(v) = v {
        out[i] = if v.is_finite() {
            (v / denom).clamp(lo, 1.)
        } else {
            f32::NAN
        };
        out[i + 1] = 1.;
    }
}
impl Event {
    pub fn token(&self, now: u64) -> Result<[f32; 32]> {
        let age = now.checked_sub(self.time_ms).ok_or("future event")?;
        if [self.resource_delta, self.confidence, self.relevance]
            .into_iter()
            .flatten()
            .any(|v| !v.is_finite())
        {
            return Err("invalid token value".into());
        }
        let mut x = [0.; 32];
        x[VOCAB.iter().position(|v| *v == self.kind).unwrap_or(0)] = 1.;
        if let Some(t) = self.target {
            x[12 + t.index()] = 1.;
            x[17] = 1.;
        }
        pair(&mut x, 18, self.resource_delta, 1., -1.);
        pair(&mut x, 20, self.confidence, 1., 0.);
        pair(&mut x, 22, Some(age as f32), 3_600_000., 0.);
        x[24 + self.origin.index()] = 1.;
        pair(&mut x, 30, self.relevance, 1., 0.);
        Ok(x)
    }
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct EventQueue {
    pending: Vec<Event>,
    seen: BTreeMap<String, String>,
    last_ms: Option<u64>,
}
impl EventQueue {
    pub fn advance(&mut self, incoming: Vec<Event>, now: u64) -> Result<Vec<Event>> {
        if self.last_ms.is_some_and(|previous| now <= previous) {
            return Err("event queue already advanced to this time or later".into());
        }
        let mut additions = BTreeMap::new();
        for e in &incoming {
            if e.id.is_empty() || e.source.is_empty() {
                return Err("missing event or source identity".into());
            }
            e.token(now)?;
            let hash = digest(e);
            if self
                .seen
                .get(&e.id)
                .or_else(|| additions.get(&e.id))
                .is_some_and(|prior| prior != &hash)
            {
                return Err("conflicting event identity".into());
            }
            additions.insert(e.id.clone(), hash);
        }
        for e in incoming {
            if !self.seen.contains_key(&e.id) {
                self.seen.insert(e.id.clone(), additions[&e.id].clone());
                self.pending.push(e);
            }
        }
        self.last_ms = Some(now);
        self.pending.sort_by(|a, b| {
            b.urgent
                .cmp(&a.urgent)
                .then(a.time_ms.cmp(&b.time_ms))
                .then(a.id.cmp(&b.id))
        });
        Ok(self.pending.drain(..32.min(self.pending.len())).collect())
    }
    pub fn pending(&self) -> &[Event] {
        &self.pending
    }
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    pub source: String,
    pub time_ms: Option<u64>,
    pub original_origin: Origin,
    pub nutrition: Option<f32>,
    pub fatigue: Option<f32>,
    pub progress: Option<f32>,
    pub signed_delta: Option<f32>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Events(Vec<Event>),
    Body([Option<f32>; 16]),
    Goals([[Option<f32>; 4]; 8]),
    Recall(Vec<Memory>),
    Action([Option<f32>; 16]),
}
impl Content {
    pub fn block(&self) -> usize {
        match self {
            Self::Events(_) => 0,
            Self::Body(_) => 1,
            Self::Goals(_) => 2,
            Self::Recall(_) => 3,
            Self::Action(_) => 4,
        }
    }
    pub fn local(&self, now: u64) -> Result<Vec<f32>> {
        let mut out = vec![0.; BLOCKS[self.block()].2];
        match self {
            Self::Events(_) => return Err("event block requires learned parameters".into()),
            Self::Body(v) => {
                for (i, x) in v.iter().enumerate() {
                    pair(
                        &mut out,
                        i * 2,
                        *x,
                        if i == 15 { 3_600_000. } else { 1. },
                        if i == 13 { -1. } else { 0. },
                    );
                }
            }
            Self::Goals(v) => {
                for (axis, row) in v.iter().enumerate() {
                    for (j, x) in row.iter().enumerate() {
                        pair(
                            &mut out,
                            axis * 8 + j * 2,
                            *x,
                            1.,
                            if j == 3 { -1. } else { 0. },
                        );
                    }
                }
            }
            Self::Recall(v) => {
                if v.len() > 8 {
                    return Err("too many recall rows".into());
                }
                for (i, m) in v.iter().enumerate() {
                    let row = &mut out[i * 16..(i + 1) * 16];
                    let age = m
                        .time_ms
                        .map(|t| {
                            now.checked_sub(t)
                                .map(|d| d as f32)
                                .ok_or("future recall source")
                        })
                        .transpose()?;
                    pair(row, 0, age, 3_600_000., 0.);
                    pair(row, 2, m.nutrition, 1., 0.);
                    pair(row, 4, m.fatigue, 1., 0.);
                    pair(row, 6, m.progress, 1., 0.);
                    pair(row, 8, m.signed_delta, 1., -1.);
                    row[10 + m.original_origin.index()] = 1.;
                }
            }
            Self::Action(v) => {
                for (i, x) in v.iter().enumerate() {
                    pair(
                        &mut out,
                        i * 2,
                        *x,
                        if matches!(i, 9 | 15) { 30_000. } else { 1. },
                        if matches!(i, 11 | 12) { -1. } else { 0. },
                    );
                }
            }
        }
        if !out.iter().all(|v| v.is_finite()) {
            return Err("nonfinite input".into());
        }
        Ok(out)
    }
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub id: u8,
    pub pass: u8,
    pub source_ref: String,
    pub original_ms: u64,
    pub origin: Origin,
    pub content: Content,
    pub prediction_use: Option<String>,
    pub attention_use: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "source_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceKey {
    C040NativeValidationV1 {
        family: native_family::Family,
        seed: u64,
        rule_sha256: String,
        tick: u64,
    },
    C040 {
        history: u32,
        tick: u64,
    },
    C040Long {
        history: u32,
        tick: u64,
    },
    C040BoundedStudy {
        kind: emo_training_data::Kind,
        history: u32,
        seed: u64,
        tick: u64,
    },
    C040SingleRequestV1 {
        history: u32,
        seed: u64,
        origin: Option<(u64, emo_training_data::Action)>,
        tick: u64,
    },
    C040CampaignValidationV1 {
        tick: u64,
    },
    WorkspaceReferenceR4,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub profile_sha256: String,
    pub source: SourceKey,
    pub source_digest: String,
    pub sim_ms: u64,
    pub slots: Vec<Slot>,
    pub pending: Vec<Event>,
}
/// A prediction may read only reconstructed, validated content.
pub struct Verified(pub(crate) Snapshot);
impl Verified {
    pub fn snapshot(&self) -> &Snapshot {
        &self.0
    }

    fn verify_snapshot(self, recorded: &Snapshot) -> Result<Self> {
        if self.0 != *recorded || digest(&self.0) != digest(recorded) {
            return Err(
                "snapshot differs from its reconstructed source and authorized slot uses".into(),
            );
        }
        Ok(self)
    }
}
pub fn verify(s: &Snapshot) -> Result<Verified> {
    let v = match s.source {
        SourceKey::C040NativeValidationV1 {
            family,
            seed,
            ref rule_sha256,
            tick,
        } => native_family::verify_origin(family, seed, rule_sha256, tick)?,
        SourceKey::C040 { history, tick } => source::at(history, tick)?,
        SourceKey::C040Long { history, tick } => source::at_long(history, tick)?,
        SourceKey::C040BoundedStudy {
            kind,
            history,
            seed,
            tick,
        } => {
            let spec = emo_training_data::Spec::standard(kind, history, seed);
            if tick == 0 || tick > spec.ticks {
                return Err("study tick outside history".into());
            }
            source::CycleStream::bounded_study(spec)?
                .nth((tick - 1) as usize)
                .ok_or("early end")??
                .1
        }
        SourceKey::C040SingleRequestV1 {
            history,
            seed,
            origin,
            tick,
        } => source::single_request::reconstruct(history, seed, origin, tick)?,
        SourceKey::C040CampaignValidationV1 { tick } => {
            let spec = source::campaign_validation_spec_v1();
            if tick == 0 || tick > spec.ticks {
                return Err("campaign origin outside history".into());
            }
            source::CycleStream::campaign_validation_v1(spec)?
                .nth((tick - 1) as usize)
                .ok_or("early end")??
                .1
        }
        SourceKey::WorkspaceReferenceR4 => source::workspace()?,
    };
    v.verify_snapshot(s)
}
