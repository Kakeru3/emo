//! One direct child. No shells, network listeners or inherited environment.
//! Parent pipe ends are nonblocking, with one deadline for an entire exchange.
use super::*;
use eyre::{WrapErr, bail};
use std::{
    fs,
    io::{Error, ErrorKind, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::MetadataExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const OFFICIAL: &str = "/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/cargo-workspace-T05af/debug/examples/own-deadline";

pub(super) fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex(&bytes))
}

fn domain() -> Result<Value> {
    let host = hash(&fs::read("/proc/sys/kernel/hostname")?);
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let namespace = fs::metadata("/proc/self/ns/time")?.ino().to_string();
    Ok(json!([
        host,
        boot.trim(),
        namespace,
        "CLOCK_MONOTONIC",
        "ns"
    ]))
}

fn executable() -> Result<PathBuf> {
    let path =
        PathBuf::from(std::env::var_os("EMO_OWN_DEADLINE").ok_or_else(|| eyre!("worker missing"))?);
    ensure!(
        path.is_absolute()
            && path.canonicalize()? == path
            && path.ends_with("debug/examples/own-deadline")
            && (std::env::var_os("EMO_OWN_PREFLIGHT_ROOT").is_none()
                || path == Path::new(OFFICIAL)),
        "unexpected own-deadline executable",
    );
    Ok(path)
}

#[derive(PartialEq)]
struct FileId {
    path: PathBuf,
    dev: u64,
    inode: u64,
    bytes: u64,
    ctime: (i64, i64),
}

fn file_id(path: &Path) -> Result<FileId> {
    let data = fs::metadata(path)?;
    ensure!(data.is_file(), "not a regular executable");
    Ok(FileId {
        path: path.to_owned(),
        dev: data.dev(),
        inode: data.ino(),
        bytes: data.len(),
        ctime: (data.ctime(), data.ctime_nsec()),
    })
}

// Multiple audits in one process use the same two immutable images. A fresh
// process computes both hashes independently, even on the same machine.
fn images(path: &Path) -> Result<&'static [String; 2]> {
    static IMAGES: OnceLock<([FileId; 2], [String; 2])> = OnceLock::new();
    let own = std::env::current_exe()?;
    let ids = || -> Result<_> { Ok([file_id(&own)?, file_id(path)?]) };
    if IMAGES.get().is_none() {
        let before = ids()?;
        let digests = [hash(&fs::read(own.as_path())?), hash(&fs::read(path)?)];
        ensure!(ids()? == before, "image changed while hashing");
        let _ = IMAGES.set((before, digests));
    }
    let (registered, hashes) = IMAGES.get().ok_or_else(|| eyre!("images missing"))?;
    ensure!(&ids()? == registered, "registered executable changed");
    Ok(hashes)
}

fn process(pid: u32, path: &Path, digest: &str) -> Result<Value> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    let exe = dir.join("exe");
    let actual = fs::metadata(&exe)?;
    let expected = fs::metadata(path)?;
    ensure!(
        fs::read_link(&exe)? == path
            && (actual.dev(), actual.ino()) == (expected.dev(), expected.ino())
            && fs::metadata(dir.join("ns/time"))?.ino()
                == fs::metadata("/proc/self/ns/time")?.ino(),
        "process image or clock changed",
    );
    let stat = fs::read_to_string(dir.join("stat"))?;
    let (_, tail) = stat
        .rsplit_once(") ")
        .ok_or_else(|| eyre!("bad process stat"))?;
    let start = tail
        .split_whitespace()
        .nth(19)
        .ok_or_else(|| eyre!("process start missing"))?;
    Ok(json!([pid, start, digest]))
}

fn identity(path: &Path, child: u32, nonce: &str) -> Result<Value> {
    let digests = images(path)?;
    let parent = process(std::process::id(), &std::env::current_exe()?, &digests[0])?;
    let worker = process(child, path, &digests[1])?;
    Ok(json!({"nonce":nonce,"parent":parent,"child":worker,"domain":domain()?}))
}

pub(super) fn archived_peer(peer: &Value) -> Result<()> {
    let digests = images(&executable()?)?;
    let nonce = peer["nonce"]
        .as_str()
        .ok_or_else(|| eyre!("missing nonce"))?;
    ensure!(
        peer.as_object().is_some_and(|p| p.len() == 4)
            && peer["domain"] == domain()?
            && nonce.len() == 32
            && nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && peer["parent"][0] != peer["child"][0]
            && decimal(&peer["parent"][1])? <= decimal(&peer["child"][1])?,
        "wrong recorded peer or clock",
    );
    for (name, expected) in ["parent", "child"].into_iter().zip(digests) {
        let p = &peer[name];
        ensure!(
            p.as_array().is_some_and(|a| a.len() == 3)
                && p[0]
                    .as_u64()
                    .is_some_and(|n| (1..=u64::from(u32::MAX)).contains(&n))
                && decimal(&p[1])? > 0
                && p[2] == expected.as_str(),
            "wrong recorded {name} process",
        );
    }
    Ok(())
}

fn nonblocking(pipe: &impl AsRawFd) -> Result<()> {
    let fd = pipe.as_raw_fd();
    // SAFETY: the owned pipe stays open across these two fd-only fcntl calls.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(Error::last_os_error().into());
    }
    Ok(())
}

fn check(deadline: Instant) -> Result<()> {
    ensure!(Instant::now() < deadline, "worker pipe deadline exceeded");
    Ok(())
}

fn transfer(deadline: Instant, mut f: impl FnMut() -> std::io::Result<usize>) -> Result<usize> {
    loop {
        check(deadline)?;
        match f() {
            Ok(count) => return Ok(count),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1))
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

fn read_all(src: &mut impl Read, deadline: Instant, mut bytes: &mut [u8]) -> Result<()> {
    while !bytes.is_empty() {
        let count = transfer(deadline, || src.read(bytes))?;
        ensure!(count > 0, "missing or truncated own-deadline frame");
        bytes = &mut bytes[count..];
    }
    Ok(())
}

pub(super) struct Pipe {
    child: Child,
    path: PathBuf,
    pub peer: Value,
    reaped: bool,
}

impl Pipe {
    pub fn open() -> Result<Self> {
        let path = executable()?;
        let nonce = nonce()?;
        images(&path)?;
        let mut command = Command::new(&path);
        command
            .current_dir("/")
            .env_clear()
            .arg(&nonce)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: only async-signal-safe syscalls between fork and exec. Keep
        // the private stdin/stdout and diagnostics. In particular, never
        // inherit the coordinator's open database or evidence descriptors.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::syscall(
                        libc::SYS_close_range,
                        3u32,
                        u32::MAX,
                        libc::CLOSE_RANGE_CLOEXEC,
                    ) < 0
                {
                    return Err(Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        let mut pipe = Self {
            child,
            path,
            peer: Value::Null,
            reaped: false,
        };
        nonblocking(pipe.child.stdin.as_ref().ok_or_else(|| eyre!("stdin"))?)?;
        nonblocking(pipe.child.stdout.as_ref().ok_or_else(|| eyre!("stdout"))?)?;
        pipe.peer = identity(&pipe.path, pipe.child.id(), &nonce)?;
        Ok(pipe)
    }

    pub fn exchange(&mut self, seq: usize, bytes: &[u8]) -> Result<Vec<u8>> {
        ensure!(!self.reaped, "child already reaped");
        let start = Instant::now();
        let deadline = start + Duration::from_secs(if seq == 0 { 30 } else { 5 });
        self.io(seq == 4, deadline, bytes)
            .wrap_err_with(|| format!("own-deadline exchange {seq}, elapsed {:?}", start.elapsed()))
    }

    fn io(&mut self, last: bool, deadline: Instant, mut bytes: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.peer["nonce"].as_str().ok_or_else(|| eyre!("nonce"))?;
        ensure!(
            self.peer == identity(&self.path, self.child.id(), nonce)?,
            "peer changed"
        );
        let tx = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("request pipe closed"))?;
        while !bytes.is_empty() {
            let count = transfer(deadline, || tx.write(bytes))?;
            ensure!(count > 0, "short write");
            bytes = &bytes[count..];
        }
        if last {
            drop(self.child.stdin.take());
        }
        let rx = self
            .child
            .stdout
            .as_mut()
            .ok_or_else(|| eyre!("response pipe closed"))?;
        let mut header = [0u8; 4];
        read_all(rx, deadline, &mut header)?;
        let count = u32::from_be_bytes(header) as usize;
        ensure!((1..=MAX_BODY).contains(&count), "reply length");
        let mut payload = vec![0; count];
        read_all(rx, deadline, &mut payload)?;
        if last {
            ensure!(
                transfer(deadline, || rx.read(&mut [0]))? == 0,
                "trailing reply bytes"
            );
            self.wait_cleanly(deadline)?;
        }
        Ok(payload)
    }

    fn wait_cleanly(&mut self, deadline: Instant) -> Result<()> {
        loop {
            check(deadline)?;
            if let Some(status) = self.child.try_wait()? {
                self.reaped = true;
                ensure!(status.success(), "worker exited {status}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.reaped {
            return Ok(());
        }
        drop(self.child.stdin.take());
        drop(self.child.stdout.take());
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        let start = Instant::now();
        loop {
            if self.child.try_wait()?.is_some() {
                self.reaped = true;
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(3) {
                bail!("failed to reap own-deadline pid {}", self.child.id());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("own-deadline cleanup failed: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_reads_eof_and_deadline_are_distinct() {
        struct Byte<'a>(&'a [u8]);
        impl Read for Byte<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut bytes[..1])
            }
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut bytes = [0; 4];
        let mut input = Byte(b"12345678");
        read_all(&mut input, deadline, &mut bytes).unwrap();
        assert_eq!(&bytes, b"1234");
        read_all(&mut input, deadline, &mut bytes).unwrap();
        assert_eq!(&bytes, b"5678");
        assert!(
            read_all(&mut input, deadline, &mut bytes)
                .unwrap_err()
                .to_string()
                .contains("truncated")
        );
        assert!(
            transfer(Instant::now(), || Ok(1))
                .unwrap_err()
                .to_string()
                .contains("deadline")
        );
    }

    #[test]
    fn registered_worker_exits_unsuccessfully_on_missing_frames_and_is_reaped() -> Result<()> {
        if std::env::var_os("EMO_OWN_DEADLINE").is_some() {
            let mut w = Wire::open()?;
            assert_eq!(w.turns.len(), 1);
            let mut stdin = w.pipe.child.stdin.take().ok_or_else(|| eyre!("stdin"))?;
            stdin.write_all(&[0, 0, 0, 5, b'{'])?;
            drop(stdin);
            let result = w.pipe.wait_cleanly(Instant::now() + Duration::from_secs(5));
            assert!(result.unwrap_err().to_string().contains("worker exited"));
            assert!(w.pipe.reaped);
            assert!(w.boot(&Value::Null, &Value::Null, now()?).is_err());
            assert!(w.failed);
            println!(
                "own-deadline executable=attached abnormal_exit=verified reaped=true reuse=false"
            );
        } else {
            let err = Wire::open()
                .err()
                .ok_or_else(|| eyre!("worker started without registration"))?;
            assert!(err.to_string().contains("worker missing"));
            println!("own-deadline executable=unset required=true launch=rejected");
        }
        Ok(())
    }
}
