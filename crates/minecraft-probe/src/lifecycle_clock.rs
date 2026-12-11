//! The lifecycle gateway compares its original lease with the host monotonic clock.
pub fn millis() -> std::io::Result<u64> {
    let mut clock = std::mem::MaybeUninit::<libc::timespec>::uninit();
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, clock.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let now = unsafe { clock.assume_init() };
    Ok((now.tv_sec as u64) * 1000 + (now.tv_nsec as u64) / 1_000_000)
}

/// A scope for comparing CLOCK_MONOTONIC timestamps between ordinary local
/// child processes. Boot and Linux time namespace are independent of wall time.
pub fn domain() -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::MetadataExt;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let ns = std::fs::metadata("/proc/self/ns/time")?;
    let descriptor = format!(
        "linux:CLOCK_MONOTONIC:ms:{}:{}:{}",
        boot.trim(),
        ns.dev(),
        ns.ino()
    );
    Ok(Sha256::digest(descriptor.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
