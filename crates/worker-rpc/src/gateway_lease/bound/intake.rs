use super::*;

/// The only handles used with this Session. No caller-supplied RPC value
/// participates in the clock check or in the choice of original bytes.
pub(super) struct Intake {
    pub session: tick::Session,
    pub host: tick::Monitor,
    pub receiver: tick::Receiver,
    pub issuer: tick::Issuer,
    pub scope: tick::Scope,
    pub binding: Binding,
    pub sync: Option<Sync>,
    pub other: Option<u64>,
    pub fault: Option<Fault>,
}

impl Intake {
    pub fn active(&self) -> Checked {
        self.fault.map_or(Ok(()), Err)
    }

    pub fn close(&mut self, fault: Fault) {
        self.fault.get_or_insert(fault);
        self.invalidate(tick::Loss::EvidenceLost);
    }

    pub fn invalidate(&mut self, reason: tick::Loss) {
        // If already lost, Session retains its first reason.
        let _ = self.session.invalidate(&self.host, reason);
    }

    pub fn clock(&self, current: &Current, at: tick::Reading) -> Checked {
        if current.domain != self.binding.domain
            || !matches!(at, tick::Reading::Ns(ns) if Some(ns) == current.now_ns)
        {
            return Err(Fault::Clock);
        }
        Ok(())
    }

    /// A feed fault can preempt any of Session's clock checks. Verify only
    /// the host times for stop reporting, without replaying any receipts.
    pub fn valid_stop_clock(&self, frame: &Frame<'_>, mut previous_ns: u64) -> bool {
        let earlier = frame
            .earlier
            .iter()
            .map(|row| (&row.arrival.receipt, Some(&row.current)));
        let last = frame.last.map(|row| (&row.arrival.receipt, None));
        for (receipt, current) in earlier.chain(last) {
            let tick::Reading::Ns(ns) = receipt.at else {
                return false;
            };
            if ns < previous_ns
                || receipt.scope.domain != self.scope.domain
                || current.is_some_and(|c| self.clock(c, receipt.at).is_err())
            {
                return false;
            }
            previous_ns = ns;
        }
        frame.boundary.current.actual.domain == self.scope.domain
            && self.clock(&frame.current, frame.boundary.at).is_ok()
            && frame.current.now_ns.is_some_and(|ns| ns >= previous_ns)
    }

    pub fn constrain(&mut self, limit: Option<u64>) -> Checked {
        if let Some(end) = limit {
            self.session.constrain(&self.host, end)?;
            self.other = Some(self.limit(end));
        }
        Ok(())
    }

    pub fn limit(&self, hard: u64) -> u64 {
        self.other.map_or(hard, |other| hard.min(other))
    }

    pub fn check(
        &mut self,
        at: &tick::Boundary,
        saved: &[u8],
        end: u64,
    ) -> Checked<tick::Assessment> {
        Ok(self.session.check(
            &self.host,
            at,
            tick::Request {
                issuer: &self.issuer,
                scope: &self.scope,
                bytes: saved,
            },
            Some(end),
        )?)
    }

    pub fn finish(
        &mut self,
        at: &tick::Boundary,
        saved: &[u8],
        entry: &tick::Assessment,
    ) -> Checked<tick::Finished> {
        Ok(self.session.finish(
            &self.host,
            at,
            tick::Request {
                issuer: &self.issuer,
                scope: &self.scope,
                bytes: saved,
            },
            entry,
        )?)
    }

    pub fn matches(&self, reading: &Reading, sample: &tick::Sample) -> Checked {
        let sync = self.sync.as_ref().ok_or(Fault::Cursor)?;
        if sample.checked_seq != reading.ingress
            || sample.periodic.seq != sync.ingress
            || sample.periodic.game_time != sync.tick
            || sample.received.low_ns != sync.received_ns
            || reading.binding != self.binding
            || reading.sync.as_ref() != Some(sync)
        {
            return Err(Fault::Reading);
        }
        Ok(())
    }

    /// Session verifies the packet's actual sequence, batch, phase and
    /// earliest possible arrival. Only then bind an independently issued cursor.
    pub fn receive(&mut self, row: &Arrival) -> Checked {
        let r = &row.receipt;
        self.session.receive(&self.receiver, r)?;
        match (&r.packet, &row.cursor) {
            (tick::Packet::SetTime { game_time, updates }, cursor) if updates.is_empty() => {
                let own = &self.scope.own;
                let cursor = cursor.as_ref().ok_or(Fault::Cursor)?;
                if !self.binding.contains(cursor)
                    || cursor.source_id != own.id
                    || cursor.source_boot_id != own.boot
                    || self
                        .sync
                        .as_ref()
                        .is_some_and(|s| s.cursor.source_seq >= cursor.source_seq)
                {
                    return Err(Fault::Cursor);
                }
                let tick::Reading::Ns(received_ns) = r.at else {
                    return Err(Fault::Clock);
                };
                let step = self.session.forecast()?.step_ns() / clock::MS;
                self.sync = Some(Sync {
                    cursor: cursor.clone(),
                    domain: self.binding.domain.clone(),
                    login: self.binding.login.clone(),
                    connection: self.binding.connection.clone(),
                    ingress: r.seq,
                    received_ns,
                    tick: *game_time,
                    world_ms: game_time.checked_mul(step).ok_or(Error::Overflow)?,
                });
            }
            (_, Some(_)) => return Err(Fault::Cursor),
            (_, None) => (),
        }
        Ok(())
    }

    pub fn advance(&mut self, arrival: &Arrival, reading: &Reading, previous: &Reading) -> Checked {
        self.receive(arrival)?;
        if reading.binding != self.binding
            || reading.ingress != arrival.receipt.seq
            || reading.sync != self.sync
        {
            return Err(Fault::Reading);
        }
        if arrival.cursor.is_some()
            && (reading.signal != Signal::OtherSample || reading.facts != previous.facts)
        {
            return Err(Fault::PeriodicSignal);
        }
        Ok(())
    }

    pub fn before_commit(
        &mut self,
        rows: &[Observation],
        first: &Reading,
        current: &Reading,
    ) -> Checked {
        let mut previous = first;
        for row in rows {
            self.advance(&row.arrival, &row.reading, previous)?;
            if row.reading.facts != first.facts || row.reading.signal != Signal::OtherSample {
                return Err(Fault::ChangedBeforeCommit);
            }
            previous = &row.reading;
        }
        if current != previous {
            return Err(Fault::Reading);
        }
        Ok(())
    }
}
