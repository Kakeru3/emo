//! Fingerprints of the actual open files before the existing NBT reads.
use std::os::unix::fs::MetadataExt;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};
pub static LEVEL: OnceLock<[i64; 5]> = OnceLock::new();
pub static BODY: OnceLock<[i64; 5]> = OnceLock::new();
pub static FAILED: AtomicBool = AtomicBool::new(false);
pub fn opened(file: &std::fs::File, dst: &OnceLock<[i64; 5]>) {
    if let Ok(m) = file.metadata()
        && m.is_file()
        && m.nlink() == 1
        && dst
            .set([
                m.dev() as i64,
                m.ino() as i64,
                m.len() as i64,
                m.ctime(),
                m.ctime_nsec(),
            ])
            .is_ok()
    {
        return;
    }
    FAILED.store(true, Ordering::SeqCst);
}
pub fn missing() {
    if BODY.set([0; 5]).is_err() {
        FAILED.store(true, Ordering::SeqCst);
    }
}
