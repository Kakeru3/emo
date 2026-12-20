use super::*;
use rustix::time::{ClockId, DynamicClockId, clock_gettime_dynamic};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const NS: u64 = 8_000_000_000;
pub(super) const INVALID: &str = "expired_or_unknown_clock";

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Sample {
    domain: String,
    ns: u64,
}

impl Sample {
    pub fn read() -> Result<Self> {
        let machine = fs::read_to_string("/etc/machine-id")?;
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        let namespace = fs::read_link("/proc/self/ns/time")?;
        let offsets = fs::read_to_string("/proc/self/timens_offsets")?;
        if machine.trim().len() != 32
            || !machine.trim().bytes().all(|b| b.is_ascii_hexdigit())
            || boot.trim().len() != 36
            || !boot
                .trim()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
            || !offsets.lines().any(|l| l.starts_with("monotonic"))
            || !namespace
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(b"time:[")
        {
            return Err("unknown monotonic clock domain".into());
        }
        let domain = sha256(&serde_json::to_vec(&(machine, boot, namespace, offsets))?);
        let time = clock_gettime_dynamic(DynamicClockId::Known(ClockId::Monotonic))?;
        let ns = u64::try_from(time.tv_sec)?
            .checked_mul(1_000_000_000)
            .and_then(|n| n.checked_add(u64::try_from(time.tv_nsec).ok()?))
            .ok_or("monotonic clock out of range")?;
        Ok(Self { domain, ns })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    start: Sample,
    end_ns: u64,
}

impl Window {
    pub fn start() -> Result<Self> {
        let start = Sample::read()?;
        let end_ns = start.ns.checked_add(NS).ok_or("clock overflow")?;
        Ok(Self { start, end_ns })
    }

    fn remaining(&self, previous: &Sample, now: Option<&Sample>) -> Option<u64> {
        let now = now?;
        if self.start.ns.checked_add(NS)? != self.end_ns
            || self.start.domain.is_empty()
            || self.start.domain != previous.domain
            || self.start.domain != now.domain
            || previous.ns < self.start.ns
            || now.ns < previous.ns
            || now.ns >= self.end_ns
        {
            return None;
        }
        Some(self.end_ns - now.ns)
    }

    pub fn timeline(&self) -> Timeline {
        Timeline {
            window: self.clone(),
            previous: Some(self.start.clone()),
        }
    }
}

/// A missing or invalid observation permanently closes this sequence.
/// Only an issue can start a sequence at the original start sample.
#[derive(Clone)]
pub(super) struct Timeline {
    window: Window,
    previous: Option<Sample>,
}

impl Timeline {
    pub fn advance(&mut self, next: Option<Sample>) -> Option<u64> {
        let remaining = self
            .window
            .remaining(self.previous.as_ref()?, next.as_ref());
        self.previous = next.filter(|_| remaining.is_some());
        remaining
    }

    pub fn valid(&self) -> bool {
        self.previous.is_some()
    }

    pub fn invalidate(&mut self) {
        self.previous = None;
    }
}

pub(super) fn at(check: &Value) -> Result<Option<Sample>> {
    saved(check.get("at").ok_or("missing clock observation")?)
}

/// NotReached means authorization stopped before reading the deadline clock.
/// Read(None) means we tried but could not obtain the sample.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Deadline {
    NotReached,
    Read(Option<Sample>),
}

impl Deadline {
    fn read(&mut self, prior: Timeline) -> Result<Instant> {
        if !prior.valid() {
            return Err(INVALID.into());
        }
        // Instant must precede the exact sample used both for computing
        // residual time and, later, verifying the incoming receipt.
        let base = Instant::now();
        *self = Self::Read(Sample::read().ok());
        let (_, remaining) = self.evaluate(prior)?;
        let n = remaining.ok_or(INVALID)?;
        Ok(base + Duration::from_nanos(n))
    }

    fn evaluate(&self, mut prior: Timeline) -> Result<(Timeline, Option<u64>)> {
        let remaining = match self {
            Self::NotReached => None,
            Self::Read(_) if !prior.valid() => {
                return Err("deadline read after a failed clock check".into());
            }
            Self::Read(observed) => prior.advance(observed.clone()),
        };
        Ok((prior, remaining))
    }

    fn replay(&self, prior: Timeline, has_reply: bool) -> Result<Timeline> {
        let (prior, remaining) = self.evaluate(prior)?;
        if has_reply && remaining.is_none() {
            return Err("reply without an authorized deadline".into());
        }
        Ok(prior)
    }
}

/// Clocks from a single dispatch operation. Even the read-only submission
/// transaction's ACK is observed before the deadline calculation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dispatch {
    consume_ack: Option<Sample>,
    submission: Option<Sample>,
    submission_ack: Option<Sample>,
    deadline: Deadline,
}

impl Dispatch {
    pub fn new(consume: &Value, check: &Value, submission: &Value) -> Result<Self> {
        Ok(Self {
            consume_ack: at(&consume["commit_ack"])?,
            submission: at(check)?,
            submission_ack: at(&submission["commit_ack"])?,
            deadline: Deadline::NotReached,
        })
    }

    fn before_deadline(&self, consumed: &Timeline) -> Timeline {
        let mut prior = consumed.clone();
        prior.advance(self.consume_ack.clone());
        prior.advance(self.submission.clone());
        prior.advance(self.submission_ack.clone());
        prior
    }

    pub fn authorize(&mut self, consumed: &Timeline) -> Result<Instant> {
        self.deadline.read(self.before_deadline(consumed))
    }

    pub fn replay(&self, consumed: &Timeline, has_reply: bool) -> Result<Timeline> {
        self.deadline
            .replay(self.before_deadline(consumed), has_reply)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Notification {
    cancel_ack: Option<Sample>,
    deadline: Deadline,
}

impl Notification {
    pub fn new(cancel: &Value) -> Result<Self> {
        Ok(Self {
            cancel_ack: at(&cancel["commit_ack"])?,
            deadline: Deadline::NotReached,
        })
    }

    fn before_deadline(&self, cancelled: &Timeline) -> Timeline {
        let mut prior = cancelled.clone();
        prior.advance(self.cancel_ack.clone());
        prior
    }

    pub fn authorize(&mut self, cancelled: &Timeline) -> Result<Instant> {
        self.deadline.read(self.before_deadline(cancelled))
    }

    pub fn replay(&self, cancelled: &Timeline, acknowledged: bool) -> Result<()> {
        self.deadline
            .replay(self.before_deadline(cancelled), acknowledged)?;
        Ok(())
    }
}

// Option fields must be present, even when recording a failed read as null.
pub(super) fn saved<T: serde::de::DeserializeOwned + Serialize>(raw: &Value) -> Result<T> {
    let value = serde_json::from_value(raw.clone())?;
    if serde_json::to_value(&value)? != *raw {
        return Err("incomplete or ambiguous clock evidence".into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_linux_clock_constrains_rpc_residual() -> Result<()> {
        let original = Window::start()?;
        let first = Sample::read()?;
        let remaining = original
            .remaining(&original.start, Some(&first))
            .ok_or("clock domain changed")?;
        let mut prior = original.timeline();
        prior.advance(Some(first));
        let end = Deadline::NotReached.read(prior)?;
        let residual = end
            .checked_duration_since(Instant::now())
            .ok_or("no residual")?;
        assert!(residual < Duration::from_nanos(remaining) && remaining <= NS);
        Ok(())
    }
    #[test]
    fn original_nanosecond_budget_and_clock_domain() {
        let sample = |n| Sample {
            domain: "A".into(),
            ns: n,
        };
        let w = Window {
            start: sample(100),
            end_ns: 100 + NS,
        };
        assert_eq!(w.remaining(&w.start, Some(&sample(100))), Some(NS));
        assert_eq!(w.remaining(&w.start, Some(&sample(99 + NS))), Some(1));
        for n in [99, 100 + NS, 101 + NS] {
            assert_eq!(w.remaining(&w.start, Some(&sample(n))), None);
        }
        assert_eq!(w.remaining(&sample(300), Some(&sample(299))), None);
        assert_eq!(w.remaining(&w.start, None), None);
        assert_eq!(
            w.remaining(
                &w.start,
                Some(&Sample {
                    domain: "B".into(),
                    ns: 101
                })
            ),
            None
        );
        let changed = Window {
            end_ns: 101 + NS,
            ..w
        };
        assert_eq!(changed.remaining(&changed.start, Some(&sample(200))), None);
    }
}
