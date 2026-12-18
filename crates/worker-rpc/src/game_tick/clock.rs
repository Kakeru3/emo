//! 単調読取の幅と、起動前の下端だけから求める予定時刻の上界。
use super::Loss;

pub(super) const MS: u64 = 1_000_000;
pub(super) const TICK: u64 = 50 * MS;
const LIMIT: u64 = 240_000 * MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    Nanosecond,
    FloorMillisecond,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Ns(u64),
    FloorMs(u64),
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstantRange {
    pub low_ns: u64,
    pub high_ns: u64,
}

impl Reading {
    pub fn range(self, precision: Precision) -> Result<InstantRange, Loss> {
        let (low_ns, extra) = match (self, precision) {
            (Self::Ns(n), Precision::Nanosecond) => (n, 0),
            (Self::FloorMs(m), Precision::FloorMillisecond) => {
                (m.checked_mul(MS).ok_or(Loss::Overflow)?, MS - 1)
            }
            (Self::Failed, _) => return Err(Loss::Clock),
            _ => return Err(Loss::Unit),
        };
        Ok(InstantRange {
            low_ns,
            high_ns: low_ns.checked_add(extra).ok_or(Loss::Overflow)?,
        })
    }
}

/// [start_ns, end_ns) の各点で成り立つ包含上界。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start_ns: u64,
    pub end_ns: u64,
    pub upper: u64,
}

pub struct Forecast {
    start: u64,
    horizon: u64,
    step: u64,
}

impl Forecast {
    pub(super) fn new(first: InstantRange, bound_ns: u64, step: u64) -> Result<Self, Loss> {
        if step != TICK {
            return Err(Loss::Profile);
        }
        let start = first.low_ns;
        let horizon = start
            .checked_add(LIMIT)
            .ok_or(Loss::Overflow)?
            .min(bound_ns);
        if first.high_ns >= horizon {
            return Err(Loss::Horizon);
        }
        Ok(Self {
            start,
            horizon,
            step,
        })
    }

    pub fn start_ns(&self) -> u64 {
        self.start
    }
    pub fn horizon_ns(&self) -> u64 {
        self.horizon
    }
    pub fn step_ns(&self) -> u64 {
        self.step
    }

    pub fn upper(&self, ns: u64) -> Option<u64> {
        if ns >= self.horizon {
            return None;
        }
        let elapsed = ns.checked_sub(self.start)?;
        (elapsed / self.step).checked_add(1)
    }

    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        // start + LIMIT の加算と刻みは構築時に検査済み。最大 4800 行。
        let mut at = self.start;
        std::iter::from_fn(move || {
            let row = Segment {
                start_ns: at,
                upper: self.upper(at)?,
                end_ns: at.checked_add(self.step)?.min(self.horizon),
            };
            at = row.end_ns;
            Some(row)
        })
    }

    pub(super) fn first_at_least(&self, x: u64) -> Option<u64> {
        if x > self.upper(self.horizon.checked_sub(1)?)? {
            return Some(self.horizon);
        }
        self.start
            .checked_add(x.checked_sub(1)?.checked_mul(self.step)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_at_partial_end_does_not_multiply_unreachable_ticks() {
        let first = InstantRange {
            low_ns: 13,
            high_ns: 13,
        };
        let end = 13 + TICK + 1;
        let forecast = Forecast::new(first, end, TICK).unwrap();
        assert_eq!(forecast.first_at_least(1), Some(13));
        assert_eq!(forecast.first_at_least(2), Some(end - 1));
        assert_eq!(forecast.first_at_least(3), Some(end));
        assert_eq!(forecast.first_at_least(u64::MAX), Some(end));
        assert_eq!(forecast.first_at_least(0), None);
        assert_eq!(Forecast::new(first, end, 0).err(), Some(Loss::Profile));
    }
}
