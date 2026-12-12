//! Only the accepted input, its derived ID and the last committed snapshot are available here.
use super::*;
use archive::{Body, Inventory};
use value_formation::{
    choice::ContextSignals,
    ledger::{Attribution, CreditLedger, Outcome, Provenance, Revision, Status},
    meaning::{Context, ReferenceCore, Scene},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    pub event_id: String,
    pub value_sha256: String,
    pub session: String,
    pub inventory_revision: u64,
    pub apples: u64,
    pub pickup_packet: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub proposal_id: String,
    pub proposal_sha256: String,
    pub verb: String,
    pub before: String,
    pub resynchronized_by: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub profile: String,
    pub core: ReferenceCore,
    pub memory: Vec<Memory>,
    pub last_known: Option<Inventory>,
    pub awaiting_absolute: bool,
    pub gaps: Vec<Gap>,
}

// This outbox format cannot be interpreted as a G02 action. It points back to an
// immutable historical proposal and carries neither a verb nor authorization.
pub fn archive_ref(event_id: &str, bytes: &[u8]) -> Vec<u8> {
    format!("private.c03.archive-ref.v1/{event_id}/{}", sha(bytes)).into_bytes()
}

fn unknown(ledger: &CreditLedger, event_id: &str, now: u64) -> Outcome {
    Outcome {
        scope: ledger.scope().clone(),
        record_id: format!("unknown.{event_id}"),
        outcome_id: format!("outcome.{event_id}"),
        milestone_id: None,
        measured_at_sim_ms: now,
        status: Status::Unknown,
        provenance: Provenance::Recalled,
        evidence_provenance: None,
        event_ids: [event_id.to_owned()].into(),
        attribution: Attribution::Excluded {
            reason: "missing own post-action observation".into(),
        },
        new_evidence_credit: false,
        measurements: Default::default(),
        eligible: [false; 8],
        revision: Revision::Original,
    }
}

impl Snapshot {
    pub fn new() -> Result<Self> {
        let scope = value_formation::ledger::Scope {
            instance: LIFE.agent_id.into(),
            branch: LIFE.branch_id.into(),
        };
        let ledger = CreditLedger::new(scope, 0, Default::default())?;
        Ok(Self {
            profile: "private.c03.replay.v1".into(),
            core: ReferenceCore::new(ledger, Default::default())?,
            memory: vec![],
            last_known: None,
            awaiting_absolute: false,
            gaps: vec![],
        })
    }

    // Consume a disposable candidate. Nothing here is authoritative until Store::commit.
    pub fn prepare(mut self, event_id: &str, raw: &[u8]) -> Result<(Self, Option<Vec<u8>>)> {
        let now = (self.core.revision() + 1) * 100;
        let mut outcomes = vec![];
        let mut message = None;
        match serde_json::from_slice::<Body>(raw)? {
            Body::Observation(o) => {
                if self.awaiting_absolute {
                    let before = self.memory.last().ok_or("missing prior")?;
                    check(
                        o.source_session != before.session && o.is_absolute(),
                        "not a fresh absolute",
                    )?;
                    self.gaps.last_mut().ok_or("missing gap")?.resynchronized_by =
                        Some(event_id.into());
                    self.awaiting_absolute = false;
                }
                self.memory.push(Memory {
                    event_id: event_id.into(),
                    value_sha256: sha(raw),
                    session: o.source_session.clone(),
                    inventory_revision: o.inventory.revision,
                    apples: o.apples(),
                    pickup_packet: o.pickup(),
                });
                self.last_known = Some(o.inventory);
            }
            Body::Proposal(p) => {
                let prior = self.memory.last().ok_or("no observation for proposal")?;
                check(
                    !self.awaiting_absolute
                        && p.session == prior.session
                        && p.revision == prior.inventory_revision
                        && p.quantity == prior.apples
                        && p.slot == 0,
                    "proposal not based on last known menu",
                )?;
                self.gaps.push(Gap {
                    proposal_id: event_id.into(),
                    proposal_sha256: sha(raw),
                    verb: p.verb,
                    before: prior.event_id.clone(),
                    resynchronized_by: None,
                });
                self.awaiting_absolute = true;
                outcomes.push(unknown(self.core.ledger(), event_id, now));
                message = Some(archive_ref(event_id, raw));
            }
        }
        let trace = self.core.commit(
            now,
            &outcomes,
            &[],
            Scene {
                context: &Context {
                    id: "c03.replay".into(),
                    version: "v1".into(),
                },
                signals: &ContextSignals::default(),
                relevant_targets: &[],
                candidates: &[],
                incumbent: None,
            },
        )?;
        check(
            trace.choice.selected.is_none()
                && trace.choice.ranking.is_empty()
                && trace.input_revision + 1 == self.core.revision(),
            "unexpected selection",
        )?;
        Ok((self, message))
    }
}
