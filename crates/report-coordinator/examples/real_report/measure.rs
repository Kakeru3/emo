//! The script is deliberately shared. Live calls can only supply raw
//! observations. Replay has no live handles and re-derives all decisions.
use super::*;
use audit::Delivery;
use std::{net::SocketAddr, thread::sleep, time::Instant};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    stdout: String,
    stderr: String,
    inode: u64,
    local: String,
}
fn guard(l: &Life, pid: u32) -> String {
    format!(
        "{}\n",
        json!({"event":"worker_role_verified","pid":pid,"login":l.worker,"database":"postgres",
         "leaf":l.leaf,"agent":l.agent,"branch":l.branch})
    )
}
fn address(s: &str) -> Result<SocketAddr> {
    let addr = s
        .strip_prefix("listening ")
        .and_then(|s| s.strip_suffix('\n'))
        .ok_or("missing worker endpoint")?
        .parse::<SocketAddr>()?;
    require!(
        addr.port() > 0 && s == format!("listening 127.0.0.1:{}\n", addr.port()),
        "nonlocal worker"
    );
    Ok(addr)
}
fn listener(pid: u32, addr: SocketAddr) -> Result<(u64, String)> {
    let local = format!("0100007F:{:04X}", addr.port());
    let tcp = fs::read_to_string(format!("/proc/{pid}/net/tcp"))?;
    let row = tcp
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|f| f.len() >= 10 && f[1] == local && f[3] == "0A")
        .ok_or("no loopback listener")?;
    let inode = row[9].parse::<u64>()?;
    let expected = PathBuf::from(format!("socket:[{inode}]"));
    for fd in fs::read_dir(format!("/proc/{pid}/fd"))? {
        if fs::read_link(fd?.path()).is_ok_and(|target| target == expected) {
            return Ok((inode, local));
        }
    }
    Err("listener not owned by worker".into())
}
fn start_worker(t: &mut Trial, l: &Life) -> Result<(Process, Ready)> {
    let cmd = CommandLine::new(
        t,
        "worker-rpc",
        &l.worker,
        &[
            "guarded",
            "--listen",
            "127.0.0.1:0",
            "--port",
            PORT,
            "--database",
            "postgres",
            "--login",
            &l.worker,
            "--socket",
            text(&t.path("s"))?,
            "--inputs",
            text(&l.dir.join("inputs"))?,
            "--blobs",
            text(&l.dir.join("blobs"))?,
            "--keys",
            text(&l.dir.join("keys/worker"))?,
            "--model",
            text(t.plan.path("model")?)?,
            "--llama-completion",
            text(t.plan.path("decoder")?)?,
        ],
    )?
    .worker(l.dir.join("worker"));
    let mut p = t.launch(cmd)?;
    let ready: Ready = t.event("guarded", |_| {
        let pid = p.pid();
        let live = p.live.as_mut().ok_or("missing worker")?;
        let start = Instant::now();
        loop {
            system::active()?;
            live.alive()?;
            if let Ok(stdout) = live.stdout()
                && stdout.ends_with('\n')
            {
                let stderr = live.stderr()?;
                let (inode, local) = listener(pid, address(&stdout)?)?;
                return Ok(Ready {
                    stdout,
                    stderr,
                    inode,
                    local,
                });
            }
            require!(
                start.elapsed() < Duration::from_secs(20),
                "worker startup timeout"
            );
            sleep(Duration::from_millis(10));
        }
    })?;
    let addr = address(&ready.stdout)?;
    require!(
        ready.local == format!("0100007F:{:04X}", addr.port())
            && ready.inode > 0
            && ready.stderr == guard(l, p.pid()),
        "worker authentication or endpoint"
    );
    t.no_clients()?;
    l.check_files(t)?;
    Ok((p, ready))
}
fn dispatch(t: &mut Trial, l: &Life, endpoint: &Ready) -> Result<Process> {
    let cmd = CommandLine::new(
        t,
        "report-coordinator",
        &l.publisher,
        &[
            "dispatch",
            &l.id,
            &address(&endpoint.stdout)?.to_string(),
            text(&l.dir.join("keys/coordinator"))?,
            text(&l.dir.join("blobs"))?,
        ],
    )?;
    t.launch(cmd)
}
fn send(t: &mut Trial, l: &Life, worker: &Process, endpoint: &Ready) -> Result<Delivery> {
    let issue = t.run(
        "report-coordinator",
        &l.publisher,
        &["issue", &l.id, text(&l.dir.join("inputs"))?],
    )?;
    l.status(t, &issue, 1, false)?;
    let d = dispatch(t, l, endpoint)?;
    let samples = sampling::observe(t, l, worker, &d);
    let dispatch = d.finish(t)?;
    let trace = samples?;
    l.status(t, &dispatch, 3, false)?;
    let beat = json!({"event":"coordinator_tick_while_pending","task":l.control.task_id});
    require!(
        dispatch.exit.stderr == format!("{beat}\n"),
        "expected exactly one coordinator tick"
    );
    Ok(Delivery {
        issue,
        dispatch,
        trace,
        output: String::new(),
    })
}
fn decide(t: &mut Trial, l: &Life, cmd: &str) -> Result<Report> {
    let r = t.run("report-coordinator", &l.publisher, &[cmd, &l.id])?;
    l.status(t, &r, 4, false)?;
    Ok(r)
}
fn stop(t: &mut Trial, l: &Life, p: Process, ready: &Ready) -> Result<()> {
    let done = p.finish(t)?;
    require!(
        done.exit.stdout == ready.stdout
            && done.exit.stderr
                == format!(
                    "{}{}{}",
                    ready.stderr,
                    sampling::execute_log(l),
                    sampling::INFERENCE
                ),
        "missing, extra or mismatched worker execution"
    );
    t.executes += done.exit.stderr.matches(&sampling::execute_log(l)).count();
    t.inferences += done.exit.stderr.matches(sampling::INFERENCE).count();
    l.check_files(t)?;
    t.no_clients()
}

struct Delivered {
    ready: Ready,
    record: Delivery,
    summary: Value,
    saved: Snapshot,
}
fn accept(t: &mut Trial, lives: &[Life; 2], base: &Snapshot) -> Result<Delivered> {
    let l = &lives[0];
    let (worker, ready) = start_worker(t, l)?;
    require!(t.snapshot("a-ready")? == *base, "startup changed A");
    let mut record = send(t, l, &worker, &ready)?;
    // Start the independent decision immediately. Reconstruct the wrapper
    // only afterwards. The deadline is checked against the real commit ACK.
    let decision = decide(t, l, "decide")?;
    let queue = t.cli("episode-memory", &l.receiver, &["inbox"])?;
    let offered = t.snapshot("a-offered")?;
    source::changes(base, &offered, lives, None, 4, false)?;
    record.output = audit::blob(t, l)?;
    let summary = audit::delivery(t, l, &offered, &record, Some(&decision))?;
    require!(
        queue == json!([{"id":l.id,"offered":CLAIM}]),
        "private queue mismatch"
    );
    let actual = t.cli("episode-memory", &l.receiver, &["inbox", &l.id])?;
    require!(
        actual == json!({"id":l.id,"heard":CLAIM}),
        "private sentence mismatch"
    );
    let saved = t.snapshot("a-received")?;
    source::changes(base, &saved, lives, None, 4, true)?;
    source::appended(&offered, &saved, source::HEARD)?;
    audit::heard(&saved, l)?;
    stop(t, l, worker, &ready)?;
    require!(t.snapshot("a-stopped")? == saved, "shutdown changed A");
    Ok(Delivered {
        ready,
        record,
        summary,
        saved,
    })
}
fn advance(
    t: &mut Trial,
    lives: &[Life; 2],
    base: &Snapshot,
    prior: &Snapshot,
) -> Result<Delivered> {
    let l = &lives[1];
    let (worker, ready) = start_worker(t, l)?;
    require!(t.snapshot("b-ready")? == *prior, "startup changed B");
    let mut record = send(t, l, &worker, &ready)?;
    let saved = t.snapshot("b-received")?;
    let step = record.trace.step.as_ref().ok_or("no visit.3")?.json()?;
    source::changes(base, &saved, lives, Some(&step), 7, true)?;
    require!(
        prior
            .rows(source::EVENTS)?
            .iter()
            .all(|e| saved.rows[source::EVENTS].contains(e))
            && prior.rows(source::CANDIDATES)? == saved.rows(source::CANDIDATES)?
            && prior.rows(source::HEARD)? == saved.rows(source::HEARD)?,
        "A changed during B"
    );
    record.output = audit::blob(t, l)?;
    let summary = audit::delivery(t, l, &saved, &record, None)?;
    stop(t, l, worker, &ready)?;
    require!(t.snapshot("b-stopped")? == saved, "shutdown changed B");
    Ok(Delivered {
        ready,
        record,
        summary,
        saved,
    })
}
fn recover(
    t: &mut Trial,
    lives: &[Life; 2],
    base: &Snapshot,
    a: &Delivered,
    b: &Delivered,
) -> Result<(Value, Snapshot)> {
    let l = &lives[1];
    let decision = decide(t, l, "recover")?;
    let saved = t.snapshot("recovered")?;
    let step = b
        .record
        .trace
        .step
        .as_ref()
        .ok_or("missing advance")?
        .json()?;
    source::changes(base, &saved, lives, Some(&step), 8, true)?;
    source::appended(&b.saved, &saved, source::EVENTS)?;
    let summary = audit::delivery(t, l, &saved, &b.record, Some(&decision))?;
    require!(
        b.summary["receive_ack_ns"] == summary["receive_ack_ns"],
        "recovery changed original ACK"
    );
    require!(
        t.cli("episode-memory", &l.receiver, &["inbox"])? == json!([]),
        "stale report offered"
    );
    for (l, done) in lives.iter().zip([a, b]) {
        let repeated = dispatch(t, l, &done.ready)?.finish(t)?;
        l.status(t, &repeated, 4, l.n == 1)?;
        for op in ["decide", "recover"] {
            let r = t.run("report-coordinator", &l.publisher, &[op, &l.id])?;
            l.status(t, &r, 4, l.n == 1)?;
        }
        l.inspect(t, true)?;
        l.check_files(t)?;
        require!(
            audit::blob(t, l)? == done.record.output && t.snapshot("duplicate")? == saved,
            "changed blob or added effect on reread"
        );
    }
    audit::heard(&saved, &lives[0])?;
    Ok((
        json!({"A":a.summary,"B":summary,"sampling":[a.record.trace.summary()?,b.record.trace.summary()?]}),
        saved,
    ))
}
// If e.g. a genuine transport failure or no_span is returned, keep the
// already committed bytes before the postmaster guard leaves scope. This
// diagnostic is read-only. Never retry the delivery or mask its error.
fn partial(t: &mut Trial) {
    if !t.replay && system::active().is_ok() {
        let _ = t.snapshot("partial-before-stop");
    }
}

pub fn script(t: &mut Trial) -> Result<Value> {
    let setup = t.plan.setup;
    t.initdb()?;
    let (pg, first) = t.start_db()?;
    let init = t.initialize()?;
    let a = Life::prepare(t, 1, init)?;
    let init = t.cli(
        "reference-run",
        ADMIN,
        &["init", "resident2", "life", "--frame-storage", "raw"],
    )?;
    let b = Life::prepare(t, 2, init)?;
    let lives = [a, b];
    let base = t.snapshot("baseline")?;
    source::baseline(t, &base, &lives)?;
    life::freeze(t, &lives)?;
    t.no_clients()?;
    let issued = if setup {
        None
    } else {
        let a = accept(t, &lives, &base).inspect_err(|_| partial(t))?;
        let b = advance(t, &lives, &base, &a.saved).inspect_err(|_| partial(t))?;
        Some((a, b))
    };
    let before = t.snapshot("before-restart")?;
    let prior = issued.as_ref().map_or(&base, |(_, b)| &b.saved);
    require!(&before == prior, "state changed before PG restart");
    let stopped = t.stop_db(pg)?;
    let (pg, second) = t.start_db()?;
    first.restarted(&second)?;
    let ready = t.cursor;
    let after = t.snapshot("after-restart")?;
    source::restart(&before, &after, setup)?;
    let (metrics, final_state) = if let Some((a, b)) = issued {
        recover(t, &lives, &base, &a, &b).inspect_err(|_| partial(t))?
    } else {
        for l in &lives {
            l.inspect(t, false)?;
            l.check_files(t)?;
        }
        let saved = t.snapshot("unissued")?;
        source::baseline(t, &saved, &lives)?;
        require!(saved == base, "setup inspection changed saved rows");
        (Value::Null, saved)
    };
    let last = t.stop_db(pg)?;
    let start = stopped
        .exit
        .requested
        .as_ref()
        .ok_or("missing PG stop time")?
        .ns;
    let stop_ns = stopped.exit.ended.ns - start;
    let restart_ns = ready - last.birth.before.ns;
    let events = final_state.rows(source::EVENTS)?;
    let stages = |name: &str| events.iter().filter(|r| r["stage"] == name).count();
    let programs = |name: &str| t.launches.get(name).copied().unwrap_or(0);
    let calls = stages("issue");
    let workers = programs("worker-rpc guarded");
    let mut proposals = 0;
    for r in events.iter().filter(|r| r["stage"] == "receive") {
        let raw = db::authenticated(r, "body", "body_sha")?;
        let v: Value = strict(&raw)?;
        proposals += usize::from(v["evidence"]["status"] == "proposed");
    }
    let offered = final_state.rows(source::CANDIDATES)?.len();
    let heard = final_state.rows(source::HEARD)?.len();
    require!(
        calls == if setup { 0 } else { 2 }
            && [
                stages("consume"),
                stages("receive"),
                stages("decide"),
                proposals,
                t.executes,
                t.inferences,
                workers,
                programs("report-coordinator issue")
            ]
            .into_iter()
            .all(|n| n == calls)
            && programs("report-coordinator dispatch") == 2 * calls
            && offered == calls / 2
            && heard == offered
            && programs("postgres") == 2
            && programs("initdb") == 1
            && programs("examples/lab-pki") == 2
            && programs("reference-run step") == 4 + calls / 2
            && programs("emo-workspace-core derive") == 4
            && programs("episode-memory capture") == 4
            && programs("episode-memory material") == 2
            && programs("report-coordinator prepare") == 2
            && programs("report-coordinator inspect") == 4
            && t.pids.len() == t.launches.values().sum::<usize>() + t.inferences,
        "wrong execution or effect counts"
    );
    let outcome = json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C17":"NOT_RUN",
        "setup_only":setup,"lives":2,"revisions":[5,5],"source_head_after":[5,if setup{5}else{7}],
        "reports":[lives[0].id,lives[1].id],"tasks":[lives[0].control.task_id,lives[1].control.task_id],
        "issued":calls,"consumed":stages("consume"),"workers":workers,"execute":t.executes,"decoder":t.inferences,"proposed":proposals,
        "offered":offered,"heard":heard,"cancelled":stages("cancel"),"events":events.len(),"repeat_dispatches":programs("report-coordinator dispatch")-calls,"redelivery":0, "launches":t.launches,
        "model_reservation_bytes":if setup{0}else{MODEL_BYTES},"model_cumulative_bytes":MODEL_BYTES*t.inferences as u64,
        "restart":{"count":1,"old":stopped.birth.pid(),"new":last.birth.pid(),"stop_ns":stop_ns,"start_ns":restart_ns,
            "interval_ns":ready-start},"verified_pids":t.pids.len(),"observations":metrics});
    Ok(outcome)
}
