//! Values borrowed by the independent checks. None of these types grants
//! permission to open a generator, a predictor or a training path.
use cycle_encoder::{Slot, model::Read};
use emo_training_data::{Action, Kind, Observation, Scene, Split};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub pair: [Action; 2],
    pub condition: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub history: u32,
    pub family: u32,
    pub ticks: u64,
    pub split: Split,
    pub scene: Scene,
    pub rule: Option<Rule>,
    pub generation: String,
    pub seed: u64,
}

/// The observer's additional evidence. All times are world ticks in
/// this life. A joint result refers to its request, not to the reply.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct Facts {
    pub joint: Option<(u64, bool)>,
    pub reply_to: Option<u64>,
    pub reunited: bool,
    pub corrected: bool,
    pub agreement: Option<(u64, u64)>,
    pub together: bool,
    pub cue: [Option<Action>; 2],
    pub revisited: bool,
}

/// Private simulator diagnostics. Never passed to a policy or encoder.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct Trace {
    pub accepted: bool,
    pub effect: Option<(u64, Action)>,
    pub nutrition: u16,
    pub fatigue: u16,
    pub food: u16,
    pub prepared: bool,
    pub matched: bool,
    pub reserved: Option<bool>,
    pub reserved_silence: bool,
    pub spoken: Option<(u64, bool)>,
    pub seen: bool,
    pub completed: bool,
    pub saturated: [bool; 2],
    pub rng_end: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sample {
    pub tick: u64,
    pub obs: Observation,
    pub facts: Facts,
    pub audit: Trace,
    pub chain: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Input {
    pub sample: Sample,
    pub slots: Vec<Slot>,
    pub reads: Vec<Read>,
    pub tokens: Vec<[u32; 32]>,
    pub vector: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Prediction {
    pub request: Action,
    pub transition: Vec<u32>,
    pub raw: Vec<u32>,
    pub values: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Pair {
    pub tick: u64,
    pub predictions: [Prediction; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Outcome {
    pub tick: u64,
    pub branches: [Vec<Sample>; 2],
}
