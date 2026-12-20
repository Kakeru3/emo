use super::*;
use std::os::unix::process::CommandExt;

impl Edition<'_> {
    // Route::destination rejects port 0 before transport or a control
    // write. The original decision and cancellation remain committed.
    pub fn failed_notification(&self, run: &Run, id: &str, decision: &str) -> Result<()> {
        let raw = self.events(run)?;
        let ack = self.ack(self.cli(run, "cancel", &[id, "1", NO_NOTIFY, &self.keys()])?)?;
        assert_eq!(ack["decision"], decision);
        assert_eq!(ack["cancel_rpc"], false);
        let events = self.events(run)?;
        assert_eq!(events[..raw.len()], raw);
        let outcome = &events.last().unwrap()["body"];
        assert_eq!(
            outcome["reason"],
            "wrong route or public certificate for this revision"
        );
        assert_eq!(
            outcome["notification"]["cancel_ack"],
            ack["cancellation_ack"]["at"]
        );
        self.distribution()
    }
    /// Deliberately no model, decoder, inherited sockets, or DSN. Probe the
    /// actual guarded listener. The worker must log an Execute and a genuine
    /// failed response, or this case fails.
    pub fn guarded(&self, run: &Run) -> Result<(Process, String)> {
        let work = self.dist.dir.join("work");
        fs::create_dir(&work)?;
        let mut cmd = run.command("worker-rpc");
        cmd.env_clear()
            .current_dir(&work)
            .env("HOME", &work)
            .env("TMPDIR", &work)
            .args([
                "guarded",
                "--listen",
                "127.0.0.1:0",
                "--port",
                "56533",
                "--database",
                "postgres",
                "--login",
                &self.dist.worker.user,
            ])
            .arg("--socket")
            .arg(run.root.join("s"))
            .args([
                "--inputs",
                &self.inputs(),
                "--blobs",
                &self.path("blobs"),
                "--keys",
                &self.path("keys/worker"),
            ])
            .arg("--model")
            .arg(work.join("absent.gguf"))
            .arg("--llama-completion")
            .arg(work.join("absent-exe"))
            .stdin(Stdio::piped());
        // SAFETY: scalar-only Linux syscall after fork, changes only close-on-
        // exec flags above stderr. Keep the command error pipe until exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::close_range(3, u32::MAX, libc::CLOSE_RANGE_CLOEXEC as i32) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        assert_eq!(fs::read_dir(&work)?.count(), 0);
        let mut p = run.launch(&mut cmd, false)?;
        self.dist.worker.authorize_guarded(&mut p)?;
        let until = Instant::now() + Duration::from_secs(12);
        let address = loop {
            p.ensure_alive()?;
            let stdout = fs::read_to_string(&p.stdout)?;
            if stdout.ends_with('\n') {
                break stdout
                    .trim()
                    .strip_prefix("listening ")
                    .ok_or("unexpected guarded stdout")?
                    .to_string();
            }
            if Instant::now() >= until {
                return Err("listener timeout".into());
            }
            sleep(Duration::from_millis(10));
        };
        let addr: SocketAddr = address.parse()?;
        assert!(addr.ip() == std::net::Ipv4Addr::LOCALHOST && addr.port() != 0);
        let local = format!("0100007F:{:04X}", addr.port());
        let pid = p.pid();
        assert_eq!(
            fs::read_link(format!("/proc/{pid}/exe"))?,
            run.bin.join("worker-rpc")
        );
        let tcp = fs::read_to_string(format!("/proc/{pid}/net/tcp"))?;
        let listener = tcp
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .find(|f| f.len() >= 10 && f[1] == local && f[3] == "0A")
            .ok_or("listener not found")?;
        let inode = listener[9].parse::<u64>()?;
        let target = PathBuf::from(format!("socket:[{inode}]"));
        assert!(fs::read_dir(format!("/proc/{pid}/fd"))?.any(|fd| {
            fd.and_then(|f| fs::read_link(f.path()))
                .is_ok_and(|t| t == target)
        }));
        let evt: Value = serde_json::from_slice(&fs::read(&p.stderr)?)?;
        assert_eq!(evt["event"], "worker_role_verified");
        assert_eq!(evt["pid"], pid);
        assert_eq!(evt["leaf"], self.dist.leaf);
        assert_eq!(evt["agent"], self.person.agent);
        assert_eq!(evt["branch"], self.branch());
        assert_eq!(evt["login"], self.dist.worker.user);
        let mut db = run.owner.connect()?;
        loop {
            let n: i64 = db
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity WHERE usename::text=$1",
                    &[&self.dist.worker.user],
                )?
                .get(0);
            if n == 0 {
                break;
            }
            if Instant::now() >= until {
                return Err("worker still connected to PG".into());
            }
            sleep(Duration::from_millis(10));
        }
        run.evidence(json!({"guarded":evt,"address":address,"listener_inode":inode,"active_worker_db_connections":0}))?;
        Ok((p, address))
    }
}

/// The guard is held until named processes are observed blocked, without
/// keeping a transaction open while awaiting RPC completion.
pub(super) fn waiting(run: &Run, p: &Person, n: usize, holder: i32) -> Result<()> {
    let mut db = run.owner.connect()?;
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let blocked=db.query("SELECT a.pid,pg_blocking_pids(a.pid) FROM pg_stat_activity a
             JOIN pg_locks l USING(pid) WHERE a.usename::text=$1
             AND a.wait_event_type='Lock' AND a.state='active' AND l.locktype='advisory'
             AND NOT l.granted AND l.classid=0 AND l.objid::bigint=$2 AND l.objsubid=1 ORDER BY a.pid",
             &[&p.publisher.user,&p.life])?.iter().map(|row|(row.get::<_,i32>(0),row.get::<_,Vec<i32>>(1))).collect::<BTreeMap<_,_>>();
        if blocked.len() == n && blocked.values().all(|owners| owners.contains(&holder)) {
            return run.evidence(
                json!({"life":p.life,"guard_backend":holder,"waited_for":blocked,"expected":n}),
            );
        }
        if Instant::now() >= until {
            return Err(format!("expected {n} blocked, saw {blocked:?}").into());
        }
        sleep(Duration::from_millis(10));
    }
}

fn real_failure(run: &Run, v: &Edition<'_>, c: &Contracts) -> Result<Value> {
    let (mut worker, addr) = v.guarded(run)?;
    v.issue(run)?;
    let mut db = run.owner.connect()?;
    let mut guard = db.transaction()?;
    let holder: i32 = guard
        .query_one(
            "SELECT pg_backend_pid(),pg_advisory_xact_lock($1)",
            &[&v.person.life],
        )?
        .get(0);
    let a = v.dispatch(run, &addr)?;
    let b = v.dispatch(run, &addr)?;
    waiting(run, v.person, 2, holder)?;
    guard.commit()?;
    run.evidence(json!({"guard_released":holder,"dispatchers":[a.pid(),b.pid()]}))?;
    let race = [v.ack(a)?, v.ack(b)?];
    assert!(
        race.iter()
            .all(|x| x["consumed"] == true && x["decision"].is_null())
    );
    let mut winners = race.iter().filter(|x| x.get("consume_ack").is_some());
    let winner = winners.next().ok_or("missing grant")?;
    assert!(winners.next().is_none());
    assert_eq!(winner["observation"], "failed");
    let events = v.events(run)?;
    assert_eq!(events.len(), 3);
    let rx = &events[2]["body"];
    assert_eq!(events[1]["body"]["pid"], rx["pid"]);
    assert_eq!(rx["pid"], winner["consume_ack"]["pid"]);
    assert_eq!(rx["dispatch"]["consume_ack"], winner["consume_ack"]["at"]);
    let raw = fs::read(v.path("receive-payload.bin"))?;
    let header = &rx["observed"]["envelope"];
    assert_eq!(header["payload_sha256"], sha256(&raw));
    assert_eq!(header["payload"]["length"], raw.len());
    assert_eq!(header["schema_id"], language_worker::RESULT);
    assert_eq!(
        header["schema_digest"],
        c.schema_digest(language_worker::RESULT)?
    );
    let result = c.validate_record(language_worker::RESULT, &raw)?;
    assert_eq!(result["status"], "failed");
    assert!(rx["observed"]["rejection"].is_null());
    assert_eq!(result["outputs"], json!([]));
    assert!(
        result["error_code"]
            .as_str()
            .unwrap()
            .contains("No such file or directory")
    );
    assert_eq!(result["task_id"], v.m["task"]["task_id"]);
    assert_eq!(result["attempt_id"], v.m["task"]["attempt_id"]);
    assert!(events[2]["blob_sha256"].is_null() && fs::read_dir(v.path("blobs"))?.next().is_none());
    worker.ensure_alive()?;
    assert!(v.ack(v.dispatch(run, &addr)?)?.get("consume_ack").is_none());
    assert_eq!(events, v.events(run)?);
    let stderr = worker.stderr.clone();
    worker.stop()?;
    let lines = fs::read_to_string(stderr)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let started = lines
        .iter()
        .filter(|l| l["event"] == "execute_started")
        .collect::<Vec<_>>();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["payload_sha256"], v.m["control"]["task_sha256"]);
    assert_eq!(started[0]["task"], result["task_id"]);
    assert_eq!(started[0]["attempt"], result["attempt_id"]);
    assert_eq!(
        lines
            .iter()
            .filter(|l| l["event"] == "worker_result_without_proposal"
                && l["reason"] == result["error_code"])
            .count(),
        1
    );
    assert_eq!(v.op(run, "decide")?["decision"], "at_receive.failed");
    Ok(
        json!({"worker":lines,"attempts":race,"result":result,"execute_started":1,"model_loaded":false}),
    )
}

pub(super) fn continuity(run: &Run, c: &Contracts) -> Result<Value> {
    let p = Person::new(run, 1, "A")?;
    let a = p.advance(run, 3)?;
    let before = Snapshot::take(run, "A initialized")?;
    a.issue(run)?;
    before.reports(run, "A issue 3", 1, 0)?;
    let origin = p.step(run, 5)?;
    let prior = Snapshot::take(run, "A before next binding")?;
    let dist = Distribution::new(run, &p, a.branch(), 5)?;
    prior.changes(
        run,
        "A next binding",
        &["emo_rpc.bindings"],
        &[("emo_rpc.bindings", 1)],
    )?;
    let before = Snapshot::take(run, "A origin only")?;
    setup::sql_rejection(run, dist.enroll(run, &p, 5), "division by zero")?;
    reject(run, a.dispatch(run, UNROUTED)?, "advanced")?;
    reject(
        run,
        a.prepare_cli(run)?,
        "series preparation requires current head",
    )?;
    before.same(run, "A missing derived head")?;
    let b = p.prepare(run, 5, origin, Some(dist))?;
    b.blocked(run)?;
    let before = Snapshot::take(run, "A before recovery")?;
    assert_eq!(a.op(run, "recover")?["decision"], "advanced");
    assert_eq!(a.op(run, "inspect")?["slot"]["held_by"]["revision"], 3);
    b.blocked(run)?;
    let release = a.op(run, "retire")?;
    assert_eq!(release["slot"]["retirement"]["basis"], "never_consumed");
    assert!(release["slot"]["held_by"].is_null());
    let real = real_failure(run, &b, c)?;
    before.reports(run, "A after failed worker", 5, 1)?;
    let before = Snapshot::take(run, "A retention")?;
    reject(run, b.cli(run, "retire", &[])?, "request is not releasable")?;
    let prior = a.op(run, "retire")?;
    assert_eq!(prior["slot"]["retirement"], release["slot"]["retirement"]);
    assert_eq!(prior["slot"]["held_by"]["report"], b.id());
    before.same(run, "A old release read")?;
    let next = p.advance(run, 7)?;
    next.blocked(run)?;
    p.counts(run, [6, 1, 0, 0])?;
    Ok(json!([
        a.verify(
            run,
            "advanced",
            CLOSED,
            Some("advanced"),
            Some("never_consumed")
        )?,
        b.verify(
            run,
            "real worker",
            COMPLETE,
            Some("at_receive.failed"),
            None
        )?,
        next.verify(run, "blocked", &[], None, None)?,
        real
    ]))
}

pub(super) fn unresolved(run: &mut Run, c: &Contracts, start: &Value) -> Result<Value> {
    let p = Person::new(run, 3, "C")?;
    let v = p.advance(run, 3)?;
    let initial = Snapshot::take(run, "C before consume")?;
    v.issue(run)?;
    let dispatch = v.consume(run, c)?;
    initial.reports(run, "C consumed", 2, 0)?;
    let before = Snapshot::take(run, "C before restart")?;
    run.shutdown()?;
    let restarted = run.start_db()?;
    assert_eq!(start["system"], restarted["system"]);
    assert_eq!(start["data"], restarted["data"]);
    assert_ne!(start["started"], restarted["started"]);
    assert_ne!(start["pid"], restarted["pid"]);
    before.same(run, "C after restart including A and B")?;
    assert_eq!(v.op(run, "recover")?["decision"], "unresolved_delivery");
    v.failed_notification(run, "stop.3", "unresolved_delivery")?;
    before.reports(run, "C recovery", 3, 0)?;
    let advanced = p.advance(run, 5)?;
    advanced.blocked(run)?;
    let before = Snapshot::take(run, "C recovered")?;
    let replay = v.ack(v.dispatch(run, UNROUTED)?)?;
    assert!(replay["consumed"] == true && replay.get("consume_ack").is_none());
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    before.same(run, "C no reissue")?;
    assert_eq!(
        v.receive(run, c, &dispatch, true)?["observation"],
        "after_closure"
    );
    before.reports(run, "C late", 1, 0)?;
    let after = Snapshot::take(run, "C before duplicate")?;
    assert_eq!(
        v.receive(run, c, &dispatch, true)?["observation"],
        "after_closure"
    );
    let err = v.receive(run, c, &dispatch, false).unwrap_err();
    assert_eq!(err.to_string(), "different bytes for completed receipt");
    run.evidence(json!({"late_conflict":err.to_string()}))?;
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    advanced.blocked(run)?;
    let result = v.verify(
        run,
        "synthetic late",
        &[
            "issue",
            "consume",
            "decide",
            "cancel",
            "cancel_rpc",
            "receive",
        ],
        Some("unresolved_delivery"),
        None,
    )?;
    assert_eq!(result["status"]["slot"]["held_by"]["revision"], 3);
    p.counts(run, [6, 0, 0, 0])?;
    after.same(run, "C same bytes, conflicting bytes, still held")?;
    Ok(
        json!({"restart":restarted,"late":result,"pending":advanced.verify(run,"blocked",&[],None,None)?}),
    )
}
