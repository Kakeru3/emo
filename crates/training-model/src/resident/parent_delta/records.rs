//! Canonical evidence exchanged between isolated CPU processes. Floating point
//! fields carry f32 bits or 16 lowercase hex digits for f64, never display text.
use super::super::parent_training::{Digests, Evidence, Receipts, Registration};
use emo_training_data::{Action, Observation, Spec, Split};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

macro_rules! record {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(deny_unknown_fields)]
        pub(super) struct $name {
            $(pub $field: $ty),*
        }
    };
}

record!(Plan {
    parent: Registration,
    format: String,
    profile_text: String,
    profile_sha256: String,
    sources: BTreeMap<String, String>,
    sources_sha256: String,
    spec: Spec,
    family: u32,
    split: Split,
    origins: [u64; 2],
    update_tick: u64,
    final_tick: u64,
    supervisor: u32,
    started_ns: u64,
});

record!(Pin {
    manifest: String,
    body: String,
});

record!(Manifest {
    format: String,
    purpose: String,
    qualification: String,
    experience_credit: u64,
    live: bool,
    research: bool,
    evaluation: bool,
    run_id: String,
    plan: String,
    receipts: Receipts,
    final_model: Digests,
    spec: Spec,
    origins: [u64; 2],
    generation: u8,
    previous: Option<String>,
    fit: Option<Fit>,
    body: String,
    length: usize,
});

record!(Fit {
    teacher: String,
    last_tick: u64,
    points: Vec<String>,
    rows: [Row; 4],
    valid: usize,
    updated: bool,
    loss_sum: String,
    loss_mean: String,
});

record!(Row {
    valid: usize,
    missing_current: usize,
    missing_endpoint: usize,
    updated: bool,
    clock: u64,
});

record!(Measure {
    digests: Digests,
    paths: BTreeMap<String, (Vec<usize>, String)>,
});

record!(Summary {
    role: String,
    pid: u32,
    supervisor: u32,
    started_ns: u64,
    ended_ns: u64,
    executable: String,
    run_id: String,
    plan: String,
    receipts: Receipts,
    evidence: Evidence,
    measures: Vec<Measure>,
    heads: [Pin; 2],
    normal: Vec<Normal>,
    fit: Option<Fit>,
});

// The prediction input has the current receipt masked. Branches retain it.
record!(Normal {
    tick: u64,
    source_sha256: String,
    input: Observation,
});

record!(State {
    stream: u64,
    world: u64,
    h: [Vec<u32>; 3],
    pools: [Pool; 2],
});

record!(Pool {
    width: usize,
    period: usize,
    count: usize,
    sum: Vec<u32>,
    max: Vec<u32>,
    last: Vec<u32>,
    quarter: [Vec<u32>; 4],
    counts: [usize; 4],
});

record!(Point {
    before: State,
    after: State,
    spec: Spec,
    tick: u64,
    sim_ms: u64,
    source_sha256: String,
    forward_sha256: String,
    parent_sha256: String,
    head_sha256: String,
    observed_action: Action,
    current: [Option<u16>; 2],
    change_age: Option<usize>,
    predictions: [Prediction; 2],
    branches: Option<[[Observation; 10]; 2]>,
});

record!(Prediction {
    request: Action,
    parent: [u32; 30],
    values: [u32; 30],
    change: [Option<Change>; 2],
    features: Vec<u32>,
});

record!(Change {
    delta: u32,
    raw: u32,
    position: String,
});

// Assembled by the supervisor, not serialized as a single document.
#[derive(Clone)]
pub(super) struct Route {
    pub summary: Summary,
    pub h0: Vec<Point>,
    pub h1: Vec<Point>,
}
