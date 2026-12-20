//! Local evidence only. Neither path can issue a command, a lease or a receipt.
use super::*;

/// Independent coordinator read after the transaction succeeded. The caller
/// checks the database identity, snapshot, complete application and row set,
/// full frame digests and absence of delivery activity. It supplies the actual
/// outbox bytes (not an encoding of the proposal). The anchor is a reference
/// to the parent frame by commit ID, not a digest of the PostgreSQL frame.
pub struct PendingRead<'a> {
    pub writer_epoch: u64,
    pub commit_id: &'a str,
    pub parent_id: &'a str,
    pub revision: u64,
    pub step: u64,
    pub committed_ns: u64,
    pub read_ns: u64,
    pub message_id: &'a str,
    pub plan: &'a Plan,
    pub pending: bool,
    pub claims: u64,
}

impl PendingRead<'_> {
    fn successor(&self, base: &Head, step: u64, writer: Option<u64>, message: &str) -> bool {
        self.pending
            && self.claims == 0
            && valid_id(self.commit_id)
            && self.commit_id != self.parent_id
            && self.parent_id == base.id
            && base.revision.checked_add(1) == Some(self.revision)
            && step.checked_add(1) == Some(self.step)
            && self.revision <= MAX
            && self.step <= MAX / 100
            && Some(self.writer_epoch) == writer
            && self.message_id == message
    }
}

impl Selected {
    /// Immutable observation at P. This does not validate the stored bytes.
    pub fn selection_sample(&self) -> &tick::Sample {
        &self
            .feed
            .session
            .selection()
            .expect("registered selection")
            .sample
    }

    /// Consume the only receiver even on failure. The observation at D has
    /// no validity at a later IPC reply, dispatch or action boundary.
    pub fn unclaimed(
        mut self,
        contracts: &Contracts,
        rows: &[Observation],
        at: &tick::Boundary,
        reading: &Reading,
        read: Option<PendingRead<'_>>,
    ) -> Checked<tick::Evidence> {
        let read = read.ok_or(Fault::Original)?;
        let g = &self.gateway;
        let base = g.head();
        let s = &g.selection;
        if g.phase() != Phase::Selected
            || g.commits().len() != 1
            || !read.successor(
                &base.head,
                base.row.step,
                s.binding.fence.writer_epoch,
                &s.operation.message_id,
            )
        {
            return Err(Fault::Original);
        }
        self.feed.before_commit(rows, &g.reading, reading)?;
        let sample = self.feed.session.sample(&self.feed.host, at)?;
        self.feed.matches(reading, &sample)?;
        if !(s.chosen_ns <= read.committed_ns
            && read.committed_ns <= read.read_ns
            && read.read_ns <= sample.at.low_ns)
        {
            return Err(Fault::Chronology);
        }
        let saved = &read.plan.intent;
        self.feed.session.bind(&self.feed.host, contracts, saved)?;
        if read.plan != &s.plan {
            return Err(Fault::Original);
        }
        let hard = g.hard_limit_ns();
        let check = self.feed.check(at, saved, hard)?;
        let e = check.evidence();
        self.feed.matches(reading, &e.sample)?;
        if sample != e.sample
            || e.deadlines.bound_ns != hard
            || e.point != tick::Timing::Within
            || !e.span.is_some_and(|span| {
                span.end_ns == hard
                    && span.timing == tick::Timing::Within
                    && span.last_upper.is_some_and(|u| u < s.expires)
            })
        {
            return Err(Fault::Deadlines);
        }
        // Do not return the Session-bound Assessment.
        Ok(e.clone())
    }
}

/// No action was proposed. This receiver can only consume the remaining
/// observations, without registering an intent or deriving any deadlines.
pub struct ObservationOnly {
    feed: Intake,
    reading: Reading,
    sample: tick::Sample,
}

impl Captured {
    pub fn observation_only(
        self,
        rows: &[Observation],
        at: &tick::Boundary,
        reading: &Reading,
    ) -> Checked<ObservationOnly> {
        let mut feed = self.receiver.feed;
        feed.before_commit(rows, &self.input.reading, reading)?;
        if reading.sync != self.input.reading.sync {
            return Err(Fault::ChangedBeforeCommit);
        }
        let sample = feed.session.sample(&feed.host, at)?;
        feed.matches(reading, &sample)?;
        Ok(ObservationOnly {
            feed,
            reading: reading.clone(),
            sample,
        })
    }
}

impl ObservationOnly {
    pub fn sample(&self) -> &tick::Sample {
        &self.sample
    }

    pub fn finish(
        mut self,
        rows: &[Observation],
        at: &tick::Boundary,
        reading: &Reading,
    ) -> Checked<tick::Sample> {
        self.feed.before_commit(rows, &self.reading, reading)?;
        let sample = self.feed.session.sample(&self.feed.host, at)?;
        self.feed.matches(reading, &sample)?;
        Ok(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_direct_pending_successor_can_supply_the_original() {
        let head = Head {
            id: "parent".into(),
            revision: 1,
            digest: emo_contracts::sha256(b"anchor"),
        };
        let plan = Plan {
            intent: b"intent".to_vec(),
            press: b"press".to_vec(),
            release: b"release".to_vec(),
        };
        let mut read = PendingRead {
            writer_epoch: 9,
            commit_id: "next",
            parent_id: "parent",
            revision: 2,
            step: 1,
            committed_ns: 10,
            read_ns: 11,
            message_id: "message",
            plan: &plan,
            pending: true,
            claims: 0,
        };
        let valid = |r: &PendingRead<'_>| r.successor(&head, 0, Some(9), "message");
        assert!(valid(&read));
        assert!(!read.successor(&head, 0, Some(10), "message"));
        assert!(!read.successor(&head, 0, None, "message"));
        assert!(!read.successor(&head, 0, Some(9), "replacement"));
        assert!(!read.successor(&head, 1, Some(9), "message"));
        read.pending = false;
        assert!(!valid(&read));
        read.pending = true;
        read.claims = 1;
        assert!(!valid(&read));
        read.claims = 0;
        read.revision = 3;
        assert!(!valid(&read));
        read.revision = 2;
        read.parent_id = "other";
        assert!(!valid(&read));
        read.parent_id = "parent";
        read.commit_id = "parent";
        assert!(!valid(&read));
    }
}
