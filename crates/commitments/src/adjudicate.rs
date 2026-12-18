//! Evaluate consent, succession and every observation in **one** occurrence order.
use crate::{order::Ranks, *};

fn priority(vote: Vote) -> u8 {
    match vote {
        Vote::Decline => 2,
        Vote::Defer => 1,
        Vote::Assent => 0,
    }
}

fn consent(replies: &[(Mark, Vote)], required: usize, rank: &Ranks) -> Consent {
    use ProposalStatus::*;
    let mut result = Consent {
        status: Awaiting,
        agreed_at: None,
        witnesses: vec![],
        latest: BTreeMap::new(),
    };
    let mut votes: Vec<_> = replies.iter().collect();
    votes.sort_by_key(|(m, _)| rank[&m.occurred]);
    for batch in votes.chunk_by(|a, b| a.0.occurred == b.0.occurred) {
        let mut positions: BTreeMap<Id, Position> = BTreeMap::new();
        for (mark, vote) in batch.iter().copied() {
            let position = positions
                .entry(mark.actor.clone())
                .or_insert_with(|| Position {
                    vote: *vote,
                    events: vec![],
                });
            if priority(*vote) > priority(position.vote) {
                position.vote = *vote;
                position.events.clear();
            }
            if position.vote == *vote {
                position.events.push(mark.event_id.clone());
            }
        }
        for (party, mut position) in positions {
            position.events.sort();
            result.latest.insert(party, position);
        }
        // The current expressions can change after ratification or veto.
        // The evidence of the first closing batch remains a separate question.
        if result.status != Awaiting {
            continue;
        }
        if result.latest.values().any(|p| p.vote == Vote::Decline) {
            result.status = Declined;
        } else if result.latest.len() == required
            && result.latest.values().all(|p| p.vote == Vote::Assent)
        {
            result.status = Agreed;
            result.agreed_at = Some(batch[0].0.occurred);
        } else {
            continue;
        }
        for p in result.latest.values() {
            if result.status == Agreed || p.vote == Vote::Decline {
                result.witnesses.extend(p.events.iter().cloned());
            }
        }
        result.witnesses.sort();
    }
    result
}

struct Interval<'a> {
    start: Clock,
    end: Option<Clock>,
    deadline: Deadline,
    rank: &'a Ranks,
}

impl Interval<'_> {
    fn excludes(&self, at: Clock, finding: &Finding) -> Option<UnboundReason> {
        use UnboundReason::*;
        if self.rank[&at] < self.rank[&self.start] {
            return Some(BeforeEffectiveTerms);
        }
        if let Finding::Missed { .. } = finding {
            // The observation supports absence at the deadline. It may be made
            // after a successor starts, but the deadline must belong to this version.
            let Deadline { time_basis, due_ms } = self.deadline;
            if due_ms < self.start.on(time_basis) {
                return Some(BeforeEffectiveTerms);
            }
            return self
                .end
                .filter(|t| due_ms >= t.on(time_basis))
                .map(|_| DeadlineSuperseded);
        }
        self.end
            .filter(|end| self.rank[&at] >= self.rank[end])
            .map(|_| SupersededAtOccurrence)
    }

    fn assess(&mut self, observations: &[(Mark, Finding)], out: &mut Interpretation) -> Status {
        // First check whether the obligation was already met before the possible
        // succession. In that case the successor never obtains an interval.
        let fulfilled = observations.iter().any(|(m, f)| {
            matches!(f, Finding::Delivered { on_time: true, .. })
                && self.excludes(m.occurred, f).is_none()
        });
        if fulfilled {
            self.end = None;
        }
        let mut miss = false;
        let mut gap = None;
        for (mark, finding) in observations {
            let reason = self.excludes(mark.occurred, finding);
            out.findings.insert(mark.event_id.clone(), reason);
            if reason.is_some() {
                continue;
            }
            match finding {
                Finding::Missed { .. } => miss = true,
                Finding::Gap { reason } => {
                    let slot = (self.rank[&mark.occurred], *reason == Gap::Censored);
                    gap = Some(gap.map_or(slot, |old: (usize, bool)| old.max(slot)));
                }
                Finding::Delivered { .. } => {}
            }
        }
        match (fulfilled, miss, gap) {
            (true, true, _) => {
                for (m, f) in observations {
                    if matches!(
                        f,
                        Finding::Delivered { on_time: true, .. } | Finding::Missed { .. }
                    ) && out.findings[&m.event_id].is_none()
                    {
                        out.findings.insert(
                            m.event_id.clone(),
                            Some(UnboundReason::ContradictoryEvidence),
                        );
                    }
                }
                Status::Contested
            }
            (true, false, _) => Status::Fulfilled,
            (false, true, _) => Status::MissedConfirmed,
            (_, _, Some((_, true))) => Status::Censored,
            (_, _, Some((_, false))) => Status::Unknown,
            (_, _, None) => Status::Active,
        }
    }
}

// Index immutable references once for the entire search. Numerical version IDs
// are never inferred from the route taken through a possible order.
pub(crate) struct Case<'a> {
    request: &'a Request,
    proposals: &'a BTreeMap<Id, Proposal>,
    children: BTreeMap<&'a Id, Vec<&'a Proposal>>,
    versions: BTreeMap<&'a Id, &'a Version>,
}

impl<'a> Case<'a> {
    pub(crate) fn new(state: &'a State) -> Self {
        let mut case = Self {
            request: state.request.as_ref().expect("validated offer"),
            proposals: &state.proposals,
            children: BTreeMap::new(),
            versions: state
                .versions
                .iter()
                .map(|v| (&v.proposal_event, v))
                .collect(),
        };
        for p in state.proposals.values() {
            case.children.entry(&p.base_event).or_default().push(p);
        }
        case
    }

    pub(crate) fn ticks(&self) -> BTreeSet<Clock> {
        let mut ticks = BTreeSet::new();
        ticks.insert(self.request.offered.occurred);
        ticks.extend(self.request.replies.iter().map(|(m, _)| m.occurred));
        for p in self.proposals.values() {
            ticks.insert(p.proposed.occurred);
            ticks.extend(p.replies.iter().map(|(m, _)| m.occurred));
        }
        for v in self.versions.values() {
            ticks.extend(v.findings.iter().map(|(m, _)| m.occurred));
        }
        ticks
    }

    pub(crate) fn evaluate(&self, rank: &Ranks) -> Interpretation {
        let mut out = Interpretation::default();
        let offer = &self.request.offered.event_id;
        out.consents
            .insert(offer.clone(), consent(&self.request.replies, 1, rank));
        for (id, p) in self.proposals {
            out.consents.insert(
                id.clone(),
                consent(&p.replies, p.required_authorizers.len(), rank),
            );
            out.standings.insert(id.clone(), ProposalStatus::Superseded);
        }
        if out.consents[offer].status == ProposalStatus::Agreed {
            self.follow(offer, rank, &mut out);
        }
        // Follow the actual parent links for indirect preclusion as well.
        // A signed child of a precluded agreement has no interval of its own.
        let mut blocked: Vec<_> = out.precluded_by.keys().cloned().collect();
        while let Some(parent) = blocked.pop() {
            for p in self.children.get(&parent).into_iter().flatten() {
                let id = &p.proposed.event_id;
                if out.consents[id].status == ProposalStatus::Agreed {
                    out.precluded_by
                        .insert(id.clone(), out.precluded_by[&parent].clone());
                    blocked.push(id.clone());
                }
            }
        }
        for (id, v) in &self.versions {
            let reason = if out.precluded_by.contains_key(*id) {
                UnboundReason::BaseAlreadyFulfilled
            } else {
                UnboundReason::UnsupportedAgreement
            };
            for (m, _) in &v.findings {
                out.findings
                    .entry(m.event_id.clone())
                    .or_insert(Some(reason));
            }
        }
        out
    }

    fn follow(&self, mut id: &'a Id, rank: &Ranks, out: &mut Interpretation) {
        loop {
            out.lineage.push(id.clone());
            let start = out.consents[id]
                .agreed_at
                .expect("only follow agreed proposals");
            let terms = if let Some(p) = self.proposals.get(id) {
                match &p.change {
                    Change::Cancel {} => {
                        out.outcomes
                            .insert(id.clone(), Status::CancelledByAgreement);
                        out.current = Some(id.clone());
                        return;
                    }
                    Change::Replace { terms } => terms,
                }
            } else {
                &self.request.offer.terms
            };
            let children = self
                .children
                .get(id)
                .into_iter()
                .flatten()
                .filter(|p| rank[&p.proposed.occurred] >= rank[&start]);
            let end = children
                .clone()
                .filter_map(|p| out.consents[&p.proposed.event_id].agreed_at)
                .min_by_key(|t| rank[t]);
            let mut interval = Interval {
                start,
                end,
                deadline: terms.deadline,
                rank,
            };
            let observations = self
                .versions
                .get(id)
                .map_or(&[][..], |v| v.findings.as_slice());
            let outcome = interval.assess(observations, out);
            out.outcomes.insert(id.clone(), outcome);
            if outcome == Status::Contested {
                out.contradiction = Some(id.clone());
                return;
            }

            let mut first = Vec::new();
            for child in children {
                let key = &child.proposed.event_id;
                let c = &out.consents[key];
                if outcome == Status::Fulfilled {
                    if let Some(at) = c.agreed_at {
                        let mut ids: Vec<_> = observations
                            .iter()
                            .filter(|(m, f)| {
                                matches!(f, Finding::Delivered { on_time: true, .. })
                                    && out.findings[&m.event_id].is_none()
                                    && rank[&m.occurred] < rank[&at]
                            })
                            .map(|(m, _)| m.event_id.clone())
                            .collect();
                        ids.sort();
                        out.precluded_by.insert(key.clone(), ids);
                    }
                } else if c.agreed_at.is_some() && c.agreed_at == end {
                    first.push(key);
                } else if c.status == ProposalStatus::Declined || end.is_none() {
                    out.standings.insert(key.clone(), c.status);
                }
            }
            match first.as_slice() {
                [] => {
                    out.current = Some(id.clone());
                    return;
                }
                [one] => {
                    id = one;
                    out.standings.insert(id.clone(), ProposalStatus::Agreed);
                }
                _ => {
                    for contender in first {
                        out.ties.push(contender.clone());
                        out.standings
                            .insert(contender.clone(), ProposalStatus::Ambiguous);
                    }
                    return;
                }
            }
        }
    }
}
