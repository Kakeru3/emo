//! Serial supervisor. After spawn there is no early return before trying
//! to reap the exact child. Originals and expectations are write-once,
//! including on timeout and failed dispatch.
mod worker;

use super::*;
use journal::Seal;
use plan::Session;
use std::{
    fs,
    io::Read,
    os::unix::process::ExitStatusExt,
    process::{Child, Command, ExitStatus, Stdio},
    time::Duration,
};
use storage::{exact, measure, mkdir, store, sync};

const PIPE_LIMIT: u64 = 4096;
const CHILD_MARGIN: u64 = 60_000_000_000;

pub(super) fn ppid() -> Result<u32> {
    fs::read_to_string("/proc/self/status")
        .map_err(err)?
        .lines()
        .find_map(|line| {
            line.strip_prefix("PPid:")
                .and_then(|p| p.trim().parse().ok())
        })
        .ok_or_else(|| "PPid".into())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    run: String,
    grant: Pin,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    session: Session,
    role: Role,
    pid: u32,
    issued: Clock,
    prior: Vec<Seal>,
}

impl Grant {
    fn validate(&self, run: &str, role: Role, parent: u32, pid: u32, at: Clock) -> Result<()> {
        if self.session.run != run
            || self.role != role
            || role == Role::Supervisor
            || self.pid != pid
            || pid == parent
            || self.session.supervisor != parent
            || pid == 0
        {
            return Err("wrong process reservation".into());
        }
        if self.issued.monotonic_ns < self.session.began.monotonic_ns
            || self.issued.monotonic_ns > at.monotonic_ns
            || at.monotonic_ns.saturating_add(CHILD_MARGIN) >= self.session.deadline()?
        {
            return Err("expired or future command".into());
        }
        Ok(())
    }
    fn claim(&self, pin: &Pin) -> Value {
        json!({"pid":self.pid,"parent_pid":self.session.supervisor,"role":self.role,
            "run":self.session.run,"issued":self.issued,"command":pin,"arguments":[self.role.key()]})
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    pid: u32,
    parent: u32,
    role: Role,
    run: String,
    grant: Pin,
    report: Pin,
    usage: Value,
    finished: Clock,
}
impl Response {
    fn parse(raw: &[u8], grant: &Grant, at: Clock) -> Result<Self> {
        if raw.len() as u64 > PIPE_LIMIT {
            return Err("response size".into());
        }
        let response: Self = decode(raw)?;
        if response.pid != grant.pid
            || response.parent != grant.session.supervisor
            || response.role != grant.role
            || response.run != grant.session.run
            || response.grant != Pin::of(&encode(grant)?)
            || response.finished.monotonic_ns < grant.issued.monotonic_ns
            || response.finished.monotonic_ns > at.monotonic_ns
            || response.usage
                != json!(journal::expected(
                    grant.role,
                    &format!("{}-close", grant.role.key())
                )?)
        {
            return Err("worker identity, command or final counts".into());
        }
        Ok(response)
    }
}

pub(super) fn worker(role: Role) -> Result<()> {
    worker::run(role)
}

fn space(root: &Path) -> Result<u64> {
    let stat = rustix::fs::statvfs(root).map_err(err)?;
    let available = stat.f_bavail.saturating_mul(stat.f_frsize);
    if available < LIMIT {
        return Err("insufficient available evidence space".into());
    }
    Ok(available)
}

fn monitor(child: &mut Child, root: &Path, deadline: u64) -> Result<ExitStatus> {
    loop {
        if now()?.monotonic_ns.saturating_add(CHILD_MARGIN) >= deadline {
            return Err("worker deadline".into());
        }
        if let Some(status) = child.try_wait().map_err(err)? {
            return Ok(status);
        }
        space(root)?;
        measure(root)?;
        std::thread::sleep(Duration::from_millis(350));
    }
}

struct Reaped {
    status: Result<ExitStatus>,
    reason: Option<String>,
    kill_error: Option<String>,
}

fn finish(child: &mut Child, running: Result<ExitStatus>) -> Reaped {
    match running {
        Ok(status) => Reaped {
            status: Ok(status),
            reason: None,
            kill_error: None,
        },
        Err(reason) => {
            let kill_error = child.kill().err().map(err);
            let status = child.wait().map_err(err);
            Reaped {
                status,
                reason: Some(reason),
                kill_error,
            }
        }
    }
}

struct Outcome {
    pid: u32,
    role: Role,
    path: PathBuf,
    grant: Pin,
    response: Response,
    stdout: Pin,
    stderr: Pin,
    exit: Pin,
    archive: Option<verify::Anchor>,
}

impl Outcome {
    fn audit(&self, journal: &Journal) -> Result<Value> {
        let dir = &self.path;
        let mut names = vec![
            "grant.json",
            "report.json",
            "stdout.json",
            "stderr.txt",
            "exit.json",
        ];
        if let Some(anchor) = &self.archive {
            names.push(&anchor.directory);
        }
        exact(dir, names)?;
        self.grant.load(&dir.join("grant.json"), MIB)?;
        self.response.report.load(&dir.join("report.json"), MIB)?;
        self.stdout.load(&dir.join("stdout.json"), PIPE_LIMIT)?;
        self.stderr.load(&dir.join("stderr.txt"), MIB)?;
        self.exit.load(&dir.join("exit.json"), MIB)?;
        let evidence = match (self.role, &self.archive) {
            (Role::Direct, Some(anchor)) => {
                verify::archive(dir, anchor, self.pid, &verify::link(journal)?)?
            }
            (Role::Restore, None) => Value::Null,
            _ => return Err("unexpected archive".into()),
        };
        Ok(
            json!({"role":self.role,"pid":self.pid,"grant":self.grant,"response":self.response,
            "stdout":self.stdout,"stderr":self.stderr,"exit":self.exit,"archive":evidence}),
        )
    }
}

fn dispatch(
    child: &mut Child,
    journal: &Journal,
    session: &Session,
    role: Role,
    prior_pid: Option<u32>,
) -> Result<(Grant, Pin)> {
    let pid = child.id();
    if Some(pid) == prior_pid {
        return Err("reused PID".into());
    }
    let grant = Grant {
        session: session.clone(),
        role,
        pid,
        issued: now()?,
        prior: journal.entries().to_vec(),
    };
    grant.validate(&session.run, role, session.supervisor, pid, now()?)?;
    let pin = store(
        &session.root.join(role.key()).join("grant.json"),
        &encode(&grant)?,
    )?;
    let packet = encode(&Request {
        run: session.run.clone(),
        grant: pin.clone(),
    })?;
    if packet.len() as u64 > PIPE_LIMIT {
        return Err("dispatch size".into());
    }
    child
        .stdin
        .take()
        .ok_or("dispatch pipe")?
        .write_all(&packet)
        .map_err(err)?;
    Ok((grant, pin))
}

fn launch(
    session: &Session,
    journal: &mut Journal,
    role: Role,
    prior_pid: Option<u32>,
) -> Result<Outcome> {
    journal.check()?;
    let root = &session.root;
    let name = role.key();
    let dir = root.join(name);
    exact(&dir, [] as [&str; 0])?;
    let at = now()?;
    let deadline = session.deadline()?;
    let (exe, raw) = plan::executable()?;
    if Pin::of(&raw) != session.executable {
        return Err("worker executable".into());
    }
    let intent = json!({"run":session.run,"role":role,"arguments":[name],"executable":exe,
        "supervisor":session.supervisor,"registration":journal.registration(),"at":at,"deadline":deadline,
        "before":measure(root)?,"available_bytes":space(root)?,"cap":LIMIT,
        "scope":journal::schedule(role),"uncertain":"entire plan including ordinary lookahead"});
    journal.record(&format!("{name}-intent"), &intent)?;
    let reserve = if role == Role::Direct { 600 } else { 180 };
    if now()?.monotonic_ns.saturating_add(reserve * 1_000_000_000) >= deadline {
        return Err("insufficient worker budget".into());
    }
    let stderr_path = dir.join("stderr.txt");
    let stderr = storage::create(&stderr_path)?;
    sync(&dir)?;
    let mut child = Command::new(exe)
        .arg(name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .map_err(err)?;
    let pid = child.id();
    let authorization = dispatch(&mut child, journal, session, role, prior_pid);
    let running = match &authorization {
        Ok(_) => monitor(&mut child, root, deadline),
        Err(reason) => Err(reason.clone()),
    };
    let reaped = finish(&mut child, running);
    let at_end = now()?;
    let status = reaped.status.as_ref().ok();
    let exit = json!({"pid":pid,"supervisor":session.supervisor,"role":role,"at":at_end,
        "elapsed_ns":at_end.monotonic_ns-at.monotonic_ns,"reaped":status.is_some(),
        "code":status.and_then(ExitStatus::code),"signal":status.and_then(ExitStatusExt::signal),
        "reason":reaped.reason,"kill_error":reaped.kill_error,"wait_error":reaped.status.as_ref().err()});
    let exit_pin = store(&dir.join("exit.json"), &encode(&exit)?)?;
    sync(&stderr_path)?;
    let status = reaped.status?;
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .ok_or("response pipe")?
        .take(PIPE_LIMIT + 1)
        .read_to_end(&mut output)
        .map_err(err)?;
    let stdout = store(&dir.join("stdout.json"), &output)?;
    if !status.success() || reaped.reason.is_some() {
        return Err(format!("worker halted {exit}"));
    }
    let stderr = Pin::of(&storage::read(&stderr_path, MIB)?);
    let (grant, grant_pin) = authorization?;
    let response = Response::parse(&output, &grant, at_end)?;
    let proof = response.report.load(&dir.join("report.json"), MIB)?;
    journal.accept(role, pid, decode(&proof)?)?;
    if journal.value(&format!("{name}-open"))? != grant.claim(&grant_pin) {
        return Err("different worker claim".into());
    }
    let comparison = format!("{name}-comparison");
    verify::comparison(&journal.value(&comparison)?)?;
    let close = journal.value(&format!("{name}-close"))?;
    let archive: Option<verify::Anchor> =
        serde_json::from_value(close["archive"].clone()).map_err(err)?;
    if close
        != json!({"archive":archive,"comparison":journal.receipt(&comparison)?,"usage":response.usage})
    {
        return Err("worker closing evidence".into());
    }
    let outcome = Outcome {
        role,
        pid,
        path: dir,
        grant: grant_pin,
        response,
        stdout,
        stderr,
        exit: exit_pin,
        archive,
    };
    let audit = outcome.audit(journal)?;
    journal.record(&format!("{name}-exit"), &audit)?;
    journal.check()?;
    measure(root)?;
    Ok(outcome)
}

fn execute(root: &Path, run: String, began: Clock) -> Result<Value> {
    let supervisor = std::process::id();
    let log = root.join("supervisor");
    mkdir(&log)?;
    let begin = json!({"at":began,"pid":supervisor,"parent_pid":ppid()?,"args":env::args().collect::<Vec<_>>(),
        "run":run,"role":Role::Supervisor,"usage":usage(),"root":root,"limit_bytes":LIMIT});
    let start = store(&log.join("intent.json"), &encode(&begin)?)?;
    space(root)?;
    for dir in ["originals", "receipts", "direct", "restore"] {
        mkdir(&root.join(dir))?;
    }
    let (_, raw) = plan::executable()?;
    let executable = store(&log.join("cohort-action.bin"), &raw)?;
    let session = Session {
        root: root.to_owned(),
        run,
        supervisor,
        began,
        executable,
    };
    let (_, registration) = session.registration()?;
    let mut journal = Journal::start(session.clone());
    journal.record("registration", &registration)?;
    let direct = launch(&session, &mut journal, Role::Direct, None)?;
    if session.registration()?.1 != registration {
        return Err("registration changed".into());
    }
    let restored = launch(&session, &mut journal, Role::Restore, Some(direct.pid))?;
    let matched = verify::compare(
        &journal.value("direct-comparison")?,
        &journal.value("restore-comparison")?,
    )?;
    for worker in [&direct, &restored] {
        if worker.audit(&journal)? != journal.value(&format!("{}-exit", worker.role.key()))? {
            return Err("worker files changed".into());
        }
    }
    if usage() != Usage::default() || session.registration()?.1 != registration {
        return Err("supervisor usage or registration".into());
    }
    let steps = |label: &str| {
        journal.value(label)?["cumulative"]["gradient_steps"]
            .as_u64()
            .ok_or_else(|| "missing gradient counter".to_owned())
    };
    let parent_updates = steps("phase-fit")?;
    let head_updates = steps("phase-update")?
        .checked_sub(steps("phase-replay")?)
        .ok_or("gradient counter reversed")?;
    if parent_updates != 1
        || head_updates != 1
        || journal.count(Role::Direct, "permit") != 1
        || journal.count(Role::Direct, "update") != 1
    {
        return Err("permit or gradient counts".into());
    }
    let result = json!({"id":FORMAT,"purpose":cohort::SOFTWARE,"evidence":root,"run":session.run,
        "registration_receipt":journal.registration(),"registration_sha":hash(&registration)?,
        "sources_digest":registration["sources_digest"],"executable":session.executable,
        "supervisor":{"pid":supervisor,"usage":usage()},"children_reaped_zero":2,
        "direct":{"pid":direct.pid,"usage":direct.response.usage,"permits":journal.count(Role::Direct,"permit"),
            "consumed":journal.count(Role::Direct,"update"),"parent_updates":parent_updates,"head_updates":head_updates},
        "restore":{"pid":restored.pid,"usage":restored.response.usage,"permits":journal.count(Role::Restore,"permit"),
            "consumed":journal.count(Role::Restore,"update")},
        "comparison":matched,"retained_before_final":measure(root)?,"entries_before_final":journal.entries().len(),
        "cap":LIMIT,"completed":now()?,"scoring":0,"experience_credit":0,"qualification":"NOT_QUALIFIED",
        "subjective_experience_verdict":"not_determined","research":false,"birth":false,"live":false});
    let receipt = journal.record("complete", &result)?;
    journal.check()?;
    exact(
        root,
        ["supervisor", "originals", "receipts", "direct", "restore"],
    )?;
    exact(&log, ["intent.json", "cohort-action.bin"])?;
    start.load(&log.join("intent.json"), MIB)?;
    session
        .executable
        .load(&log.join("cohort-action.bin"), plan::EXE_LIMIT)?;
    let summary =
        json!({"final_receipt":receipt,"result":result,"retained":measure(root)?,"end":now()?});
    encode(&summary)?;
    journal.guard()?;
    Ok(summary)
}

pub(super) fn supervise() -> Result<Value> {
    let began = now()?;
    let tmp = plan::tmp()?;
    let mut random = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut random))
        .map_err(err)?;
    let run = sha(&random)[7..39].to_string();
    let root = tmp.join(format!("cohort-action-{run}"));
    mkdir(&root)?;
    eprintln!("evidence={}", root.display());
    execute(&root,run,began).inspect_err(|reason|{
        let failure=json!({"at":now().ok(),"error":reason,"confirmed":usage(),
            "policy":"retain first failure and charge all unknown usage to the full schedule, no resume or replacement"});
        if let Err(error)=encode(&failure).and_then(|raw|store(&root.join("halt.json"),&raw)) {
            eprintln!("failure record unavailable ({error})");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Grant) {
        let (dir, session) = super::super::tests::session();
        let grant = Grant {
            pid: session.supervisor + 1,
            session,
            role: Role::Direct,
            issued: now().unwrap(),
            prior: vec![],
        };
        (dir, grant)
    }

    #[test]
    fn reject_cross_run_foreign_process_wrong_turn_and_expired_dispatch() {
        let (_dir, grant) = fixture();
        let run = &grant.session.run;
        let parent = grant.session.supervisor;
        let pid = grant.pid;
        let at = now().unwrap();
        grant.validate(run, Role::Direct, parent, pid, at).unwrap();
        for (id, role, ppid, child) in [
            ("123", Role::Direct, parent, pid),
            (run.as_str(), Role::Restore, parent, pid),
            (run.as_str(), Role::Direct, parent + 1, pid),
            (run.as_str(), Role::Direct, parent, pid + 1),
        ] {
            assert_eq!(
                grant.validate(id, role, ppid, child, at).unwrap_err(),
                "wrong process reservation"
            );
        }
        for mono in [
            grant.issued.monotonic_ns - 1,
            grant.session.deadline().unwrap() - CHILD_MARGIN,
        ] {
            let expired = Clock {
                monotonic_ns: mono,
                ..at
            };
            assert_eq!(
                grant
                    .validate(run, Role::Direct, parent, pid, expired)
                    .unwrap_err(),
                "expired or future command"
            );
        }
    }

    #[test]
    fn supervisor_accepts_one_complete_matching_reply_only() {
        let (_dir, grant) = fixture();
        let response = Response {
            pid: grant.pid,
            parent: grant.session.supervisor,
            role: grant.role,
            run: grant.session.run.clone(),
            grant: Pin::of(&encode(&grant).unwrap()),
            report: Pin::of(b"[]"),
            usage: json!(journal::direct_usage()),
            finished: now().unwrap(),
        };
        let mut raw = encode(&response).unwrap();
        let at = now().unwrap();
        Response::parse(&raw, &grant, at).unwrap();
        assert!(Response::parse(&raw[..raw.len() - 1], &grant, at).is_err());
        raw.extend_from_within(..);
        assert!(Response::parse(&raw, &grant, at).is_err());
        assert_eq!(
            Response::parse(&vec![0; PIPE_LIMIT as usize + 1], &grant, at).unwrap_err(),
            "response size"
        );
        for i in 0..8 {
            let mut forged = json!(response);
            match i {
                0 => forged["usage"]["issued"] = json!(0),
                1 => forged["pid"] = json!(0),
                2 => forged["parent"] = json!(0),
                3 => forged["role"] = json!("restore"),
                4 => forged["run"] = json!("0".repeat(32)),
                5 => forged["grant"]["sha256"] = json!(sha(b"different")),
                6 => forged["finished"]["monotonic_ns"] = json!(at.monotonic_ns + 1),
                _ => forged["unknown"] = json!(true),
            }
            assert!(Response::parse(&encode(&forged).unwrap(), &grant, at).is_err());
        }
    }

    // Run only this synthetic test in a fresh test process. Require an
    // acknowledgement naming the actual PID, then exercise the real stop
    // and reap logic on the blocked child. No verification entry point.
    #[test]
    fn timed_out_worker_is_stopped_and_reaped() {
        use std::{
            io::{BufRead, BufReader},
            sync::mpsc,
        };
        const KEY: &str = "EMO_TEST_ACTION_STALLED_WORKER_PPID";
        if env::var(KEY).ok() == Some(ppid().unwrap().to_string()) {
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "\nsynthetic-ready-{}", std::process::id()).unwrap();
            stdout.flush().unwrap();
            let mut stop = [0u8; 1];
            let _ = std::io::stdin().read_exact(&mut stop);
            return;
        }
        let (_dir, session) = super::super::tests::session();
        let name = concat!(module_path!(), "::timed_out_worker_is_stopped_and_reaped")
            .split_once("::")
            .unwrap()
            .1;
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(KEY, std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let marker = format!("synthetic-ready-{}", child.id());
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let ready = BufReader::new(out)
                .lines()
                .take(20)
                .any(|line| line.is_ok_and(|s| s == marker));
            let _ = tx.send(ready);
        });
        let ack = rx.recv_timeout(Duration::from_secs(10));
        let result = monitor(&mut child, &session.root, 0);
        let stopped = finish(&mut child, result);
        reader.join().unwrap();
        assert_eq!(ack, Ok(true));
        assert_eq!(stopped.reason.as_deref(), Some("worker deadline"));
        assert_eq!(stopped.kill_error, None);
        let status = stopped.status.unwrap();
        assert_eq!(status.signal(), Some(9));
        assert_eq!(child.try_wait().unwrap(), Some(status));
    }
}
