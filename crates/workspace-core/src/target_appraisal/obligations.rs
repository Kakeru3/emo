use super::{trace::GAP, *};
impl Deadline {
    fn now(self, t: Time) -> u64 {
        match self.time_basis {
            Basis::WorldSim => t.world_ms,
            Basis::AiLogical => t.ai_ms,
        }
    }
    fn urgency(self, duration: u64, t: Time) -> Result<f32> {
        let remaining = self.due_ms.saturating_sub(self.now(t));
        let scale = duration.max(1000);
        // Subtract in integers first, including near 2^53.
        clip(scale.saturating_sub(remaining) as f32 / scale as f32, 0.)
    }
}
impl Terms {
    fn validate(&self, duration: u64) -> Result {
        ids(&[&self.id, &self.success])?;
        positive(self.revision)?;
        positive(duration)?;
        check(
            self.deadline.is_none_or(|d| d.due_ms <= MAX_MS),
            Error::Range,
        )
    }
}

impl Agreement {
    /// For an old miss to remain confirmed its deadline must precede the
    /// successor in every possible order. Only undominated votes can be
    /// last. Never combine coordinates from two crossed votes into a time.
    fn starts_after(&self, d: Deadline) -> bool {
        self.assents.iter().all(|vote| {
            let t = vote.receipt.occurred;
            d.due_ms < d.now(t)
                || self.assents.iter().any(|other| {
                    let u = other.receipt.occurred;
                    t != u && t.by(u)
                })
        })
    }
}

impl Commitment {
    // The journal has one fixed scope. Receipt revisions belong to one
    // commitment across all its terms versions.
    fn prior_reads<'a>(&self, history: &'a [Cycle]) -> impl DoubleEndedIterator<Item = &'a Self> {
        history
            .iter()
            .flat_map(|c| &c.commitments)
            .filter(move |x| x.terms.id == self.terms.id)
    }

    fn disposition(&self) -> Option<&Receipt> {
        match &self.standing {
            Standing::Fulfilled(r)
            | Standing::CancelledByAgreement(r)
            | Standing::MissedConfirmed(r)
            | Standing::Superseded(r) => Some(r),
            _ => None,
        }
    }
    /// Only simple, upstream-certified succession is projected here. A
    /// pending row without agreement does not replace the last known proof.
    fn verify_change(&self, new: &Agreement, history: &[Cycle]) -> Result {
        let known = self
            .prior_reads(history)
            .rev()
            .find_map(|x| x.agreement.as_ref().map(|proof| (x, proof)));
        let Some((prior, parent)) = known else {
            // First observation can already be a later version.
            return Ok(());
        };
        // An omitted intervening version may have changed either field
        // before a later replacement restored an earlier term.
        check(
            self.terms.revision > prior.terms.revision + 1
                || matches!(self.standing, Standing::CancelledByAgreement(_))
                || self.terms.success != prior.terms.success
                || self.terms.deadline != prior.terms.deadline,
            Error::Agreement,
        )?;
        let own = new.proposed_by == self.promisor;
        for vote in &parent.assents {
            let r = &vote.receipt;
            // For own proposals check the receipts available at the send
            // instant. A counterparty need not wait for our local delivery.
            check(
                r.revision < new.proposal.revision
                    && r.received.by(new.proposal.received)
                    && r.occurred.by(new.proposal.occurred)
                    && (!own || r.received.by(new.proposal.occurred)),
                Error::Agreement,
            )?;
        }
        if matches!(prior.standing, Standing::MissedConfirmed(_)) {
            check(
                prior.terms.deadline.is_some_and(|d| new.starts_after(d)),
                Error::Agreement,
            )?;
        }
        Ok(())
    }

    fn verify(&self, c: &Cycle, prior: Option<&Commitment>, history: &[Cycle]) -> Result {
        check(
            self.scope == c.scope && self.promisor == c.scope.agent_id,
            Error::Scope,
        )?;
        check(self.read_at == c.at.time, Error::Clock)?;
        positive(self.read_revision)?;
        self.terms.validate(self.expected_duration_ms)?;
        unit(self.importance)?;
        let people = &self.counterparties;
        let required = &self.required_authorizers;
        check(
            (1..=64).contains(&people.len()) && required.len() <= 65,
            Error::Capacity,
        )?;
        distinct(people)?;
        distinct(required)?;
        check(
            !people.contains(&self.promisor)
                && (c.scope.target_kind != TargetKind::Entity
                    || people.contains(&c.scope.target_ref))
                && required.iter().any(|id| people.contains(id))
                && required
                    .iter()
                    .all(|id| id == &self.promisor || people.contains(id)),
            Error::Agreement,
        )?;
        if let Some(old) = prior {
            check(
                self.read_revision >= old.read_revision
                    && old.terms.revision <= self.terms.revision
                    && &old.counterparties == people
                    && &old.required_authorizers == required,
                Error::Agreement,
            )?;
            if old.terms.revision == self.terms.revision {
                check(
                    old.terms == self.terms
                        && (old.agreement.is_none() || old.agreement == self.agreement),
                    Error::Agreement,
                )?;
            }
            if old.read_revision == self.read_revision {
                check(
                    self.terms == old.terms
                        && self.agreement == old.agreement
                        && (self.standing == old.standing
                            || (old.standing == Standing::Active
                                && self.standing == Standing::OverdueUnknown)),
                    Error::Agreement,
                )?;
            }
            if old.disposition().is_some() {
                let successor = matches!(old.standing, Standing::MissedConfirmed(_))
                    && self.terms.revision > old.terms.revision;
                check(
                    successor || (self.terms == old.terms && self.standing == old.standing),
                    Error::Agreement,
                )?;
            }
            if self.agreement != old.agreement
                && let Some(new) = &self.agreement
            {
                check(
                    new.assents
                        .iter()
                        .any(|a| a.receipt.revision > old.read_revision),
                    Error::Agreement,
                )?;
                self.verify_change(new, history)?;
            }
            if let Some(r) = self.disposition()
                && old.disposition().is_none()
            {
                check(r.revision > old.read_revision, Error::Agreement)?;
            }
        }
        let overdue = self
            .terms
            .deadline
            .is_some_and(|d| d.now(self.read_at) > d.due_ms);
        match &self.standing {
            Standing::Active => check(!overdue, Error::Agreement)?,
            Standing::OverdueUnknown => check(overdue, Error::Agreement)?,
            Standing::Fulfilled(r) => check(
                self.terms
                    .deadline
                    .is_none_or(|d| d.now(r.occurred) <= d.due_ms),
                Error::Agreement,
            )?,
            _ => (),
        }
        check(
            self.prediction.is_none() || self.standing == Standing::Active,
            Error::Forecast,
        )?;
        let Some(a) = &self.agreement else {
            return check(
                matches!(self.standing, Standing::Censored | Standing::Indeterminate),
                Error::Agreement,
            );
        };
        check(a.terms == self.terms, Error::Agreement)?;
        let initial = self.terms.revision == 1;
        check(
            people.contains(&a.proposed_by) || (!initial && a.proposed_by == self.promisor),
            Error::Agreement,
        )?;
        let expected = if initial {
            std::slice::from_ref(&self.promisor)
        } else {
            required
        };
        check(expected.len() == a.assents.len(), Error::Agreement)?;
        let mut voters = BTreeSet::new();
        for assent in &a.assents {
            let r = &assent.receipt;
            check(
                voters.insert(&assent.by)
                    && expected.contains(&assent.by)
                    && a.proposal.revision < r.revision
                    && a.proposal.occurred.by(r.occurred),
                Error::Agreement,
            )?;
            if let Standing::MissedConfirmed(miss) = &self.standing {
                check(
                    self.terms.deadline.is_some_and(|d| {
                        d.now(r.occurred) <= d.due_ms && d.due_ms < d.now(miss.occurred)
                    }),
                    Error::Agreement,
                )?;
            }
            if let Some(end) = self.disposition() {
                check(
                    r.revision < end.revision && r.occurred.by(end.occurred),
                    Error::Agreement,
                )?;
            }
        }
        Ok(())
    }
}

impl State {
    fn completion(&mut self, terms: &Terms, prediction: Option<&Completion>, c: &Cycle) -> Result {
        if let Some(p) = prediction {
            check(
                p.at == c.at && p.predictor == self.profile.predictor && &p.terms == terms,
                Error::Forecast,
            )?;
            unit(p.probability)?;
            self.payload(&p.payload_id)?;
        }
        Ok(())
    }

    fn register_receipts(&mut self, x: &Commitment, history: &[Cycle]) -> Result<Vec<String>> {
        let mut evidence = vec![];
        if let Some(a) = &x.agreement {
            let mut records = vec![(&a.proposed_by, &a.proposal)];
            records.extend(a.assents.iter().map(|v| (&v.by, &v.receipt)));
            if let Some(end) = x.disposition() {
                records.push((&x.promisor, end));
            }
            records.sort_by_key(|(_, r)| r.revision);
            let mut last = 0;
            let mut received = Time::default();
            for (actor, r) in records {
                check(
                    last < r.revision
                        && r.revision <= x.read_revision
                        && received.by(r.received)
                        && r.occurred.by(r.received)
                        && r.received.by(x.read_at),
                    Error::Agreement,
                )?;
                last = r.revision;
                received = r.received;
                let binding = (x.terms.clone(), actor.clone(), r.clone());
                check(!evidence.contains(&r.event_id), Error::Collision)?;
                if let Some(prior) = self.agreement_events.get(&r.event_id) {
                    check(prior == &binding, Error::Collision)?;
                } else {
                    self.unused_record(&r.event_id)?;
                    // Even a pending read covers its whole receipt prefix.
                    // The first covering read bounds all subsequent ones
                    // because both read clocks are nondecreasing. Smaller
                    // prefixes impose no upper or lower time bound.
                    if let Some(first) = x
                        .prior_reads(history)
                        .find(|h| r.revision <= h.read_revision)
                    {
                        check(r.received.by(first.read_at), Error::Agreement)?;
                    }
                    // A later projection can reveal an earlier proposal or
                    // vote. Interleave by receipt revision, including old
                    // disposition evidence, without sorting occurrence times.
                    for (terms, _, prior) in self.agreement_events.values() {
                        if terms.id == x.terms.id {
                            check(
                                (prior.revision < r.revision && prior.received.by(r.received))
                                    || (r.revision < prior.revision
                                        && r.received.by(prior.received)),
                                Error::Agreement,
                            )?;
                        }
                    }
                    self.agreement_events.insert(r.event_id.clone(), binding);
                }
                evidence.push(r.event_id.clone());
            }
        }
        Ok(evidence)
    }

    pub(super) fn obligations(&mut self, c: &Cycle, f: &mut Frame, history: &[Cycle]) -> Result {
        let mut ids = BTreeSet::new();
        let mut total = 0.;
        let mut weighted = 0.;
        let mut missing = false;
        let mut has_active = false;
        let mut scale = 0.0_f32;
        for x in &c.commitments {
            let id = &x.terms.id;
            check(ids.insert(id), Error::Collision)?;
            x.verify(c, self.commitments.get(id), history)?;
            self.completion(&x.terms, x.prediction.as_ref(), c)?;
            let evidence = self.register_receipts(x, history)?;
            f.events.extend(evidence.iter().cloned());
            self.commitments.insert(id.clone(), x.clone());
            let mut item = Obligation {
                terms: x.terms.clone(),
                standing: x.standing.clone(),
                read_revision: x.read_revision,
                evidence,
                importance: x.importance,
                urgency: None,
                probability: None,
                status: GapStatus::Excluded,
                weighted_gap: None,
            };
            if matches!(x.standing, Standing::Censored | Standing::Indeterminate) {
                item.status = GapStatus::Pending;
                missing = true;
            } else if x.disposition().is_none() {
                if let Some(d) = x.terms.deadline {
                    let urgency = d.urgency(x.expected_duration_ms, c.at.time)?;
                    maximize(&mut f.audit.next.commitment_urgency, urgency);
                    let probability = if let Some(p) = &x.prediction {
                        f.forecasts.insert(p.payload_id.clone());
                        item.status = GapStatus::Forecast;
                        p.probability
                    } else {
                        item.status = GapStatus::Fallback;
                        missing = true;
                        0.5
                    };
                    let part = x.importance * urgency * (1. - probability);
                    if x.importance > 0. {
                        if x.importance > scale {
                            let factor = scale / x.importance;
                            weighted *= factor;
                            total *= factor;
                            scale = x.importance;
                        }
                        let normalized = x.importance / scale;
                        weighted += normalized * urgency * (1. - probability);
                        total += normalized;
                    }
                    item.urgency = Some(urgency);
                    item.probability = Some(probability);
                    item.weighted_gap = Some(part);
                } else {
                    item.status = GapStatus::NoDeadline;
                    missing = true;
                }
                has_active = true;
            }
            f.audit.obligations.push(item);
        }
        missing |= has_active && total == 0.;
        let gap = if total > 0. { weighted / total } else { 0. };
        f.steady(GAP, gap, if missing { 0. } else { 1. }, missing)?;
        if !missing {
            f.audit.next.obligation_gap = Some(gap);
        }
        Ok(())
    }

    pub(super) fn goals(&mut self, c: &Cycle, f: &mut Frame) -> Result {
        let mut ids = BTreeSet::new();
        for g in &c.goals {
            check(ids.insert(&g.terms.id), Error::Collision)?;
            g.terms.validate(g.expected_duration_ms)?;
            self.completion(&g.terms, g.prediction.as_ref(), c)?;
            let cause = if let Some(id) = &g.cause_event {
                let a = self
                    .applied
                    .get(id)
                    .filter(|x| x.at == c.at)
                    .ok_or(Error::Evidence)?;
                Some(&a.observation)
            } else {
                None
            };
            let previous = self.goals.iter().find(|old| old.terms.id == g.terms.id);
            let before = previous.and_then(|old| old.prediction.clone());
            let related = g.target.as_ref() == Some(&self.scope.target_ref);
            let mut row = Progress {
                goal_id: g.terms.id.clone(),
                event_id: g.cause_event.clone(),
                before,
                after: g.prediction.clone(),
                status: GoalStatus::Unrelated,
                block: None,
                urgency: None,
            };
            if related {
                if g.project
                    && let Some(d) = g.terms.deadline
                {
                    let u = d.urgency(g.expected_duration_ms, c.at.time)?;
                    maximize(&mut f.audit.next.project_urgency, u);
                    row.urgency = Some(u);
                }
                row.status = match (cause, previous, row.before.as_ref(), row.after.as_ref()) {
                    (None, ..) => GoalStatus::NoEvent,
                    (_, None, ..) => GoalStatus::NoBefore,
                    (_, Some(old), ..)
                        if old.terms != g.terms
                            || old.target != g.target
                            || old.project != g.project =>
                    {
                        GoalStatus::TermsChanged
                    }
                    _ if g.terms.deadline.is_none() => GoalStatus::NoDeadline,
                    (Some(event), _, Some(b), Some(a)) => {
                        if !b.at.time.by(event.occurred) || b.at.time == event.occurred {
                            GoalStatus::PredatesForecast
                        } else {
                            let block = g.priority * (b.probability - a.probability).max(0.);
                            row.block = Some(block);
                            if g.project {
                                maximize(&mut f.audit.next.project_block, block);
                            }
                            f.forecasts
                                .extend([a.payload_id.clone(), b.payload_id.clone()]);
                            GoalStatus::Compared
                        }
                    }
                    _ => GoalStatus::MissingPrediction,
                };
            }
            f.audit.progress.push(row);
        }
        Ok(())
    }
}
