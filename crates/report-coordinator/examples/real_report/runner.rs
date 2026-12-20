//! Launch and termination evidence. All process IDs come from spawn or
//! descendant enumeration under our own child subreaper.
use super::*;
use std::{
    io::Error,
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::Instant,
};
use system::{active, domain_for, read_file};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandLine {
    pub key: String,
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    home: PathBuf,
    tmp: PathBuf,
    pub login: String,
    credential: String,
}
impl CommandLine {
    pub fn new(t: &Trial, key: &str, login: &str, args: &[&str]) -> Result<Self> {
        let credential = match key {
            "initdb" => "owner_password_file",
            "psql" => "PGPASSWORD",
            "worker-rpc" => "stdin",
            "postgres" | "examples/lab-pki" => "none",
            _ => "EMO_DATABASE_URL Unix socket",
        };
        Ok(Self {
            key: key.into(),
            program: t.plan.path(key)?.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: t.plan.dir.clone(),
            home: t.plan.dir.clone(),
            tmp: t.path("tmp"),
            login: login.into(),
            credential: credential.into(),
        })
    }
    pub fn worker(mut self, path: PathBuf) -> Self {
        self.cwd = path.clone();
        self.home = path.clone();
        self.tmp = path;
        self
    }
    fn short(&self) -> bool {
        matches!(self.key.as_str(), "examples/lab-pki" | "psql" | "initdb")
    }
    fn executable(&self, t: &Trial) -> Result<Command> {
        let mut c = Command::new(&self.program);
        c.env_clear()
            .current_dir(&self.cwd)
            .env("HOME", &self.home)
            .env("TMPDIR", &self.tmp)
            .args(&self.args)
            .stdin(Stdio::null());
        match self.credential.as_str() {
            "EMO_DATABASE_URL Unix socket" => {
                c.env("EMO_DATABASE_URL", t.dsn(&self.login)?);
            }
            "PGPASSWORD" => {
                c.env("PGPASSWORD", t.secret(ADMIN)?);
            }
            "stdin" => {
                require!(
                    system::entries(&self.cwd)?.is_empty(),
                    "worker directory not empty"
                );
                c.stdin(Stdio::piped());
            }
            "none" | "owner_password_file" => {}
            _ => return Err("unknown credential channel".into()),
        }
        Ok(c)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stat {
    pub pid: u32,
    pub parent: u32,
    pub tick: u64,
    pub cpu: u64,
    pub state: String,
}
// All observed children and their parents are userspace processes in the
// supervisor's Linux PID namespace. Never accept pid_t sentinels in replay.
pub fn valid_pid(pid: u32) -> bool {
    pid > 1 && i32::try_from(pid).is_ok()
}
impl Stat {
    pub fn valid(&self) -> bool {
        valid_pid(self.pid) && valid_pid(self.parent) && self.pid != self.parent && self.tick > 0
    }
    pub fn parse(data: &str) -> Result<Self> {
        let pid = data.split_once(' ').ok_or("stat pid")?.0.parse()?;
        let rest = data
            .rsplit_once(") ")
            .ok_or("stat name")?
            .1
            .split_whitespace()
            .collect::<Vec<_>>();
        require!(rest.len() >= 20, "truncated stat");
        let cpu = rest[11]
            .parse::<u64>()?
            .checked_add(rest[12].parse()?)
            .ok_or("CPU overflow")?;
        Ok(Self {
            pid,
            parent: rest[1].parse()?,
            tick: rest[19].parse()?,
            cpu,
            state: rest[0].into(),
        })
    }
    pub fn read(pid: u32) -> Result<Self> {
        let s = Self::parse(&fs::read_to_string(format!("/proc/{pid}/stat"))?)?;
        require!(s.pid == pid && s.valid(), "missing process identity");
        Ok(s)
    }
    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "R" | "S" | "D")
    }
    pub fn same(&self, s: &Self) -> bool {
        self.valid() && self.pid == s.pid && self.parent == s.parent && self.tick == s.tick
    }
}
pub fn children(pid: u32) -> Result<BTreeMap<u32, Vec<u32>>> {
    let mut out = BTreeMap::new();
    for item in fs::read_dir(format!("/proc/{pid}/task"))? {
        let entry = item?;
        let path = entry.path().join("children");
        let bytes = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let tid = text(Path::new(&entry.file_name()))?.parse()?;
        out.insert(
            tid,
            bytes
                .split_whitespace()
                .map(str::parse)
                .collect::<std::result::Result<Vec<u32>, _>>()?,
        );
    }
    require!(out.contains_key(&pid), "leader thread not observed");
    Ok(out)
}
pub fn exe(pid: u32) -> Result<(u64, u64)> {
    let m = fs::metadata(format!("/proc/{pid}/exe"))?;
    Ok((m.dev(), m.ino()))
}
pub fn args(pid: u32) -> Result<Vec<String>> {
    let data = fs::read_to_string(format!("/proc/{pid}/cmdline"))?;
    Ok(data
        .strip_suffix('\0')
        .ok_or("missing argv terminator")?
        .split('\0')
        .map(str::to_owned)
        .collect())
}
pub fn gone(pid: u32) -> Result<bool> {
    Ok(!Path::new(&format!("/proc/{pid}")).try_exists()?)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Birth {
    pub line: CommandLine,
    pub before: Stamp,
    pub spawned: Stamp,
    pub process: Stat,
    pub executable: (u64, u64),
    pub argv: Vec<String>,
    pub domain: String,
    pub threads: BTreeMap<u32, Vec<u32>>,
    pub resumed: Stamp,
}
impl Birth {
    pub fn pid(&self) -> u32 {
        self.process.pid
    }
    pub fn check(&self, t: &Trial, line: &CommandLine) -> Result<()> {
        let file = t
            .plan
            .objects
            .get(&line.key)
            .ok_or("unregistered executable")?;
        require!(
            &self.line == line
                && self
                    .argv
                    .first()
                    .is_some_and(|s| s == text(&line.program).unwrap_or_default())
                && self.argv[1..] == line.args
                && self.executable == (file.dev, file.ino)
                && self.domain == t.plan.host.domain,
            "spawn identity differs"
        );
        require!(
            self.process.valid()
                && self.process.parent == t.parent
                && self.threads.contains_key(&self.pid())
                && self
                    .threads
                    .keys()
                    .all(|&tid| valid_pid(tid) && tid != t.parent)
                && if line.short() {
                    self.process.state == "t" && self.threads.len() == 1
                } else {
                    self.process.running()
                },
            "unexpected child at exec"
        );
        require!(
            self.before.ns <= self.spawned.ns && self.spawned.ns <= self.resumed.ns,
            "spawn time order"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub pid: u32,
    pub requested: Option<Stamp>,
    pub status: i32,
    pub output_at: Stamp,
    pub stdout: String,
    pub stderr: String,
    pub ended: Stamp,
    pub gone: bool,
}
pub fn terminal(status: i32) -> bool {
    (libc::WIFEXITED(status) && status == libc::WEXITSTATUS(status) << 8)
        || (libc::WIFSIGNALED(status)
            && (1..=0xff).contains(&status)
            && (1..=libc::SIGRTMAX()).contains(&libc::WTERMSIG(status)))
}
impl Exit {
    pub fn check(&self, b: &Birth) -> Result<()> {
        let expected = if b.line.key == "worker-rpc" {
            libc::SIGTERM
        } else {
            0
        };
        require!(
            self.pid == b.pid() && terminal(self.status) && self.gone && self.status == expected,
            "unexpected child termination"
        );
        let stop = matches!(b.line.key.as_str(), "postgres" | "worker-rpc");
        require!(stop == self.requested.is_some(), "wrong stop mode");
        let at = self.requested.as_ref().map_or(b.resumed.ns, |s| s.ns);
        require!(
            b.resumed.ns <= at && at <= self.output_at.ns && self.output_at.ns <= self.ended.ns,
            "exit time order"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub birth: Birth,
    pub exit: Exit,
}
impl Report {
    pub fn json(&self) -> Result<Value> {
        let raw = &self.exit.stdout;
        let v = parse_bounded_json(raw.as_bytes())?;
        let encoded = if matches!(
            self.birth.line.key.as_str(),
            "reference-run" | "emo-workspace-core"
        ) {
            serde_json::to_string_pretty(&v)?
        } else {
            serde_json::to_string(&v)?
        };
        require!(
            raw.strip_suffix('\n') == Some(encoded.as_str()),
            "CLI bytes differ"
        );
        Ok(v)
    }
}

pub struct Live {
    child: Child,
    key: String,
    root: PathBuf,
    stdout: PathBuf,
    stderr: PathBuf,
    waiter: Waiter,
}

// There is exactly one waiter per child. A stop or continue notification
// keeps it waitable. An ownership failure is irreversible, including from
// the exec-stop path and while unwinding a failed shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ownership {
    Waitable,
    Reaped,
    Unknown,
}
struct Waiter {
    pid: u32,
    ownership: Ownership,
}
impl Waiter {
    fn new(pid: u32) -> Self {
        Self {
            pid,
            ownership: Ownership::Waitable,
        }
    }

    fn target(&self) -> Result<i32> {
        require!(
            self.ownership == Ownership::Waitable && valid_pid(self.pid),
            "no waitable child"
        );
        Ok(self.pid as i32)
    }

    fn observed(&mut self, result: std::io::Result<Option<(i32, i32)>>) -> Result<Option<i32>> {
        let expected = self.target()?;
        // On ECHILD (or any other wait error), the PID cannot be trusted.
        self.ownership = Ownership::Unknown;
        let Some((pid, status)) = result? else {
            self.ownership = Ownership::Waitable;
            return Ok(None);
        };
        require!(pid == expected, "wait returned a different child");
        self.ownership = if terminal(status) {
            Ownership::Reaped
        } else if libc::WIFSTOPPED(status) || libc::WIFCONTINUED(status) {
            Ownership::Waitable
        } else {
            return Err("invalid wait notification".into());
        };
        Ok(Some(status))
    }

    fn poll(&mut self) -> Result<Option<i32>> {
        let result = wait_pid(self.target()?, libc::WNOHANG);
        self.observed(result)
    }

    // Called only after a successful, nonterminal wait. The parent restored
    // SIGCHLD before spawning and no other thread reaps children. Even an
    // exit racing with kill leaves the PID reserved until our terminal wait.
    fn signal(&self, sig: i32) -> Result<()> {
        let pid = self.target()?;
        require!(self.pid != std::process::id(), "invalid child PID");
        // SAFETY: scalar syscall targeting an unreaped direct child.
        if unsafe { libc::kill(pid, sig) } != 0 {
            return Err(Error::last_os_error().into());
        }
        Ok(())
    }
}
fn wait_pid(pid: i32, flags: i32) -> std::io::Result<Option<(i32, i32)>> {
    loop {
        let mut status = 0;
        // SAFETY: waitpid writes exactly one status integer.
        match unsafe { libc::waitpid(pid, &mut status, flags) } {
            -1 => {
                let e = Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            0 => return Ok(None),
            n => return Ok(Some((n, status))),
        }
    }
}
impl Live {
    pub fn launch(t: &Trial, line: CommandLine, seq: u32) -> Result<(Self, Birth)> {
        active()?;
        require!(!t.replay, "no execution in verification");
        let prefix = t.path(&format!("commands/{seq:04}"));
        let stdout = prefix.with_extension("out");
        let stderr = prefix.with_extension("err");
        let mut c = line.executable(t)?;
        if line.key == "initdb" {
            // Nix initdb execs its package-private binary immediately.
            t.plan.objects[".initdb-wrapped"].recheck()?;
            t.plan.objects["postgres"].recheck()?;
        }
        if line.key == "worker-rpc" {
            t.plan.objects["model"].recheck()?;
            t.plan.objects["decoder"].recheck()?;
        }
        c.stdout(system::file(&stdout)?)
            .stderr(system::file(&stderr)?);
        // A short CLI can exit before the parent runs again. Stop our own
        // child on successful exec, inspect it, and detach before user code.
        // SAFETY: the child only makes scalar syscalls and returns errno.
        let short = line.short();
        unsafe {
            c.pre_exec(move || {
                if libc::close_range(3, u32::MAX, libc::CLOSE_RANGE_CLOEXEC as i32) != 0
                    || (short && libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) != 0)
                {
                    return Err(Error::last_os_error());
                }
                Ok(())
            });
        }
        t.plan.objects[&line.key].recheck()?;
        let before = now()?;
        let child = c.spawn()?;
        let pid = child.id();
        let mut live = Self {
            child,
            key: line.key.clone(),
            root: t.plan.dir.clone(),
            stdout,
            stderr,
            waiter: Waiter::new(pid),
        };
        let spawned = now()?;
        if short {
            let start = Instant::now();
            let status = loop {
                if let Some(status) = live.waiter.poll()? {
                    break status;
                }
                active()?;
                require!(
                    start.elapsed() < Duration::from_secs(3),
                    "missing exec notification"
                );
                sleep(Duration::from_millis(1));
            };
            require!(
                libc::WIFSTOPPED(status) && libc::WSTOPSIG(status) == libc::SIGTRAP,
                "child did not stop on exec"
            );
        }
        let process = Stat::read(pid)?;
        let executable = exe(pid)?;
        let argv = args(pid)?;
        let domain = sha256(&serde_json::to_vec(&domain_for(pid)?)?);
        let threads = children(pid)?;
        let resumed = now()?;
        let birth = Birth {
            line,
            process,
            domain,
            threads,
            before,
            spawned,
            resumed,
            executable,
            argv,
        };
        birth.check(t, &birth.line)?;
        // SAFETY: detach only from this child's exec-stop. No trace options,
        // signal injection, or interaction with the program after resume.
        if short && unsafe { libc::ptrace(libc::PTRACE_DETACH, pid as i32, 0, 0) } != 0 {
            return Err(Error::last_os_error().into());
        }
        if let Some(mut pipe) = live.child.stdin.take() {
            writeln!(pipe, "{}", t.secret(&birth.line.login)?)?;
        }
        Ok((live, birth))
    }
    pub fn stdout(&self) -> Result<String> {
        Ok(String::from_utf8(read_file(&self.stdout, 8 * MIB)?)?)
    }
    pub fn stderr(&self) -> Result<String> {
        Ok(String::from_utf8(read_file(&self.stderr, 8 * MIB)?)?)
    }
    // Consume only a terminal status as a reap, including while cleaning
    // up a child interrupted before its short-lived exec stop was detached.
    fn poll(&mut self) -> Result<Option<i32>> {
        Ok(self.waiter.poll()?.filter(|&status| terminal(status)))
    }
    pub fn alive(&mut self) -> Result<()> {
        require!(self.poll()?.is_none(), "child exited unexpectedly");
        Ok(())
    }
    fn wait(&mut self, seconds: u64, check: bool) -> Result<i32> {
        let start = Instant::now();
        loop {
            if let Some(raw) = self.poll()? {
                return Ok(raw);
            }
            if check {
                active()?;
            }
            require!(
                start.elapsed() < Duration::from_secs(seconds),
                "child timeout"
            );
            sleep(Duration::from_millis(2));
        }
    }
    pub fn finish(mut self) -> Result<Exit> {
        let pid = self.child.id();
        let requested = match self.key.as_str() {
            "postgres" | "worker-rpc" => {
                self.alive()?;
                let at = now()?;
                self.waiter.signal(if self.key == "postgres" {
                    libc::SIGINT
                } else {
                    libc::SIGTERM
                })?;
                Some(at)
            }
            _ => None,
        };
        let status = self.wait(45, true)?;
        let stdout = self.stdout()?;
        let stderr = self.stderr()?;
        let output_at = now()?;
        let gone = gone(pid)?;
        Ok(Exit {
            pid,
            requested,
            status,
            stdout,
            stderr,
            output_at,
            gone,
            ended: now()?,
        })
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        if self.waiter.ownership == Ownership::Reaped {
            return;
        }
        let pid = self.child.id();
        if self.key == "postgres" && self.alive().is_ok() {
            let _ = self.waiter.signal(libc::SIGINT);
            let _ = self.wait(12, false);
        }
        if self.alive().is_ok() {
            let _ = self.waiter.signal(libc::SIGKILL);
            let _ = self.wait(4, false);
        }
        let line = json!({"pid":pid,"cleanup":self.waiter.ownership==Ownership::Reaped,
            "ownership_unknown":self.waiter.ownership==Ownership::Unknown,
            "key":self.key,"at":now().ok()});
        let _ = system::save(
            &self.root.join(format!("commands/{pid}.cleanup")),
            line.to_string().as_bytes(),
        );
    }
}

// Called after all direct handles have left scope. ECHILD is positive
// evidence. A leftover child is fatal even when fallback cleanup succeeds.
pub fn reap(root: &Path) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(12);
    let mut leftovers = Vec::new();
    loop {
        match wait_pid(-1, libc::WNOHANG) {
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => break,
            Err(e) => return Err(e.into()),
            Ok(Some((pid, status))) => {
                leftovers.push(json!({"pid":pid,"status":status,"terminal":terminal(status)}));
            }
            Ok(None) => {
                for pid in children(std::process::id())?.into_values().flatten() {
                    if Stat::read(pid).is_ok_and(|s| s.parent == std::process::id()) {
                        let mut adopted = Waiter::new(pid);
                        if let Some(status) = adopted.poll()? {
                            leftovers.push(
                                json!({"pid":pid,"status":status,"terminal":terminal(status)}),
                            );
                        }
                        if adopted.ownership == Ownership::Waitable {
                            let _ = adopted.signal(libc::SIGKILL);
                        }
                    }
                }
                sleep(Duration::from_millis(20));
            }
        }
        require!(Instant::now() < until, "unreaped descendants");
    }
    if !leftovers.is_empty() {
        system::save(
            &root.join("commands/orphans.json"),
            &serde_json::to_vec(&leftovers)?,
        )?;
        return Err("adopted orphan after trial".into());
    }
    Ok(())
}
pub struct Process {
    pub birth: Birth,
    pub live: Option<Live>,
}
impl Process {
    pub fn pid(&self) -> u32 {
        self.birth.pid()
    }
    pub fn finish(mut self, t: &mut Trial) -> Result<Report> {
        let exit: Exit = t.event("exit", |_| {
            self.live.take().ok_or("missing live child")?.finish()
        })?;
        require!(
            exit.output_at.ns >= t.first
                && exit.ended.ns <= t.cursor
                && exit.requested.as_ref().is_none_or(|v| v.ns >= t.first),
            "exit outside observation"
        );
        exit.check(&self.birth)?;
        Ok(Report {
            birth: self.birth,
            exit,
        })
    }
}
impl Trial {
    pub fn register_process(&mut self, s: &Stat) -> bool {
        s.valid() && s.pid != self.parent && self.pids.insert(s.pid)
    }
    pub fn count(&mut self, line: &CommandLine) {
        let op = match line.key.as_str() {
            "initdb" | "postgres" | "psql" | "examples/lab-pki" => line.key.clone(),
            _ => format!("{} {}", line.key, line.args[0]),
        };
        *self.launches.entry(op).or_default() += 1;
    }
    pub fn launch(&mut self, line: CommandLine) -> Result<Process> {
        let mut live = None;
        let birth: Birth = self.event("spawn", |t| {
            let (p, b) = Live::launch(t, line.clone(), t.seq())?;
            live = Some(p);
            Ok(b)
        })?;
        birth.check(self, &line)?;
        require!(
            self.register_process(&birth.process)
                && birth.before.ns >= self.first
                && birth.resumed.ns <= self.cursor,
            "PID reuse or launch outside observation"
        );
        self.count(&line);
        Ok(Process { birth, live })
    }
    pub fn run(&mut self, key: &str, login: &str, args: &[&str]) -> Result<Report> {
        let line = CommandLine::new(self, key, login, args)?;
        self.launch(line)?.finish(self)
    }
    pub fn cli(&mut self, key: &str, login: &str, args: &[&str]) -> Result<Value> {
        let r = self.run(key, login, args)?;
        require!(r.exit.stderr.is_empty(), "unexpected CLI diagnostics");
        r.json()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These cases consume static wait results. They do not create children,
    // wait on a real PID, or issue signals.
    #[test]
    fn direct_wait_keeps_exec_stop_and_continue_distinct_from_exit() -> Result<()> {
        let mut child = Waiter::new(42);
        assert_eq!(child.observed(Ok(None))?, None);
        for raw in [
            (libc::SIGTRAP << 8) | 0x7f,
            (libc::SIGSTOP << 8) | 0x7f,
            0xffff,
        ] {
            assert_eq!(child.observed(Ok(Some((42, raw))))?, Some(raw));
            assert_eq!(child.ownership, Ownership::Waitable);
            assert_eq!(child.target()?, 42);
        }
        for raw in [0, 1 << 8, libc::SIGTERM, libc::SIGKILL] {
            let mut child = Waiter::new(42);
            assert_eq!(child.observed(Ok(Some((42, raw))))?, Some(raw));
            assert_eq!(child.ownership, Ownership::Reaped);
            assert!(child.target().is_err());
            assert!(child.observed(Ok(None)).is_err());
        }
        Ok(())
    }

    #[test]
    fn wait_failure_revokes_signal_authority_even_during_cleanup() -> Result<()> {
        for prior in [None, Some((42, (libc::SIGTRAP << 8) | 0x7f))] {
            for failure in [
                Err(Error::from_raw_os_error(libc::ECHILD)),
                Err(Error::from_raw_os_error(libc::EINVAL)),
                Ok(Some((43, 0))),
                Ok(Some((42, 0x10000))),
            ] {
                let mut child = Waiter::new(42);
                child.observed(Ok(prior))?;
                assert!(child.observed(failure).is_err());
                assert_eq!(child.ownership, Ownership::Unknown);
                assert!(child.target().is_err());
                assert!(child.observed(Ok(None)).is_err());
                assert!(child.target().is_err());
            }
        }
        Ok(())
    }
}
