//! One private inherited socket per owned ordinary player. Only the controller
//! can open PostgreSQL; arbitrary writes to the player's stdin cannot grant it.
use super::*;
use persistence::{EnqueueAuthority, Scope, Writer};
use serde_json::{Value, json};
use std::{
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixDatagram,
    },
    thread,
};

pub(super) fn spawn(
    cmd: &mut Command,
    actor: &'static str,
    branch: String,
    epoch: i64,
    id_field: &'static str,
) -> Result<OwnedChild> {
    let connection = std::env::var("EMO_DATABASE_URL")?;
    let (authority, child_end) = UnixDatagram::pair()?;
    let fd = child_end.as_raw_fd();
    // The pair is CLOEXEC. Only the intended descriptor on this one child is inherited.
    cmd.env("EMO_ENQUEUE_FD", "197")
        .env_remove("EMO_TEST_DATABASE_URL")
        .env_remove("EMO_BODY_DATABASE_URL");
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(fd, 197) < 0 || libc::fcntl(197, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = OwnedChild::spawn(cmd, false)?;
    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.child.id(), 0) } as i32;
    if pidfd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let pidfd = unsafe { OwnedFd::from_raw_fd(pidfd) };
    let mut store = EnqueueAuthority::connect(&connection, child.child.id())?;
    authority.set_write_timeout(Some(Duration::from_millis(500)))?;
    thread::Builder::new()
        .name("local-enqueue".into())
        .spawn(move || {
            let writer = Writer {
                scope: Scope {
                    agent_id: actor,
                    branch_id: &branch,
                },
                epoch,
            };
            let result = serve(&mut store, writer, &authority, &pidfd, id_field);
            if let Err(error) = result {
                eprintln!("local enqueue service closed: {error}");
            }
        })?;
    Ok(child)
}

fn serve(
    store: &mut EnqueueAuthority,
    writer: Writer,
    socket: &UnixDatagram,
    pidfd: &OwnedFd,
    id_field: &str,
) -> Result<()> {
    let mut buf = [0; 65537];
    loop {
        // A datagram socket has no EOF. Observe peer process exit while idle.
        let mut wait = [
            libc::pollfd {
                fd: pidfd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: socket.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(wait.as_mut_ptr(), 2, -1) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        if wait[0].revents != 0 {
            return Ok(());
        }
        let n = socket.recv(&mut buf)?;
        ensure!(n > 0 && n < buf.len(), "invalid admission request size");
        let intent: Value = serde_json::from_slice(&buf[..n])?;
        let id = intent[id_field]
            .as_str()
            .ok_or_else(|| eyre!("missing action ID"))?;
        let guard = match store.begin(writer, id, &buf[..n]) {
            Ok(guard) => guard,
            Err(error) => {
                socket.send(&serde_json::to_vec(&json!({"denied":error.to_string()}))?)?;
                continue;
            }
        };
        // The socket and the local action queue are both inside this exclusion.
        // Do not await any server packet, receipt or world observation here.
        socket.set_read_timeout(Some(Duration::from_millis(750)))?;
        let ack = (|| -> Result<()> {
            socket.send(&serde_json::to_vec(&json!({"permit":id}))?)?;
            let n = socket.recv(&mut buf)?;
            ensure!(
                n < buf.len()
                    && serde_json::from_slice::<Value>(&buf[..n])? == json!({"closed":id}),
                "uncertain enqueue ACK"
            );
            Ok(())
        })();
        if ack.is_err() {
            // Even a buffered permit cannot execute after unlocking for a
            // successor. A pidfd addresses the exact child across PID reuse.
            stop_and_wait(pidfd)?;
        }
        guard.close()?;
        ack?;
        socket.set_read_timeout(None)?;
    }
}
fn stop_and_wait(fd: &OwnedFd) -> Result<()> {
    if unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            libc::SIGKILL,
            0,
            0,
        )
    } < 0
    {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error.into());
        }
    }
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // If the child cannot be reaped in this bound, the durable open marker
    // continues to prohibit takeover; retaining a DB session is unnecessary.
    ensure!(
        unsafe { libc::poll(&mut p, 1, 1000) } == 1 && p.revents & libc::POLLIN != 0,
        "actuator exit uncertain; explicit recovery required"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use persistence::{Commit, Delivery, Message, Store, digest};
    #[test]
    #[ignore = "requires disposable PostgreSQL and same-host Linux pidfd"]
    fn buffered_permit_without_ack_stops_child_before_takeover() -> Result<()> {
        let url = std::env::var("EMO_TEST_DATABASE_URL")?;
        let mut store = Store::connect(&url)?;
        store.init()?;
        let mut child = OwnedChild::spawn(Command::new("sleep").arg("5"), false)?;
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, child.child.id(), 0) } as i32;
        ensure!(raw >= 0, "pidfd_open failed");
        let pidfd = unsafe { OwnedFd::from_raw_fd(raw) };
        let branch = format!("lost-ack-{}", child.child.id());
        let scope = Scope {
            agent_id: "local-ack-test",
            branch_id: &branch,
        };
        let writer = store.acquire(scope)?;
        let payload = br#"{"action_id":"respawn"}"#;
        store.commit(
            writer,
            Commit {
                id: "first",
                expected_revision: 0,
                state: b"body",
                digest: digest(b"body"),
                inputs: &[],
                messages: &[Message {
                    id: "respawn",
                    payload,
                }],
            },
        )?;
        store.claim(writer, "respawn")?;
        let mut auth = EnqueueAuthority::connect(&url, child.child.id())?;
        let (service, peer) = UnixDatagram::pair()?;
        let now = Instant::now();
        thread::scope(|threads| -> Result<()> {
            let task = threads.spawn(|| serve(&mut auth, writer, &service, &pidfd, "action_id"));
            peer.send(payload)?;
            let mut buf = [0; 128];
            let n = peer.recv(&mut buf)?;
            ensure!(
                serde_json::from_slice::<Value>(&buf[..n])? == json!({"permit":"respawn"}),
                "permit unavailable"
            );
            // Deliberately discard the local ACK. The gateway is still alive.
            ensure!(child.child.try_wait()?.is_none(), "child already exited");
            ensure!(
                store.acquire(scope)?.epoch == writer.epoch + 1,
                "takeover failed"
            );
            ensure!(
                child.poll(1)?.code().is_none(),
                "child survived permit retirement"
            );
            ensure!(
                task.join().unwrap().is_err(),
                "missing ACK unexpectedly succeeded"
            );
            Ok(())
        })?;
        ensure!(
            (Duration::from_millis(650)..Duration::from_secs(3)).contains(&now.elapsed()),
            "unbounded ACK handoff"
        );
        ensure!(
            store.outbox(scope, Some("respawn"))?[0].delivery == Delivery::Unknown,
            "uncertain action credited"
        );
        Ok(())
    }
}
