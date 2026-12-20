//! goal-review-reference 1. Synthetic, single-series, single-slot reference.
//! There is no dispatcher. Only an accepted input cycle advances logical time.
use super::{
    Activity, Config, Episode, Evaluation, Interest, OptionForecast, PromiseRead, Result,
    Selection, State, Status, nonempty, validate_forecasts, validate_loss,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

mod execution;
mod review;

pub const STEP_MS: u64 = 100;
pub const PERIOD_MS: u64 = 1_000;
pub const RECORD_LIMIT: usize = 32;
pub const CANDIDATE_LIMIT: usize = 12;
const MAX: u64 = (1 << 53) - 1;
const FORMAT: &str = "urn:emotion-ai:research:goal-review-reference:1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Series {
    pub agent: String,
    pub branch: String,
    pub run: String,
    pub writer_epoch: u64,
    pub body: String,
    pub embodiment_epoch: u64,
    pub world: String,
    pub world_epoch: u64,
    pub world_boot: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Setup {
    pub series: Series,
    pub config: Config,
    pub profile: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Point {
    pub revision: u64,
    pub core_step: u64,
    pub ai_ms: u64,
    pub world_ms: u64,
}

const INITIAL: Point = Point {
    revision: 1,
    core_step: 0,
    ai_ms: 0,
    world_ms: 0,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Head {
    pub point: Point,
    pub goal_epoch: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Plan {
    pub id: String,
    pub activity: Activity,
    pub success_predicate: String,
    pub measurement_method: String,
    pub valid_through_ai_ms: u64,
}

/// A version describes the complete set of relevant facts for this plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Condition {
    pub plan: Plan,
    pub version: u64,
    pub evidence: String,
    pub feasible: bool,
    pub permitted: bool,
    pub emergency_allowed: bool,
}

/// Independent current observations. An absent plan has no authority to continue.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Current {
    pub series: Series,
    pub at: Point,
    pub conditions: Vec<Condition>,
}

/// Short-lived local predictions only. Availability of Q alone creates no goal.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Forecast {
    pub id: String,
    pub series: Series,
    pub base_revision: u64,
    pub goal_epoch: u64,
    pub at: Point,
    pub profile: String,
    pub plan_id: String,
    pub dependency_version: u64,
    pub dependency_evidence: String,
    pub valid_through_ai_ms: u64,
    pub prediction: OptionForecast,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Cycle {
    pub expected: Head,
    pub current: Current,
    pub records: Vec<Record>,
    pub cue: String,
    pub ordinary: Vec<Activity>,
    pub forecasts: Vec<Forecast>,
    pub previous_weights: [f32; 8],
    pub context_pressure: [f64; 8],
    pub promise: Option<PromiseRead>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Chosen {
    pub id: String,
    pub revision: u64,
    pub goal_epoch: u64,
    pub plan: Plan,
}

/// A correlation key only. It conveys no authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlotKey {
    pub series: Series,
    pub id: String,
    pub chosen: Chosen,
    pub opened: Point,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Action {
    pub action_id: String,
    pub step_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeasuredDelay {
    pub ms: u64,
    pub evidence: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Execution {
    Start(Action),
    Unknown(Option<Action>),
    End {
        action: Action,
        delay: Option<MeasuredDelay>,
    },
    NeverStarted,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Observation {
    Damage,
    InventoryChange,
    HeardSpeech,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Observation(Observation),
    Episode(Episode),
    Withdraw {
        topic: String,
        episode: String,
    },
    Cancel(Chosen),
    Execution {
        key: Box<SlotKey>,
        report: Execution,
    },
    Budget {
        key: Box<SlotKey>,
        action: Action,
        free_ms: u64,
        max_score_loss: f64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub series: Series,
    pub id: String,
    pub occurred: Point,
    pub source: String,
    pub evidence: String,
    pub change: Change,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Start {
    pub record: String,
    pub occurred: Point,
    pub action: Action,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Budget {
    pub record: String,
    pub applied_revision: u64,
    pub free_ms: u64,
    pub max_score_loss: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Slot {
    pub key: SlotKey,
    pub start: Option<Start>,
    pub stop_requested_at: Option<Point>,
    pub unknown_record: Option<String>,
    pub budget: Option<Budget>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Position {
    pub head: Head,
    pub selected: Option<Chosen>,
    pub slot: Option<Slot>,
    pub last_review_ai_ms: Option<u64>,
    pub next_periodic_ai_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Ineligible {
    MissingConditions,
    ExpiredPlan,
    Infeasible,
    PermissionDenied,
    Emergency,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Initial,
    Periodic,
    Observation {
        record: String,
        kind: Observation,
    },
    Expired {
        topic: String,
        evidence: Vec<String>,
    },
    Withdrawn(String),
    Cancelled(String),
    Unknown(String),
    Ended(String),
    NeverStarted(String),
    CannotContinue {
        selection: String,
        cause: Ineligible,
    },
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Repeated,
    StaleBase,
    WrongEpoch,
    WrongPoint,
    WrongProfile,
    ExpiredForecast,
    Retired,
    SameEffect,
    OtherPlan,
    DependencyMismatch,
    Ineligible(Ineligible),
    NoReview,
    NotGenerated,
    Deferred,
    Ranked,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Waiting,
    DeferredMissingCurrentForecast,
    Retained,
    Adopted,
    Switched,
    InterestTrial,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Decision {
    pub id: String,
    pub reasons: Vec<Reason>,
    pub incumbent: Option<Chosen>,
    pub inserted_incumbent: bool,
    pub dropped_tail: Option<Activity>,
    pub ordinary: Vec<Activity>,
    pub unavailable: Vec<Activity>,
    pub ordinary_recall: Vec<String>,
    pub attention_topics: Vec<String>,
    pub remaining_interest_ms: BTreeMap<String, u64>,
    pub retrieved_episodes: Vec<String>,
    pub generated: Vec<Activity>,
    pub budget_record: Option<String>,
    pub within_loss_allowance: Vec<Activity>,
    pub comparison: Option<Selection>,
    pub outcome: Outcome,
}

/// Corresponds by index to one record in the frame. Receipt is at the
/// frame's point. A duplicate refers to the first application, even in-batch.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Receipt {
    pub first_applied: Point,
    pub duplicate: bool,
    pub late: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Frame {
    pub input: Cycle,
    pub receipts: Vec<Receipt>,
    pub dispositions: BTreeMap<String, Disposition>,
    pub review: Option<Decision>,
    pub interests: BTreeMap<String, Interest>,
    pub after: Position,
}

fn identifiers(ids: &[&str]) -> Result<()> {
    for id in ids {
        let bytes = id.as_bytes();
        if bytes.len() > 128
            || !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(b))
        {
            return Err("invalid v2 identifier".into());
        }
    }
    Ok(())
}

fn bounded(values: &[u64]) -> Result<()> {
    if values.iter().any(|&x| x > MAX) {
        return Err("integer outside v2 range".into());
    }
    Ok(())
}

fn increment(value: u64, delta: u64) -> Result<u64> {
    value
        .checked_add(delta)
        .filter(|&x| x <= MAX)
        .ok_or_else(|| "v2 integer overflow".into())
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|e| e.to_string())
}

#[derive(Clone, Default)]
struct Memory {
    probe: State,
    records: BTreeMap<String, (Record, Point)>,
    evidence: BTreeSet<String>,
    actions: BTreeSet<String>,
    steps: BTreeSet<String>,
    last_condition: BTreeMap<String, Condition>,
    forecasts: BTreeMap<String, Forecast>,
    promises: BTreeMap<String, PromiseRead>,
    retired: BTreeSet<String>,
}

pub struct Clock {
    setup: Setup,
    position: Position,
    memory: Memory,
    history: Vec<Frame>,
}

impl Clock {
    pub fn new(setup: Setup) -> Result<Self> {
        let s = &setup.series;
        identifiers(&[
            &s.agent,
            &s.branch,
            &s.run,
            &s.body,
            &s.world,
            &s.world_boot,
            &setup.profile,
        ])?;
        bounded(&[
            s.writer_epoch,
            s.embodiment_epoch,
            s.world_epoch,
            setup.config.lifetime_ms,
        ])?;
        if setup.config.lifetime_ms == 0 {
            return Err("zero interest lifetime".into());
        }
        Ok(Self {
            setup,
            position: Position {
                head: Head {
                    point: INITIAL,
                    goal_epoch: 0,
                },
                selected: None,
                slot: None,
                last_review_ai_ms: None,
                next_periodic_ai_ms: PERIOD_MS,
            },
            memory: Memory::default(),
            history: Vec::new(),
        })
    }

    pub fn position(&self) -> &Position {
        &self.position
    }

    pub fn history(&self) -> &[Frame] {
        &self.history
    }

    /// Derive the stamp for the next input without advancing the clock.
    pub fn next_point(&self, world_ms: u64) -> Result<Point> {
        let last = self.position.head.point;
        if !(last.world_ms..=MAX).contains(&world_ms) {
            return Err("invalid world clock".into());
        }
        Ok(Point {
            revision: increment(last.revision, 1)?,
            core_step: increment(last.core_step, 1)?,
            ai_ms: increment(last.ai_ms, STEP_MS)?,
            world_ms,
        })
    }

    fn check_point(&self, point: Point, now: Point) -> Result<()> {
        let known = if point.core_step == now.core_step {
            now
        } else if point.core_step == 0 {
            INITIAL
        } else {
            usize::try_from(point.core_step - 1)
                .ok()
                .and_then(|i| self.history.get(i))
                .ok_or("unknown or future point")?
                .after
                .head
                .point
        };
        if known != point {
            return Err("inconsistent point".into());
        }
        Ok(())
    }

    /// Checks and stages the whole batch. A failed attempt never publishes a
    /// record, comparison, trial, clock tick, or change to the deduplication sets.
    pub fn apply(&mut self, input: Cycle) -> Result<&Frame> {
        self.apply_inner(input, None)
    }

    /// As for apply, also reporting entry into comparison on this attempt only.
    /// An error after entry keeps the timestamp even though no frame commits.
    pub fn apply_timed(&mut self, input: Cycle, started: &mut Option<Instant>) -> Result<&Frame> {
        *started = None;
        self.apply_inner(input, Some(started))
    }

    fn apply_inner(
        &mut self,
        input: Cycle,
        started: Option<&mut Option<Instant>>,
    ) -> Result<&Frame> {
        let now = self.next_point(input.current.at.world_ms)?;
        if input.expected != self.position.head
            || input.current.at != now
            || input.current.series != self.setup.series
        {
            return Err("wrong series, previous head, or current point".into());
        }
        if input.records.len() > RECORD_LIMIT {
            return Err("record capacity exceeded".into());
        }
        let mut memory = self.memory.clone();
        let mut after = self.position.clone();
        after.head.point = now;
        let mut reasons = Vec::new();
        if now.core_step == 1 {
            reasons.push(Reason::Initial);
        }
        if now.ai_ms == after.next_periodic_ai_ms {
            reasons.push(Reason::Periodic);
            after.next_periodic_ai_ms = increment(now.ai_ms, PERIOD_MS)?;
        }
        let receipts = memory.receive(self, &input, &mut after, &mut reasons)?;
        let (dispositions, review) = memory.evaluate(self, &input, &mut after, reasons, started)?;
        self.history.push(Frame {
            input,
            receipts,
            dispositions,
            review,
            interests: memory.probe.interests.clone(),
            after: after.clone(),
        });
        self.memory = memory;
        self.position = after;
        Ok(self.history.last().expect("just committed"))
    }

    /// Canonical private encoding, including both inputs and derived results.
    pub fn save(&self) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        struct Saved<'a> {
            format: &'static str,
            setup: &'a Setup,
            head: Head,
            history: &'a [Frame],
        }
        encode(&Saved {
            format: FORMAT,
            setup: &self.setup,
            head: self.position.head,
            history: &self.history,
        })
    }

    /// Use only externally retained expectations and the inputs. All other
    /// bytes, including unknown/duplicate fields, must match regeneration.
    pub fn restore(setup: &Setup, head: Head, bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct SavedInput {
            input: Cycle,
        }
        #[derive(Deserialize)]
        struct Saved {
            format: String,
            setup: Setup,
            head: Head,
            history: Vec<SavedInput>,
        }
        let saved: Saved = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if saved.format != FORMAT || &saved.setup != setup || saved.head != head {
            return Err("unexpected format, setup, or head".into());
        }
        let mut clock = Self::new(saved.setup)?;
        for frame in saved.history {
            clock.apply(frame.input)?;
        }
        if clock.position.head != head || clock.save()? != bytes {
            return Err("inconsistent or noncanonical saved history".into());
        }
        Ok(clock)
    }
}
