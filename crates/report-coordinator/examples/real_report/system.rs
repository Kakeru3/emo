//! Identity and resource samples independent of the SQL clock.
use super::*;
use rustix::time::{ClockId, DynamicClockId, clock_gettime_dynamic};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub const MOUNT: &str = "/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada";
pub const ROOT: &str =
    "/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/trials";
pub const PG: &str = "/home/kakeru/.local/state/emo-development/postgres17/bin";
pub fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub ns: u64,
    pub utc_ns: u64,
}
pub fn now() -> Result<Stamp> {
    let t = clock_gettime_dynamic(DynamicClockId::Known(ClockId::Monotonic))?;
    let ns = u64::try_from(t.tv_sec)?
        .checked_mul(SECOND)
        .and_then(|s| s.checked_add(t.tv_nsec.try_into().ok()?))
        .ok_or("clock out of range")?;
    let utc_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_nanos()
        .try_into()?;
    Ok(Stamp { ns, utc_ns })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub clock: [String; 4],
    pub domain: String,
    pub clock_ticks: u64,
    pub owner: u32,
    pub cpu: String,
    pub kernel: String,
    pub online: String,
    pub affinity: String,
    pub device: u64,
}
pub fn domain_for(pid: u32) -> Result<[String; 4]> {
    Ok([
        fs::read_to_string("/etc/machine-id")?,
        fs::read_to_string("/proc/sys/kernel/random/boot_id")?,
        text(&fs::read_link(format!("/proc/{pid}/ns/time"))?)?.into(),
        fs::read_to_string(format!("/proc/{pid}/timens_offsets"))?,
    ])
}
impl Host {
    pub fn read() -> Result<Self> {
        let clock = domain_for(std::process::id())?;
        let domain = sha256(&serde_json::to_vec(&clock)?);
        // SAFETY: _SC_CLK_TCK is a constant and has no pointer arguments.
        let clock_ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.try_into()?;
        let cpu = fs::read_to_string("/proc/cpuinfo")?
            .lines()
            .filter(|l| {
                [
                    "vendor_id",
                    "model name",
                    "processor",
                    "microcode",
                    "cpu cores",
                ]
                .iter()
                .any(|k| l.starts_with(k))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let affinity = fs::read_to_string("/proc/self/status")?
            .lines()
            .find(|l| l.starts_with("Cpus_allowed_list:"))
            .ok_or("CPU affinity unavailable")?
            .to_owned();
        let online = fs::read_to_string("/sys/devices/system/cpu/online")?;
        let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")?;
        let device = fs::metadata(MOUNT)?.dev();
        let mounted = fs::read_to_string("/proc/self/mountinfo")?
            .lines()
            .any(|l| l.split_whitespace().nth(4) == Some(MOUNT));
        require!(
            mounted && device == fs::metadata(ROOT)?.dev(),
            "SSD mount changed"
        );
        private_dir(Path::new(ROOT))?;
        Ok(Self {
            clock,
            domain,
            owner: uid(),
            cpu,
            kernel,
            online,
            affinity,
            device,
            clock_ticks,
        })
    }
    pub fn check(&self) -> Result<()> {
        let [machine, boot, ns, offsets] = &self.clock;
        require!(
            machine.trim().len() == 32
                && machine.trim().bytes().all(|b| b.is_ascii_hexdigit())
                && boot.trim().len() == 36
                && boot
                    .trim()
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'-')
                && ns.starts_with("time:[")
                && offsets.lines().any(|l| l.starts_with("monotonic"))
                && sha256(&serde_json::to_vec(&self.clock)?) == self.domain,
            "clock domain mismatch"
        );
        require!(
            self.clock_ticks > 0
                && !self.cpu.is_empty()
                && !self.online.is_empty()
                && !self.affinity.is_empty()
                && !self.kernel.is_empty()
                && self.device != 0
                && self.owner != 0,
            "missing host identity"
        );
        Ok(())
    }
}

pub fn private_dir(p: &Path) -> Result<()> {
    let m = p.symlink_metadata()?;
    require!(
        p.is_absolute()
            && p.canonicalize()?.as_os_str() == p.as_os_str()
            && m.is_dir()
            && m.mode() & 0o7777 == 0o700
            && m.uid() == uid(),
        "unsafe private directory"
    );
    Ok(())
}
pub fn read_file(p: &Path, max: u64) -> Result<Vec<u8>> {
    let original = p.symlink_metadata()?;
    require!(
        original.is_file()
            && original.nlink() == 1
            && original.uid() == uid()
            && original.mode() & 0o7077 == 0
            && original.len() <= max,
        "unsafe or oversized record"
    );
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let m = f.metadata()?;
    require!(
        m.dev() == original.dev() && m.ino() == original.ino(),
        "replaced record"
    );
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b)?;
    require!(b.len() as u64 == original.len(), "incomplete record");
    Ok(b)
}
pub fn file(p: &Path) -> Result<fs::File> {
    Ok(fs::File::options()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(p)?)
}
pub fn save(p: &Path, bytes: &[u8]) -> Result<()> {
    require!(bytes.len() as u64 <= MAX_FILE, "evidence too large");
    let mut f = file(p)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::File::open(p.parent().ok_or("no evidence parent")?)?.sync_all()?;
    Ok(())
}
pub fn entries(p: &Path) -> Result<BTreeSet<String>> {
    private_dir(p)?;
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(p)? {
        let n = entry?
            .file_name()
            .into_string()
            .map_err(|_| "unknown filename")?;
        require!(
            names.insert(n) && names.len() <= 512,
            "duplicate or excessive record count"
        );
    }
    Ok(names)
}

pub fn used(path: &Path) -> Result<u64> {
    let m = path.symlink_metadata()?;
    let mut n = m.len().max(m.blocks().saturating_mul(512));
    if m.is_dir() {
        for e in fs::read_dir(path)? {
            match used(&e?.path()) {
                Ok(v) => n = n.saturating_add(v),
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|x| x.kind() == std::io::ErrorKind::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(n)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Space {
    pub at: Stamp,
    pub used: u64,
    pub free: u64,
}
impl Space {
    pub fn read(path: &Path) -> Result<Self> {
        let used = used(path)?;
        let v = rustix::fs::statvfs(path)?;
        Ok(Self {
            at: now()?,
            used,
            free: v
                .f_bavail
                .checked_mul(v.f_frsize)
                .ok_or("capacity overflow")?,
        })
    }
    pub fn check(&self, start: u64, setup: bool, finishing: bool) -> Result<()> {
        let age = self
            .at
            .ns
            .checked_sub(start)
            .ok_or("backwards resource clock")?;
        require!(
            age < if finishing {
                600 * SECOND
            } else {
                480 * SECOND
            },
            "time reserve reached"
        );
        // Reserve more than all hidden output and pending WAL. Keep the full
        // anonymous model allowance even between Execute calls.
        let visible = if finishing { 1984 * MIB } else { 1536 * MIB };
        let total = if setup { 2048 * MIB } else { 4096 * MIB };
        require!(
            self.free >= total && self.used < visible,
            "capacity reserve reached"
        );
        Ok(())
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}
pub fn install() -> Result<()> {
    let pid = std::process::id();
    require!(
        runner::valid_pid(pid)
            && fs::read_link("/proc/self")? == Path::new(&pid.to_string())
            && runner::children(pid)?.values().all(Vec::is_empty),
        "expected a dedicated supervisor"
    );
    // SAFETY: before any child or monitoring thread exists. Restore SIGCHLD
    // even if the caller ignored it, so no exit can be reaped implicitly.
    // The interruption handlers only store a signal-safe flag.
    unsafe {
        if libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR {
            return Err(std::io::Error::last_os_error().into());
        }
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
            if libc::signal(signal, interrupt as *const () as libc::sighandler_t) == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}
pub fn active() -> Result<()> {
    require!(
        !INTERRUPTED.load(Ordering::SeqCst),
        "interrupted or resource monitor stopped"
    );
    Ok(())
}

// Unlike a check between commands, this includes SQL, hashing, and inference.
pub struct Monitor {
    stop: Arc<AtomicBool>,
    handle: thread::JoinHandle<Vec<Space>>,
}
impl Monitor {
    pub fn start(path: PathBuf, start: u64, setup: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = thread::spawn(move || {
            let mut samples = vec![];
            while !flag.load(Ordering::Acquire) {
                let Ok(s) = Space::read(&path) else {
                    interrupt(0);
                    break;
                };
                let failed = s.check(start, setup, false).is_err();
                samples.push(s);
                if failed {
                    interrupt(0);
                    break;
                }
                thread::park_timeout(Duration::from_millis(500));
            }
            samples
        });
        Self { stop, handle }
    }
    pub fn finish(self) -> Result<Vec<Space>> {
        self.stop.store(true, Ordering::Release);
        self.handle.thread().unpark();
        self.handle
            .join()
            .map_err(|_| "capacity monitor failed".into())
    }
}
