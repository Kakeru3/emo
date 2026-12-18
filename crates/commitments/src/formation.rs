//! A projection is a set of whole possible answers. Reduce each question only
//! after joint evaluation, keeping distinct witnesses even for identical terms.
use crate::{adjudicate::Case, *};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    pub vote: Vote,
    pub events: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Party {
    /// Latest vote common to every order. Empty alternatives indicate silence.
    pub vote: Option<Vote>,
    pub alternatives: BTreeSet<Position>,
}

fn positions(orders: &[Interpretation], id: &Id, roster: &[Id]) -> BTreeMap<Id, Party> {
    roster
        .iter()
        .map(|actor| {
            let alternatives: BTreeSet<_> = orders
                .iter()
                .filter_map(|a| a.consents[id].latest.get(actor).cloned())
                .collect();
            let vote = common(alternatives.iter().map(|p| p.vote));
            (actor.clone(), Party { vote, alternatives })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Consent {
    pub status: ProposalStatus,
    pub agreed_at: Option<Clock>,
    /// Vote IDs for first unanimity or first terminal veto.
    pub witnesses: Vec<Id>,
    /// Includes later statements even when the conclusion is already irreversible.
    pub latest: BTreeMap<Id, Position>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Interpretation {
    /// Proposal event ID (including the original offer) to intrinsic response.
    pub consents: BTreeMap<Id, Consent>,
    pub standings: BTreeMap<Id, ProposalStatus>,
    pub lineage: Vec<Id>,
    pub current: Option<Id>,
    pub current_status: Option<Status>,
    pub outcomes: BTreeMap<Id, Status>,
    pub ties: Vec<Id>,
    pub contradiction: Option<Id>,
    pub precluded_by: BTreeMap<Id, Vec<Id>>,
    /// Observation event ID to reason for exclusion. None means bound on its named version.
    pub findings: BTreeMap<Id, Option<UnboundReason>>,
}

impl Interpretation {
    pub(crate) fn actionable(&self) -> bool {
        self.current.as_ref().is_some_and(|id| {
            matches!(
                self.outcomes[id],
                Status::Active | Status::Unknown | Status::Censored | Status::MissedConfirmed
            )
        })
    }
}

fn common<T: Eq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

impl State {
    pub(crate) fn reconcile(
        &mut self,
        receipt: &Receipt,
        count: usize,
        work: &mut Work,
    ) -> Result<()> {
        // No binding from an earlier receipt order is a premise in this order.
        for v in &mut self.versions {
            v.findings
                .extend(v.unbound_findings.drain(..).map(|(m, f, _)| (m, f)));
            v.findings.sort_by_key(|(m, _)| m.received_revision);
        }
        let case = Case::new(self);
        let mut alternatives = BTreeSet::new();
        let mut bytes = 0;
        self.order_count = order::enumerate(case.ticks(), count, work, |ranks| {
            let result = case.evaluate(ranks);
            if !alternatives.contains(&result) {
                limit(alternatives.len() < MAX_ALTERNATIVES, "joint alternatives")?;
                bytes += size(&result)?;
                limit(bytes <= MAX_OUTPUT_BYTES, "joint alternative bytes")?;
                alternatives.insert(result);
            }
            Ok(())
        })?;
        if let Action::ObserveMilestone { terms_revision, .. }
        | Action::ConfirmMiss { terms_revision, .. } = receipt.event.action
        {
            let subject = &self.versions[terms_revision as usize - 1].proposal_event;
            ensure(
                !alternatives.iter().all(|a| {
                    a.contradiction.as_ref() == Some(subject)
                        && a.findings[&receipt.event.event_id]
                            == Some(UnboundReason::ContradictoryEvidence)
                }),
                "on-time delivery conflicts with confirmed miss on the same effective terms",
            )?;
        }
        self.alternatives = alternatives.into_iter().collect();
        self.register(receipt.revision);
        self.project_versions();
        self.conflicting_proposals = self.conflicts();
        Ok(())
    }

    // Allocate once, when a proposal first has intrinsic unanimity in every order.
    // The local number, parent, payload and first registration are never replaced.
    fn register(&mut self, revision: u64) {
        use ProposalStatus::*;
        let req = self.request.as_mut().expect("validated request");
        let consent = |id: &Id| {
            common(self.alternatives.iter().map(|a| a.consents[id].status)).unwrap_or(Ambiguous)
        };
        let original = &req.offered.event_id;
        req.status = consent(original);
        req.positions = positions(
            &self.alternatives,
            original,
            std::slice::from_ref(&req.offer.promisor),
        );
        let mut new = Vec::new();
        if req.status == Agreed && self.versions.is_empty() {
            new.push((original.clone(), None, req.offer.terms.clone(), false));
        }
        for (id, p) in &mut self.proposals {
            p.consent = consent(id);
            p.positions = positions(&self.alternatives, id, &p.required_authorizers);
            p.status =
                common(self.alternatives.iter().map(|a| a.standings[id])).unwrap_or(Ambiguous);
            if p.consent == Agreed && !self.versions.iter().any(|v| v.proposal_event == *id) {
                let (terms, cancelled) = match &p.change {
                    Change::Replace { terms } => (terms.clone(), false),
                    Change::Cancel {} => (
                        self.versions[p.base_revision as usize - 1].terms.clone(),
                        true,
                    ),
                };
                new.push((id.clone(), Some(p.base_event.clone()), terms, cancelled));
            }
        }
        for (proposal_event, parent_event, terms, cancelled) in new {
            self.versions.push(Version {
                revision: self.versions.len() as u64 + 1,
                terms,
                cancelled,
                proposal_event,
                parent_event,
                effective_at: None,
                possible_starts: BTreeSet::new(),
                registered_agreements: BTreeSet::new(),
                known_at_revision: revision,
                possible_outcomes: BTreeSet::new(),
                agreement_event_ids: vec![],
                supported_lineage: false,
                contested_outcomes: false,
                contested_base: None,
                precluded_by: None,
                findings: vec![],
                unbound_findings: vec![],
            });
        }
    }

    fn project_versions(&mut self) {
        let orders = &self.alternatives;
        let marks: BTreeMap<_, _> = self
            .versions
            .iter()
            .flat_map(|v| &v.findings)
            .map(|(m, _)| (m.event_id.clone(), m.clone()))
            .collect();
        self.contested_revision = common(orders.iter().map(|a| a.contradiction.as_ref()))
            .flatten()
            .and_then(|id| self.versions.iter().find(|v| &v.proposal_event == id))
            .map(|v| v.revision);
        let mut contested = BTreeSet::new();
        for v in &mut self.versions {
            let id = &v.proposal_event;
            v.possible_outcomes = orders
                .iter()
                .map(|a| a.outcomes.get(id).copied().unwrap_or(Status::Superseded))
                .collect();
            v.supported_lineage = !v.possible_outcomes.contains(&Status::Superseded);
            v.contested_outcomes = v.possible_outcomes.contains(&Status::Contested);
            v.contested_base = self.contested_revision.filter(|_| {
                v.parent_event
                    .as_ref()
                    .is_some_and(|p| contested.contains(p))
            });
            if v.contested_base.is_some() || self.contested_revision == Some(v.revision) {
                contested.insert(id.clone());
            }
            v.registered_agreements
                .extend(orders.iter().filter_map(|a| a.consents[id].agreed_at));
            v.possible_starts = orders
                .iter()
                .filter(|a| a.outcomes.contains_key(id))
                .filter_map(|a| a.consents[id].agreed_at)
                .collect();
            v.effective_at = if v.supported_lineage {
                common(orders.iter().map(|a| a.consents[id].agreed_at)).flatten()
            } else {
                None
            };
            v.agreement_event_ids.clear();
            if let Some(Some(ids)) = common(orders.iter().map(|a| {
                let c = &a.consents[id];
                c.agreed_at.map(|_| &c.witnesses)
            })) {
                v.agreement_event_ids.push(id.clone());
                v.agreement_event_ids.extend(ids.iter().cloned());
            }
            v.precluded_by = common(orders.iter().map(|a| a.precluded_by.get(id)))
                .flatten()
                .filter(|ids| ids.len() == 1)
                .map(|ids| marks[&ids[0]].clone());

            for (mark, finding) in std::mem::take(&mut v.findings) {
                let disposition = common(orders.iter().map(|a| a.findings[&mark.event_id]));
                let reason = disposition.unwrap_or(Some(UnboundReason::IncomparableClocks));
                if let Some(reason) = reason {
                    v.unbound_findings.push((mark, finding, reason));
                } else {
                    v.findings.push((mark, finding));
                }
            }
        }
    }

    fn conflicts(&self) -> Vec<Id> {
        let orders = &self.alternatives;
        let mut i = 0;
        while common(orders.iter().map(|a| a.lineage.get(i)))
            .flatten()
            .is_some()
        {
            i += 1;
        }
        // Name the first unresolved successors, not the last visible descendant
        // of one of the conflicting proposals.
        let mut names = BTreeSet::new();
        for order in orders {
            if let Some(id) = order.lineage.get(i) {
                names.insert(id.clone());
            } else {
                names.extend(order.ties.iter().cloned());
            }
        }
        names.into_iter().collect()
    }

    pub(crate) fn status_at(&mut self, now: Clock) -> Option<Status> {
        for v in &mut self.versions {
            v.possible_outcomes = v
                .possible_outcomes
                .iter()
                .map(|s| s.at(now, v.terms.deadline))
                .collect();
        }
        let req = self.request.as_ref()?;
        for order in &mut self.alternatives {
            for (id, status) in &mut order.outcomes {
                let deadline = match self.proposals.get(id).map(|p| &p.change) {
                    Some(Change::Cancel {}) => continue,
                    Some(Change::Replace { terms }) => terms.deadline,
                    None => req.offer.terms.deadline,
                };
                *status = status.at(now, deadline);
            }
            order.current_status = if order.contradiction.is_some() || !order.ties.is_empty() {
                Some(Status::Contested)
            } else {
                order.current.as_ref().map(|id| order.outcomes[id])
            };
        }
        if self.conflicting_proposals.is_empty() {
            common(self.alternatives.iter().map(|a| a.current_status))
                .unwrap_or(Some(Status::Contested))
        } else {
            Some(Status::Contested)
        }
    }
}
