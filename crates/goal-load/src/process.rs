//! Linux-only observations. A waitable child handle or an adopted child
//! pinned by pidfd is required for signalling. A sample never grants authority.
use crate::{
    Result, SECOND,
    ledger::{Files, Node},
    require,
    verbal::Request,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs, io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicI32, Ordering::SeqCst},
};

pub const MODEL_LEN: u64 = 491_400_032;
pub const MARKER: &[u8] = b"llama.cpp inference started\n";

pub fn boot() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_string())
}

pub fn tick_rate() -> Result<u64> {
    // SAFETY: sysconf reads the fixed Linux userspace clock tick rate.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    require(hz > 0, "invalid clock tick rate")?;
    Ok(hz.try_into()?)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub pid: u32,
    pub parent: u32,
    pub group: u32,
    pub start: u64,
    pub state: char,
    pub user: u64,
    pub system: u64,
}
impl Stat {
    pub fn live(&self) -> bool {
        matches!(self.state, 'R' | 'S' | 'D' | 'T' | 't' | 'I' | 'P' | 'W')
    }
    pub fn identity(&self) -> (u32, u32, u32, u64) {
        (self.pid, self.parent, self.group, self.start)
    }
}
pub fn parse_stat(raw: &str) -> Result<Stat> {
    // comm may contain whitespace, line breaks and arbitrary parentheses.
    let (pid, _) = raw.split_once(" (").ok_or("stat pid")?;
    let (_, tail) = raw.rsplit_once(") ").ok_or("stat comm")?;
    let parts: Vec<_> = tail.split_whitespace().collect();
    require(parts.len() >= 20, "short stat")?;
    Ok(Stat {
        pid: pid.parse()?,
        parent: parts[1].parse()?,
        group: parts[2].parse()?,
        start: parts[19].parse()?,
        state: parts[0].parse()?,
        user: parts[11].parse()?,
        system: parts[12].parse()?,
    })
}
pub fn stat(pid: u32) -> Result<Stat> {
    let info = parse_stat(&fs::read_to_string(format!("/proc/{pid}/stat"))?)?;
    require(info.pid == pid, "stat pid mismatch")?;
    Ok(info)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sample {
    pub stat: Stat,
    pub node: Node,
}
pub fn sample(pid: u32) -> Result<Sample> {
    let before = stat(pid)?;
    let node = Node::read(Path::new(&format!("/proc/{pid}/exe")))?;
    let after = stat(pid)?;
    require(
        before.live() && after.live() && before.identity() == after.identity(),
        "sample changed",
    )?;
    Ok(Sample { stat: after, node })
}

fn args(pid: u32) -> Result<Vec<String>> {
    let cmd = fs::read(format!("/proc/{pid}/cmdline"))?;
    require(cmd.len() < 32768, "unexpected argument length")?;
    cmd.strip_suffix(&[0])
        .ok_or("cmdline")?
        .split(|b| *b == 0)
        .map(|part| Ok(std::str::from_utf8(part)?.to_owned()))
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proof {
    pub boot: String,
    pub cli: Sample,
    pub decoder: Sample,
    pub cli_args: Vec<String>,
    pub decoder_args: Vec<String>,
    pub work: PathBuf,
    pub model_fd: u32,
    pub model_len: u64,
    pub model_links: u64,
    pub prompt: String,
}

pub struct Context<'a> {
    pub files: &'a Files,
    pub boot: &'a str,
    pub hz: u64,
    pub root: &'a Path,
    pub supervisor: u32,
}

/// procfs starttime is a boot-relative tick. The supervisor only brackets
/// creation with two relative CLOCK_MONOTONIC readings, both inclusive.
#[derive(Clone, Copy)]
pub struct Birth {
    pub pid: u32,
    pub ticks: u64,
    pub submitted: u64,
    pub confirmed: u64,
}

impl Birth {
    pub fn from_stat(stat: &Stat, submitted: u64, confirmed: u64) -> Self {
        Self {
            pid: stat.pid,
            ticks: stat.start,
            submitted,
            confirmed,
        }
    }

    fn check_before(self, other: Self, hz: u64) -> Result<()> {
        let Some(gap) = other.submitted.checked_sub(self.confirmed) else {
            return Ok(()); // Creation windows overlap in this direction.
        };
        // Linux uses integer division when USER_HZ divides a second.
        // Round the gap once. Suspend can add ticks, so there is no upper
        // bound. With other conversions only the order is established.
        let minimum = if SECOND.is_multiple_of(hz) {
            gap / (SECOND / hz)
        } else {
            0
        };
        require(
            other
                .ticks
                .checked_sub(self.ticks)
                .is_some_and(|d| d >= minimum),
            "impossible process start order or tick interval",
        )
    }
}

/// One history per trial, at most 18 CLI and 18 decoder identities. The
/// order in which identities are learned need not be the creation order.
#[derive(Default)]
pub struct BirthHistory(Vec<Birth>);

impl BirthHistory {
    pub fn record(&mut self, hz: u64, birth: Birth) -> Result<()> {
        require(
            hz > 0 && birth.ticks > 0 && birth.submitted <= birth.confirmed,
            "invalid process start evidence",
        )?;
        for &prior in &self.0 {
            require(
                (prior.pid, prior.ticks) != (birth.pid, birth.ticks),
                "repeated process identity",
            )?;
            prior.check_before(birth, hz)?;
            birth.check_before(prior, hz)?;
        }
        self.0.push(birth);
        Ok(())
    }
}

/// Retained after wait on a CLI, in case its child is adopted. Reparenting
/// preserves the decoder's identity and does not create a second birth.
pub struct ReapedCli {
    pub submitted: u64,
    pub waited: u64,
    pub start_ticks: Option<u64>,
    pub last_decoder: Option<Stat>,
}

impl ReapedCli {
    pub fn check_adopted(&self, child: &Stat, hz: u64, births: &mut BirthHistory) -> Result<()> {
        require(
            self.start_ticks.is_none_or(|start| start <= child.start),
            "adopted process predates parent",
        )?;
        if let Some(prior) = &self.last_decoder {
            require(
                child.pid == prior.pid
                    && child.start == prior.start
                    && child.group == prior.group
                    && child.user >= prior.user
                    && child.system >= prior.system,
                "adopted decoder identity or counters changed",
            )
        } else {
            // Creation preceded the original parent's exit, even if the
            // supervisor first saw the child much later during recovery.
            births.record(hz, Birth::from_stat(child, self.submitted, self.waited))
        }
    }
}

impl Proof {
    pub fn check(&self, context: &Context<'_>, request: &Request, cli: u32) -> Result<()> {
        let c = &self.cli.stat;
        let d = &self.decoder.stat;
        let files = context.files;
        require(
            self.boot == context.boot
                && cli > 1
                && c.pid == cli
                && c.parent == context.supervisor
                && c.group == cli
                && d.pid > 1
                && d.pid != cli
                && d.pid != context.supervisor
                && d.parent == cli
                && d.group == cli
                && d.start >= c.start
                && c.start > 0
                && c.live()
                && d.live()
                && self.cli.node == files.worker.node
                && self.decoder.node == files.decoder.node,
            "process identity",
        )?;
        let mut command = vec![files.worker.path.display().to_string()];
        command.extend(request.args(context.root, &files.decoder.path, &files.model.path));
        require(command == self.cli_args, "worker arguments")?;
        require(
            self.work.parent() == Some(request.directory(context.root).join("tmp").as_path())
                && self.work.file_name().is_some()
                && self.prompt == request.prompt
                && self.model_fd >= 3
                && self.model_len == MODEL_LEN
                && self.model_links == 0,
            "unauthorized model or prompt",
        )?;
        let model = format!("/proc/{cli}/fd/{}", self.model_fd);
        let prompt = self.work.join("prompt");
        require(
            self.decoder_args
                == [
                    files.decoder.path.to_str().ok_or("decoder path")?,
                    "--offline",
                    "--no-display-prompt",
                    "--no-conversation",
                    "--no-warmup",
                    "--no-context-shift",
                    "-t",
                    "2",
                    "-ngl",
                    "0",
                    "-c",
                    "8192",
                    "-n",
                    "64",
                    "--temp",
                    "0",
                    "--seed",
                    "42",
                    "-m",
                    &model,
                    "-f",
                    prompt.to_str().ok_or("prompt path")?,
                ],
            "decoder arguments",
        )
    }

    fn read(context: &Context<'_>, request: &Request, cli: u32, pid: u32) -> Result<Self> {
        let cli_sample = sample(cli)?;
        let decoder_args = args(pid)?;
        let model_fd: u32 = decoder_args
            .windows(2)
            .find(|args| args[0] == "-m")
            .map(|args| &args[1])
            .and_then(|arg| arg.strip_prefix(&format!("/proc/{cli}/fd/")))
            .ok_or("missing model fd")?
            .parse()?;
        let model = fs::metadata(format!("/proc/{cli}/fd/{model_fd}"))?;
        require(model.is_file(), "model type")?;
        let work = fs::read_link(format!("/proc/{pid}/cwd"))?;
        require(
            work.parent() == Some(&request.directory(context.root).join("tmp")),
            "unexpected prompt directory",
        )?;
        let prompt = work.join("prompt");
        let info = fs::symlink_metadata(&prompt)?;
        require(
            info.is_file() && info.len() == request.prompt.len() as u64,
            "unexpected prompt file",
        )?;
        let proof = Self {
            boot: boot()?,
            cli: cli_sample,
            cli_args: args(cli)?,
            decoder_args,
            model_fd,
            model_len: model.len(),
            model_links: model.nlink(),
            work,
            prompt: fs::read_to_string(prompt)?,
            decoder: sample(pid)?,
        };
        proof.check(context, request, cli)?;
        Ok(proof)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Observation {
    Identified(Box<Proof>),
    Tick(Sample),
    Gone,
    Missing,
}

fn children(pid: u32) -> Result<Vec<u32>> {
    let listed = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))?;
    listed.split_whitespace().map(|s| Ok(s.parse()?)).collect()
}

/// Absence before identification proves nothing. After identification it
/// closes the chain, even when the CLI is still validating its answer.
pub fn observe(
    context: &Context<'_>,
    request: &Request,
    cli: u32,
    known: Option<&Sample>,
) -> Result<Option<Observation>> {
    let ids = children(cli)?;
    let [pid] = ids.as_slice() else {
        require(ids.is_empty(), "multiple decoder children")?;
        return Ok(known.map(|_| Observation::Gone));
    };
    let read = || -> Result<Option<Observation>> {
        let info = stat(*pid)?;
        if !info.live() {
            return Ok(known.map(|_| Observation::Gone));
        }
        if let Some(previous) = known {
            let current = sample(*pid)?;
            require(
                previous.node == current.node
                    && previous.stat.identity() == current.stat.identity()
                    && previous.stat.user <= current.stat.user
                    && previous.stat.system <= current.stat.system,
                "decoder changed",
            )?;
            Ok(Some(Observation::Tick(current)))
        } else {
            // The child may still be between fork and exec.
            if sample(*pid)?.node == context.files.worker.node {
                return Ok(None);
            }
            Ok(Some(Observation::Identified(Box::new(Proof::read(
                context, request, cli, *pid,
            )?))))
        }
    };
    match read() {
        Err(_) if children(cli)?.is_empty() || stat(*pid).is_ok_and(|s| !s.live()) => {
            Ok(known.map(|_| Observation::Gone))
        }
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::Interrupted) =>
        {
            Ok(Some(Observation::Missing))
        }
        result => result,
    }
}

static SIGNAL: AtomicI32 = AtomicI32::new(0);
extern "C" fn interrupt(sig: i32) {
    SIGNAL.store(sig, SeqCst)
}
pub fn signal() -> i32 {
    SIGNAL.load(SeqCst)
}

pub fn no_children() -> Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
    // SAFETY: waitid writes to a valid siginfo_t. WNOWAIT never reaps.
    let rc = unsafe {
        libc::waitid(
            libc::P_ALL,
            0,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if rc == 0 {
        return Ok(false);
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ECHILD) {
        Ok(true)
    } else {
        Err(err.into())
    }
}

pub fn supervise() -> Result<()> {
    require(
        no_children()?
            && direct_children()?.is_empty()
            && fs::read_link("/proc/self")? == Path::new(&std::process::id().to_string()),
        "supervisor must be a dedicated process",
    )?;
    // SAFETY: install only an atomic-store handler. This executable is the
    // dedicated parent. Restore default SIGCHLD so children remain waitable.
    unsafe {
        if libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR
            || libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t)
                == libc::SIG_ERR
            || libc::signal(libc::SIGTERM, interrupt as *const () as libc::sighandler_t)
                == libc::SIG_ERR
            || libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub fn restrict(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only async-signal-safe syscalls in the pre-exec child.
    // CLOEXEC leaves Rust's exec error pipe usable until the exec succeeds.
    unsafe {
        command.process_group(0).pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: MODEL_LEN,
                rlim_max: MODEL_LEN,
            };
            let zero = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &zero) != 0
                || libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Adopted {
    pub child: Stat,
    pub killed: bool,
    pub wait_status: i32,
}

/// Linux waitpid terminal encodings: an exit code in the high byte, or
/// a terminating signal with an optional core bit. A kill request can
/// race with a natural exit. Neither stopped nor continued is reaped.
pub fn check_terminal(raw: i32) -> Result<()> {
    let exited = libc::WIFEXITED(raw) && raw == libc::WEXITSTATUS(raw) << 8;
    let signalled = libc::WIFSIGNALED(raw)
        && (1..=0xff).contains(&raw)
        && (1..=libc::SIGRTMAX()).contains(&libc::WTERMSIG(raw));
    require(exited || signalled, "nonterminal or malformed wait status")
}

pub fn direct_children() -> Result<BTreeSet<u32>> {
    let mut children = BTreeSet::new();
    for tid in fs::read_dir("/proc/self/task")? {
        let file = tid?.path().join("children");
        let pids = match fs::read_to_string(file) {
            Ok(list) => list,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            } // thread exited
            Err(e) => return Err(e.into()),
        };
        for word in pids.split_whitespace() {
            children.insert(word.parse()?);
        }
    }
    Ok(children)
}

pub fn adopted(
    groups: &BTreeSet<u32>,
    signalled: &mut BTreeSet<(u32, u64)>,
) -> Result<Vec<Adopted>> {
    let mut reaped = vec![];
    // Called only after every direct handle has returned a wait status.
    // A subreaper may receive children on a different task of this process.
    for number in direct_children()? {
        let pid = i32::try_from(number)?;
        require(pid > 1, "invalid pid")?;
        // SAFETY: successful pidfd_open creates a fresh descriptor.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let handle = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let child = stat(pid as u32)?;
        require(
            child.parent == std::process::id()
                && groups.contains(&child.group)
                && child.pid != child.group,
            "unowned child",
        )?;
        let identity = (child.pid, child.start);
        let mut wait_status = 0;
        // SAFETY: the pidfd pins the exact adopted process. It remains
        // our waitable child, with no competing reaper, until waitpid.
        unsafe {
            if child.live() && !signalled.contains(&identity) {
                let sent = libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    handle.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
                if sent == 0 {
                    signalled.insert(identity);
                } else if io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
                    return Err(io::Error::last_os_error().into());
                }
            }
            let rc = libc::waitpid(pid, &mut wait_status, libc::WNOHANG);
            if rc < 0 {
                return Err(io::Error::last_os_error().into());
            }
            if rc == 0 {
                continue;
            }
        }
        check_terminal(wait_status)?;
        reaped.push(Adopted {
            child,
            killed: signalled.contains(&identity),
            wait_status,
        });
    }
    Ok(reaped)
}
