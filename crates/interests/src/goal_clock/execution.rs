use super::*;

impl Memory {
    pub(super) fn receive(
        &mut self,
        clock: &Clock,
        input: &Cycle,
        after: &mut Position,
        reasons: &mut Vec<Reason>,
    ) -> Result<Vec<Receipt>> {
        let now = after.head.point;
        self.probe
            .expire(&clock.setup.config, now.revision, now.ai_ms);
        for (topic, interest) in &self.probe.interests {
            if interest.status == Status::Expired && interest.changed_at_revision == now.revision {
                reasons.push(Reason::Expired {
                    topic: topic.clone(),
                    evidence: interest.evidence.clone(),
                });
            }
        }

        let mut receipts = Vec::new();
        for record in &input.records {
            let late = record.occurred.revision < now.revision;
            // The original binding can already be gone. Compare before
            // resolving the slot or looking at the active interest.
            if let Some((old, first)) = self.records.get(&record.id) {
                if encode(old)? != encode(record)? {
                    return Err("record ID collision".into());
                }
                receipts.push(Receipt {
                    first_applied: *first,
                    duplicate: true,
                    late,
                });
                continue;
            }
            if record.series != clock.setup.series {
                return Err("foreign record".into());
            }
            clock.check_point(record.occurred, now)?;
            identifiers(&[&record.id, &record.source, &record.evidence])?;
            if !self.evidence.insert(record.evidence.clone()) {
                return Err("record evidence already bound".into());
            }
            self.accept(record, after, reasons)?;
            self.records
                .insert(record.id.clone(), (record.clone(), now));
            receipts.push(Receipt {
                first_applied: now,
                duplicate: false,
                late,
            });
        }
        Ok(receipts)
    }

    fn accept(
        &mut self,
        record: &Record,
        after: &mut Position,
        reasons: &mut Vec<Reason>,
    ) -> Result<()> {
        let now = after.head.point;
        let id = &record.id;
        match &record.change {
            Change::Observation(kind) => {
                reasons.push(Reason::Observation {
                    record: id.clone(),
                    kind: *kind,
                });
            }
            Change::Episode(ep) => {
                bounded(&[ep.duration_ms])?;
                self.probe.observe(id, now.revision, now.ai_ms, ep)?;
            }
            Change::Withdraw { topic, episode } => {
                let (_, presented) = self.records.get(episode).ok_or("unknown episode")?;
                if presented.revision > record.occurred.revision
                    || self
                        .probe
                        .interests
                        .get(topic)
                        .is_some_and(|i| i.formed_at_revision > record.occurred.revision)
                {
                    return Err("withdrawal predates its evidence or interest".into());
                }
                self.probe.withdraw(topic, episode, now.revision)?;
                reasons.push(Reason::Withdrawn(id.clone()));
            }
            Change::Cancel(chosen) => {
                if after.selected.as_ref() != Some(chosen)
                    || record.occurred.revision <= chosen.revision
                {
                    return Err("cancellation does not follow the selected policy".into());
                }
                self.retire(after);
                reasons.push(Reason::Cancelled(id.clone()));
            }
            Change::Execution { key, report } => {
                self.execution(record, key, report, after, reasons)?;
            }
            Change::Budget {
                key,
                action,
                free_ms,
                max_score_loss,
            } => {
                bounded(&[*free_ms])?;
                validate_loss(*max_score_loss)?;
                let slot = match_slot(after, key, record.occurred)?;
                if slot.stop_requested_at.is_some()
                    || slot.budget.is_some()
                    || !slot.start.as_ref().is_some_and(|s| {
                        &s.action == action && s.occurred.revision <= record.occurred.revision
                    })
                {
                    return Err("budget requires a unique confirmed current execution".into());
                }
                slot.budget = Some(Budget {
                    record: id.clone(),
                    applied_revision: now.revision,
                    free_ms: *free_ms,
                    max_score_loss: *max_score_loss,
                });
            }
        }
        Ok(())
    }

    // Revocation never closes a slot. A later report can still refer to it.
    pub(super) fn retire(&mut self, after: &mut Position) {
        if let Some(chosen) = after.selected.take() {
            if let Some(slot) = &mut after.slot
                && slot.key.chosen == chosen
            {
                slot.stop_requested_at = Some(after.head.point);
            }
            self.retired.insert(chosen.plan.id);
        }
    }

    fn execution(
        &mut self,
        record: &Record,
        key: &SlotKey,
        report: &Execution,
        after: &mut Position,
        reasons: &mut Vec<Reason>,
    ) -> Result<()> {
        let occurred = record.occurred;
        let slot = match_slot(after, key, occurred)?;
        let start = slot.start.as_ref();
        let id = record.id.clone();
        match report {
            Execution::Start(action) => {
                identifiers(&[&action.action_id, &action.step_id])?;
                if start.is_some()
                    || occurred.ai_ms > key.chosen.plan.valid_through_ai_ms
                    || slot
                        .stop_requested_at
                        .is_some_and(|p| occurred.revision >= p.revision)
                    || !self.actions.insert(action.action_id.clone())
                    || !self.steps.insert(action.step_id.clone())
                {
                    return Err("duplicate, expired or revoked execution start".into());
                }
                slot.start = Some(Start {
                    record: id,
                    occurred,
                    action: action.clone(),
                });
                return Ok(());
            }
            Execution::Unknown(action) => {
                if slot.unknown_record.is_some()
                    || start.map(|s| &s.action) != action.as_ref()
                    || start.is_some_and(|s| occurred.revision < s.occurred.revision)
                {
                    return Err("invalid or repeated unknown transition".into());
                }
                slot.unknown_record = Some(id.clone());
                reasons.push(Reason::Unknown(id));
            }
            Execution::End { action, delay } => {
                if !start.is_some_and(|s| {
                    &s.action == action && occurred.revision >= s.occurred.revision
                }) {
                    return Err("end does not match confirmed start".into());
                }
                if let Some(measurement) = delay {
                    bounded(&[measurement.ms])?;
                    identifiers(&[&measurement.evidence])?;
                    if !self.evidence.insert(measurement.evidence.clone()) {
                        return Err("delay evidence already bound".into());
                    }
                }
                after.slot = None;
                reasons.push(Reason::Ended(id));
            }
            Execution::NeverStarted => {
                if start.is_some() {
                    return Err("cannot deny confirmed start".into());
                }
                after.slot = None;
                reasons.push(Reason::NeverStarted(id));
            }
        }
        if after.selected.as_ref() == Some(&key.chosen) {
            self.retire(after);
        }
        Ok(())
    }
}

fn match_slot<'a>(after: &'a mut Position, key: &SlotKey, occurred: Point) -> Result<&'a mut Slot> {
    after
        .slot
        .as_mut()
        .filter(|slot| &slot.key == key && occurred.revision > key.opened.revision)
        .ok_or_else(|| "missing, foreign or not yet opened execution slot".into())
}
