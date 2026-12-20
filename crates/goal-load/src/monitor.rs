//! Dedicated parent. Never wait for the first job before launching its peer.
//! Every launch and /proc observation goes into the same ordered journal.
use crate::{
    Result, SECOND, line, now,
    process::{self, Adopted, Birth, BirthHistory, Context, Observation, ReapedCli, Sample},
    require, sub,
    verbal::{Reply, Request, reply},
};
use emo_contracts::Contracts;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::ExitStatusExt},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const OUTPUT: usize = 64 * 1024;
pub const TTL: u64 = 12 * SECOND;
pub const POLL: Duration = Duration::from_millis(20);

/// The normal CLI writes the marker immediately after decoder spawn.
/// A fast proposal may escape /proc sampling, but cannot predate this line.
pub fn receipt(
    c: &Contracts,
    request: &Request,
    stdout: &[u8],
    stderr: &[u8],
    identified: bool,
) -> Reply {
    let answer = reply(c, request, stdout);
    let marker = stderr == process::MARKER;
    if answer.usable()
        && ((!marker && (identified || !stderr.is_empty()))
            || answer
                .requires_start()
                .is_some_and(|started| started != marker))
    {
        Reply::Invalid
    } else {
        answer
    }
}

/// A read proves life somewhere between before and after. Watch begins
/// before spawn and includes decoder execution through wait. Do not use
/// a Gone/Missing read (or the end of the last read) to extend this bound.
#[derive(Default, Serialize)]
pub struct DecoderTimes {
    pub identified: Option<u64>,
    #[serde(skip)]
    last_live_before: Option<u64>,
}
impl DecoderTimes {
    pub fn record_live(&mut self, before: u64, after: u64) {
        if self.identified.is_none() {
            self.identified = Some(after);
        } else {
            self.last_live_before = Some(before);
        }
    }

    pub fn check_elapsed(&self, answer: &Reply, until_exit: u64) -> Result<()> {
        let minimum = match (self.identified, self.last_live_before) {
            (Some(first), Some(last)) => sub(last, first)?,
            _ => 0,
        };
        answer.check_elapsed(minimum, until_exit)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Action {
    Submit,
    Busy {
        previous: usize,
    },
    Launched {
        pid: u32,
        start_ticks: Option<u64>,
    },
    SpawnFailed {
        os_error: Option<i32>,
    },
    Read {
        before: u64,
        value: Observation,
    },
    Kill,
    Wait {
        raw: i32,
    },
    Received {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        overflow: bool,
    },
    Checked(Reply),
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Event {
    pub job: usize,
    pub at: u64,
    pub action: Action,
}

pub struct Journal<'a> {
    pub file: &'a mut File,
    pub origin: Instant,
    pub written: u64,
}
impl Journal<'_> {
    pub fn write(&mut self, job: usize, action: Action) -> Result<u64> {
        let at = now(self.origin)?;
        line(self.file, &Event { job, at, action })?;
        self.written += 1;
        Ok(at)
    }
}

fn nonblocking(pipe: &impl AsRawFd) -> Result<()> {
    // SAFETY: valid pipe descriptor borrowed for these calls.
    unsafe {
        let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>) -> Result<bool> {
    let mut buf = [0u8; 8192];
    loop {
        let n = match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        let keep = n.min(OUTPUT - bytes.len());
        bytes.extend_from_slice(&buf[..keep]);
        if keep != n {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Active {
    child: Child,
    submitted: u64,
    start_ticks: Option<u64>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    overflow: bool,
    sample: Option<Sample>,
    times: DecoderTimes,
    gone: bool,
}

impl Active {
    fn drain(&mut self) -> Result<()> {
        self.overflow |= drain(
            self.child.stdout.as_mut().ok_or("stdout pipe")?,
            &mut self.stdout,
        )?;
        self.overflow |= drain(
            self.child.stderr.as_mut().ok_or("stderr pipe")?,
            &mut self.stderr,
        )?;
        Ok(())
    }
    fn observe(
        &mut self,
        env: &Context<'_>,
        request: &Request,
        log: &mut Journal<'_>,
        job: usize,
        births: &mut BirthHistory,
    ) -> Result<()> {
        if self.gone {
            return Ok(());
        }
        let before = now(log.origin)?;
        if let Some(value) = process::observe(env, request, self.child.id(), self.sample.as_ref())?
        {
            match &value {
                Observation::Tick(s) => self.sample = Some(s.clone()),
                Observation::Identified(proof) => self.sample = Some(proof.decoder.clone()),
                Observation::Gone => self.gone = true,
                Observation::Missing => {}
            }
            let live = matches!(value, Observation::Identified(_) | Observation::Tick(_));
            let identified = matches!(value, Observation::Identified(_));
            let after = log.write(job, Action::Read { before, value })?;
            if live {
                self.times.record_live(before, after);
            }
            if identified {
                let decoder = &self.sample.as_ref().ok_or("missing decoder sample")?.stat;
                births.record(env.hz, Birth::from_stat(decoder, self.submitted, after))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct Recovery {
    pub adopted: Vec<Adopted>,
    pub all_waited: bool,
    pub errors: Vec<String>,
}

pub struct Parent<'a> {
    pub context: Context<'a>,
    pub jobs: &'a [Request],
    pub contracts: &'a Contracts,
    active: BTreeMap<usize, Active>,
    groups: BTreeSet<u32>,
    pub births: BirthHistory,
    reaped: BTreeMap<u32, ReapedCli>,
    last: BTreeMap<u64, (usize, Option<u64>)>,
    pub next: usize,
    pub peak: u64,
}
impl<'a> Parent<'a> {
    pub fn new(context: Context<'a>, jobs: &'a [Request], contracts: &'a Contracts) -> Self {
        Self {
            context,
            jobs,
            contracts,
            active: BTreeMap::new(),
            groups: BTreeSet::new(),
            births: BirthHistory::default(),
            reaped: BTreeMap::new(),
            last: BTreeMap::new(),
            next: 0,
            peak: 0,
        }
    }
    pub fn idle(&self) -> bool {
        self.active.is_empty()
    }
    pub fn launches(&self) -> u64 {
        self.groups.len() as u64
    }

    pub fn dispatch(&mut self, log: &mut Journal<'_>, due: u64) -> Result<()> {
        let i = self.next;
        let job = &self.jobs[i];
        require(
            now(log.origin)? >= due && process::signal() == 0,
            "premature or interrupted submission",
        )?;
        self.next += 1;
        if let Some(&(previous, end)) = self.last.get(&job.lane)
            && end.is_none_or(|at| at >= due)
        {
            log.write(i, Action::Busy { previous })?;
            return Ok(());
        }
        let files = self.context.files;
        let cwd = job.directory(self.context.root);
        let mut command = Command::new(&files.worker.path);
        command
            .current_dir(&cwd)
            .env_clear()
            .env("TMPDIR", cwd.join("tmp"))
            .env("LC_ALL", "C")
            .args(job.args(self.context.root, &files.decoder.path, &files.model.path))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        process::restrict(&mut command);
        let submitted = log.write(i, Action::Submit)?;
        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                log.write(
                    i,
                    Action::SpawnFailed {
                        os_error: e.raw_os_error(),
                    },
                )?;
                return Err("worker spawn failed".into());
            }
        };
        self.track(log, i, submitted, child)
    }

    // Track the direct handle before any fallible logging or descriptor
    // setup. Even setup failures must go through close().
    pub(crate) fn track(
        &mut self,
        log: &mut Journal<'_>,
        i: usize,
        submitted: u64,
        child: Child,
    ) -> Result<()> {
        let pid = child.id();
        self.last.insert(self.jobs[i].lane, (i, None));
        self.active.insert(
            i,
            Active {
                child,
                submitted,
                start_ticks: None,
                stdout: vec![],
                stderr: vec![],
                overflow: false,
                sample: None,
                times: DecoderTimes::default(),
                gone: false,
            },
        );
        self.peak = self.peak.max(self.active.len() as u64);
        require(self.groups.insert(pid), "worker PID reused")?;
        let start_ticks = process::stat(pid)
            .ok()
            .filter(|s| s.parent == std::process::id() && s.group == pid)
            .map(|s| s.start);
        self.active.get_mut(&i).ok_or("missing worker")?.start_ticks = start_ticks;
        let confirmed = log.write(i, Action::Launched { pid, start_ticks })?;
        self.births.record(
            self.context.hz,
            Birth {
                pid,
                ticks: start_ticks.ok_or("missing worker identity")?,
                submitted,
                confirmed,
            },
        )?;
        let child = &self.active[&i].child;
        nonblocking(child.stdout.as_ref().ok_or("missing stdout")?)?;
        nonblocking(child.stderr.as_ref().ok_or("missing stderr")?)?;
        Ok(())
    }

    fn receive(&mut self, log: &mut Journal<'_>, i: usize, exit: ExitStatus) -> Result<()> {
        process::check_terminal(exit.into_raw())?;
        let mut job = self.active.remove(&i).ok_or("no running worker")?;
        let waited = log.write(
            i,
            Action::Wait {
                raw: exit.into_raw(),
            },
        )?;
        self.reaped.insert(
            job.child.id(),
            ReapedCli {
                submitted: job.submitted,
                waited,
                start_ticks: job.start_ticks,
                last_decoder: job.sample.take().map(|s| s.stat),
            },
        );
        job.drain()?;
        let request = &self.jobs[i];
        log.write(
            i,
            Action::Received {
                stdout: job.stdout.clone(),
                stderr: job.stderr.clone(),
                overflow: job.overflow,
            },
        )?;
        let result = receipt(
            self.contracts,
            request,
            &job.stdout,
            &job.stderr,
            job.times.identified.is_some(),
        );
        let checked = log.write(i, Action::Checked(result.clone()))?;
        self.last.insert(request.lane, (i, Some(checked)));
        job.times
            .check_elapsed(&result, sub(waited, job.submitted)?)?;
        require(
            exit.success() && !job.overflow && result.usable(),
            "abnormal worker output or exit",
        )?;
        require(
            sub(waited, job.submitted)? <= TTL,
            "external worker deadline",
        )
    }

    pub fn poll(&mut self, log: &mut Journal<'_>) -> Result<()> {
        for i in self.active.keys().copied().collect::<Vec<_>>() {
            let job = self.active.get_mut(&i).ok_or("missing active job")?;
            if let Some(exit) = job.child.try_wait()? {
                self.receive(log, i, exit)?;
            } else {
                job.drain()?;
                require(!job.overflow, "worker output cap")?;
                require(
                    sub(now(log.origin)?, job.submitted)? <= TTL,
                    "external worker deadline",
                )?;
                job.observe(&self.context, &self.jobs[i], log, i, &mut self.births)?;
            }
        }
        if self.idle() {
            require(process::no_children()?, "unexpected descendants")?
        } else {
            for pid in process::direct_children()? {
                require(
                    self.active.values().any(|job| job.child.id() == pid),
                    "adopted while running",
                )?;
            }
        }
        Ok(())
    }

    /// Always run, also on monitor, clock or output errors. Reap direct
    /// children first so a generic wait can never steal a Child's exit.
    pub fn close(&mut self, log: &mut Journal<'_>) -> Recovery {
        let mut result = Recovery::default();
        let start = Instant::now();
        for (&i, job) in &mut self.active {
            if let Err(e) = log.write(i, Action::Kill) {
                result.errors.push(e.to_string())
            }
            if let Err(e) = job.child.kill() {
                result.errors.push(e.to_string())
            }
        }
        let mut signalled = BTreeSet::new();
        while now(start).is_ok_and(|elapsed| elapsed < 15 * SECOND) {
            for i in self.active.keys().copied().collect::<Vec<_>>() {
                let child = &mut self.active.get_mut(&i).expect("active key").child;
                match child.try_wait() {
                    Ok(Some(exit)) => {
                        if let Err(e) = self.receive(log, i, exit) {
                            result.errors.push(e.to_string())
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        result.errors.push(e.to_string());
                        return result;
                    }
                }
            }
            if self.idle() {
                let sweep = process::adopted(&self.groups, &mut signalled).and_then(|reaped| {
                    for adopted in &reaped {
                        let child = &adopted.child;
                        let Some(owner) = self.reaped.get(&child.group) else {
                            result.errors.push("missing reaped parent".into());
                            continue;
                        };
                        if let Err(error) =
                            owner.check_adopted(child, self.context.hz, &mut self.births)
                        {
                            result.errors.push(error.to_string());
                        }
                    }
                    result.adopted.extend(reaped);
                    process::no_children()
                });
                match sweep {
                    Ok(true) => {
                        result.all_waited = true;
                        return result;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        result.errors.push(e.to_string());
                        return result;
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        result.errors.push("recovery timeout".into());
        result
    }
}

impl Drop for Parent<'_> {
    fn drop(&mut self) {
        // Last resort on unwinding. No successful terminal seal on this path.
        for job in self.active.values_mut() {
            let _ = job.child.kill();
            let _ = job.child.try_wait();
        }
    }
}
