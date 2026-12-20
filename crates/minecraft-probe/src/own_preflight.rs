//! Private, disconnected own-observation preflight. No dispatch interface.
//! The child clock validator, the database and the observation stream have
//! distinct owners. A successful terminal inspection conveys no capability.
use crate::hud;
use eyre::{OptionExt, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod cluster;
mod guard;
pub mod input;
mod ledger;
mod runner;
mod series;
pub mod wire;

pub use runner::main_entry;

pub fn now() -> Result<u64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid writable timespec, monotonic clock of this time namespace.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    nanos(t.tv_sec.try_into()?, t.tv_nsec.try_into()?)
}

fn nanos(sec: u64, ns: u64) -> Result<u64> {
    ensure!(ns < 1_000_000_000, "subsecond field");
    sec.checked_mul(1_000_000_000)
        .and_then(|t| t.checked_add(ns))
        .ok_or_eyre("monotonic clock overflow")
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or_eyre("required string")
}
fn ns(v: &Value) -> Result<u64> {
    let raw = text(v)?;
    ensure!(
        raw == "0" || (!raw.starts_with('0') && raw.bytes().all(|b| b.is_ascii_digit())),
        "noncanonical nanoseconds"
    );
    Ok(raw.parse()?)
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", hud::hash(bytes))
}
fn fingerprint(v: &impl Serialize) -> Result<String> {
    Ok(sha(&serde_json::to_vec(v)?))
}
fn exact(actual: &impl Serialize, expected: &impl Serialize, kind: &str) -> Result<()> {
    ensure!(
        serde_json::to_vec(actual)? == serde_json::to_vec(expected)?,
        "{kind}: different original"
    );
    Ok(())
}
