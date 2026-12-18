//! Read-only, synthetic commitment journals. The scope authenticates no real-world identity.
//!
//! ```
//! use commitments::{Id, Journal};
//! let bytes = include_bytes!("../examples/delivery.json");
//! let journal = Journal::restore(bytes)?;
//! let decision = &journal.at_revision(6)?.state.decisions[0];
//! assert_eq!(decision.selected_action, Id::new("detour")?);
//! assert_eq!(decision.terms.deadline.due_ms, 1000);
//! assert_eq!(journal.at_revision(7)?.current_terms_revision, Some(2));
//! # Ok::<(), commitments::Error>(())
//! ```
mod adjudicate;
mod formation;
mod limits;
mod order;
mod state;
mod types;
pub use formation::*;
pub use limits::{
    MAX_ALTERNATIVES, MAX_CANDIDATES, MAX_INPUT_BYTES, MAX_OUTPUT_BYTES, MAX_RECEIPTS,
    MAX_REPLAY_WORK, MAX_SEARCH_NODES,
};
pub use state::*;
pub use types::*;

use limits::{Work, limit, size};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub const INTERPRETATION: &str = "D-T04p-02";
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid commitment journal: {0}")]
    Invalid(&'static str),
    #[error("invalid JSON input: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unassessed commitment journal, limit exceeded: {0}")]
    Limit(&'static str),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Append {
    Recorded,
    Duplicate,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    pub interpretation_version: &'static str,
    pub scope: Scope,
    pub read_revision: u64,
    pub clock: Clock,
    pub state: State,
    pub current_status: Option<Status>,
    pub current_terms_revision: Option<u64>,
}

pub struct Journal {
    scope: Scope,
    receipts: Vec<Receipt>,
    events: BTreeMap<Id, usize>,
    evidence: BTreeSet<Id>,
    forecasts: BTreeMap<Id, (TimeBasis, Candidate)>,
    state: State,
    archive_bytes: usize,
    work: Work,
}

fn evidence_refs(event: &Event) -> Vec<&Id> {
    let mut refs = vec![&event.evidence_ref];
    if let Action::ConfirmMiss {
        feasibility_ref,
        nonfulfilment_ref,
        ..
    } = &event.action
    {
        refs.extend([feasibility_ref, nonfulfilment_ref]);
    }
    refs
}

impl Journal {
    pub fn new(scope: Scope) -> Result<Self> {
        ensure(scope.world_epoch <= MAX_SAFE, "invalid world epoch")?;
        let mut result = Self {
            scope,
            receipts: Vec::new(),
            events: BTreeMap::new(),
            evidence: BTreeSet::new(),
            forecasts: BTreeMap::new(),
            state: State::default(),
            archive_bytes: 0,
            work: Work::default(),
        };
        // Include the newline emitted by the snapshot CLI.
        result.archive_bytes = result.save()?.len() + 1;
        Ok(result)
    }
    pub fn receipts(&self) -> &[Receipt] {
        &self.receipts
    }
    pub fn head(&self) -> u64 {
        self.receipts.last().map_or(0, |r| r.revision)
    }

    pub fn append(&mut self, r: Receipt) -> Result<Append> {
        let e = &r.event;
        ensure(
            e.scope == self.scope,
            "event outside commitment or identity scope",
        )?;
        ensure(
            r.received.valid()
                && e.occurred.valid()
                && e.occurred.le(r.received)
                && (1..=MAX_SAFE).contains(&r.revision),
            "invalid receipt or occurrence clock/revision",
        )?;
        ensure(
            e.origin != Origin::OwnSendReceipt || e.actor == self.scope.agent_id,
            "own send receipt cannot attest another actor",
        )?;
        if let Some(&i) = self.events.get(&e.event_id) {
            return if *e == self.receipts[i].event {
                Ok(Append::Duplicate)
            } else {
                Err(Error::Invalid("same event ID has conflicting contents"))
            };
        }
        if let Some(last) = self.receipts.last() {
            ensure(
                r.revision > last.revision && last.received.le(r.received),
                "revisions must increase and receipt clocks must not regress",
            )?;
        }
        limit(self.receipts.len() < MAX_RECEIPTS, "receipts")?;
        if let Action::Decide { candidates, .. } = &e.action {
            limit(candidates.len() <= MAX_CANDIDATES, "candidates")?;
        }
        let archive_bytes = self.archive_bytes + size(&r)? + usize::from(!self.receipts.is_empty());
        limit(archive_bytes <= MAX_INPUT_BYTES, "snapshot bytes")?;
        let refs = evidence_refs(e);
        ensure(
            refs.iter().collect::<BTreeSet<_>>().len() == refs.len()
                && refs
                    .iter()
                    .all(|id| !self.evidence.contains(*id) && !self.forecasts.contains_key(*id)),
            "evidence reference reused",
        )?;

        // Keep validation, historical reads and all possible occurrence orders private
        // until the entire prefix has passed, including its cumulative replay budget.
        let mut work = self.work;
        self.validate_read(e, &mut work)?;
        let mut next = self.state.clone();
        next.apply(&r, &self.receipts, &mut work)?;
        // Bound the envelope and the maximum increase from materializing all
        // statuses at any later query clock (including Active -> Unknown).
        let status_bytes: usize = next
            .alternatives
            .iter()
            .map(|a| 24 + a.outcomes.len())
            .sum();
        limit(
            size(&next)? + 2048 + next.versions.len() + status_bytes <= MAX_OUTPUT_BYTES,
            "projection bytes",
        )?;
        // The forecast's unit comes from the validated read, which may name
        // older terms than the head. Check every candidate before recording any.
        if let Some(decision) = next.decisions.get(self.state.decisions.len()) {
            let basis = decision.terms.deadline.time_basis;
            let mut seen = BTreeSet::new();
            for candidate in &decision.candidates {
                let key = &candidate.forecast_ref;
                ensure(
                    !refs.contains(&key)
                        && !self.evidence.contains(key)
                        && seen.insert(key)
                        && self
                            .forecasts
                            .get(key)
                            .is_none_or(|(clock, prior)| *clock == basis && prior == candidate),
                    "forecast reference conflicts with another observation, clock or estimate",
                )?;
            }
            self.forecasts.extend(
                decision
                    .candidates
                    .iter()
                    .map(|c| (c.forecast_ref.clone(), (basis, c.clone()))),
            );
        }
        self.work = work;
        self.state = next;
        self.archive_bytes = archive_bytes;
        self.evidence.extend(refs.into_iter().cloned());
        self.events.insert(e.event_id.clone(), self.receipts.len());
        self.receipts.push(r);
        Ok(Append::Recorded)
    }

    fn validate_read(&self, e: &Event, work: &mut Work) -> Result<()> {
        let (end, terms) = match &e.action {
            Action::Propose { base_revision, .. } if e.actor == self.scope.agent_id => {
                (known_at(&self.receipts, e.occurred), *base_revision)
            }
            Action::Decide {
                read_revision,
                terms_revision,
                ..
            } => {
                let end = self
                    .receipts
                    .partition_point(|r| r.revision <= *read_revision);
                ensure(
                    end > 0
                        && self.receipts[end - 1].revision == *read_revision
                        && self.receipts[end - 1].received.le(e.occurred),
                    "decision requires a known read revision at decision time",
                )?;
                ensure(
                    self.receipts
                        .get(end)
                        .is_none_or(|next| !next.received.strictly_before(e.occurred)),
                    "decision omits evidence already received at decision time",
                )?;
                (end, *terms_revision)
            }
            _ => return Ok(()),
        };
        let read = self.prefix(end, work)?;
        ensure(
            read.current_version().is_some_and(|v| v.revision == terms)
                && read.alternatives.iter().all(Interpretation::actionable),
            "decision or own proposal requires actionable terms at its actual read",
        )
    }

    // Every prefix here has already been accepted. In particular, historical choices
    // must not be revalidated against the amended or corrected current terms.
    fn prefix(&self, end: usize, work: &mut Work) -> Result<State> {
        if end == self.receipts.len() {
            return Ok(self.state.clone());
        }
        let mut state = State::default();
        for (i, r) in self.receipts[..end].iter().enumerate() {
            state.apply(r, &self.receipts[..i], work)?;
        }
        Ok(state)
    }

    pub fn view(&self, read_revision: u64, clock: Clock) -> Result<View> {
        ensure(
            read_revision <= self.head() && clock.valid(),
            "unknown read revision or clock",
        )?;
        let end = self
            .receipts
            .partition_point(|r| r.revision <= read_revision);
        ensure(
            end == 0 || self.receipts[end - 1].received.le(clock),
            "view predates its receipt prefix",
        )?;
        let mut state = self.prefix(end, &mut Work::default())?;
        let current_status = state.status_at(clock);
        let current_terms_revision = state.current_version().map(|v| v.revision);
        Ok(View {
            interpretation_version: INTERPRETATION,
            scope: self.scope.clone(),
            read_revision,
            clock,
            state,
            current_status,
            current_terms_revision,
        })
    }

    pub fn at_revision(&self, revision: u64) -> Result<View> {
        let clock = self
            .receipts
            .iter()
            .rev()
            .find(|r| r.revision <= revision)
            .map_or(Clock::default(), |r| r.received);
        self.view(revision, clock)
    }

    pub fn restore(bytes: &[u8]) -> Result<Self> {
        limit(bytes.len() <= MAX_INPUT_BYTES, "input bytes")?;
        let archive: Archive = serde_json::from_slice(bytes)?;
        limit(archive.receipts.len() <= MAX_RECEIPTS, "receipts")?;
        ensure(
            archive.format_version == 1
                && archive.kind == "commitment_journal"
                && archive.base_design == "emotion-ai-2026-12-08-v2",
            "unsupported journal version, kind or design",
        )?;
        // Decode typed first to reject duplicate members. Then reject the positional
        // form of named structs and require explicit nullable fields.
        let source: serde_json::Value = serde_json::from_slice(bytes)?;
        ensure(
            source == serde_json::to_value(&archive)?,
            "journal requires named objects and explicit fields",
        )?;
        let mut journal = Self::new(archive.scope)?;
        for r in archive.receipts {
            ensure(
                journal.append(r)? != Append::Duplicate,
                "saved history contains duplicate event",
            )?;
        }
        Ok(journal)
    }
    pub fn save(&self) -> Result<Vec<u8>> {
        let archive = Archive {
            format_version: 1,
            kind: "commitment_journal".into(),
            base_design: "emotion-ai-2026-12-08-v2".into(),
            scope: self.scope.clone(),
            receipts: self.receipts.clone(),
        };
        Ok(serde_json::to_vec(&archive)?)
    }
}

fn known_at(receipts: &[Receipt], clock: Clock) -> usize {
    receipts.partition_point(|r| r.received.le(clock))
}

#[test]
fn strict_archives_require_explicit_nullable_fields_and_distinct_receipts() {
    let source = include_str!("../examples/delivery.json");
    let mut raw: serde_json::Value = serde_json::from_str(source).unwrap();
    let mut duplicate = raw.clone();
    let r = duplicate["receipts"][1].clone();
    duplicate["receipts"].as_array_mut().unwrap().push(r);
    assert!(matches!(
        Journal::restore(&serde_json::to_vec(&duplicate).unwrap()),
        Err(Error::Invalid("saved history contains duplicate event"))
    ));
    let candidate = &mut raw["receipts"][5]["event"]["action"]["candidates"][0];
    candidate["predicted_completion_ms"] = serde_json::Value::Null;
    let bytes = serde_json::to_vec(&raw).unwrap();
    assert!(Journal::restore(&bytes).is_ok());
    raw["receipts"][5]["event"]["action"]["candidates"][0]
        .as_object_mut()
        .unwrap()
        .remove("predicted_completion_ms");
    assert!(Journal::restore(&serde_json::to_vec(&raw).unwrap()).is_err());
    let repeated_vote = source.replacen(
        "\"vote\": \"assent\"",
        "\"vote\":\"defer\",\"vote\":\"assent\"",
        1,
    );
    assert!(Journal::restore(repeated_vote.as_bytes()).is_err());
}
