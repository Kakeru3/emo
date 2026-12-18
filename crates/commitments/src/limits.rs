//! Deterministic caps for a complete projection. An exhausted append is atomic.
use crate::{Error, Result};
use serde::Serialize;
use std::io;

pub const MAX_INPUT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_RECEIPTS: usize = 256;
pub const MAX_CANDIDATES: usize = 256;
pub const MAX_SEARCH_NODES: usize = 120_000;
pub const MAX_ALTERNATIVES: usize = 256;
pub const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_REPLAY_WORK: usize = 32_000_000;

#[derive(Clone, Copy, Default)]
pub(crate) struct Work(usize);
impl Work {
    pub fn charge(&mut self, amount: usize) -> Result<()> {
        self.0 = self.0.saturating_add(amount);
        limit(self.0 <= MAX_REPLAY_WORK, "cumulative replay work")
    }
}

pub(crate) fn limit(allowed: bool, what: &'static str) -> Result<()> {
    if allowed {
        Ok(())
    } else {
        Err(Error::Limit(what))
    }
}

#[derive(Default)]
struct Size(usize);
impl io::Write for Size {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn size(value: &impl Serialize) -> Result<usize> {
    let mut count = Size::default();
    serde_json::to_writer(&mut count, value)?;
    Ok(count.0)
}
