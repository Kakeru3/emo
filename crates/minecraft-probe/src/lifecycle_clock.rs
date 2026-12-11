//! The lifecycle gateway compares its original lease with the host monotonic clock.
pub fn millis() -> std::io::Result<u64> {
    let mut clock = std::mem::MaybeUninit::<libc::timespec>::uninit();
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, clock.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let now = unsafe { clock.assume_init() };
    Ok((now.tv_sec as u64) * 1000 + (now.tv_nsec as u64) / 1_000_000)
}
