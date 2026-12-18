use std::collections::{BTreeMap, BTreeSet};

use crate::*;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub event_id: Id,
    pub actor: Id,
    pub evidence_ref: Id,
    pub origin: Origin,
    pub occurred: Clock,
    pub received_revision: u64,
    pub received: Clock,
}
impl From<&Receipt> for Mark {
    fn from(r: &Receipt) -> Self {
        Self {
            event_id: r.event.event_id.clone(),
            actor: r.event.actor.clone(),
            evidence_ref: r.event.evidence_ref.clone(),
            origin: r.event.origin,
            occurred: r.event.occurred,
            received_revision: r.revision,
            received: r.received,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Request {
    pub offer: Offer,
    pub offered: Mark,
    pub status: ProposalStatus,
    pub positions: BTreeMap<Id, Party>,
    pub replies: Vec<(Mark, Vote)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Awaiting,
    Declined,
    Superseded,
    Agreed,
    Ambiguous,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proposal {
    pub base_revision: u64,
    pub base_event: Id,
    pub send_read_revision: Option<u64>,
    /// Intrinsic response conclusion, independent of the life of the parent.
    pub consent: ProposalStatus,
    pub change: Change,
    pub required_authorizers: Vec<Id>,
    pub proposed: Mark,
    pub positions: BTreeMap<Id, Party>,
    pub replies: Vec<(Mark, Vote)>,
    pub status: ProposalStatus,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Finding {
    Delivered {
        milestone_id: Id,
        action_id: Id,
        on_time: bool,
    },
    Missed {
        milestone_id: Id,
        feasibility_ref: Id,
        nonfulfilment_ref: Id,
    },
    Gap {
        reason: Gap,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnboundReason {
    SupersededAtOccurrence,
    DeadlineSuperseded,
    IncomparableClocks,
    BaseAlreadyFulfilled,
    UnsupportedAgreement,
    BeforeEffectiveTerms,
    AmbiguousAgreement,
    ContradictoryEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    pub revision: u64,
    pub terms: Terms,
    pub cancelled: bool,
    pub proposal_event: Id,
    pub parent_event: Option<Id>,
    pub effective_at: Option<Clock>,
    pub possible_starts: BTreeSet<Clock>,
    // Input validation only. These past witnesses confer no present authority.
    #[serde(skip)]
    pub(crate) registered_agreements: BTreeSet<Clock>,
    pub possible_outcomes: BTreeSet<Status>,
    pub known_at_revision: u64,
    pub agreement_event_ids: Vec<Id>,
    pub supported_lineage: bool,
    pub contested_outcomes: bool,
    pub contested_base: Option<u64>,
    pub findings: Vec<(Mark, Finding)>,
    pub unbound_findings: Vec<(Mark, Finding, UnboundReason)>,
    /// A signed successor cannot reactivate an obligation already fulfilled before agreement.
    pub precluded_by: Option<Mark>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    Fulfilled,
    CancelledByAgreement,
    Superseded,
    Contested,
    MissedConfirmed,
    Unknown,
    Censored,
}
impl Status {
    pub(crate) fn at(self, now: Clock, due: Deadline) -> Self {
        if self == Self::Active && now.on(due.time_basis) > due.due_ms {
            Self::Unknown
        } else {
            self
        }
    }
}

impl Version {
    // A late correction can move an interval past an observation that would
    // have passed the same checks before the correction arrived. Admit the
    // historical evidence, then adjudicate it only against the new intervals.
    fn chronology(&self, at: Clock) -> Result<()> {
        ensure(
            self.registered_agreements
                .iter()
                .any(|&t| !at.strictly_before(t)),
            "event certainly predates every recorded agreement for its terms",
        )
    }

    /// Query this version's outcome as known in this view. Use Journal::view
    /// to move the knowledge cutoff, even when the occurrence clock is unchanged.
    pub fn status_at(&self, now: Clock) -> Status {
        let mut outcomes = self
            .possible_outcomes
            .iter()
            .map(|s| s.at(now, self.terms.deadline));
        let first = outcomes.next().unwrap_or(Status::Superseded);
        if outcomes.all(|s| s == first) {
            first
        } else {
            Status::Contested
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub trace: Mark,
    pub read_event_ids: Vec<Id>,
    pub terms_event: Id,
    pub read_revision: u64,
    pub terms_revision: u64,
    pub terms: Terms,
    pub candidates: Vec<Candidate>,
    pub selected_action: Id,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct State {
    pub alternatives: Vec<Interpretation>,
    pub order_count: usize,
    pub request: Option<Request>,
    pub versions: Vec<Version>,
    pub proposals: BTreeMap<Id, Proposal>,
    pub decisions: Vec<Decision>,
    pub conflicting_proposals: Vec<Id>,
    pub contested_revision: Option<u64>,
}

pub(crate) fn ensure(test: bool, msg: &'static str) -> Result<()> {
    if test {
        Ok(())
    } else {
        Err(Error::Invalid(msg))
    }
}
fn participants(list: &[Id]) -> BTreeSet<&Id> {
    list.iter().collect()
}
fn unique(list: &[Id]) -> bool {
    participants(list).len() == list.len()
}
fn valid_terms(terms: &Terms) -> Result<()> {
    ensure(
        terms.deadline.due_ms <= MAX_SAFE,
        "deadline exceeds v2 integer range",
    )
}

impl State {
    fn offer(&self) -> Result<&Offer> {
        self.request
            .as_ref()
            .map(|v| &v.offer)
            .ok_or(Error::Invalid("unknown offer"))
    }
    pub fn current_version(&self) -> Option<&Version> {
        let id = self.alternatives.first()?.current.as_ref()?;
        self.alternatives
            .iter()
            .all(|a| a.current.as_ref() == Some(id))
            .then(|| self.versions.iter().find(|v| &v.proposal_event == id))?
    }

    fn open(&mut self, r: &Receipt, offer: &Offer) -> Result<()> {
        ensure(
            offer.promisor == r.event.scope.agent_id,
            "this journal tracks the scoped agent as promisor",
        )?;
        ensure(
            self.request.is_none() && r.event.origin == Origin::AgentObservation,
            "expected a unique observed offer",
        )?;
        ensure(
            !offer.counterparties.is_empty()
                && offer.counterparties.len() <= 64
                && unique(&offer.counterparties)
                && !offer.counterparties.contains(&offer.promisor),
            "invalid counterparties",
        )?;
        ensure(
            offer.counterparties.contains(&r.event.actor),
            "requester must be a named counterparty",
        )?;
        ensure(
            offer
                .required_authorizers
                .iter()
                .any(|id| id != &offer.promisor)
                && unique(&offer.required_authorizers)
                && offer
                    .required_authorizers
                    .iter()
                    .all(|id| id == &offer.promisor || offer.counterparties.contains(id)),
            "amendment authority must include at least one named counterparty",
        )?;
        valid_terms(&offer.terms)?;
        self.request = Some(Request {
            offer: offer.clone(),
            offered: r.into(),
            status: ProposalStatus::Awaiting,
            positions: BTreeMap::new(),
            replies: Vec::new(),
        });
        Ok(())
    }

    fn respond_offer(&mut self, r: &Receipt, id: &Id, terms: &Terms, vote: Vote) -> Result<()> {
        let req = self
            .request
            .as_mut()
            .ok_or(Error::Invalid("unknown offer"))?;
        ensure(
            r.event.origin == Origin::AgentObservation
                && r.event.actor == req.offer.promisor
                && &req.offered.event_id == id
                && terms == &req.offer.terms
                && req.offered.occurred.le(r.event.occurred),
            "acceptance must name the exact observed offer, terms and promisor",
        )?;
        req.replies.push((r.into(), vote));
        Ok(())
    }

    fn propose(
        &mut self,
        r: &Receipt,
        base: u64,
        roster: &[Id],
        change: &Change,
        past: &[Receipt],
    ) -> Result<()> {
        let current = self
            .versions
            .iter()
            .find(|v| v.revision == base)
            .ok_or(Error::Invalid("unknown proposal base"))?;
        let offer = self.offer()?;
        ensure(
            !current.cancelled,
            "cancellation cannot authorize child terms",
        )?;
        current.chronology(r.event.occurred)?;
        ensure(
            matches!(
                r.event.origin,
                Origin::AgentObservation | Origin::OwnSendReceipt
            ) && (r.event.actor == offer.promisor || offer.counterparties.contains(&r.event.actor)),
            "invalid proposal source or party",
        )?;
        ensure(
            unique(roster) && participants(roster) == participants(&offer.required_authorizers),
            "amendment authorizers differ from initial agreement",
        )?;
        if let Change::Replace { terms } = change {
            valid_terms(terms)?;
            ensure(terms != &current.terms, "amendment repeats existing terms")?;
        }
        self.proposals.insert(
            r.event.event_id.clone(),
            Proposal {
                base_revision: base,
                base_event: current.proposal_event.clone(),
                send_read_revision: (r.event.actor == offer.promisor)
                    .then(|| past[known_at(past, r.event.occurred) - 1].revision),
                consent: ProposalStatus::Awaiting,
                change: change.clone(),
                required_authorizers: roster.to_vec(),
                proposed: r.into(),
                positions: BTreeMap::new(),
                replies: Vec::new(),
                status: ProposalStatus::Awaiting,
            },
        );
        Ok(())
    }

    fn respond(
        &mut self,
        r: &Receipt,
        id: &Id,
        base: u64,
        change: &Change,
        vote: Vote,
    ) -> Result<()> {
        let proposal = self
            .proposals
            .get_mut(id)
            .ok_or(Error::Invalid("unknown proposal"))?;
        ensure(
            r.event.origin == Origin::AgentObservation
                && proposal.base_revision == base
                && &proposal.change == change
                && proposal.required_authorizers.contains(&r.event.actor)
                && proposal.proposed.occurred.le(r.event.occurred),
            "reply lacks matching party, proposal contents, chronology or terms revision",
        )?;
        proposal.replies.push((r.into(), vote));
        Ok(())
    }

    fn finding(&mut self, r: &Receipt, revision: u64, finding: Finding) -> Result<()> {
        let i = self
            .versions
            .iter()
            .position(|v| v.revision == revision)
            .ok_or(Error::Invalid("unknown outcome terms revision"))?;
        let v = &self.versions[i];
        let deadline = v.terms.deadline;
        ensure(!v.cancelled, "outcome outside accepted terms")?;
        v.chronology(r.event.occurred)?;
        let now = r.event.occurred.on(deadline.time_basis);
        match &finding {
            Finding::Delivered { milestone_id, .. } => {
                ensure(
                    r.event.origin == Origin::AgentObservation
                        && r.event.actor == self.offer()?.promisor
                        && milestone_id == v.terms.success.milestone(),
                    "delivery requires observed promisor action matching the success predicate",
                )?;
            }
            Finding::Missed { milestone_id, .. } => {
                ensure(
                    r.event.origin == Origin::AgentObservation
                        && r.event.actor == self.offer()?.promisor
                        && milestone_id == v.terms.success.milestone()
                        && now > deadline.due_ms,
                    "miss requires grounded evidence against the promisor after the named deadline",
                )?;
            }
            Finding::Gap { .. } => ensure(
                r.event.origin == Origin::ObservationGap && r.event.actor == r.event.scope.agent_id,
                "missing evidence must be identified from agent scope",
            )?,
        }
        self.versions[i].findings.push((r.into(), finding));
        Ok(())
    }

    pub(crate) fn apply(&mut self, r: &Receipt, past: &[Receipt], work: &mut Work) -> Result<()> {
        work.charge(past.len() + 1)?;
        let e = &r.event;
        let last_revision = past.last().map_or(0, |p| p.revision);
        match &e.action {
            Action::Offer { offer } => self.open(r, offer),
            Action::RespondToOffer {
                offer_event,
                terms,
                vote,
            } => self.respond_offer(r, offer_event, terms, *vote),
            Action::Propose {
                base_revision,
                required_authorizers,
                change,
            } => self.propose(r, *base_revision, required_authorizers, change, past),
            Action::Respond {
                proposal_event,
                base_revision,
                change,
                vote,
            } => self.respond(r, proposal_event, *base_revision, change, *vote),
            Action::Decide {
                read_revision,
                terms_revision,
                candidates,
                selected_action,
            } => {
                ensure(
                    e.origin == Origin::DecisionTrace
                        && e.actor == e.scope.agent_id
                        && e.actor == self.offer()?.promisor
                        && *read_revision <= last_revision,
                    "decision needs the agent's known read revision and its own trace",
                )?;
                let v = self
                    .versions
                    .iter()
                    .rev()
                    .find(|v| {
                        v.revision == *terms_revision && v.known_at_revision <= *read_revision
                    })
                    .ok_or(Error::Invalid("no terms at decision read"))?;
                ensure(!v.cancelled, "decision used unavailable terms")?;
                let ids: BTreeSet<_> = candidates.iter().map(|c| &c.action_id).collect();
                ensure(
                    candidates.len() == ids.len()
                        && candidates
                            .iter()
                            .all(|c| c.predicted_completion_ms.is_none_or(|m| m <= MAX_SAFE))
                        && candidates
                            .iter()
                            .any(|c| &c.action_id == selected_action && c.feasible),
                    "decision needs a unique feasible selected candidate",
                )?;
                self.decisions.push(Decision {
                    trace: r.into(),
                    terms_event: v.proposal_event.clone(),
                    read_event_ids: past
                        .iter()
                        .take_while(|p| p.revision <= *read_revision)
                        .map(|p| p.event.event_id.clone())
                        .collect(),
                    read_revision: *read_revision,
                    terms_revision: *terms_revision,
                    terms: v.terms.clone(),
                    candidates: candidates.clone(),
                    selected_action: selected_action.clone(),
                });
                return Ok(());
            }
            Action::ObserveMilestone {
                terms_revision,
                milestone_id,
                action_id,
            } => {
                let version = self
                    .versions
                    .iter()
                    .find(|v| v.revision == *terms_revision)
                    .ok_or(Error::Invalid("unknown delivery revision"))?;
                let deadline = version.terms.deadline;
                self.finding(
                    r,
                    *terms_revision,
                    Finding::Delivered {
                        milestone_id: milestone_id.clone(),
                        action_id: action_id.clone(),
                        on_time: e.occurred.on(deadline.time_basis) <= deadline.due_ms,
                    },
                )
            }
            Action::ConfirmMiss {
                terms_revision,
                milestone_id,
                feasibility_ref,
                nonfulfilment_ref,
            } => self.finding(
                r,
                *terms_revision,
                Finding::Missed {
                    milestone_id: milestone_id.clone(),
                    feasibility_ref: feasibility_ref.clone(),
                    nonfulfilment_ref: nonfulfilment_ref.clone(),
                },
            ),
            Action::Gap {
                terms_revision,
                reason,
            } => self.finding(r, *terms_revision, Finding::Gap { reason: *reason }),
        }?;
        self.reconcile(r, past.len() + 1, work)
    }
}
