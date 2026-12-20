//! One registered test invocation, one watchdog, two single-use children.
//! No command accepts an existing data directory, an arbitrary binary or DSN.
use super::*;
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{self, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};
mod files;
mod worker;
pub(super) use files::{exe_hash, file_hash, limited, log, private, uid};
use files::{load, save};

const REGISTER: &str = "--registered";
const CAPTURE: &str = "--capture";
const RECOVER: &str = "--recover";
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Process {
    pub(super) pid: u32,
    pub(super) ppid: u32,
    start: u64,
    exe: PathBuf,
    pub(super) sha256: String,
}
impl Process {
    pub(super) fn read(pid: u32, exe: &Path, owner: u32) -> Result<Self> {
        let path = PathBuf::from(format!("/proc/{pid}"));
        let stat = fs::read_to_string(path.join("stat"))?;
        let mut fields = stat
            .rsplit_once(") ")
            .ok_or_eyre("process stat")?
            .1
            .split_whitespace();
        ensure!(
            pid > 1 && fields.next() != Some("Z") && fs::read_link(path.join("exe"))? == exe,
            "process image"
        );
        let ppid = fields.next().ok_or_eyre("parent")?.parse()?;
        let start = fields.nth(17).ok_or_eyre("process start")?.parse()?;
        let sha256 = exe_hash(exe, owner)?;
        ensure!(
            start > 0 && hud::hash(&fs::read(path.join("exe"))?) == sha256,
            "changed process"
        );
        Ok(Self {
            pid,
            ppid,
            start,
            exe: exe.to_owned(),
            sha256,
        })
    }
    fn me() -> Result<Self> {
        Self::read(process::id(), &env::current_exe()?, uid()?)
    }
}

pub(super) struct Child(pub(super) process::Child);
impl Child {
    pub(super) fn alive(&mut self) -> Result<()> {
        ensure!(self.0.try_wait()?.is_none(), "child exited prematurely");
        Ok(())
    }
    pub(super) fn wait(&mut self, seconds: u64) -> Result<ExitStatus> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(seconds),
                "child timeout"
            );
            sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.wait(4);
        }
    }
}

extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}
fn adopt() -> Result<()> {
    // SAFETY: Linux process-local settings in the single-threaded watchdog.
    // Signal handlers only touch the atomic flag.
    unsafe {
        ensure!(
            libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1usize, 0usize, 0usize, 0usize) == 0
                && libc::signal(libc::SIGCHLD, libc::SIG_DFL) != libc::SIG_ERR,
            "watchdog setup"
        );
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            ensure!(
                libc::signal(signal, interrupted as *const () as usize) != libc::SIG_ERR,
                "watchdog signal"
            );
        }
    }
    Ok(())
}

// No concurrent waiter. Even a failed initdb, blocked client or terminated
// collector cannot turn into permission to signal an unrelated service.
fn collect(deadline: Instant) -> Result<()> {
    let mut unexpected = Vec::new();
    loop {
        let mut status = 0;
        // SAFETY: only wait on direct/adopted children of this supervisor.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid < 0 {
            ensure!(
                io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD),
                "waitpid"
            );
            ensure!(
                unexpected.is_empty(),
                "unexpected descendants {unexpected:?}"
            );
            return Ok(());
        }
        if pid > 0 {
            unexpected.push((pid, status));
            continue;
        }
        ensure!(Instant::now() < deadline, "child cleanup timeout");
        for s in fs::read_to_string("/proc/thread-self/children")?.split_whitespace() {
            let pid: i32 = s.parse()?;
            ensure!(pid > 1, "child pid");
            // SAFETY: positive PID verified to be our unreaped child by
            // waitpid. No other thread or signal handler can reap it here.
            let waiting = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if waiting == 0 {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            } else if waiting == pid {
                unexpected.push((pid, status));
            }
        }
        sleep(Duration::from_millis(20));
    }
}

fn parent() -> Result<(PathBuf, Vec<String>)> {
    // SAFETY: getppid has no preconditions.
    let pid = unsafe { libc::getppid() };
    ensure!(pid > 1, "missing parent");
    let path = PathBuf::from(format!("/proc/{pid}"));
    let args = String::from_utf8(fs::read(path.join("cmdline"))?)?;
    let args = args
        .split_terminator('\0')
        .skip(1)
        .map(str::to_owned)
        .collect();
    Ok((fs::read_link(path.join("exe"))?, args))
}

// This pinned toolchain places the integration binary under the package's
// hashed build directory. Bind the directory to the exact harness name.
fn registered_harness(exe: &Path) -> bool {
    let Some(id) = exe
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("own_preflight-"))
    else {
        return false;
    };
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && exe
            == files::target()
                .join("debug/build/emo-minecraft-probe")
                .join(id)
                .join("out")
                .join(format!("own_preflight-{id}"))
}

#[test]
fn harness_requires_matching_package_directory_and_binary() {
    let root = files::target().join("debug");
    let exe = "own_preflight-12ab3456789cd0ef";
    let dir = root.join("build/emo-minecraft-probe/12ab3456789cd0ef/out");
    assert!(registered_harness(&dir.join(exe)));
    assert!(!registered_harness(&root.join("deps").join(exe)));
    assert!(!registered_harness(
        &dir.join("own_preflight-a2ab3456789cd0ef")
    ));
    assert!(!registered_harness(&dir.join("other-12ab3456789cd0ef")));
    assert!(!registered_harness(
        &root.join("build/unrelated/12ab3456789cd0ef/out").join(exe)
    ));
}

fn harness() -> Result<()> {
    let (exe, args) = parent()?;
    let expected = [
        "private_pg17_own_preflight",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];
    ensure!(
        registered_harness(&exe)
            && args.len() == expected.len()
            && expected
                .iter()
                .all(|arg| args.iter().any(|a| a.as_str() == *arg)),
        "only the registered exact test may create a database"
    );
    exe_hash(&exe, uid()?)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    nonce: String,
    owner: Process,
    fixed: String,
    archive: Option<String>,
    shutdown: Option<String>,
}

impl Grant {
    fn area(&self) -> Result<PathBuf> {
        ensure!(files::hex_id(&self.nonce), "trial identity");
        let path = files::root().join(&self.nonce);
        private(&path)?;
        Ok(path)
    }
    fn receive(cold: bool) -> Result<(Self, PathBuf)> {
        let (exe, args) = parent()?;
        ensure!(
            exe == env::current_exe()? && args.len() == 1 && args[0] == REGISTER,
            "private watchdog required"
        );
        let mut line = String::new();
        io::stdin().lock().take(4096).read_line(&mut line)?;
        ensure!(line.ends_with('\n'), "missing private grant");
        let g: Self = serde_json::from_str(&line)?;
        let me = Process::me()?;
        ensure!(
            g.owner == Process::read(me.ppid, &exe, uid()?)?
                && cold == g.archive.is_some()
                && cold == g.shutdown.is_some(),
            "parent or stage mismatch"
        );
        let area = g.area()?;
        let original: Value = load(&area, "fixed.json", &g.fixed)?;
        exact(&files::registered()?, &original, "registered binaries")?;
        Ok((g, area))
    }
}

struct Monitor {
    started: Instant,
    peak: u64,
    sample: Option<Instant>,
}
impl Monitor {
    fn tick(&mut self, area: &Path) -> Result<()> {
        ensure!(
            !INTERRUPTED.load(Ordering::Relaxed)
                && self.started.elapsed() < Duration::from_secs(540),
            "watchdog timeout or signal"
        );
        if self
            .sample
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
        {
            self.peak = self.peak.max(files::measure(area)?);
            self.sample = Some(Instant::now());
        }
        Ok(())
    }
}

fn stage(g: &mut Grant, monitor: &mut Monitor) -> Result<()> {
    let area = g.area()?;
    monitor.tick(&area)?;
    let cold = g.archive.is_some();
    let label = if cold { RECOVER } else { CAPTURE };
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg(label)
        .env_clear()
        .current_dir(&area)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log(&area, if cold { "cold.err" } else { "hot.err" })?);
    for key in files::ENV {
        cmd.env(key, env::var_os(key).ok_or_eyre("missing registration")?);
    }
    let mut child = Child(cmd.spawn()?);
    let mut send = child.0.stdin.take().ok_or_eyre("stdin")?;
    let mut recv = child.0.stdout.take().ok_or_eyre("stdout")?;
    // SAFETY: change only this process's read end of the owned private pipe.
    ensure!(
        unsafe { libc::fcntl(recv.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == 0,
        "watchdog pipe"
    );
    writeln!(send, "{}", serde_json::to_string(g)?)?;
    let mut buf = [0; 143];
    let mut size = 0;
    let status = loop {
        monitor.tick(&area)?;
        match recv.read(&mut buf[size..]) {
            Ok(0) => break child.wait(5)?,
            Ok(n) => size += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.into()),
        }
        ensure!(size < buf.len(), "excess child evidence");
        if !cold && size >= 71 && g.archive.is_none() {
            let hash = std::str::from_utf8(&buf[..71])?;
            let list: worker::Manifest = load(&area, "manifest.json", hash)?;
            list.check_files(&area, &g.fixed)?;
            g.archive = Some(hash.to_owned());
            // A distinct process holds this value before SIGQUIT. Without
            // this acknowledgment the child must not attempt recovery.
            save(&area, "external.json", g)?;
            monitor.tick(&area)?;
            send.write_all(b"!")?;
        }
    };
    ensure!(
        status.success() && size == if cold { 71 } else { 142 },
        "{label} failed: {status}, inspect {area:?}"
    );
    if cold {
        let report: Value = load(&area, "verified.json", std::str::from_utf8(&buf[..71])?)?;
        println!("verified {}", report["summary"]);
    } else {
        g.shutdown = Some(std::str::from_utf8(&buf[71..142])?.to_owned());
    }
    cluster::stopped(&area)?;
    collect(Instant::now() + Duration::from_secs(4))?;
    Ok(())
}

fn run() -> Result<()> {
    harness()?;
    let started = Instant::now();
    adopt()?;
    let fixed = files::registered()?;
    let root = fs::File::open(files::root())?;
    // SAFETY: exclusive nonblocking lock on the live private root descriptor.
    ensure!(
        unsafe { libc::flock(root.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
        "another active registration"
    );
    let area = files::allocate()?;
    println!("REFERENCE_ONLY NOT_QUALIFIED {}", area.display());
    let mut g = Grant {
        nonce: area
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_eyre("trial")?
            .to_owned(),
        owner: Process::me()?,
        fixed: save(&area, "fixed.json", &fixed)?,
        archive: None,
        shutdown: None,
    };
    let mut monitor = Monitor {
        started,
        peak: 0,
        sample: None,
    };
    let result = stage(&mut g, &mut monitor).and_then(|()| stage(&mut g, &mut monitor));
    let cleanup = collect(started + Duration::from_secs(595));
    save(
        &area,
        "supervisor.json",
        &json!({"grant":g,"elapsed_ms":started.elapsed().as_millis(),
        "peak":monitor.peak,"result":format!("{result:?}"),"cleanup":format!("{cleanup:?}")}),
    )?;
    cleanup?;
    result?;
    let bytes = files::measure(&area)?;
    ensure!(
        started.elapsed() < Duration::from_secs(600),
        "trial deadline"
    );
    println!(
        "reaped all children in {:?}, {} bytes",
        started.elapsed(),
        bytes
    );
    Ok(())
}

pub fn main_entry() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [arg] if arg == REGISTER => run(),
        [arg] if arg == CAPTURE => worker::capture(),
        [arg] if arg == RECOVER => worker::recover(),
        _ => eyre::bail!("private registered preflight only"),
    }
}
