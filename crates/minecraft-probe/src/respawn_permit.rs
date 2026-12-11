//! This endpoint has no store credentials or console access.
use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};
use std::{
    os::{fd::FromRawFd, unix::net::UnixDatagram},
    time::Duration,
};

pub(super) struct Authority(Option<UnixDatagram>);
impl Authority {
    pub(super) fn inherited() -> Result<Self> {
        if std::env::var("EMO_ENQUEUE_FD").as_deref() != Ok("197") {
            return Ok(Self(None));
        }
        let fd = unsafe { libc::fcntl(197, libc::F_DUPFD_CLOEXEC, 3) };
        ensure!(fd >= 0, "missing private enqueue endpoint");
        unsafe {
            libc::close(197);
        }
        let socket = unsafe { UnixDatagram::from_raw_fd(fd) };
        socket.set_read_timeout(Some(Duration::from_millis(1400)))?;
        socket.set_write_timeout(Some(Duration::from_millis(500)))?;
        Ok(Self(Some(socket)))
    }
    pub(super) fn execute<T>(
        &mut self,
        id_field: &str,
        intent: &Value,
        local_enqueue: impl FnOnce(u64) -> Result<T>,
    ) -> Result<T> {
        let socket = self
            .0
            .take()
            .ok_or_else(|| eyre!("current writer authority unavailable"))?;
        let deadline = crate::lifecycle_clock::millis()? + 600;
        let id = intent[id_field]
            .as_str()
            .ok_or_else(|| eyre!("missing action id"))?;
        socket.send(&serde_json::to_vec(intent)?)?;
        let mut buf = [0u8; 2049];
        let n = socket.recv(&mut buf)?;
        ensure!(n < buf.len(), "invalid authority reply");
        let reply: Value = serde_json::from_slice(&buf[..n])?;
        if let Some(reason) = reply["denied"].as_str() {
            self.0 = Some(socket);
            return Err(eyre!("current writer denied enqueue: {reason}"));
        }
        ensure!(reply == json!({"permit":id}), "invalid authority permit");
        let result = local_enqueue(deadline);
        socket.send(&serde_json::to_vec(&json!({"closed":id}))?)?;
        self.0 = Some(socket);
        result
    }
}
