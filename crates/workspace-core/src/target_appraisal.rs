//! target-appraisal-reference 1, synthetic REFERENCE_ONLY / NOT_QUALIFIED.
//! A cycle represents a complete upstream selection of records for one active
//! target. It never sends an action, grants credit or updates learned weights.
//! See TARGET_APPRAISAL.md for time, evidence and retention contracts.
use crate::appraisal::{CAPACITY, GAIN, MAX_MS, RECALL_SCALE, TAU_SECONDS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use value_formation::{Axes, UNIFORM_WEIGHTS, choice};

pub mod active_targets;
mod evidence;
mod feedback;
mod input;
mod obligations;
mod output;
mod prospects;
mod trace;
pub use input::*;
pub use output::*;
use trace::Frame;

pub const FORMAT: &str = "emo.target-appraisal-reference.v1";
pub const STEP_MS: u64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Id,
    Scope,
    Clock,
    Range,
    Capacity,
    Collision,
    Forecast,
    Candidate,
    Contract,
    Agreement,
    Provenance,
    Evidence,
    Recall,
    Snapshot,
    Digest,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "target appraisal: {self:?}")
    }
}
impl std::error::Error for Error {}
type Result<T = ()> = std::result::Result<T, Error>;
fn check(ok: bool, e: Error) -> Result {
    ok.then_some(()).ok_or(e)
}
fn ids(values: &[&str]) -> Result {
    check(
        values.iter().all(|s| {
            s.len() <= 128
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        }),
        Error::Id,
    )
}
fn distinct(values: &[String]) -> Result {
    let mut used = BTreeSet::new();
    for s in values {
        ids(&[s])?;
        check(used.insert(s), Error::Collision)?;
    }
    Ok(())
}
fn unit(x: f32) -> Result {
    check((0.0..=1.).contains(&x), Error::Range)
}
fn signed(x: f32) -> Result {
    check((-1.0..=1.).contains(&x), Error::Range)
}
fn positive(value: u64) -> Result {
    check((1..=MAX_MS).contains(&value), Error::Range)
}
fn clip(x: f32, min: f32) -> Result<f32> {
    check(x.is_finite(), Error::Range)?;
    Ok(x.clamp(min, 1.))
}
fn maximize(x: &mut Option<f32>, value: f32) {
    *x = Some(x.unwrap_or(value).max(value));
}
impl Time {
    fn by(self, other: Self) -> bool {
        self.ai_ms <= other.ai_ms && self.world_ms <= other.world_ms
    }
}
impl Stamp {
    pub fn next(self, world_ms: u64) -> Result<Self> {
        let ai_ms = self.time.ai_ms.checked_add(STEP_MS).ok_or(Error::Clock)?;
        check(
            ai_ms <= MAX_MS
                && (self.time.world_ms..=MAX_MS).contains(&world_ms)
                && self.revision < MAX_MS
                && self.core_step < MAX_MS,
            Error::Clock,
        )?;
        Ok(Self {
            revision: self.revision + 1,
            core_step: self.core_step + 1,
            time: Time { ai_ms, world_ms },
        })
    }
}
impl Scope {
    fn validate(&self) -> Result {
        ids(&[
            &self.agent_id,
            &self.branch_id,
            &self.run_id,
            &self.world_id,
            &self.world_boot_id,
            &self.body_ref,
            &self.target_ref,
        ])?;
        check(
            self.world_epoch <= MAX_MS && self.embodiment_epoch <= MAX_MS,
            Error::Range,
        )?;
        check(
            (self.target_kind == TargetKind::SelfTarget) == (self.target_ref == self.agent_id),
            Error::Scope,
        )
    }
}
impl Measure {
    fn validate(&self) -> Result {
        ids(&[&self.method, &self.normalization, &self.composition])
    }
}
impl SyntheticProfile {
    fn validate(&self) -> Result {
        for m in &self.axes {
            m.validate()?;
        }
        let f = &self.features;
        ids(&[&f.continuous_id, &f.category_id])?;
        check(
            f.continuous_id != f.category_id && f.categories.len() >= 2,
            Error::Contract,
        )?;
        distinct(&f.categories)?;
        check(f.max > f.min && (f.max - f.min).is_finite(), Error::Range)?;
        if let Calibration::SyntheticControl { assumption_id } = &self.calibration {
            ids(&[assumption_id])?;
        }
        Ok(())
    }
}

impl State {
    // INT-002 uses one record namespace. References (evidence links, recall
    // sources) are not new records. Check owners in the staged state so a
    // collision in either order also aborts the rest of this cycle.
    fn unused_record(&self, id: &str) -> Result {
        ids(&[id])?;
        check(
            !self.applied.contains_key(id)
                && !self.agreement_events.contains_key(id)
                && !self.applied.values().any(|a| {
                    a.observation
                        .feedback
                        .as_ref()
                        .is_some_and(|b| b.record_id == id)
                }),
            Error::Collision,
        )
    }

    fn payload(&mut self, id: &str) -> Result {
        ids(&[id])?;
        check(self.payload_ids.insert(id.into()), Error::Collision)
    }
    fn step(&mut self, c: &Cycle, history: &[Cycle], shared: Option<Weights>) -> Result {
        check(c.scope == self.scope, Error::Scope)?;
        check(c.at == self.at.next(c.at.time.world_ms)?, Error::Clock)?;
        ids(&[&c.context])?;
        check(
            c.goals.len() <= 8
                && c.commitments.len() <= 64
                && c.observations.len() + c.recalls.len() <= CAPACITY,
            Error::Capacity,
        )?;

        // Only the preceding committed signals can enter this choice.
        let next = match shared {
            Some(weights) => weights,
            None => Self::reweight(self.at, self.weights, &self.audit.next)?,
        };
        let mut f = Frame::default();
        self.prospects(c, &mut f, next.current)?;
        self.obligations(c, &mut f, history)?;
        self.evidence(c, &mut f)?;
        self.projection = f.integrate(&self.projection, c.at.time.ai_ms)?;
        self.weights = next.current;
        f.audit.weights = Some(next);
        self.audit = f.audit;
        self.at = c.at;
        self.goals = c.goals.clone();
        Ok(())
    }

    fn reweight(previous_at: Stamp, previous: Axes<f64>, s: &Signals) -> Result<Weights> {
        let signals = choice::ContextSignals {
            approach_pull: s.approach_pull.map(f64::from),
            obligation_gap: s.obligation_gap.map(f64::from),
            commitment_urgency: s.commitment_urgency.map(f64::from),
            project_urgency: s.project_urgency.map(f64::from),
            project_block: s.project_block.map(f64::from),
            ..Default::default()
        };
        let p = choice::pressure(&signals, None).map_err(|_| Error::Range)?;
        let choice = choice::choose(UNIFORM_WEIGHTS, p, &[], None).map_err(|_| Error::Range)?;
        Ok(Weights {
            previous_at,
            previous,
            signals: s.clone(),
            pressure: choice.pressure.values,
            missing_terms: choice
                .pressure
                .missing_terms
                .map(|terms| terms.into_iter().map(String::from).collect()),
            learned: choice.previous_weights,
            current: choice.current_weights,
        })
    }
}

/// Retain independently of the private checkpoint bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub format: String,
    pub scope: Scope,
    pub at: Stamp,
    pub sha256: [u8; 32],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Snapshot {
    format: String,
    state: State,
    journal: Vec<Cycle>,
}
#[derive(Clone, Debug)]
pub struct Appraiser(Snapshot);
impl Appraiser {
    pub fn new(scope: Scope, profile: SyntheticProfile) -> Result<Self> {
        scope.validate()?;
        profile.validate()?;
        let state = State {
            projection: TargetAppraisalState::initial(&scope),
            scope,
            profile,
            at: Stamp {
                revision: 1,
                core_step: 0,
                time: Time::default(),
            },
            weights: UNIFORM_WEIGHTS.map(f64::from),
            goals: vec![],
            audit: Audit::default(),
            issued: BTreeMap::new(),
            beliefs: vec![],
            applied: BTreeMap::new(),
            recalled: BTreeMap::new(),
            commitments: BTreeMap::new(),
            agreement_events: BTreeMap::new(),
            candidate_ids: BTreeSet::new(),
            payload_ids: BTreeSet::new(),
            physical: BTreeMap::new(),
        };
        Ok(Self(Snapshot {
            format: FORMAT.into(),
            state,
            journal: vec![],
        }))
    }
    pub fn state(&self) -> &State {
        &self.0.state
    }
    pub fn inputs(&self) -> &[Cycle] {
        &self.0.journal
    }
    /// All validation and calculations use private staging. Failure leaves
    /// the complete state, including every application cursor, unchanged.
    pub fn advance(&mut self, cycle: Cycle) -> Result<&State> {
        let mut staged = self.0.state.clone();
        staged.step(&cycle, &self.0.journal, None)?;
        self.0.journal.push(cycle);
        self.0.state = staged;
        Ok(self.state())
    }
    pub fn save(&self) -> Result<(Anchor, Vec<u8>)> {
        let bytes = serde_json::to_vec(&self.0).map_err(|_| Error::Snapshot)?;
        Ok((
            Anchor {
                format: FORMAT.into(),
                scope: self.state().scope.clone(),
                at: self.state().at,
                sha256: persistence::digest(&bytes),
            },
            bytes,
        ))
    }
    pub fn restore(anchor: &Anchor, bytes: &[u8]) -> Result<Self> {
        check(persistence::digest(bytes) == anchor.sha256, Error::Digest)?;
        let saved: Snapshot = serde_json::from_slice(bytes).map_err(|_| Error::Snapshot)?;
        check(
            anchor.format == FORMAT
                && saved.format == FORMAT
                && anchor.scope == saved.state.scope
                && anchor.at == saved.state.at
                && anchor.at.core_step == saved.journal.len() as u64,
            Error::Snapshot,
        )?;
        // Re-derive every binding, input constraint, cursor and float in an
        // isolated verifier. Canonical bytes also reject ignored fields,
        // duplicate map keys and signed-zero substitutions in derived state.
        let mut verifier = Self::new(anchor.scope.clone(), saved.state.profile.clone())?;
        for cycle in &saved.journal {
            verifier.advance(cycle.clone())?;
        }
        check(verifier.save()?.1 == bytes, Error::Snapshot)?;
        Ok(Self(saved))
    }
}
