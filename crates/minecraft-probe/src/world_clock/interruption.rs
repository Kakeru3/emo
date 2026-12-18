//! A rejection is an immutable result too. Preserve the earliest reported
//! error independently and replay what actually closed, even when a later
//! boot has already modified the live world.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fault {
    pub at: Stamp,
    pub cause: String,
    pub stage: String,
    pub cursor: Option<Cursor>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    boot: String,
    stage_actor: bool,
    stopping: bool,
    datagrams: usize,
    lines: usize,
    receipts: usize,
    verified_cuts: usize,
    permit: Option<Stamp>,
    actor_pid: Option<u32>,
    server_pid: u32,
    checked: Option<u64>,
    log_bytes: (usize, usize),
}

fn message(e: &eyre::Report) -> String {
    format!("{e:#}").chars().take(2048).collect()
}

pub fn halt(
    root: &Path,
    plan: &Plan,
    e: &eyre::Report,
    actor: Option<&reception::Arrival>,
    datagrams: usize,
    stopping: bool,
    server_pid: u32,
) -> Result<()> {
    let at = Stamp::now()?;
    let cursor = Cursor {
        boot: plan.boot.clone(),
        stage_actor: actor.is_some(),
        stopping,
        datagrams,
        server_pid,
        lines: actor.map_or(0, |a| a.lines),
        receipts: actor.map_or(0, |a| a.received),
        verified_cuts: actor.map_or(0, |a| a.verified),
        permit: actor.map(|a| a.permit),
        actor_pid: actor.map(|a| a.pid),
        checked: actor.and_then(|a| a.checked),
        log_bytes: actor.map_or((0, 0), |a| a.log_bytes),
    };
    write_new(
        &root.join("first-fault.json"),
        &Fault {
            at,
            cause: message(e),
            stage: plan.case.clone(),
            cursor: Some(cursor),
        },
    )
}

pub fn bounded_log(path: &Path) -> Value {
    if !path.exists() {
        return Value::Null;
    }
    match path.symlink_metadata() {
        Ok(m) if m.len() > 65536 => json!({"oversized_log_bytes":m.len()}),
        _ => match text(path) {
            Ok(s) => json!(s),
            Err(e) => json!({"unreadable":message(&e)}),
        },
    }
}

fn interval(start: Stamp, launch: Stamp, exit: Option<Stamp>, verify: Option<Stamp>) -> Result<()> {
    range(start, launch, 3_600_000).wrap_err("stage after launch")?;
    if let Some(at) = exit {
        range(launch, at, 240000).wrap_err("boot exit before launch")?;
        if let Some(v) = verify {
            range(at, v, 3_600_000).wrap_err("verification before boot exit")?;
        }
    } else {
        ensure!(verify.is_none(), "verification without exit");
    }
    Ok(())
}
pub fn stage(root: &Path, name: &str) -> Result<()> {
    append(&root.join("stages.jsonl"), &(name, Stamp::now()?))
}

pub fn stages(root: &Path, r: &Registration, count: usize) -> Result<(String, Stamp)> {
    let stages: Vec<(String, Stamp)> = rows(&root.join("stages.jsonl"))?;
    let order = ["build", "A", "verify_A", "B", "verify_B", "C", "verify_C"];
    ensure!(count <= 3, "unregistered completion count");
    let min = count * 2 + 1;
    ensure!(
        (min..=order.len().min(count * 2 + 3)).contains(&stages.len()),
        "stage count"
    );
    let mut previous = r.at;
    for ((stage, at), expected) in stages.iter().zip(order) {
        ensure!(stage == expected, "stage order");
        range(previous, *at, 3_600_000)?;
        previous = *at;
    }
    for (i, plan) in r.plans.iter().enumerate() {
        let dir = root.join(&plan.case);
        ensure!(
            dir.join("confirmed.json").try_exists()? == (i < count)
                && (i <= count || !dir.try_exists()?),
            "unregistered completion"
        );
        let begin = stages.get(i * 2 + 1).map(|s| s.1);
        let verify = stages.get(i * 2 + 2).map(|s| s.1);
        if dir.exists() {
            ensure!(begin.is_some(), "boot without starting stage");
        }
        let server = dir.join("server.json");
        let boot = dir.join("boot.json");
        if server.exists() {
            let (launch, image): (Stamp, runtime::Image) = read(&server)?;
            let exit = if boot.exists() {
                let b: runtime::Boot = read(&boot)?;
                ensure!(
                    b.plan == *plan && launch == b.launch && b.server.binding == image.binding,
                    "stage boot image"
                );
                Some(b.exit)
            } else {
                None
            };
            interval(
                begin.ok_or_else(|| eyre!("missing start stage"))?,
                launch,
                exit,
                verify,
            )?;
        } else {
            ensure!(
                verify.is_none() && !boot.exists(),
                "verification without startup"
            );
        }
    }
    stages.last().cloned().ok_or_else(|| eyre!("missing stage"))
}

pub fn save(root: &Path, e: &eyre::Report) -> Result<()> {
    let stages: Vec<(String, Stamp)> = rows(&root.join("stages.jsonl"))?;
    let last = stages.last().ok_or_else(|| eyre!("no stage"))?;
    write_new(
        &root.join("first-fault.json"),
        &Fault {
            at: Stamp::now()?,
            stage: last.0.clone(),
            cause: message(e),
            cursor: None,
        },
    )
}

/// Read at most the registered bound even when a growing file was stopped
/// mid-row. The true file length and the first rejected line remain visible.
struct Log {
    bytes: u64,
    prefix: Vec<u8>,
}
impl Log {
    fn open(file: &Path) -> Result<Self> {
        let meta = file.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "invalid partial journal"
        );
        let mut prefix = vec![];
        File::open(file)?.take(MAX).read_to_end(&mut prefix)?;
        Ok(Self {
            bytes: meta.len(),
            prefix,
        })
    }
    fn lines(&self) -> impl Iterator<Item = &[u8]> {
        self.prefix.split_inclusive(|b| *b == b'\n')
    }
    fn overflow(&self) -> bool {
        self.bytes > MAX
    }
}
fn row<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    ensure!(bytes.ends_with(b"\n"), "partial line");
    Ok(unique::decode(bytes)?)
}
fn refused(line: usize, bytes: &[u8], e: &eyre::Report) -> Value {
    json!({"line":line,"sha256":hash(bytes),"reason":message(e)})
}

fn prefix(
    dir: &Path,
    plan: &Plan,
    prior: Option<&save::Restore>,
    cursor: Option<&Cursor>,
    detected: Stamp,
) -> Result<(Value, Option<native::Ledger>)> {
    let file = dir.join("observer.jsonl");
    if !file.exists() {
        return Ok((Value::Null, None));
    }
    ensure!(plan.measured(), "native evidence in control");
    let (launch, image): (Stamp, runtime::Image) = read(&dir.join("server.json"))?;
    ensure!(
        image.socket.is_some()
            && image.binding == sha(&(&plan.boot, &image.process, image.file, image.socket))?
            && cursor.is_none_or(|c| c.server_pid == image.process.pid),
        "observer binding"
    );
    let log = Log::open(&file)?;
    let mut stream = vec![];
    let mut malformed = Value::Null;
    for (i, bytes) in log.lines().enumerate() {
        let decode = || -> Result<native::Datagram> {
            ensure!(i < 4096 && bytes.len() <= 32768, "observer bound");
            let d: native::Datagram = row(bytes)?;
            if cursor.is_none_or(|c| i < c.datagrams) {
                ensure!(d.at <= detected.ms, "observer receipt after detection");
            }
            Ok(d)
        };
        match decode() {
            Ok(d) => stream.push(d),
            Err(e) => {
                malformed = refused(i + 1, bytes, &e);
                break;
            }
        }
    }
    let limit = cursor.map_or(stream.len(), |c| c.datagrams);
    let mut high = stream.len().min(limit);
    let parse = |n| {
        if cursor.is_some_and(|c| !c.stopping) {
            native::decode(&stream[..n], &image.process, launch.ms, prior, false)
        } else {
            native::partial(&stream[..n], &image.process, launch.ms, prior)
        }
    };
    let mut low = 0;
    let mut last = None;
    // The ticker emits startup as an indivisible first frame. Find the
    // longest valid stream ending no later than the detection boundary.
    while low < high {
        let mid = (low + high).div_ceil(2);
        match parse(mid) {
            Ok(l) => {
                last = Some(l);
                low = mid;
            }
            Err(_) => high = mid - 1,
        }
    }
    let contradiction = if low < stream.len().min(limit) {
        parse(low + 1)
            .err()
            .map(|e| json!({"line":low+1,"reason":message(&e)}))
    } else {
        None
    };
    let closure = || -> Result<()> {
        ensure!(
            cursor.is_none_or(|c| c.stopping),
            "closure predates planned stop"
        );
        ensure!(!log.overflow(), "observer size exceeds 16 MiB");
        ensure!(malformed.is_null(), "malformed observer tail");
        ensure!(stream.len() == limit, "observation changed during recovery");
        ensure!(
            !dir.join("observer-rejected.bin").exists(),
            "observer datagram refused"
        );
        native::decode(&stream, &image.process, launch.ms, prior, true)?;
        same(&dir.join("eof.json"), &image.binding).wrap_err("missing or wrong observer EOF")?;
        Ok(())
    };
    let error = closure().err().map(|e| message(&e));
    let closed = error.is_none();
    let through = low
        .checked_sub(1)
        .and_then(|i| unique::decode::<native::Frame>(stream[i].body.as_bytes()).ok())
        .map(|f| f.through);
    let refused = dir.join("observer-rejected.bin");
    let rejected = if refused.exists() {
        json!({"bytes":refused.metadata()?.len(),"sha256":digest(&refused)?})
    } else {
        Value::Null
    };
    let summary = json!({
        "refused_datagram":rejected,
        "closed":closed,"closure_refusal":error,"through_datagram":low,"through_event":through,
        "bytes":log.bytes,"oversized":log.overflow(),"complete_rows":stream.len(),
        "recovery_rows":stream.len().saturating_sub(limit),"malformed":malformed,"next_refusal":contradiction,
        "ticks":last.as_ref().map(|l|l.ticks),
        "age":last.as_ref().filter(|_|closed).map(|l|l.age)
    });
    Ok((summary, last))
}

pub(super) fn parse_actor(
    dir: &Path,
    plan: &Plan,
    cursor: Option<&Cursor>,
    ledger: Option<&native::Ledger>,
    detected: Stamp,
) -> Result<Value> {
    let journal = reception::journal(dir);
    let (permit, pid) = if let Some(c) = cursor {
        if !c.stage_actor {
            return Ok(json!({"missing":"actor was not authorized"}));
        }
        (
            c.permit.ok_or_else(|| eyre!("missing permit"))?,
            c.actor_pid.ok_or_else(|| eyre!("missing actor"))?,
        )
    } else {
        let b: runtime::Boot = read(&dir.join("boot.json"))?;
        (b.permit, b.actor.process.pid)
    };
    let stopped = reception::fault(dir);
    let abort = || -> Result<Option<own::Aborted>> {
        if !stopped.exists() {
            return Ok(None);
        }
        let a: own::Aborted = read(&stopped)?;
        range(permit, a.at, 240000)?;
        ensure!(
            a.pid == pid && !a.cause.is_empty() && a.through <= 4096 && a.published <= a.through,
            "inconsistent aborted actor"
        );
        Ok(Some(a))
    };
    let (aborted, abort_error) = match abort() {
        Ok(a) => (a, None),
        Err(e) => (None, Some(message(&e))),
    };
    let receipt_limit = cursor
        .map_or(4096, |c| c.receipts)
        .min(aborted.as_ref().map_or(4096, |a| a.through as usize));
    let receipts = if journal.exists() {
        Some(Log::open(&journal)?)
    } else {
        None
    };
    let mut guard = own::Guard::default();
    let mut accepted = vec![];
    let mut raw_refusal = Value::Null;
    let mut last_time = None;
    let mut last_digest = None;
    let mut extra = 0;
    let mut actor_refusal = Value::Null;
    if let Some(log) = &receipts {
        for (i, line) in log.lines().enumerate() {
            if i >= 4096 || line.len() > 65536 {
                raw_refusal = refused(i + 1, line, &eyre!("receipt limit"));
                break;
            }
            let get = || -> Result<own::Rx> {
                let rx: own::Rx = row(line)?;
                range(permit, rx.at, 18000)?;
                if i < receipt_limit {
                    range(rx.at, detected, 3_600_000).wrap_err("receipt after detection")?;
                }
                Ok(rx)
            };
            let result = get().and_then(|rx| {
                guard.receive(&rx)?;
                if let Some(l) = ledger {
                    reception::witness(&guard, l, false)?;
                }
                Ok(rx)
            });
            match result {
                Err(e) => {
                    raw_refusal = refused(i + 1, line, &e);
                    break;
                }
                Ok(rx) if i < receipt_limit => {
                    last_time = guard.times.last().copied();
                    last_digest = Some(hash(line));
                    accepted.push(rx);
                }
                Ok(_) => extra += 1,
            }
            if let Some(a) = &aborted
                && let Some(cut) = &a.rejected_cut
                && let Some(spawned) = a.spawned
                && guard.seq == a.through
            {
                let checked = guard.cut(
                    cut,
                    spawned,
                    if a.published == 0 { 1 } else { 2 },
                    a.published,
                );
                actor_refusal =
                    json!({"cut":cut.index,"refusal":checked.err().map(|e|message(&e))});
            }
        }
    }
    let mark_file = dir.join("arrivals.jsonl");
    let mut arrivals = vec![];
    let mut mark_error = Value::Null;
    if mark_file.exists() {
        for (i, bytes) in Log::open(&mark_file)?.lines().enumerate() {
            let decode = || -> Result<(Stamp, String)> {
                ensure!(i < 3 && bytes.len() <= 1024, "arrival count or length");
                let mark: (Stamp, String) = row(bytes)?;
                if cursor.is_none_or(|c| i + 1 < c.lines) {
                    range(mark.0, detected, 3_600_000).wrap_err("arrival after detection")?;
                }
                Ok(mark)
            };
            match decode() {
                Ok(m) => arrivals.push(m),
                Err(e) => {
                    mark_error = refused(i + 1, bytes, &e);
                    break;
                }
            }
        }
    }
    let trace = Log::open(&dir.join("actor.jsonl"))?;
    let mut pages = vec![];
    let mut ingested = vec![];
    let mut valid = vec![];
    let mut bad_page = Value::Null;
    let lines = cursor.map_or(4, |c| c.lines);
    let mut later = 0;
    for (i, line) in trace.lines().enumerate() {
        if i >= lines && line.ends_with(b"\n") {
            later += 1;
            continue;
        }
        let mut verify = || -> Result<Vec<reception::Point>> {
            ensure!(line.ends_with(b"\n"), "incomplete actor output");
            if i == 0 {
                reception::status(std::str::from_utf8(line)?)?;
                return Ok(vec![]);
            }
            ensure!(i <= 3, "extra actor page");
            let (at, digest) = arrivals
                .get(i - 1)
                .ok_or_else(|| eyre!("unrecorded page"))?;
            ensure!(digest == &hash(line), "arrival digest");
            ingested.push(*at);
            pages.push(row(line)?);
            let points = reception::inspect(&pages, &ingested, pid, permit, None, ledger)?;
            let observed = pages.iter().flat_map(|p| &p.records);
            ensure!(
                observed.clone().eq(accepted.iter().take(observed.count())),
                "journal differs or earlier refusal"
            );
            Ok(points)
        };
        match verify() {
            Ok(points) => valid = points,
            Err(e) => {
                bad_page = refused(i + 1, line, &e);
                break;
            }
        }
    }
    valid.truncate(cursor.map_or(2, |c| c.verified_cuts));
    let terminal = || -> Result<()> {
        if let Some(l) = ledger
            && l.leave != 0
            && pages.len() == 3
            && bad_page.is_null()
        {
            let mut known = own::Guard::default();
            for receipt in &accepted {
                known.receive(receipt)?;
            }
            reception::witness(&known, l, true)?;
            ensure!(
                accepted.iter().eq(pages.iter().flat_map(|p| &p.records)),
                "terminal receipt tail"
            );
        }
        Ok(())
    };
    let exit_file = dir.join("actor-exit.json");
    let observe_exit = || -> Result<Option<reception::Exit>> {
        if !exit_file.exists() {
            return Ok(None);
        }
        let exit: reception::Exit = read(&exit_file)?;
        ensure!(exit.pid == pid, "different exit PID");
        range(permit, exit.at, 3_600_000)?;
        range(exit.at, detected, 3_600_000).wrap_err("actor exit after detection")?;
        Ok(Some(exit))
    };
    let (exit, exit_error) = match observe_exit() {
        Ok(exit) => (exit, None),
        Err(e) => (None, Some(message(&e))),
    };
    let precheck = || -> Result<()> {
        if let Some(c) = cursor
            && c.checked.is_none()
        {
            let before = |name: &str, n: usize| -> Result<String> {
                if n == 0 {
                    return Ok(String::new());
                }
                let log = Log::open(&dir.join(name))?;
                let bytes = log
                    .prefix
                    .get(..n)
                    .ok_or_else(|| eyre!("missing {name} prefix"))?;
                Ok(std::str::from_utf8(bytes)?.to_owned())
            };
            reception::present(
                pages.len(),
                ledger,
                exit,
                &before("server.log", c.log_bytes.0)?,
                &before("actor.log", c.log_bytes.1)?,
            )?;
        }
        Ok(())
    };
    let deadline = reception::deadline(
        permit,
        ingested.first().copied(),
        exit.map_or(detected, |e| e.at),
    );
    let last=valid.last().map(|point|json!({
        "source_boot":plan.source,"source_seq":point.cut.index,"time_packet":point.packet,
        "game_time":point.cut.game_time,"watermark":point.cut.watermark,"ingested":point.ingested,
        "generated":point.generated
    }));
    Ok(json!({
        "pid":pid,"authorized":permit,"receipt_tail":accepted.last().map(|r|(r.seq,r.at)),
        "last_time_receipt":last_time,"receipt_tail_sha256":last_digest,
        "last_verified_cut":last,"next_receipt_refusal":raw_refusal,"next_page_refusal":bad_page,
        "unverified_journal_rows":extra,"later_stdout_lines":later,
        "journal_bytes":receipts.as_ref().map(|l|l.bytes),"stdout_bytes":trace.bytes,
        "journal_oversized":receipts.as_ref().is_some_and(Log::overflow),
        "stdout_oversized":trace.overflow(),"arrivals":arrivals,"abort":aborted,
        "terminal_refusal":terminal().err().map(|e|message(&e)),
        "identity_refusal":precheck().err().map(|e|message(&e)),
        "deadline_refusal":deadline.err().map(|e|message(&e)),"observed_exit":exit,"exit_error":exit_error,
        "unfinished_abort":bounded_log(&dir.join("actor/aborted.tmp")),
        "abort_error":abort_error,"arrival_error":mark_error,
        "over_limit":bounded_log(&dir.join("actor/over-limit.json")),
        "rejected_cut":actor_refusal,"queue_after_terminal":"unknown"
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reaped {
    role: String,
    pid: u32,
    code: Option<i32>,
    success: bool,
}

pub(super) fn recovery(dir: &Path, c: Option<&Cursor>) -> Result<Value> {
    let mut expected = BTreeMap::new();
    let server = dir.join("server.json");
    if server.exists() {
        let (_, image): (Stamp, runtime::Image) = read(&server)?;
        ensure!(
            c.is_none_or(|c| c.server_pid == image.process.pid),
            "different server at refusal"
        );
        expected.insert("server", image.process.pid);
    } else if let Some(c) = c {
        expected.insert("server", c.server_pid);
    }
    let waiting = dir.join("waiting.json");
    if waiting.exists() {
        let (_, actor, _): (Stamp, runtime::Image, Sockets) = read(&waiting)?;
        ensure!(
            c.and_then(|c| c.actor_pid)
                .is_none_or(|pid| pid == actor.process.pid),
            "different actor at refusal"
        );
        expected.insert("actor", actor.process.pid);
    } else if let Some(pid) = c.and_then(|c| c.actor_pid) {
        expected.insert("actor", pid);
    }
    let file = dir.join("reaped.jsonl");
    let mut seen = vec![];
    if file.exists() {
        ensure!(file.metadata()?.len() <= 65536, "oversized recovery log");
        for record in rows::<Reaped>(&file)? {
            ensure!(
                expected.remove(record.role.as_str()) == Some(record.pid)
                    && record.success == (record.code == Some(0)),
                "unmatched child or exit status"
            );
            if record.role == "actor" && dir.join("actor-exit.json").exists() {
                let at: reception::Exit = read(&dir.join("actor-exit.json"))?;
                ensure!(
                    at.pid == record.pid && at.code == record.code,
                    "conflicting actor exit"
                );
            }
            seen.push((record.role, record.pid, record.code));
        }
    }
    Ok(json!({"matched":seen,"missing":expected}))
}

// A contradictory or incomplete archive cannot establish a terminal point.
// Its failure status and original bytes must still survive the independent
// digest and readback path.
pub fn report(root: &Path, r: &Registration, count: usize) -> Value {
    reconstruct(root, r, count).unwrap_or_else(|e| {
        json!({"unreadable":message(&e), "first_record":bounded_log(&root.join("first-fault.json")),
            "unqualified":r.plans.get(count).map(|p|&p.case),"last_confirmed":null})
    })
}

pub fn reconstruct(root: &Path, r: &Registration, count: usize) -> Result<Value> {
    let fault: Fault = read(&root.join("first-fault.json"))?;
    let (last, at) = stages(root, r, count)?;
    range(at, fault.at, 3_600_000)?;
    ensure!(
        last == fault.stage && !fault.cause.is_empty() && count < 3,
        "fault absent or inconsistent"
    );
    let mut completed = vec![];
    for p in &r.plans[..count] {
        let c = audit::load(root, p, false)?;
        same(&root.join(&p.case).join("confirmed.json"), &sha(&c)?)?;
        completed.push(c);
    }
    let confirmed = if count == 0 {
        Value::Null
    } else {
        let build = read(&root.join("build.json"))?;
        let proven = verified(root, r, &build, &completed, false)?;
        let point = &proven["evidence"]["worlds"][count - 1];
        json!({"boot":point["plan"]["boot"],"final_age":point["native"]["interval"]["z"],"last_sample":point["samples"][1]["cut"]["game_time"]})
    };
    let p = &r.plans[count];
    let dir = root.join(&p.case);
    let cursor = fault.cursor.as_ref();
    if dir.join("server.json").exists() {
        let (launch, _): (Stamp, runtime::Image) = read(&dir.join("server.json"))?;
        range(launch, fault.at, 3_600_000).wrap_err("server launch after detection")?;
    }
    if dir.join("boot.json").exists() {
        let b: runtime::Boot = read(&dir.join("boot.json"))?;
        range(b.exit, fault.at, 3_600_000).wrap_err("server exit after detection")?;
    }
    if let Some(c) = cursor {
        ensure!(
            c.boot == p.boot && p.case == fault.stage,
            "wrong refusal boot"
        );
        if let Some(permit) = c.permit {
            range(permit, fault.at, 240000)?;
        }
        if let Some(checked) = c.checked {
            ensure!(checked <= fault.at.ms, "identity check after detection");
            let snapshot: Sockets = read(&dir.join("checked.json"))?;
            ensure!(snapshot.stamp_ms == checked, "identity snapshot");
        }
    }
    let (partial, ledger) = prefix(&dir, p, completed.last().map(|c| &c.save), cursor, fault.at)
        .unwrap_or_else(|e| (json!({"closed":false,"unreadable":message(&e)}), None));
    let actor = if dir.join("actor.jsonl").exists() {
        parse_actor(&dir, p, cursor, ledger.as_ref(), fault.at)
            .unwrap_or_else(|e| json!({"unreadable":message(&e)}))
    } else {
        Value::Null
    };
    let children = recovery(&dir, cursor).unwrap_or_else(|e| json!({"unreadable":message(&e)}));
    Ok(json!({
        "first":fault,"last_confirmed":confirmed,"unqualified":p.case,"prefix":partial,
        "actor":actor,"observer_recovery":bounded_log(&dir.join("recovery.jsonl")),
        "cleanup_errors":bounded_log(&dir.join("cleanup-errors.jsonl")),
        "reaped":bounded_log(&dir.join("reaped.jsonl")),"children":children
    }))
}
