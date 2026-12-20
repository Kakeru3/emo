mod unclaimed;
pub use unclaimed::*;

use super::*;
use emo_contracts::MAX_ENVELOPE_BYTES;

/// Independent host index for the one clock and the two registered peers.
/// 'binding.reservation' names the expected hold. Only Current at Commit
/// can attest that the receiver actually holds it.
pub struct Registration {
    pub clock: tick::Domain,
    pub clock_id: String,
    pub binding: Binding,
    pub registry: Registry,
    pub coordinator: Peer,
    pub gateway: Peer,
}

pub struct Prepared {
    registration: Registration,
    scope: tick::Scope,
    boot: tick::Registration,
    host: tick::Monitor,
    receiver: tick::Receiver,
    issuer: tick::Issuer,
}

impl Registration {
    pub fn prepare(self, plan: tick::Plan) -> Checked<Prepared> {
        let b = &self.binding;
        let scope = plan.expected.clone();
        if self.clock != scope.domain
            || self.clock.precision != tick::Precision::Nanosecond
            || b.domain != self.clock_id
            || !valid_id(&self.clock_id)
        {
            return Err(Fault::Clock);
        }
        if scope.agent != b.scope
            || scope.run != b.run
            || scope.fence != b.fence
            || scope.world != b.world
            || scope.body != b.body
            || scope.gateway_boot != b.gateway_boot
            || scope.receiver != b.receiver
            || scope.connection != b.connection
            || scope.login != b.login
        {
            return Err(Fault::Identity);
        }
        let (boot, host, receiver, issuer) =
            tick::Registration::prepare(plan).map_err(tick::Error::Lost)?;
        Ok(Prepared {
            registration: self,
            scope,
            boot,
            host,
            receiver,
            issuer,
        })
    }
}

impl Prepared {
    pub fn activate(self, actual: &tick::Launch) -> Checked<Receiver> {
        let session = self.boot.activate(&self.host, actual)?;
        let r = self.registration;
        Ok(Receiver {
            feed: Intake {
                session,
                host: self.host,
                receiver: self.receiver,
                issuer: self.issuer,
                scope: self.scope,
                binding: r.binding,
                sync: None,
                other: None,
                fault: None,
            },
            registry: r.registry,
            coordinator: r.coordinator,
            gateway: r.gateway,
        })
    }
}

pub struct Receiver {
    feed: Intake,
    registry: Registry,
    coordinator: Peer,
    gateway: Peer,
}

/// J precedes the success confirmation of R. No selected action is needed yet.
pub struct Input {
    pub reading: Reading,
    pub id: String,
    pub original: Vec<u8>,
    pub received_at: String,
    pub revision: u64,
}

pub struct Captured {
    receiver: Receiver,
    input: Input,
    sample: tick::Sample,
}

impl Receiver {
    pub fn receive(&mut self, arrival: &Arrival) -> Checked {
        self.feed.active()?;
        let result = self.feed.receive(arrival);
        if let Err(fault) = result {
            self.feed.close(fault);
        }
        result
    }

    /// May return Pending during startup. Even a pending inspection advances
    /// the host clock. Irrecoverable failures stay closed.
    pub fn sample(&mut self, at: &tick::Boundary) -> Checked<tick::Sample> {
        self.feed.active()?;
        Ok(self.feed.session.sample(&self.feed.host, at)?)
    }

    pub fn capture(mut self, at: &tick::Boundary, input: Input) -> Checked<Captured> {
        let sample = self.sample(at)?;
        self.feed.matches(&input.reading, &sample)?;
        if input.original.len() > MAX_ENVELOPE_BYTES {
            return Err(Error::Size.into());
        }
        Ok(Captured {
            receiver: self,
            input,
            sample,
        })
    }
}

/// All arrivals after J through P, plus the independent full reading at P.
/// limit_ns is the shortest additional upper bound already known.
pub struct AtSelection<'a> {
    pub rows: &'a [Observation],
    pub boundary: &'a tick::Boundary,
    pub reading: &'a Reading,
    pub limit_ns: Option<u64>,
}

pub struct Selected {
    feed: Intake,
    input: tick::Sample,
    gateway: Gateway,
}

impl Captured {
    pub fn sample(&self) -> &tick::Sample {
        &self.sample
    }

    pub fn select(
        self,
        contracts: &Contracts,
        at: AtSelection<'_>,
        choice: &tick::Choice,
        selection: Selection,
        base: Stored,
    ) -> Checked<Selected> {
        let Receiver {
            mut feed,
            registry,
            coordinator,
            gateway,
        } = self.receiver;
        let j = self.input;
        if selection.own != j.reading
            || selection.input_id != j.id
            || selection.input != j.original
            || selection.base.revision != j.revision
            || selection.received_at != j.received_at
        {
            return Err(Fault::Input);
        }
        feed.before_commit(at.rows, &j.reading, at.reading)?;
        if at.reading.sync != j.reading.sync {
            return Err(Fault::ChangedBeforeCommit);
        }
        let src = &selection.intent_source;
        if selection.binding != feed.binding
            || src.source_id != feed.scope.coordinator.id
            || src.source_boot_id != feed.scope.coordinator.boot
            || src.source_seq != Some(choice.source_seq)
        {
            return Err(Fault::Identity);
        }
        let p = selection.chosen_ns;
        if at.boundary.at != tick::Reading::Ns(p)
            || !base
                .row
                .committed_ns
                .is_some_and(|c| self.sample.at.high_ns <= c && c <= p)
        {
            return Err(Fault::Chronology);
        }
        feed.constrain(at.limit_ns)?;
        feed.session.select(&feed.host, at.boundary, choice)?;
        let selected = feed.session.selection().expect("selected");
        feed.matches(at.reading, &selected.sample)?;

        // Preserve both partial intervals and the original horizon. No
        // translation of the boot clock and no externally supplied upper.
        let boot = feed.session.forecast()?;
        let forecast = Forecast {
            binding: feed.binding.clone(),
            intervals: boot
                .segments()
                .filter_map(|segment| clipped(segment, p))
                .collect(),
            horizon_ns: boot.horizon_ns(),
            other_limit_ns: feed.other,
        };
        let mut gateway =
            registry.register(contracts, &coordinator, &gateway, selection, base, forecast)?;
        // No hold, Watch or fabricated head read before Commit. At P all
        // checked J..P rows have the original Sync and identical premises.
        for row in at.rows {
            gateway.observe(&row.reading, p)?;
        }
        Ok(Selected {
            feed,
            input: self.sample,
            gateway,
        })
    }
}

impl Selected {
    pub fn gateway(&self) -> &Gateway {
        &self.gateway
    }

    pub fn forecast(&self) -> &Forecast {
        &self.gateway.forecast
    }

    /// Consume this selection exactly once. The host supplies the independent
    /// outbox original obtained after success and attests the actual hold.
    /// Inspect the returned Report before treating Commit as successful.
    pub fn commit(
        mut self,
        contracts: &Contracts,
        rows: &[Observation],
        at: &tick::Boundary,
        current: Current,
        read: &Stored,
    ) -> Checked<(Owner, Report)> {
        self.feed
            .before_commit(rows, &self.gateway.reading, &current.reading)?;
        self.feed.clock(&current, at.at)?;
        let sample = self.feed.session.sample(&self.feed.host, at)?;
        self.feed.matches(&current.reading, &sample)?;
        let p = self.gateway.selection.chosen_ns;
        if !read
            .row
            .committed_ns
            .is_some_and(|c| p <= c && c <= sample.at.low_ns)
        {
            return Err(Fault::Chronology);
        }
        let saved = &read.row.outbox.as_ref().ok_or(Fault::Original)?.intent;
        self.feed.session.bind(&self.feed.host, contracts, saved)?;
        if *saved != self.gateway.selection.plan.intent {
            return Err(Fault::Original);
        }
        let mut owner = Owner {
            feed: self.feed,
            input: self.input,
            gateway: self.gateway,
            saved: saved.clone(),
            last: current.reading.clone(),
        };
        let assessment = owner.assess(at, &current)?;
        // Only in Selected and under the first real hold. No state or head
        // assignment. Each later periodic receipt was timed by this Session.
        if let Some(previous) = owner.gateway.begin_inspection(&current) {
            for row in rows {
                owner.gateway.observe(&row.reading, previous)?;
            }
        }
        let outcome = owner.gateway.process(&current, Some(read), Event::Commit);
        Ok((
            owner,
            Report {
                time: Ok(assessment),
                outcome,
            },
        ))
    }
}

fn clipped(segment: tick::Segment, p: u64) -> Option<Interval> {
    (segment.end_ns > p).then_some(Interval {
        start_ns: segment.start_ns.max(p),
        end_ns: segment.end_ns,
        upper_tick: segment.upper,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_retains_the_last_nanosecond_but_excludes_the_right_endpoint() {
        let s = tick::Segment {
            start_ns: 91,
            end_ns: 112,
            upper: 7,
        };
        for (p, start) in [(90, 91), (91, 91), (111, 111)] {
            let row = clipped(s, p).unwrap();
            assert_eq!((row.start_ns, row.end_ns, row.upper_tick), (start, 112, 7));
        }
        assert!(clipped(s, 112).is_none());
        assert!(clipped(s, 113).is_none());
    }
}
