//! Same-host monotonic event ordering and microsecond UTC bounds for SQL claims.
use eyre::Result;
use serde_json::{Value, json};
pub(super) fn stamp() -> Result<Value> {
    let mut raw = std::mem::MaybeUninit::<libc::timespec>::uninit();
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, raw.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let raw = unsafe { raw.assume_init() };
    let us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_micros();
    Ok(json!({"mono_ns":raw.tv_sec * 1_000_000_000 + raw.tv_nsec,"unix_us":u64::try_from(us)?}))
}
