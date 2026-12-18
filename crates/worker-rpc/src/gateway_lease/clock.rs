use super::*;
use crate::wire::StreamCursor;
use serde_json::{Value, json};

pub(super) const MS: u64 = 1_000_000;
pub(super) const PERIOD: u64 = 100 * MS;

pub(super) fn add(t: u64, delta: u64) -> Check<u64> {
    t.checked_add(delta).ok_or(Error::Overflow)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sync {
    pub cursor: StreamCursor,
    pub domain: String,
    pub login: String,
    pub connection: String,
    pub ingress: u64,
    pub received_ns: u64,
    pub tick: u64,
    pub world_ms: u64,
}

impl Sync {
    pub(super) fn value(&self) -> Value {
        let c = &self.cursor;
        json!({"source":[c.world_id,c.world_epoch,c.world_boot_id,c.source_id,c.source_boot_id,c.source_seq],
            "clock":self.domain,"login":self.login,"connection":self.connection,"ingress":self.ingress,
            "received_ns":self.received_ns.to_string(),"tick":self.tick,"world_ms":self.world_ms})
    }
}

#[derive(Clone, Debug)]
pub struct Interval {
    pub start_ns: u64,
    pub end_ns: u64,
    pub upper_tick: u64,
}

/// A conservative assumption known at selection, not later observations.
#[derive(Clone, Debug)]
pub struct Forecast {
    pub binding: Binding,
    pub intervals: Vec<Interval>,
    pub horizon_ns: u64,
    pub other_limit_ns: Option<u64>,
}

impl Forecast {
    pub(super) fn limit(&self, s: &Selection) -> Check<u64> {
        require(
            self.binding == s.binding && !self.intervals.is_empty(),
            Error::Tick,
        )?;
        let mut start = s.chosen_ns;
        let mut upper = 0;
        let mut limit = add(start, s.ttl_ms * MS)?
            .min(self.horizon_ns)
            .min(self.other_limit_ns.unwrap_or(u64::MAX));
        for interval in &self.intervals {
            require(
                interval.start_ns == start
                    && start < interval.end_ns
                    && (upper..=MAX).contains(&interval.upper_tick),
                Error::Tick,
            )?;
            upper = interval.upper_tick;
            if upper >= s.expires {
                limit = limit.min(start);
            }
            start = interval.end_ns;
        }
        require(
            start == self.horizon_ns && s.chosen_ns < limit,
            Error::Limit,
        )?;
        self.check(s, s.chosen_ns, &s.own, &s.own)?;
        Ok(limit)
    }

    fn upper(&self, t: u64) -> Check<u64> {
        self.intervals
            .iter()
            .find(|i| i.start_ns <= t && t < i.end_ns)
            .map(|i| i.upper_tick)
            .ok_or(Error::Tick)
    }

    pub(super) fn check(&self, s: &Selection, now: u64, old: &Reading, new: &Reading) -> Check {
        let g = new.sync.as_ref().ok_or(Error::Tick)?;
        let prev = old.sync.as_ref().ok_or(Error::Tick)?;
        let b = &s.binding;
        require(
            b.contains(&g.cursor)
                && g.domain == b.domain
                && g.login == b.login
                && g.connection == b.connection
                && g.cursor.source_id == prev.cursor.source_id
                && g.cursor.source_boot_id == prev.cursor.source_boot_id
                && g.received_ns <= now
                && g.ingress <= new.ingress
                && new.ingress <= MAX
                && g.world_ms <= MAX,
            Error::Tick,
        )?;
        if g != prev {
            require(
                g.cursor.source_seq > prev.cursor.source_seq
                    && g.ingress == new.ingress
                    && g.ingress > old.ingress
                    && g.received_ns >= prev.received_ns
                    && g.tick >= prev.tick
                    && g.world_ms >= prev.world_ms
                    && (g.tick != prev.tick || g.world_ms == prev.world_ms)
                    && g.tick <= self.upper(g.received_ns.max(s.chosen_ns))?,
                Error::Tick,
            )?;
        }
        let upper = self.upper(now)?;
        require(
            s.not_before <= g.tick && g.tick <= upper && upper < s.expires,
            Error::Tick,
        )
    }
}

/// Immutable application facts. A later shorter limit overrides stop_ns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub head: Head,
    pub step: u64,
    pub started_ns: u64,
    pub arrived_ns: u64,
    pub applied_ns: u64,
    pub expires_ns: u64,
    pub stop_ns: u64,
    pub deadline_ns: u64,
}

impl Gateway {
    pub(super) fn lease(&self, start: u64, arrival: u64, deadline: u64) -> Check<Lease> {
        require(
            self.selection.chosen_ns <= start && start <= arrival && arrival <= self.now,
            Error::Clock,
        )?;
        require(self.now < deadline, Error::Deadline)?;
        if let Some(prev) = self.latest() {
            require(
                prev.started_ns < start && prev.applied_ns < self.now && self.now < prev.expires_ns,
                Error::Expired,
            )?;
        }
        let expires = add(self.now, 300 * MS)?;
        let stop = add(start, 600 * MS)?.min(self.hard);
        // Monotonicity and coverage were checked at registration. The last
        // included instant bounds the whole interval, including the stop tail.
        require(
            expires < stop && self.forecast.upper(stop - 1)? < self.selection.expires,
            Error::Limit,
        )?;
        Ok(Lease {
            head: self.head().head.clone(),
            step: self.head().row.step,
            started_ns: start,
            arrived_ns: arrival,
            applied_ns: self.now,
            expires_ns: expires,
            stop_ns: stop,
            deadline_ns: deadline,
        })
    }

    pub(super) fn due(&self) -> Check<u64> {
        let initial = self.initial.as_ref().ok_or(Error::Phase)?;
        let number = add(self.rounds.len() as u64, 1)?;
        add(
            initial.applied_ns,
            number.checked_mul(PERIOD).ok_or(Error::Overflow)?,
        )
    }
}
