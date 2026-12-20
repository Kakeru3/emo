//! Sample a worker's direct decoder from all TIDs. CPU is cumulative over
//! the decoder's threads. The sampler stays independent of the visit CLI.
use super::*;
use runner::{Birth, Live, Stat};
use std::{sync::mpsc, thread, time::Instant};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub executable: (u64, u64),
    pub argv: Vec<String>,
    pub model_path: PathBuf,
    pub model_file: (u64, u64),
    pub links: u64,
    pub bytes: u64,
    pub prompt: String,
    pub cwd: PathBuf,
    pub domain: String,
}
impl Invocation {
    fn read(pid: u32, worker: u32, work: &Path) -> Result<Self> {
        let argv = runner::args(pid)?;
        let (fd, prompt) = paths(&argv, worker, work)?;
        let m = fs::metadata(fd)?;
        let cwd = fs::read_link(format!("/proc/{pid}/cwd"))?;
        system::private_dir(&cwd)?;
        Ok(Self {
            executable: runner::exe(pid)?,
            model_path: fs::read_link(fd)?,
            model_file: (m.dev(), m.ino()),
            links: m.nlink(),
            bytes: m.len(),
            prompt: String::from_utf8(system::read_file(prompt, MIB)?)?,
            cwd,
            domain: sha256(&serde_json::to_vec(&system::domain_for(pid)?)?),
            argv,
        })
    }
    fn check(&self, t: &Trial, l: &Life, worker: u32) -> Result<()> {
        let work = l.dir.join("worker");
        let (fd, prompt) = paths(&self.argv, worker, &work)?;
        let decoder = &t.plan.objects["decoder"];
        let expected = decoder_args(text(&decoder.path)?, text(fd)?, text(prompt)?);
        require!(
            self.argv == expected
                && self.executable == (decoder.dev, decoder.ino)
                && self.domain == t.plan.host.domain
                && self.prompt == l.job.prompt()?
                && prompt.parent() == Some(self.cwd.as_path()),
            "decoder args, prompt or execution identity"
        );
        require!(
            self.bytes == MODEL_BYTES
                && self.links == 0
                && self.model_file.0 == t.plan.host.device
                && self.model_file.1 > 0
                && self.model_path.parent() == Some(work.as_path())
                && text(&self.model_path)?.ends_with(" (deleted)"),
            "not worker's verified anonymous model"
        );
        Ok(())
    }
}
pub fn decoder_args(program: &str, model: &str, prompt: &str) -> Vec<String> {
    [
        program,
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
        model,
        "-f",
        prompt,
    ]
    .map(str::to_string)
    .to_vec()
}
pub fn paths<'a>(argv: &'a [String], worker: u32, work: &Path) -> Result<(&'a Path, &'a Path)> {
    require!(
        argv.len() == 22 && argv[18] == "-m" && argv[20] == "-f",
        "unexpected decoder arguments"
    );
    let fd = argv[19]
        .strip_prefix(&format!("/proc/{worker}/fd/"))
        .ok_or("wrong model parent")?;
    let number = fd.parse::<i32>()?;
    require!(
        number >= 3 && number.to_string() == fd,
        "invalid anonymous descriptor"
    );
    let file = Path::new(&argv[21]);
    let temp = file
        .parent()
        .and_then(Path::file_name)
        .ok_or("invalid prompt path")?;
    require!(
        file.as_os_str() == work.join(temp).join("prompt").as_os_str()
            && temp.as_encoded_bytes().starts_with(b".tmp"),
        "prompt path outside worker"
    );
    Ok((Path::new(&argv[19]), file))
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub before: Stamp,
    pub after: Stamp,
    pub tids: BTreeMap<u32, Vec<u32>>,
    pub begin: Stat,
    pub child: Stat,
    pub worker: Stat,
    pub dispatch: Stat,
    pub invocation: Invocation,
}
fn single(tids: &BTreeMap<u32, Vec<u32>>) -> Result<Option<u32>> {
    let mut found = tids.values().flatten().copied();
    let pid = found.next();
    require!(found.next().is_none(), "ambiguous worker children");
    Ok(pid)
}
impl Point {
    fn read(worker: u32, dispatch: u32, work: &Path) -> Result<Option<Self>> {
        let before = now()?;
        let tids = runner::children(worker)?;
        let Some(pid) = single(&tids)? else {
            return Ok(None);
        };
        let begin = Stat::read(pid)?;
        require!(
            begin.parent == worker && begin.running(),
            "decoder not alive"
        );
        let invocation = Invocation::read(pid, worker, work)?;
        let dispatch = Stat::read(dispatch)?;
        let worker = Stat::read(worker)?;
        let child = Stat::read(pid)?;
        require!(child.running(), "decoder finished during sample");
        let after = now()?;
        Ok(Some(Self {
            before,
            after,
            tids,
            begin,
            child,
            worker,
            dispatch,
            invocation,
        }))
    }
    pub fn coherent(&self, initial: &Self, worker: &Stat, dispatch: &Stat) -> Result<()> {
        require!(
            worker.parent == dispatch.parent
                && worker.pid != dispatch.pid
                && self.tids.contains_key(&worker.pid)
                && self.tids.keys().all(|&tid| runner::valid_pid(tid)
                    && tid != worker.parent
                    && tid != dispatch.pid
                    && tid != self.child.pid)
                && single(&self.tids)? == Some(self.child.pid)
                && self.child.parent == worker.pid
                && self.child.pid != worker.parent
                && self.child.pid != dispatch.pid
                && self.child.same(&initial.child)
                && self.child.same(&self.begin)
                && self.child.running()
                && self.begin.running()
                && self.begin.cpu <= self.child.cpu
                && self.worker.running()
                && self.dispatch.running()
                && self.worker.same(worker)
                && self.dispatch.same(dispatch)
                && self.invocation == initial.invocation
                && self.before.ns <= self.after.ns,
            "not the same active decoder, worker or dispatch"
        );
        Ok(())
    }
}
pub fn coverage(
    points: &[Point],
    worker: &Stat,
    dispatch: &Stat,
    step: Option<(u64, u64)>,
) -> Result<()> {
    let first = points.first().ok_or("no first sample")?;
    let last = points.last().ok_or("no last sample")?;
    require!(
        first.after.ns < last.before.ns && last.child.cpu > first.child.cpu,
        "missing child duration or CPU increase"
    );
    for p in points {
        p.coherent(first, worker, dispatch)?;
    }
    for pair in points.windows(2) {
        let [a, b] = pair else { unreachable!() };
        require!(
            a.after.ns <= b.before.ns
                && b.after.ns - a.before.ns <= 100_000_000
                && a.child.cpu <= b.begin.cpu,
            "gap or CPU regression"
        );
    }
    if let Some((start, end)) = step {
        let prior = points
            .iter()
            .rfind(|p| p.after.ns < start)
            .ok_or("no decoder before step")?;
        require!(
            prior.child.cpu > first.child.cpu
                && start < end
                && end < last.before.ns
                && last.child.cpu > prior.child.cpu,
            "step not enclosed by increasing CPU samples"
        );
    }
    Ok(())
}

pub fn execute_log(l: &Life) -> String {
    format!(
        "{}\n",
        json!({"event":"execute_started","task":l.control.task_id,"attempt":l.control.attempt_id,"payload_sha256":l.control.task_sha256})
    )
}
pub const INFERENCE: &str = "llama.cpp inference started\n";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    points: Vec<Point>,
    execute_read: Option<Stamp>,
    inference_read: Option<Stamp>,
    pub step: Option<Report>,
    disappeared: Option<Stamp>,
    error: Option<String>,
}
impl Trace {
    pub fn observed_execute(&self) -> Result<u64> {
        Ok(self
            .execute_read
            .as_ref()
            .ok_or("missing Execute marker")?
            .ns)
    }
    pub fn bounds(&self) -> Result<(u64, u64)> {
        Ok((
            self.points.first().ok_or("no start")?.after.ns,
            self.points.last().ok_or("no end")?.before.ns,
        ))
    }
    pub fn summary(&self) -> Result<Value> {
        let first = self.points.first().ok_or("missing decoder")?;
        let last = self.points.last().ok_or("missing end")?;
        Ok(
            json!({"decoder":first.child.pid,"samples":self.points.len(),"cpu_ticks":last.child.cpu-first.child.cpu,
            "disappeared":self.disappeared,"step_pid":self.step.as_ref().map(|r|r.birth.pid())}),
        )
    }
    fn run(
        &mut self,
        worker: &Live,
        pids: (u32, u32),
        work: &Path,
        expected: &str,
        send: mpsc::Sender<Vec<Point>>,
    ) -> Result<()> {
        let (wp, dp) = pids;
        let start = Instant::now();
        let mut triggered = false;
        loop {
            system::active()?;
            require!(
                start.elapsed() < Duration::from_secs(11),
                "decoder observations timed out"
            );
            if self.inference_read.is_none()
                && let Ok(log) = worker.stderr()
            {
                if self.execute_read.is_none() && log.contains(expected) {
                    self.execute_read = Some(now()?);
                }
                // A fresh child can still be between fork and exec when
                // enumerated. The second line follows a successful spawn.
                if self.execute_read.is_some() && log.ends_with(INFERENCE) {
                    self.inference_read = Some(now()?);
                }
            }
            if self.inference_read.is_some() {
                match Point::read(wp, dp, work) {
                    Ok(Some(p)) => {
                        self.points.push(p);
                        if !triggered
                            && self
                                .points
                                .last()
                                .is_some_and(|v| v.child.cpu > self.points[0].child.cpu)
                        {
                            send.send(self.points.clone())?;
                            triggered = true;
                        }
                    }
                    Err(e) if self.points.is_empty() => return Err(e),
                    Ok(None) if self.points.is_empty() => {}
                    result => {
                        // Do not count the terminal transition as a sample.
                        // A live stopped child, missing FD, or ambiguous
                        // enumeration is not an exit. Wait for disappearance.
                        let pid = self.points[0].child.pid;
                        if !runner::gone(pid)? {
                            if let Ok(stat) = Stat::read(pid)
                                && !(stat.same(&self.points[0].child) && stat.state == "Z")
                            {
                                result?;
                                return Err("decoder disappeared from worker's task list".into());
                            }
                            let until = Instant::now() + Duration::from_millis(100);
                            while !runner::gone(pid)? {
                                require!(Instant::now() < until, "decoder not reaped by worker");
                                thread::sleep(Duration::from_millis(2));
                            }
                        }
                        require!(
                            single(&runner::children(wp)?)?.is_none(),
                            "additional worker child"
                        );
                        self.disappeared = Some(now()?);
                        return Ok(());
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn live(
        t: &Trial,
        l: &Life,
        worker: &Process,
        dispatch: &Process,
        line: Option<&CommandLine>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let mut trace = Self {
            points: vec![],
            execute_read: None,
            inference_read: None,
            step: None,
            disappeared: None,
            error: None,
        };
        let logs = execute_log(l);
        let work = l.dir.join("worker");
        let handle = worker.live.as_ref().ok_or("no worker")?;
        let ids = (worker.pid(), dispatch.pid());
        let (monitor, step) = thread::scope(|scope| {
            let pending = scope.spawn(move || {
                if let Err(e) = trace.run(handle, ids, &work, &logs, tx) {
                    trace.error = Some(e.to_string());
                }
                trace
            });
            let perform = || -> Result<Option<Report>> {
                let Some(cmd) = line else { return Ok(None) };
                let prefix = rx.recv_timeout(Duration::from_secs(11))?;
                coverage(
                    &prefix,
                    &worker.birth.process,
                    &dispatch.birth.process,
                    None,
                )?;
                let sample = prefix.last().ok_or("no live trigger")?;
                sample.invocation.check(t, l, ids.0)?;
                let current = Stat::read(sample.child.pid)?;
                let wp = Stat::read(ids.0)?;
                let dp = Stat::read(ids.1)?;
                require!(
                    current.running()
                        && current.same(&sample.child)
                        && current.cpu >= sample.child.cpu
                        && wp.running()
                        && wp.same(&worker.birth.process)
                        && dp.running()
                        && dp.same(&dispatch.birth.process),
                    "closed while triggering visit"
                );
                let (p, birth) = Live::launch(t, cmd.clone(), t.seq())?;
                Ok(Some(Report {
                    birth,
                    exit: p.finish()?,
                }))
            };
            let step = perform();
            (pending.join(), step)
        });
        let mut result = monitor.map_err(|_| "observation thread failed")?;
        match step {
            Ok(r) => result.step = r,
            Err(e) => {
                result.error.get_or_insert(e.to_string());
            }
        }
        Ok(result)
    }
    fn check(
        &self,
        t: &mut Trial,
        l: &Life,
        w: &Birth,
        d: &Birth,
        line: Option<&CommandLine>,
    ) -> Result<()> {
        require!(self.error.is_none(), "incomplete decoder trace");
        let first = self.points.first().ok_or("missing decoder")?;
        let last = self.points.last().ok_or("missing last decoder")?;
        let read = self
            .execute_read
            .as_ref()
            .ok_or("missing Execute observation")?;
        let launch = self
            .inference_read
            .as_ref()
            .ok_or("missing decoder launch observation")?;
        let gone = self
            .disappeared
            .as_ref()
            .ok_or("missing child disappearance")?;
        require!(
            t.first <= read.ns
                && read.ns <= launch.ns
                && launch.ns <= first.before.ns
                && last.after.ns <= gone.ns
                && gone.ns <= t.cursor
                && self.points.len() <= 1100
                && t.register_process(&first.child),
            "decoder chronology or PID reuse"
        );
        first.invocation.check(t, l, w.pid())?;
        let step = match (line, &self.step) {
            (Some(cmd), Some(r)) => {
                r.birth.check(t, cmd)?;
                t.count(cmd);
                r.exit.check(&r.birth)?;
                require!(
                    t.register_process(&r.birth.process) && r.exit.stderr.is_empty(),
                    "unexpected step PID or diagnostics"
                );
                let value = r.json()?;
                require!(
                    value["snapshot"]["revision"] == 7
                        && value["snapshot"]["phase"] == "settled"
                        && value["snapshot"]["agent"] == l.agent,
                    "visit failed"
                );
                Some((r.birth.before.ns, r.exit.ended.ns))
            }
            (None, None) => None,
            _ => return Err("missing or unexpected step".into()),
        };
        coverage(&self.points, &w.process, &d.process, step)
    }
}
pub fn observe(t: &mut Trial, l: &Life, w: &Process, d: &Process) -> Result<Trace> {
    let line = if l.n == 2 {
        Some(CommandLine::new(
            t,
            "reference-run",
            ADMIN,
            &["step", "resident2", "life", "visit.3"],
        )?)
    } else {
        None
    };
    let trace: Trace = t.event("decoder", |t| Trace::live(t, l, w, d, line.as_ref()))?;
    trace.check(t, l, &w.birth, &d.birth, line.as_ref())?;
    Ok(trace)
}
