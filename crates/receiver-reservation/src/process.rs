//! Linux identity and authority-free lifetime witness.
use anyhow::{Context, Result, bail, ensure};
use persistence::digest;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

pub(crate) fn now() -> Result<i64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: pointer is valid and writable for one timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(ts.tv_sec * 1_000_000_000 + ts.tv_nsec)
}

fn read(path: &str) -> Result<String> {
    let text = fs::read_to_string(path)?.trim().to_owned();
    ensure!(!text.is_empty(), "missing identity");
    Ok(text)
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Host {
    pub machine: String,
    pub boot: String,
    pub uid: i64,
    pub pid_namespace: String,
    time_namespace: String,
}

impl Host {
    fn observe(pid: i32) -> Result<Self> {
        // /proc must map numbers as seen by pidfd_open here.
        ensure!(
            fs::read_link("/proc/self")? == Path::new(&std::process::id().to_string()),
            "procfs PID namespace"
        );
        let root = format!("/proc/{pid}");
        let ns = |name: &str| -> Result<String> {
            fs::read_link(format!("{root}/ns/{name}"))?
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("namespace"))
        };
        let uid = fs::metadata(&root)?.uid();
        let status = fs::read_to_string(format!("{root}/status"))?;
        let ids = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .context("UID")?
            .split_whitespace()
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(ids == [uid; 4], "ambiguous uid");
        Ok(Self {
            machine: read("/etc/machine-id")?,
            boot: read("/proc/sys/kernel/random/boot_id")?,
            uid: i64::from(uid),
            pid_namespace: ns("pid")?,
            time_namespace: ns("time")?,
        })
    }
}

pub(crate) fn private(dir: &Path) -> Result<()> {
    let m = fs::symlink_metadata(dir)?;
    ensure!(
        dir.canonicalize()? == dir
            && m.is_dir()
            && m.uid() == fs::metadata("/proc/self")?.uid()
            && m.mode() & 0o777 == 0o700,
        "expected private directory: {}",
        dir.display()
    );
    Ok(())
}

pub(crate) fn create(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?)
}

pub(crate) fn holder(area: &Path) -> Result<(File, String)> {
    private(area)?;
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let id = hex::encode(bytes);
    let mut file = create(&area.join(&id))?;
    file.try_lock()?;
    file.write_all(id.as_bytes())?;
    file.sync_all()?;
    File::open(area)?.sync_all()?;
    Ok((file, id))
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Node {
    dev: u64,
    ino: u64,
}

impl From<Metadata> for Node {
    fn from(m: Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pub host: Host,
    pub pid: i32,
    pub start: String,
    executable: Node,
    sha256: String,
    hold_path: PathBuf,
    hold: Node,
    pub connection: String,
    input: u64,
    output: u64,
    audit: Node,
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

pub(crate) fn start_tick(raw: &str) -> Result<String> {
    let mut fields = raw.rsplit_once(')').context("comm")?.1.split_whitespace();
    ensure!(
        !matches!(fields.next(), None | Some("Z" | "X" | "x")),
        "dead process"
    );
    Ok(fields.nth(18).context("start")?.parse::<u64>()?.to_string())
}

impl Identity {
    pub fn observe(pid: i32, hold_fd: RawFd) -> Result<Self> {
        let root = format!("/proc/{pid}");
        let fd = |n| format!("{root}/fd/{n}");
        let exe = format!("{root}/exe");
        let node: Node = fs::metadata(&exe)?.into();
        ensure!(
            node == fs::metadata("/proc/self/exe")?.into(),
            "wrong executable"
        );
        let host = Host::observe(pid)?;
        ensure!(host == Host::observe(own_pid())?, "host mismatch");
        let hold_path = fs::read_link(fd(hold_fd))?;
        let connection = read(&fd(hold_fd))?;
        ensure!(
            connection.len() == 64
                && hold_path
                    .file_name()
                    .is_some_and(|n| n == connection.as_str()),
            "wrong holder"
        );
        Ok(Self {
            host,
            pid,
            start: start_tick(&fs::read_to_string(format!("{root}/stat"))?)?,
            executable: node,
            sha256: hex::encode(digest(&fs::read(exe)?)),
            hold_path,
            hold: fs::metadata(fd(hold_fd))?.into(),
            connection,
            input: fs::metadata(fd(0))?.ino(),
            output: fs::metadata(fd(1))?.ino(),
            audit: fs::metadata(fd(2))?.into(),
        })
    }

    pub fn inspect(&self, child: &Child, hold_fd: RawFd, audit: &Path) -> Result<Vec<String>> {
        let root = format!("/proc/{}", self.pid);
        ensure!(
            child.id() == self.pid as u32
                && self.host == Host::observe(self.pid)?
                && self.start == start_tick(&fs::read_to_string(format!("{root}/stat"))?)?
                && self.executable == fs::metadata(format!("{root}/exe"))?.into(),
            "identity changed"
        );
        ensure!(
            fs::read(format!("{root}/environ"))?.is_empty(),
            "inherited environment"
        );
        ensure!(
            fs::read_dir(format!("{root}/task"))?.count() == 1
                && fs::read_to_string(format!("{root}/task/{}/children", self.pid))?
                    .trim()
                    .is_empty(),
            "descendants"
        );
        let mut paths = Vec::new();
        for entry in fs::read_dir(format!("{root}/fd"))? {
            let entry = entry?;
            let n = entry.file_name().to_str().context("fd")?.parse::<i32>()?;
            let actual = fs::read_link(entry.path())?;
            let expected = match n {
                0 => PathBuf::from(format!("pipe:[{}]", self.input)),
                1 => PathBuf::from(format!("pipe:[{}]", self.output)),
                2 => audit.to_owned(),
                _ if n == hold_fd => self.hold_path.clone(),
                _ => bail!("unexpected fd {n}"),
            };
            let flags = fs::read_to_string(format!("{root}/fdinfo/{n}"))?;
            let flags = flags
                .lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .context("fd flags")?;
            ensure!(
                i32::from_str_radix(flags.trim(), 8)? & libc::O_CLOEXEC != 0 && actual == expected,
                "fd mismatch"
            );
            paths.push(format!("{n}:{}", actual.display()));
        }
        ensure!(
            paths.len() == 4 && self.audit == fs::metadata(audit)?.into(),
            "descriptor count"
        );
        for (fd, inode) in [
            (
                child.stdin.as_ref().context("send pipe")?.as_raw_fd(),
                self.input,
            ),
            (
                child.stdout.as_ref().context("ack pipe")?.as_raw_fd(),
                self.output,
            ),
        ] {
            ensure!(
                fs::metadata(format!("/proc/self/fd/{fd}"))?.ino() == inode,
                "pipe mismatch"
            );
        }
        ensure!(
            matches!(self.reopen()?.try_lock(), Err(fs::TryLockError::WouldBlock)),
            "missing hold"
        );
        paths.sort();
        Ok(paths)
    }

    fn reopen(&self) -> Result<File> {
        private(self.hold_path.parent().context("holder parent")?)?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.hold_path)?;
        let m = file.metadata()?;
        ensure!(
            m.is_file()
                && m.len() == 64
                && m.nlink() == 1
                && i64::from(m.uid()) == self.host.uid
                && m.mode() & 0o777 == 0o600
                && self.hold == m.into(),
            "holder replaced"
        );
        let mut id = String::new();
        file.read_to_string(&mut id)?;
        ensure!(id == self.connection, "holder contents changed");
        Ok(file)
    }

    /// Even a live PID with a DIFFERENT start tick is inconclusive. Never
    /// signal from recovered metadata. Keep this independent flock through COMMIT.
    pub fn departed(&self) -> Result<File> {
        ensure!(
            self.host == Host::observe(own_pid())?,
            "observation context changed"
        );
        match pidfd(self.pid) {
            Ok(_) => bail!("PID occupied, exit not provable"),
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => (),
            Err(e) => return Err(e.into()),
        }
        let file = self.reopen()?;
        file.try_lock().context("holder not released")?;
        Ok(file)
    }
}

fn pidfd(pid: i32) -> io::Result<OwnedFd> {
    // SAFETY: no pointers, nonnegative syscall return is a new owned fd.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as RawFd;
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub(crate) fn poll(fd: RawFd, timeout: Duration) -> Result<bool> {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd. Errors and hangups never count as a message.
    if unsafe { libc::poll(&mut p, 1, timeout.as_millis().try_into()?) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        p.revents & (libc::POLLNVAL | libc::POLLERR) == 0,
        "poll failure"
    );
    Ok(p.revents & (libc::POLLIN | libc::POLLHUP) != 0)
}

pub(crate) fn protect_descriptors(fd: RawFd) -> Result<()> {
    ensure!(fd >= 3, "invalid fd");
    for n in [fd, 0, 1, 2] {
        // SAFETY: mark inherited descriptors close-on-exec, no transfer.
        if unsafe { libc::fcntl(n, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub(crate) struct OwnedChild {
    pub child: Child,
    pidfd: OwnedFd,
}

impl OwnedChild {
    pub fn spawn(mut command: Command, hold_fd: RawFd) -> Result<Self> {
        ensure!(hold_fd >= 3, "standard fds must be open");
        // SAFETY: only async-signal-safe syscalls after fork. Mark inherited
        // fds including Cargo jobserver and DB sockets close-on-exec, then
        // exempt just this process's lifetime witness for this one exec.
        unsafe {
            command.pre_exec(move || {
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) < 0
                    || libc::fcntl(hold_fd, libc::F_SETFD, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            })
        };
        let mut child = command.spawn()?;
        let pidfd = match pidfd(child.id() as i32) {
            Ok(fd) => fd,
            Err(e) => {
                child.kill()?;
                child.wait()?;
                return Err(e.into());
            }
        };
        Ok(Self { child, pidfd })
    }

    pub fn live(&self) -> Result<()> {
        ensure!(
            !poll(self.pidfd.as_raw_fd(), Duration::ZERO)?,
            "child exited"
        );
        Ok(())
    }

    pub fn signal(&self) -> Result<()> {
        // SAFETY: target is always the owned pidfd, never a numeric PID.
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.pidfd.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result < 0 && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }

    pub fn reap(&mut self) -> Result<std::process::ExitStatus> {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(status) = self.child.try_wait()? {
                ensure!(
                    poll(self.pidfd.as_raw_fd(), Duration::ZERO)?,
                    "missing pidfd exit"
                );
                return Ok(status);
            }
            ensure!(Instant::now() < end, "receiver did not exit");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.signal();
            if let Err(e) = self.reap() {
                eprintln!("receiver cleanup failed: {e:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_process_and_witness() -> Result<()> {
        use std::{env, os::unix::fs::DirBuilderExt, process::Stdio};
        // The test subprocess has no sender code. An inherited, authority-free
        // file is sufficient to exercise close_range, pidfd, exit and flock.
        if let Ok(fd) = env::var("EMO_UNIT_WITNESS_FD") {
            let fd = fd.parse::<RawFd>()?;
            protect_descriptors(fd)?;
            let mut byte = [0u8];
            io::stdin().read_exact(&mut byte)?;
            return Ok(());
        }
        let dir =
            env::temp_dir()
                .canonicalize()?
                .join(format!("receiver-test-{}-{}", own_pid(), now()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let (file, id) = holder(&dir)?;
        let fd = file.as_raw_fd();
        let mut command = Command::new(env::current_exe()?);
        command
            .env_clear()
            .env("EMO_UNIT_WITNESS_FD", fd.to_string())
            .arg("process::tests::owned_process_and_witness")
            .arg("--exact")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let mut child = OwnedChild::spawn(command, fd)?;
        let pid = child.child.id() as i32;
        let identity = Identity::observe(pid, fd)?;
        assert_eq!(id, identity.connection);
        child.live()?;
        assert!(identity.departed().is_err());
        child
            .child
            .stdin
            .as_mut()
            .context("pipe")?
            .write_all(b"x")?;
        assert!(child.reap()?.success());
        assert!(poll(child.pidfd.as_raw_fd(), Duration::ZERO)?);
        assert!(
            identity
                .departed()
                .unwrap_err()
                .to_string()
                .contains("holder not released")
        );
        drop(file);
        let released = identity.departed()?;
        drop(released);
        fs::remove_file(dir.join(id))?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn proc_comm_can_contain_spaces_and_parentheses() {
        assert_eq!(
            start_tick("23 (x ) y) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 876 23")
                .unwrap(),
            "876"
        );
        assert!(start_tick("23 (x) Z 4").is_err());
        assert!(start_tick("23 (x) S 4").is_err());
    }
}
