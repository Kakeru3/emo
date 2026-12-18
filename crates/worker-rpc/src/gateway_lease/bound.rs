//! gateway-tick-binding 1. One private REFERENCE_ONLY receiver, from boot
//! through the last decision on one held operation. See BOUND_LEASE.md.
mod intake;
mod register;

use super::*;
use crate::{game_tick as tick, wire::StreamCursor};
use intake::Intake;
pub use register::*;

/// A failure of the trusted feed or of preparation, distinct from RPC rejection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Tick(tick::Error),
    Gateway(Error),
    Clock,
    Identity,
    Cursor,
    Reading,
    PeriodicSignal,
    Input,
    Chronology,
    ChangedBeforeCommit,
    Original,
    Deadlines,
    SplitRequired,
}

impl From<tick::Error> for Fault {
    fn from(e: tick::Error) -> Self {
        Self::Tick(e)
    }
}

impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        Self::Gateway(e)
    }
}

type Checked<T = ()> = Result<T, Fault>;

/// The source independently assigns a cursor to each periodic SetTime at intake.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub receipt: tick::Receipt,
    pub cursor: Option<StreamCursor>,
}

/// Every receipt after J has a corresponding receiver observation.
#[derive(Clone, Debug)]
pub struct Observation {
    pub arrival: Arrival,
    pub reading: Reading,
}

/// An earlier row of this intake, at receipt time. No control opportunity
/// or other event may have intervened. Split at such boundaries instead.
pub struct Earlier {
    pub arrival: Arrival,
    pub current: Current,
}

/// One serialized decision. A silent boundary has no last row or earlier rows.
/// The last independent observation must agree with current.reading.
pub struct Frame<'a> {
    pub earlier: Vec<Earlier>,
    pub last: Option<&'a Observation>,
    pub boundary: &'a tick::Boundary,
    pub current: Current,
    /// Trusted notification, including transient losses between inspections.
    pub loss: Option<tick::Loss>,
}

#[derive(Debug)]
#[must_use = "always inspect outcome.release, independently of the RPC result"]
pub struct Report {
    pub time: Checked<tick::Assessment>,
    pub outcome: Outcome,
}

/// After the first Commit, all events and all trusted observations, including
/// errors, stay on this one owner. No mutable inner handle is returned.
pub struct Owner {
    feed: Intake,
    input: tick::Sample,
    gateway: Gateway,
    saved: Vec<u8>,
    last: Reading,
}

impl Owner {
    pub fn gateway(&self) -> &Gateway {
        &self.gateway
    }

    pub fn input_sample(&self) -> &tick::Sample {
        &self.input
    }

    pub fn selection(&self) -> &Selection {
        &self.gateway.selection
    }

    pub fn choice(&self) -> &tick::Selection {
        self.feed.session.selection().expect("registered selection")
    }

    pub fn forecast(&self) -> &Forecast {
        &self.gateway.forecast
    }

    /// Last complete, verified receiver observation, also after losing the feed.
    pub fn reading(&self) -> &Reading {
        &self.last
    }

    pub fn stop_history(&self) -> &[Stored] {
        &self.gateway.stop_history
    }

    pub fn stopped(&self) -> Option<Stop> {
        self.gateway.stopped
    }

    pub fn isolation(&self) -> Option<Error> {
        self.gateway.isolation
    }

    pub fn fault(&self) -> Option<Fault> {
        self.feed.fault
    }

    fn assess(
        &mut self,
        boundary: &tick::Boundary,
        current: &Current,
    ) -> Checked<tick::Assessment> {
        self.feed.clock(current, boundary.at)?;
        self.feed.constrain(current.limit_ns)?;
        let end = self.feed.limit(self.gateway.hard_limit_ns());
        let assessment = self.feed.check(boundary, &self.saved, end)?;
        let e = assessment.evidence();
        self.feed.matches(&current.reading, &e.sample)?;

        // Only an actual cutoff can make a valid sample late. Feed that
        // instant to Gateway too, preserving its history and stop handling.
        let in_time = e.sample.at.high_ns < end;
        if e.deadlines.bound_ns != end
            || (in_time
                && (e.point != tick::Timing::Within
                    || e.span.is_none_or(|s| s.timing != tick::Timing::Within)))
            || (!in_time
                && !matches!(
                    e.point,
                    tick::Timing::DeadlineReached | tick::Timing::TickExpired
                ))
        {
            return Err(Fault::Deadlines);
        }
        Ok(assessment)
    }

    fn validate(&mut self, frame: &Frame<'_>) -> Checked<tick::Assessment> {
        self.feed.active()?;
        if let Some(loss) = frame.loss {
            self.feed.invalidate(loss);
            return Err(tick::Error::Lost(loss).into());
        }
        let mut previous = &self.last;
        for row in &frame.earlier {
            let arrival = &row.arrival;
            let c = &row.current;
            if c.opportunity
                || frame
                    .last
                    .is_none_or(|end| end.arrival.receipt.batch != arrival.receipt.batch)
            {
                return Err(Fault::SplitRequired);
            }
            self.feed.advance(arrival, &c.reading, previous)?;
            self.feed.clock(c, arrival.receipt.at)?;
            self.feed.constrain(c.limit_ns)?;
            previous = &c.reading;
        }
        if let Some(last) = frame.last {
            self.feed.advance(&last.arrival, &last.reading, previous)?;
            previous = &last.reading;
        }
        if *previous != frame.current.reading {
            return Err(Fault::Reading);
        }
        self.assess(frame.boundary, &frame.current)
    }

    /// Check all receipts and the final independent cut before giving the
    /// Gateway even the first Watch. Earlier rows have no release opportunity.
    pub fn process(
        &mut self,
        mut frame: Frame<'_>,
        read: Option<&Stored>,
        event: Event<'_>,
    ) -> Report {
        let time = self.validate(&frame);
        match &time {
            Ok(_) => {
                for mut row in frame.earlier {
                    row.current.readable &= self.gateway.same_target(&row.current);
                    let watch = self.gateway.process(&row.current, None, Event::Watch);
                    debug_assert!(watch.release.is_none());
                }
                frame.current.readable &= self.gateway.same_target(&frame.current);
                self.last.clone_from(&frame.current.reading);
            }
            Err(fault) => {
                self.feed.close(*fault);
                if fault.clock_unknown() || !self.feed.valid_stop_clock(&frame, self.gateway.now) {
                    frame.current.now_ns = None;
                }
                // Loss is stronger than cancellation. A raw, unverifiable Sync
                // must never authorize a stop or a history response.
                frame.current.readable = false;
                frame.current.exclusive = false;
                frame.current.reading.sync = None;
            }
        }
        let outcome = self.gateway.process(&frame.current, read, event);
        Report { time, outcome }
    }

    /// An independent Watch at the actual end, plus the closed-interval
    /// timing test. The latter certifies neither execution nor delivery.
    pub fn finish(
        &mut self,
        frame: Frame<'_>,
        read: Option<&Stored>,
        entry: &tick::Assessment,
    ) -> (Report, Checked<tick::Finished>) {
        let boundary = frame.boundary;
        let report = self.process(frame, read, Event::Watch);
        let finished = match &report.time {
            Ok(_) => self.feed.finish(boundary, &self.saved, entry),
            Err(e) => Err(*e),
        };
        (report, finished)
    }
}

impl Fault {
    fn clock_unknown(&self) -> bool {
        use tick::Loss::*;
        matches!(
            self,
            Self::Clock
                | Self::Tick(tick::Error::Lost(
                    Clock | Regression | Unit | Overflow | Scope
                ))
        )
    }
}
