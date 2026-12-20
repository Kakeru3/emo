//! Preparation and one-shot execution. Verification uses only the fixed
//! profile and sealed raw evidence, never the model or the worker binary.
use crate::{
    Result, SECOND, STEPS, add,
    archive::{
        self, Inventory, MIB, RECORD_LIMIT, anchored, create, directory, inventory, match_inputs,
        private, put, read, space,
    },
    bytes, decode, lines,
    monitor::{self, Action, Journal, Parent, Recovery},
    mul, now,
    plan::{self, Stage},
    process::{self, BirthHistory, Context, MODEL_LEN},
    report, require, sub, timing,
};
use emo_contracts::{Contracts, sha256};
use emo_interests::goal_clock::Clock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::Ordering::SeqCst,
    thread,
    time::Instant,
};

const DECODER: &str = "sha256:b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0";
const VERSION: &str = "goal-review-load/1";
const CLOCK: &str = "Linux CLOCK_MONOTONIC / std::time::Instant / ns";
const FIXED: Option<&str> = option_env!("GOAL_LOAD_COMMIT");
const WORKER: Option<&str> = option_env!("GOAL_LOAD_WORKER_SHA256");

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Mode {
    #[serde(rename = "SELF_TEST")]
    SelfTest,
    #[serde(rename = "MEASURE")]
    Measure,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Node {
    pub device: u64,
    pub inode: u64,
}
impl Node {
    pub fn read(path: &Path) -> Result<Self> {
        let m = fs::metadata(path)?;
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pin {
    pub path: PathBuf,
    pub node: Node,
    pub length: u64,
    pub digest: String,
}
impl Pin {
    pub fn load(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let node = Node::read(&path)?;
        require(
            path.to_str().is_some() && fs::metadata(&path)?.is_file(),
            "invalid executable or asset path",
        )?;
        let mut file = File::open(&path)?;
        let mut hash = Sha256::new();
        let length = io::copy(&mut file, &mut hash)?;
        require(
            file.metadata()?.len() == length && Node::read(&path)? == node,
            "asset changed",
        )?;
        Ok(Self {
            path,
            node,
            length,
            digest: format!("sha256:{:x}", hash.finalize()),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Files {
    pub harness: Pin,
    pub worker: Pin,
    pub decoder: Pin,
    pub model: Pin,
}
pub fn sibling() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let path = exe.with_file_name("language-worker");
    require(
        !cfg!(debug_assertions)
            && path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|s| s == "release")
            && path.canonicalize()? == path
            && fs::metadata(&path)?.is_file(),
        "build the adjacent release language-worker",
    )?;
    Ok(path)
}
impl Files {
    fn load(decoder: &Path, model: &Path) -> Result<Self> {
        Ok(Self {
            harness: Pin::load(&std::env::current_exe()?)?,
            worker: Pin::load(&sibling()?)?,
            decoder: Pin::load(decoder)?,
            model: Pin::load(model)?,
        })
    }
    fn pinned(&self, commit: &str) -> Result<()> {
        require(
            !cfg!(debug_assertions)
                && FIXED == Some(commit)
                && commit.len() == 40
                && commit.bytes().all(|b| b.is_ascii_hexdigit())
                && self.worker.digest
                    == format!("sha256:{}", WORKER.ok_or("unpinned worker build")?)
                && self.harness.path.with_file_name("language-worker") == self.worker.path
                && self.model.length == MODEL_LEN
                && self.model.digest == language_worker::MODEL_SHA256
                && self.decoder.digest == DECODER,
            "unregistered release or asset",
        )
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Host {
    pub boot: String,
    cpu: String,
    allowed: String,
    time_namespace: PathBuf,
    pid_namespace: PathBuf,
    clock: String,
    pub hz: u64,
    resolution_ns: u64,
}
impl Host {
    pub fn observe() -> Result<Self> {
        fn field(file: &str, key: &str) -> Result<String> {
            let text = fs::read_to_string(file)?;
            Ok(text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    (name.trim() == key).then_some(value.trim().to_string())
                })
                .ok_or("host attribute unavailable")?)
        }
        let mut resolution = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_getres writes one timespec.
        require(
            unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC, &mut resolution) } == 0,
            "clock info",
        )?;
        Ok(Self {
            boot: process::boot()?,
            clock: CLOCK.into(),
            cpu: field("/proc/cpuinfo", "model name")?,
            allowed: field("/proc/self/status", "Cpus_allowed_list")?,
            time_namespace: fs::read_link("/proc/self/ns/time")?,
            pid_namespace: fs::read_link("/proc/self/ns/pid")?,
            hz: process::tick_rate()?,
            resolution_ns: resolution.tv_nsec.try_into()?,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Limits {
    seconds: u64,
    resident_bytes: u64,
    cumulative_bytes: u64,
}
impl Limits {
    pub fn new(seconds: u64, resident_bytes: u64, cumulative_bytes: u64) -> Result<Self> {
        require(
            (241..=86400).contains(&seconds),
            "time limit must include 60s reserve",
        )?;
        // Unlinked model copies are invisible in the retained file inventory.
        // Reserve for the two live copies, outputs, and the entire journal.
        require(
            resident_bytes >= 4 * MODEL_LEN + RECORD_LIMIT
                && cumulative_bytes >= 18 * MODEL_LEN + RECORD_LIMIT + 18 * MIB,
            "insufficient trial budget",
        )?;
        Ok(Self {
            seconds,
            resident_bytes,
            cumulative_bytes,
        })
    }
    fn cutoff(self) -> Result<u64> {
        mul(sub(self.seconds, 60)?, SECOND)
    }
    pub fn check(self, at: u64) -> Result<()> {
        require(at < self.cutoff()?, "trial cutoff")
    }
    fn guard(self, beginning: u64, committed: u64, at: u64) -> Result<()> {
        self.check(at)?;
        require(
            committed == STEPS || !timing::lagged(beginning, committed, at)?,
            "supervisor lag cutoff",
        )
    }
    pub fn accounting(self, peak: u64, count: u64) -> Result<Value> {
        let live = mul(peak, MODEL_LEN)?;
        let generated = mul(count, MODEL_LEN)?;
        require(
            peak <= 2
                && count <= 18
                && add(mul(live, 2)?, RECORD_LIMIT)? <= self.resident_bytes
                && add(generated, RECORD_LIMIT + 18 * MIB)? <= self.cumulative_bytes,
            "capacity reached",
        )?;
        Ok(
            json!({"peak_workers":peak,"launched":count,"model_peak_bytes":live,"model_cumulative_bytes":generated}),
        )
    }
}

#[derive(Serialize, Deserialize)]
pub struct Prepared {
    format: String,
    pub mode: Mode,
    trial: String,
    commit: String,
    build: String,
    pub root: PathBuf,
    pub host: Host,
    pub files: Files,
    pub limits: Limits,
    config: String,
    evening: String,
    plan: String,
}
impl Prepared {
    pub fn new(
        root: &Path,
        mode: Mode,
        trial: &str,
        commit: &str,
        files: Files,
        limits: Limits,
        stages: &[Stage],
    ) -> Result<Self> {
        require(
            !trial.is_empty()
                && trial.len() <= 96
                && trial
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            "trial identifier",
        )?;
        Ok(Self {
            root: root.into(),
            mode,
            trial: trial.into(),
            commit: commit.into(),
            format: VERSION.into(),
            build: if mode == Mode::Measure {
                "release"
            } else {
                "self-test"
            }
            .into(),
            host: Host::observe()?,
            files,
            limits,
            config: sha256(plan::CONFIG),
            evening: sha256(plan::EVENING),
            plan: sha256(&bytes(&stages)?),
        })
    }
    pub fn save(&self, stages: &[Stage]) -> Result<String> {
        directory(&self.root)?;
        archive::inputs(&self.root, stages)?;
        let digest = put(&self.root.join("prepared.json"), &bytes(self)?)?;
        match_inputs(&self.root, stages, &inventory(&self.root)?, None)?;
        File::open(&self.root)?.sync_all()?;
        Ok(digest)
    }
    fn check(&self, root: &Path, expected: Mode, stages: &[Stage]) -> Result<()> {
        require(
            self.root == root
                && self.format == VERSION
                && self.mode == expected
                && self.config == sha256(plan::CONFIG)
                && self.evening == sha256(plan::EVENING)
                && self.plan == sha256(&bytes(&stages)?)
                && self.host.hz > 0
                && self.host.clock == CLOCK
                && self.host.resolution_ns > 0,
            "preparation mismatch",
        )?;
        let lim = self.limits;
        Limits::new(lim.seconds, lim.resident_bytes, lim.cumulative_bytes)?;
        if expected == Mode::Measure {
            require(self.build == "release", "wrong build")?;
            self.files.pinned(&self.commit)?;
        } else {
            require(self.build == "self-test", "wrong self-test build")?
        }
        Ok(())
    }
    pub fn context(&self, pid: u32) -> Context<'_> {
        Context {
            root: &self.root,
            files: &self.files,
            supervisor: pid,
            boot: &self.host.boot,
            hz: self.host.hz,
        }
    }
}

pub fn prepare(
    dir: &str,
    trial: &str,
    commit: &str,
    decoder: &str,
    model: &str,
    limits: Limits,
) -> Result<Value> {
    let root = Path::new(dir);
    require(
        !root.try_exists()?
            && root.is_absolute()
            && FIXED == Some(commit)
            && WORKER.is_some()
            && !cfg!(debug_assertions),
        "new private trial and fixed release required",
    )?;
    let parent = root.parent().ok_or("trial parent")?;
    private(parent)?;
    space(parent, limits.resident_bytes)?;
    let files = Files::load(Path::new(decoder), Path::new(model))?;
    files.pinned(commit)?;
    let stages = plan::stages()?;
    let prep = Prepared::new(root, Mode::Measure, trial, commit, files, limits, &stages)?;
    Ok(json!({"prepared":prep.save(&stages)?,"trial":trial,"limits":limits}))
}

#[derive(Serialize, Deserialize)]
pub struct Start {
    prepared: String,
    pub pid: u32,
    mode: Mode,
}
impl Start {
    pub fn claim(p: &Prepared, digest: &str, stages: &[Stage]) -> Result<Self> {
        match_inputs(&p.root, stages, &inventory(&p.root)?, None)?;
        let start = Self {
            prepared: digest.to_string(),
            pid: std::process::id(),
            mode: p.mode,
        };
        put(&p.root.join("start.json"), &bytes(&start)?)?;
        File::open(&p.root)?.sync_all()?;
        Ok(start)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Segment {
    pub level: u64,
    pub beginning: u64,
    pub end: u64,
    pub attempts: u64,
    pub worker_events: u64,
    pub uncertain_tail: bool,
    pub abort: Vec<String>,
    pub recovery: Recovery,
}
#[derive(Serialize, Deserialize)]
pub struct Seal {
    pub mode: Mode,
    pub prepared: String,
    pub segments: Vec<Segment>,
    pub files: Inventory,
    pub stop: Vec<String>,
    pub signal: i32,
    pub finished: u64,
}

pub fn seal(root: &Path, mut seal: Seal) -> Result<String> {
    seal.files = inventory(root)?;
    let digest = put(&root.join("sealed.json"), &bytes(&seal)?)?;
    File::open(root)?.sync_all()?;
    Ok(digest)
}

fn run_stage(
    p: &Prepared,
    stage: &Stage,
    origin: Instant,
    c: &Contracts,
    launched: &mut u64,
    births: &mut BirthHistory,
) -> Result<Segment> {
    let root = &p.root;
    let level = stage.level;
    let mut rows = create(&root.join(format!("{level}.cycles")))?;
    let row_size = rows.try_clone()?;
    let mut workers = create(&root.join(format!("{level}.workers")))?;
    let mut clock = Clock::new(stage.setup.clone())?;
    let mut log = Journal {
        file: &mut workers,
        origin,
        written: 0,
    };
    let mut parent = Parent::new(p.context(std::process::id()), &stage.requests, c);
    parent.births = std::mem::take(births);
    let state = timing::State::default();
    let mut abort = vec![];
    let beginning = now(origin)?;
    let recovery = thread::scope(|scope| {
        let goal = scope.spawn(|| {
            let result = timing::drive(stage, origin, beginning, &mut rows, &state, &mut clock);
            if result.is_err() {
                state.stopped.store(true, SeqCst)
            }
            result.map_err(|e| e.to_string())
        });
        let guard = || -> Result<()> {
            let committed = state.committed.load(SeqCst);
            let at = now(origin)?;
            require(
                process::signal() == 0 && !state.stopped.load(SeqCst),
                "signal or cycle stop",
            )?;
            p.limits.guard(beginning, committed, at)
        };
        let monitor = (|| -> Result<()> {
            loop {
                guard()?;
                space(root, RECORD_LIMIT)?;
                require(
                    log.file.metadata()?.len() < archive::FILE_LIMIT - 2 * MIB
                        && row_size.metadata()?.len() < 4 * MIB,
                    "journal limit",
                )?;
                while let Some(request) = stage.requests.get(parent.next) {
                    let due = add(beginning, request.offset_ns)?;
                    if now(origin)? < due {
                        break;
                    }
                    space(root, 4 * MODEL_LEN + RECORD_LIMIT)?;
                    p.limits
                        .accounting(level, add(*launched, parent.launches() + 1)?)?;
                    guard()?;
                    parent.dispatch(&mut log, due)?;
                }
                parent.poll(&mut log)?;
                if goal.is_finished() && parent.idle() {
                    break;
                }
                thread::sleep(monitor::POLL);
            }
            Ok(())
        })();
        if let Err(error) = monitor {
            state.stopped.store(true, SeqCst);
            abort.push(error.to_string());
        }
        let recovery = parent.close(&mut log);
        if !recovery.all_waited || !recovery.adopted.is_empty() || !recovery.errors.is_empty() {
            abort.push("abnormal recovery".into());
        }
        match goal.join() {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => abort.push(reason),
            Err(_) => abort.push("cycle panic".into()),
        }
        recovery
    });
    let end = now(origin)?;
    *births = std::mem::take(&mut parent.births);
    let segment = Segment {
        level,
        beginning,
        end,
        attempts: state.recorded.load(SeqCst),
        worker_events: log.written,
        abort,
        uncertain_tail: state.in_attempt.load(SeqCst),
        recovery,
    };
    // Retain the recovery decision even if a later save or seal cannot
    // complete (e.g. an uncollected child still owns a prompt directory).
    put(&root.join(format!("{level}.terminal")), &bytes(&segment)?)?;
    *launched = add(*launched, parent.launches())?;
    p.limits.accounting(parent.peak, *launched)?;
    rows.sync_all()?;
    log.file.sync_all()?;
    // The exact T13a save is generated outside the cycle and worker paths.
    put(&root.join(format!("{level}.save")), &clock.save()?)?;
    if segment.recovery.all_waited {
        for job in &stage.requests {
            let scratch = job.directory(root).join("tmp");
            private(&scratch)?;
            // Interrupted tempfile owners can leave a private prompt directory.
            for item in fs::read_dir(&scratch)? {
                let item = item?;
                require(item.file_type()?.is_dir(), "unexpected scratch file")?;
                let prompt = item.path().join("prompt");
                if prompt.try_exists()? {
                    let info = fs::symlink_metadata(&prompt)?;
                    require(
                        info.is_file() && info.len() <= job.prompt.len() as u64,
                        "unexpected temporary output",
                    )?;
                    fs::remove_file(prompt)?;
                }
                fs::remove_dir(item.path())?;
            }
        }
    }
    Ok(segment)
}

pub fn measure(dir: &str, digest: &str) -> Result<Value> {
    let origin = Instant::now();
    let root = Path::new(dir);
    private(root)?;
    let p: Prepared = anchored(&root.join("prepared.json"), digest)?;
    let stages = plan::stages()?;
    p.check(root, Mode::Measure, &stages)?;
    match_inputs(root, &stages, &inventory(root)?, None)?;
    process::supervise()?;
    let c = Contracts::new()?;
    require(
        Files::load(&p.files.decoder.path, &p.files.model.path)? == p.files
            && Host::observe()? == p.host,
        "different build, assets or host",
    )?;
    space(root, p.limits.resident_bytes)?;
    p.limits.check(now(origin)?)?;
    require(process::signal() == 0, "interrupted before claim")?;
    Start::claim(&p, digest, &stages)?;
    let mut stop = vec![];
    let mut segments = vec![];
    let mut launched = 0;
    let mut births = BirthHistory::default();
    for stage in &stages {
        if process::signal() != 0 || p.limits.check(now(origin)?).is_err() {
            stop.push("signal or cutoff".into());
            break;
        }
        let segment = run_stage(&p, stage, origin, &c, &mut launched, &mut births)?;
        let aborted = !segment.abort.is_empty();
        segments.push(segment);
        if aborted {
            stop.push("stage aborted".into());
            break;
        }
    }
    if !Host::observe().is_ok_and(|host| host == p.host) {
        stop.push("host identity changed".into())
    }
    let finished = now(origin)?;
    if p.limits.check(finished).is_err() {
        stop.push("cutoff".into())
    }
    let signal = process::signal();
    if signal != 0 {
        stop.push("interrupted".into())
    }
    let complete = stop.is_empty();
    let terminal = Seal {
        mode: p.mode,
        prepared: digest.into(),
        segments,
        files: Inventory::new(),
        stop,
        signal,
        finished,
    };
    let sealed = seal(root, terminal)?;
    Ok(
        json!({"prepared":digest,"sealed":sealed,"trial":p.trial,"ran_to_end":complete,"verification_required":true}),
    )
}

pub fn verify(dir: &str, prepared: &str, sealed: &str) -> Result<Value> {
    inspect(Path::new(dir), prepared, sealed, Mode::Measure)
}

/// Cross-check the two ordered journals after validating them separately.
/// A guard is not a timestamped event. It runs after the preceding entry
/// and the scheduled due time, but the thread can then be descheduled.
fn check_supervision(
    limits: Limits,
    stage: &Stage,
    beginning: u64,
    rows: &[timing::Row],
    events: &[monitor::Event],
) -> Result<()> {
    // A failed application never advances the head. On excess lag we set
    // stopped before publishing even a successful final head.
    let mut commits = rows;
    if let Some((last, earlier)) = rows.split_last()
        && (last.error.is_some() || last.lag_exceeded(beginning)?)
    {
        commits = earlier;
    }
    let last_allowed = sub(limits.cutoff()?, 1)?;
    let possible_guard = |earliest: u64, latest: u64| -> Result<()> {
        let latest = latest.min(last_allowed);
        require(earliest <= latest, "no time for supervisor check")?;
        // Use the most advanced head that could have been visible before
        // the event, at its earliest possible check time.
        let n = commits.partition_point(|r| r.finish <= latest);
        let at = commits[..n]
            .last()
            .map_or(earliest, |r| earliest.max(r.finish));
        limits.guard(beginning, n as u64, at)
    };

    let mut previous = beginning;
    let mut polled = None;
    for event in events {
        match event.action {
            Action::Submit | Action::Busy { .. } => {
                let request = stage.requests.get(event.job).ok_or("unplanned dispatch")?;
                let due = add(beginning, request.offset_ns)?;
                possible_guard(previous.max(due), event.at)?;
                polled = None;
            }
            Action::Read { .. } | Action::Wait { .. } => {
                // Parent::poll visits each active key at most once in
                // ascending order. A repeated or lower key needs a new guard.
                if polled.is_some_and(|last| event.job <= last) {
                    let latest = match event.action {
                        Action::Read { before, .. } => before,
                        _ => event.at,
                    };
                    possible_guard(previous, latest)?;
                }
                polled = Some(event.job);
            }
            Action::Kill => {
                // close() runs after stopped is set. One cycle can have
                // passed its check, including in the middle of a catch-up
                // batch. Its wake and the preceding finish must predate
                // the kill. Recovery waits do not run the monitor guard.
                if let Some((last, earlier)) = rows.split_last() {
                    require(
                        last.wake <= event.at
                            && earlier.last().is_none_or(|r| r.finish <= event.at),
                        "cycle started after supervisor stop",
                    )?;
                }
                break;
            }
            _ => {}
        }
        previous = event.at;
    }
    Ok(())
}

pub fn inspect(root: &Path, prepared: &str, sealed: &str, expected: Mode) -> Result<Value> {
    private(root)?;
    let p: Prepared = anchored(&root.join("prepared.json"), prepared)?;
    let seal: Seal = anchored(&root.join("sealed.json"), sealed)?;
    require(
        p.mode == expected && seal.mode == expected && seal.prepared == prepared,
        "wrong mode or preparation",
    )?;
    let mut list = inventory(root)?;
    list.remove("sealed.json");
    require(
        seal.files == list && seal.segments.len() <= 3,
        "sealed evidence differs",
    )?;
    let stages = plan::stages()?;
    p.check(root, expected, &stages)?;
    match_inputs(root, &stages, &list, Some(seal.segments.len()))?;
    let start: Start = decode(&read(&root.join("start.json"))?)?;
    require(
        start.prepared == prepared && start.pid > 1 && start.mode == expected,
        "wrong start marker",
    )?;
    let closed = seal.stop.is_empty();
    require(
        matches!(seal.signal, 0 | libc::SIGINT | libc::SIGTERM)
            && (!closed
                || (seal.signal == 0
                    && seal.segments.len() == 3
                    && seal.finished < p.limits.cutoff()?)),
        "false completion",
    )?;
    let mut reports = vec![];
    let mut births = BirthHistory::default();
    let mut all_goals = vec![];
    let c = Contracts::new()?;
    let (mut prior, mut launches, mut peak) = (0, 0, 0);
    let mut complete = closed;
    for (index, stage) in stages.iter().enumerate() {
        let segment = seal.segments.get(index);
        let empty = Recovery {
            all_waited: true,
            ..Recovery::default()
        };
        let (rows, events, saved) = if let Some(s) = segment {
            require(
                read(&root.join(format!("{index}.terminal")))? == bytes(s)?,
                "terminal record differs",
            )?;
            require(
                s.level == stage.level
                    && s.beginning >= prior
                    && s.end >= s.beginning
                    && s.end <= seal.finished,
                "stage order",
            )?;
            require(
                s.abort.is_empty() || (!closed && index + 1 == seal.segments.len()),
                "continued after abort",
            )?;
            prior = s.end;
            let rows = lines::<timing::Row>(&read(&root.join(format!("{index}.cycles")))?)?;
            let events = lines::<monitor::Event>(&read(&root.join(format!("{index}.workers")))?)?;
            require(
                rows.len() as u64 == s.attempts && events.len() as u64 == s.worker_events,
                "journal counts differ",
            )?;
            (
                rows,
                events,
                Some(read(&root.join(format!("{index}.save")))?),
            )
        } else {
            (vec![], vec![], None)
        };
        let beginning = segment.map_or(0, |s| s.beginning);
        let end = segment.map_or(0, |s| s.end);
        let aborted = segment.is_none_or(|s| !s.abort.is_empty());
        let uncertain = segment.is_some_and(|s| s.uncertain_tail);
        let goals = timing::audit(stage, beginning, end, &rows, saved.as_deref(), uncertain)?;
        let recovery = segment.map_or(&empty, |s| &s.recovery);
        let window = report::Window {
            level: index,
            beginning,
            end,
            aborted,
            recovery,
            context: p.context(start.pid),
        };
        let workers = report::check_stage(
            &window,
            &stage.requests,
            &events,
            &goals.events,
            &c,
            &mut births,
        )?;
        check_supervision(p.limits, stage, beginning, &rows, &events)?;
        let finished =
            !aborted && goals.timing_complete && goals.decisions_complete && workers.complete;
        require(aborted || finished, "stage completion contradicted")?;
        complete &= finished;
        launches = add(launches, workers.launches)?;
        peak = peak.max(workers.peak);
        reports.push(json!({"level":index,"beginning":segment.map(|s|s.beginning),"end":segment.map(|s|s.end),
            "abort":segment.map(|s|&s.abort),"recovery":recovery,
            "complete":finished,"timing_complete":goals.timing_complete,"behavior_complete":goals.decisions_complete,
            "lag_exceeded":goals.lag_exceeded,"behavior":goals.behavior,
            "timing":timing::summarize(&goals.events,finished)?,"events":goals.events,"workers":workers.value}));
        all_goals.extend(goals.events);
    }
    Ok(
        json!({"trial":p.trial,"profile":expected,"host":p.host,"complete":complete,"stop":seal.stop,"signal":seal.signal,
        "accounting":p.limits.accounting(peak,launches)?,"timing":timing::summarize(&all_goals,complete)?,"stages":reports}),
    )
}
