use super::*;

fn real_cancel(run: &Run, v: &Edition<'_>, id: &str, consume: Option<&Contracts>) -> Result<()> {
    let (worker, addr) = v.guarded(run)?;
    v.issue(run)?;
    if let Some(c) = consume {
        v.consume(run, c)?;
    }
    let keys = v.keys();
    let args = [id, "2", &addr, &keys];
    let ack = v.ack(v.cli(run, "cancel", &args)?)?;
    assert_eq!(ack["cancellation"], 2);
    assert_eq!(ack["cancel_rpc"], true);
    let events = v.events(run)?;
    let fence = &events[events.len() - 2]["body"];
    let rpc = &events.last().unwrap()["body"];
    assert_eq!(fence["cancel_id"], id);
    assert_eq!(fence["generation"], 2);
    assert_eq!(rpc["ack"]["request_id"], id);
    assert_eq!(rpc["ack"]["disposition"], 3);
    assert_eq!(
        rpc["notification"]["cancel_ack"],
        ack["cancellation_ack"]["at"]
    );
    let repeat = v.ack(v.cli(run, "cancel", &args)?)?;
    assert!(repeat["cancel_rpc"] == true && repeat.get("cancellation_ack").is_none());
    for (other, generation) in [(id, "3"), ("other", "2")] {
        reject(
            run,
            v.cli(run, "cancel", &[other, generation, &addr, &keys])?,
            "cancellation conflict",
        )?;
    }
    if consume.is_none() {
        reject(run, v.dispatch(run, &addr)?, "cancelled")?;
    }
    assert_eq!(events, v.events(run)?);
    let stderr = worker.stderr.clone();
    worker.stop()?;
    assert!(!fs::read_to_string(stderr)?.contains("execute_started"));
    let control: Value = serde_json::from_slice(&fs::read(v.path("inputs/control.json"))?)?;
    assert!(control["cancelled"] == true && control["cancellation_generation"] == 2);
    let before = Snapshot::take(run, "D notified before recovery")?;
    let pending = v.op(run, "inspect")?;
    assert_eq!(pending["consumed"], consume.is_some());
    assert_eq!(pending["cancellation"], 2);
    assert_eq!(pending["cancel_rpc"], true);
    assert!(pending["decision"].is_null() && pending["release_basis"].is_null());
    assert!(pending["slot"]["retirement"].is_null());
    assert_eq!(
        pending["slot"]["held_by"],
        json!({"revision":v.rev,"report":v.id(),"reason":"cancelled_awaiting_decision"})
    );
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    assert_eq!(events, v.events(run)?);
    before.same(run, "D inspect and blocked retirement before recovery")?;
    assert_eq!(v.op(run, "recover")?["decision"], "cancelled");
    let decided = v.op(run, "inspect")?;
    assert_eq!(decided["decision"], "cancelled");
    assert_eq!(decided["slot"]["held_by"]["reason"], "cancelled");
    assert_eq!(decided["slot"]["held_by"]["report"], v.id());
    assert!(decided["slot"]["retirement"].is_null());
    assert_eq!(
        decided["release_basis"],
        json!(consume.is_none().then_some("never_consumed"))
    );
    before.reports(run, "D only the decision committed", 1, 0)?;
    run.evidence(json!({"life":v.person.life,"before_recovery":pending,"after_recovery":decided}))
}

fn waiting_retirement(run: &Run, p: &Person, holder: i32) -> Result<i32> {
    let mut db = run.owner.connect()?;
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let blocked = db.query_opt(
            "SELECT l.pid FROM pg_locks l JOIN pg_stat_activity a USING(pid)
            WHERE a.usename::text=$1 AND l.locktype='relation' AND l.mode='RowExclusiveLock'
              AND l.relation='emo_delivery.retirements'::regclass AND NOT l.granted
              AND $2=ANY(pg_blocking_pids(l.pid)) AND EXISTS(
                SELECT FROM pg_locks h WHERE h.pid=l.pid AND h.locktype='advisory'
                  AND h.granted AND h.classid=0 AND h.objid::bigint=$3 AND h.objsubid=1)",
            &[&p.publisher.user, &holder, &p.life],
        )?;
        if let Some(row) = blocked {
            let pid: i32 = row.get(0);
            run.evidence(json!({"life":p.life,"retirement_waiting_on":holder,"retirement_backend":pid,
             "owns_life_lock":true,"requested":"RowExclusiveLock","relation":"emo_delivery.retirements"}))?;
            return Ok(pid);
        }
        if Instant::now() >= until {
            return Err("missing blocked retirement INSERT".into());
        }
        sleep(Duration::from_millis(10));
    }
}

fn contend(run: &Run, a: &Edition<'_>, b: &Edition<'_>) -> Result<Value> {
    let p = a.person;
    // Force issue to wait first. The old issue is still unreleased when
    // this operation enters the advisory queue. A retry is a new CLI call.
    let mut db = run.owner.connect()?;
    let mut table_db = run.owner.connect()?;
    let mut table = table_db.transaction()?;
    table.batch_execute("LOCK TABLE emo_delivery.retirements IN SHARE MODE")?;
    let barrier: i32 = table.query_one("SELECT pg_backend_pid()", &[])?.get(0);
    let mut guard = db.transaction()?;
    let holder: i32 = guard
        .query_one(
            "SELECT pg_backend_pid(),pg_advisory_xact_lock($1)",
            &[&p.life],
        )?
        .get(0);
    let first = b.cli(run, "issue", &[&b.inputs()])?;
    delivery::waiting(run, p, 1, holder)?;
    let release = a.cli(run, "retire", &[])?;
    delivery::waiting(run, p, 2, holder)?;
    guard.commit()?;
    run.evidence(json!({"guard_released":holder,"issue":first.pid(),"retire":release.pid()}))?;
    reject(run, first, "series slot unavailable")?;
    // SELECTs can still run. The second retirement transaction must hold
    // this same life lock while waiting for permission to insert the proof.
    let retiring = waiting_retirement(run, p, barrier)?;
    p.counts(run, [4, 0, 0, 0])?;
    let left = b.cli(run, "issue", &[&b.inputs()])?;
    let right = b.cli(run, "issue", &[&b.inputs()])?;
    delivery::waiting(run, p, 2, retiring)?;
    assert_eq!(waiting_retirement(run, p, barrier)?, retiring);
    table.commit()?;
    run.evidence(json!({"table_guard_released":barrier,"retirement_backend":retiring,"issuers":[left.pid(),right.pid()]}))?;
    let t = a.ack(release)?;
    assert_eq!(t["slot"]["retirement"]["basis"], "never_consumed");
    assert!(t["slot"]["held_by"].is_null());
    let race = [b.ack(left)?, b.ack(right)?];
    assert!(
        race.iter()
            .all(|ack| ack["issued"] == true && ack["cancellation"].is_null())
    );
    let log = b.events(run)?;
    assert_eq!(log.len(), 1);
    assert!(
        race.iter()
            .any(|ack| ack["commit_ack"]["pid"] == log[0]["body"]["pid"])
    );
    assert_ne!(
        t["slot"]["retirement"]["committed_by"],
        log[0]["transaction"]
    );
    p.counts(run, [5, 1, 0, 0])?;
    Ok(json!({"release":t,"second_issue":race}))
}

pub(super) fn cancellation(run: &Run, c: &Contracts) -> Result<Value> {
    let p = Person::new(run, 4, "D")?;
    let a = p.advance(run, 3)?;
    let before = Snapshot::take(run, "D prepared")?;
    real_cancel(run, &a, "stop.4", None)?;
    before.reports(run, "D unconsumed cancel", 4, 0)?;
    let b = p.advance(run, 5)?;
    let base = Snapshot::take(run, "D before contention")?;
    let race = contend(run, &a, &b)?;
    base.reports(run, "D race", 1, 1)?;
    let before = Snapshot::take(run, "D crossed")?;
    for (rev, id) in [("5", a.id()), ("3", b.id())] {
        reject(
            run,
            run.cli(
                &p.publisher,
                PROGRAM,
                &[
                    "series",
                    rev,
                    "cancel",
                    id,
                    "bad",
                    "1",
                    NO_NOTIFY,
                    &b.keys(),
                ],
            )?,
            "report or enrollment differs",
        )?;
    }
    let replay = a.ack(a.cli(run, "cancel", &["stop.4", "2", NO_NOTIFY, &a.keys()])?)?;
    assert!(replay["cancel_rpc"] == true && replay.get("cancellation_ack").is_none());
    reject(
        run,
        a.cli(run, "cancel", &["after", "3", NO_NOTIFY, &a.keys()])?,
        "cancellation conflict",
    )?;
    before.same(run, "D crossed commands rejected")?;
    reject(
        run,
        b.cli(run, "cancel", &["stop.4", "2", NO_NOTIFY, &b.keys()])?,
        "events_cancel_id_key",
    )?;
    // Failed INSERT allocates the identity but never commits the event.
    before.only(run, "D duplicate ID", &["emo_delivery.events_seq_seq"])?;
    b.distribution()?;
    p.counts(run, [5, 1, 0, 0])?;
    let retired = a.verify(
        run,
        "unconsumed cancellation",
        &["issue", "cancel", "cancel_rpc", "decide"],
        Some("cancelled"),
        Some("never_consumed"),
    )?;
    assert_eq!(retired["status"]["slot"]["held_by"]["report"], b.id());
    let next = b.verify(run, "new issue", &["issue"], None, None)?;

    let q = Person::new(run, 5, "D consumed")?;
    let used = q.advance(run, 3)?;
    let before = Snapshot::take(run, "D consumed cancel")?;
    real_cancel(run, &used, "stop.5", Some(c))?;
    reject(
        run,
        used.cli(run, "retire", &[])?,
        "request is not releasable",
    )?;
    before.reports(run, "D consumed cancel held", 5, 0)?;
    let consumed = used.verify(
        run,
        "consume then cancel",
        &["issue", "consume", "cancel", "cancel_rpc", "decide"],
        Some("cancelled"),
        None,
    )?;
    q.counts(run, [5, 0, 0, 0])?;

    let r = Person::new(run, 6, "D missing notification")?;
    let pending = r.advance(run, 3)?;
    let (worker, addr) = pending.guarded(run)?;
    let before = Snapshot::take(run, "D cancellation only")?;
    pending.issue(run)?;
    let mut session = pending.selected(c)?;
    let (ack, flight) = session.begin_cancellation(pending.id(), "stop.6", 1)?;
    let flight = flight.ok_or("missing notification")?;
    assert_eq!(pending.op(run, "recover")?["decision"], "cancelled");
    reject(
        run,
        pending.cli(run, "retire", &[])?,
        "request is not releasable",
    )?;
    let incomplete = pending.verify(
        run,
        "unfinished cancellation",
        &["issue", "cancel", "decide"],
        Some("cancelled"),
        None,
    )?;
    assert_eq!(
        incomplete["status"]["slot"]["held_by"]["reason"],
        "notification_pending"
    );
    before.reports(run, "D cancel only held", 3, 0)?;
    r.counts(run, [3, 0, 0, 0])?;
    let (notification, end) = flight.send?;
    let reply = notification.notify(
        addr.parse()?,
        &pending.dist.dir.join("keys/coordinator"),
        end,
    );
    let acknowledged = session.finish_cancellation(pending.id(), reply, &flight.timing)?;
    assert_eq!(acknowledged["cancel_rpc"], true);
    let stderr = worker.stderr.clone();
    worker.stop()?;
    assert!(!fs::read_to_string(stderr)?.contains("execute_started"));
    before.reports(run, "D completed notification", 4, 0)?;
    let notified = pending.verify(
        run,
        "cancel, decide, then notify",
        &["issue", "cancel", "decide", "cancel_rpc"],
        Some("cancelled"),
        None,
    )?;
    assert_eq!(notified["status"]["release_basis"], "never_consumed");
    assert_eq!(
        notified["actual"][3]["body"]["notification"]["cancel_ack"],
        ack["commit_ack"]["at"]
    );
    drop(session);
    let after_offer = cancel_after_offer(run, c)?;
    Ok(
        json!({"race":race,"retired":retired,"next":next,"consumed":consumed,"incomplete":incomplete,"pending_ack":ack,"notified":notified,"after_offer":after_offer}),
    )
}

fn cancel_after_offer(run: &Run, c: &Contracts) -> Result<Value> {
    // A separate life preserves all B counts and makes a post-decision
    // cancellation observable without treating it as a changed decision.
    let person = Person::new(run, 12, "D cancellation after offer")?;
    let earlier = person.advance(run, 3)?;
    let released = memory::offer(run, &earlier, c)?;
    let v = person.advance(run, 5)?;
    let (worker, addr) = v.guarded(run)?;
    let base = Snapshot::take(run, "D late cancellation ready")?;
    v.issue(run)?;
    let d = v.consume(run, c)?;
    assert_eq!(v.receive(run, c, &d, true)?["observation"], "eligible");
    assert_eq!(v.op(run, "decide")?["decision"], "offered");
    assert_eq!(v.op(run, "inspect")?["release_basis"], "completed_proposal");
    let decision = v.events(run)?;
    let cancel = v.ack(v.cli(run, "cancel", &["stop.12", "1", &addr, &v.keys()])?)?;
    assert_eq!(cancel["cancel_rpc"], true);
    assert_eq!(cancel["decision"], "offered");
    let stderr = worker.stderr.clone();
    worker.stop()?;
    assert!(!fs::read_to_string(stderr)?.contains("execute_started"));
    let log = v.events(run)?;
    assert_eq!(decision, log[..4]);
    assert_eq!(log[5]["body"]["ack"]["disposition"], 3);
    assert_eq!(
        log[5]["body"]["notification"]["cancel_ack"],
        cancel["cancellation_ack"]["at"]
    );
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    let preserved = v.op(run, "recover")?;
    assert!(preserved["decision"] == "offered" && preserved["heard"] == false);
    base.changes(
        run,
        "D late cancellation without retraction",
        &[
            "emo_delivery.events",
            "emo_delivery.events_seq_seq",
            "emo_episode.candidates",
        ],
        &[("emo_delivery.events", 6), ("emo_episode.candidates", 1)],
    )?;
    let offered = Snapshot::take(run, "D late hearing")?;
    let sentence = &v.m["intent"]["selected_claims"][0]["content"];
    let mut ids = [earlier.id(), v.id()];
    ids.sort();
    assert_eq!(
        run.cli(&person.receiver, "episode-memory", &["inbox"])?
            .json()?,
        json!(ids.map(|id| json!({"id":id,"offered":sentence})))
    );
    memory::receive(run, &earlier)?;
    memory::receive(run, &v)?;
    let result = v.verify(
        run,
        "synthetic offered then cancelled",
        &[
            "issue",
            "consume",
            "receive",
            "decide",
            "cancel",
            "cancel_rpc",
        ],
        Some("offered"),
        None,
    )?;
    assert_eq!(result["status"]["heard"], true);
    assert_eq!(
        result["status"]["slot"]["held_by"]["reason"],
        "cancelled_after_offer"
    );
    offered.changes(
        run,
        "D hearing remains valid",
        &["emo_episode.receptions"],
        &[("emo_episode.receptions", 2)],
    )?;
    let heard = Snapshot::take(run, "D after late hearing")?;
    memory::receive(run, &earlier)?;
    memory::receive(run, &v)?;
    let prior = earlier.verify(
        run,
        "synthetic prior offer",
        COMPLETE,
        Some("offered"),
        Some("completed_proposal"),
    )?;
    assert_eq!(prior["status"]["slot"]["retirement"], released);
    assert_eq!(prior["status"]["slot"]["held_by"]["report"], v.id());
    heard.same(run, "D repeat late hearing")?;
    person.counts(run, [10, 1, 2, 2])?;
    Ok(json!({"cancelled_after_offer":result,"earlier_offer":prior}))
}

fn deny_sql(run: &Run, login: &Login, queries: &[&str]) -> Result<()> {
    let mut db = login.connect()?;
    for sql in queries {
        let error = db.batch_execute(sql).unwrap_err();
        let code = error
            .as_db_error()
            .ok_or("expected PostgreSQL error")?
            .code()
            .code();
        assert_eq!(code, "42501", "{sql}");
        run.evidence(json!({"denied":login.user,"sql":sql,"state":code}))?;
    }
    Ok(())
}

fn rights(run: &Run, v: &Edition<'_>, c: &Contracts) -> Result<()> {
    let p = v.person;
    let before = Snapshot::take(run, "E roles")?;
    for role in [&p.actor, &p.receiver, &v.dist.worker] {
        deny_sql(
            run,
            role,
            &[
                "SELECT * FROM emo_delivery.select_revision(3,false)",
                "SELECT * FROM emo_delivery.events",
                "SELECT emo_episode.offer('x',3,'x',null)",
            ],
        )?;
    }
    deny_sql(
        run,
        &p.publisher,
        &[
            "SELECT emo_episode.offer('x',3,'x',null)",
            "SELECT * FROM emo_episode.candidates",
            "SELECT * FROM emo_store.agent_heads",
            "SELECT * FROM emo_delivery.enrollment",
            "SELECT * FROM emo_delivery.retirements",
            "SELECT emo_episode.accept('x')",
            "SELECT emo_episode.accept_record('x')",
            "CREATE TEMP TABLE series_revision(revision bigint)",
        ],
    )?;
    reject(
        run,
        run.cli(&p.publisher, PROGRAM, &["inspect", v.id()])?,
        "explicit series revision required",
    )?;
    reject(
        run,
        run.cli(
            &p.publisher,
            "episode-memory",
            &[
                "report",
                "3",
                "--model",
                "absent",
                "--llama-completion",
                "absent",
            ],
        )?,
        "local report issuance disabled",
    )?;
    reject(
        run,
        run.cli(&p.publisher, PROGRAM, &["series", "5", "inspect", v.id()])?,
        "series revision not enrolled",
    )?;
    let other=run.owner.connect()?.query_one("SELECT c.id FROM emo_episode.candidates c JOIN emo_episode.lives l USING(life) WHERE l.agent='resident2' AND c.revision=3",&[])?.get::<_,String>(0);
    reject(
        run,
        run.cli(&p.publisher, PROGRAM, &["series", "3", "inspect", &other])?,
        "report or enrollment differs",
    )?;
    reject(
        run,
        run.cli(&p.receiver, "episode-memory", &["inbox", &other])?,
        "query returned no rows",
    )?;

    let mut selected = v.selected(c)?;
    deny_sql(run, &p.publisher, &["SELECT * FROM emo_delivery.events"])?;
    let err = selected
        .db
        .batch_execute("SELECT * FROM emo_delivery.select_revision(3,false)")
        .unwrap_err();
    assert_eq!(err.as_db_error().unwrap().code().code(), "42P07");
    let err = selected
        .db
        .batch_execute("SELECT * FROM pg_temp.series_revision")
        .unwrap_err();
    assert_eq!(err.as_db_error().unwrap().code().code(), "42501");
    selected.lock(Some(v.id()))?.commit()?;
    for (login, duty) in [
        (&p.publisher, "publisher"),
        (&v.dist.worker, "worker"),
        (&p.receiver, "receiver"),
    ] {
        let mut owner = run.owner.connect()?;
        owner.batch_execute(&format!(
            "GRANT SELECT ON emo_delivery.events TO {}",
            login.user
        ))?;
        let e = selected
            .lock(Some(v.id()))
            .err()
            .ok_or("stale session granted")?;
        let detail = e
            .downcast_ref::<postgres::Error>()
            .and_then(postgres::Error::as_db_error)
            .ok_or("no role detail")?;
        assert_eq!(detail.message(), format!("series role mismatch for {duty}"));
        reject(run, v.dispatch(run, UNROUTED)?, detail.message())?;
        owner.batch_execute(&format!(
            "REVOKE SELECT ON emo_delivery.events FROM {}",
            login.user
        ))?;
        selected.lock(Some(v.id()))?.commit()?;
        run.evidence(json!({"drift_rejected":duty,"restored":true}))?;
    }
    drop(selected);
    before.same(run, "E role and profile checks")?;

    let users = [
        "other_actor",
        "other_publisher",
        "other_receiver",
        "other_speaker",
    ];
    for u in users {
        run.login(u)?;
    }
    let enrollment = run.sql(
        "report-coordinator/sql/series/life.sql",
        &[
            ("agent", &p.agent),
            ("branch", v.branch()),
            ("run", "duplicate"),
            ("actor", users[0]),
            ("publisher", users[1]),
            ("receiver", users[2]),
            ("speaker", users[3]),
        ],
    );
    setup::sql_rejection(run, enrollment, "one_delivery_life")?;
    before.only(
        run,
        "E same agent other branch",
        &["emo_episode.lives_life_seq"],
    )
}

fn wrong_route(run: &Run, a: &Edition<'_>, b: &Edition<'_>) -> Result<()> {
    let before = Snapshot::take(run, "E wrong credentials")?;
    let reason = "wrong route or public certificate for this revision";
    reject(
        run,
        b.cli(run, "dispatch", &[UNROUTED, &a.keys(), &b.path("blobs")])?,
        reason,
    )?;
    reject(
        run,
        b.cli(run, "dispatch", &[UNROUTED, &b.keys(), &a.path("blobs")])?,
        reason,
    )?;
    reject(
        run,
        b.cli(run, "issue", &[&a.inputs()])?,
        "wrong distribution for this revision",
    )?;
    for name in ["ca.pem", "coordinator.pem"] {
        let path = Path::new(&b.keys()).join(name);
        let prior = fs::read(&path)?;
        fs::copy(Path::new(&a.keys()).join(name), &path)?;
        reject(run, b.dispatch(run, UNROUTED)?, reason)?;
        fs::write(path, prior)?;
    }
    for name in ["task", "control", "view", "intent"] {
        let key = format!("inputs/{name}.json");
        let path = b.path(&key);
        let prior = fs::read(&path)?;
        fs::copy(a.path(&key), &path)?;
        reject(run, b.dispatch(run, UNROUTED)?, "inputs_changed")?;
        fs::write(path, prior)?;
    }
    b.distribution()?;
    before.same(run, "E CA, certificate, paths and four distributions")
}

fn invalid_receipt(run: &Run, c: &Contracts, n: i64, key: &'static str) -> Result<Value> {
    let p = Person::new(run, n, key)?;
    let v = p.advance(run, 3)?;
    let before = Snapshot::take(run, "E before invalid synthetic response")?;
    v.issue(run)?;
    let d = v.consume(run, c)?;
    let mut reply = tests::proposal(c, &v.m, true)?;
    if key == "digest" {
        reply.envelope.payload_sha256 = sha256(b"changed");
    } else {
        let mut r: Value = serde_json::from_slice(&reply.envelope.payload_utf8_json)?;
        r[key] = json!("other.valid");
        let blob: Value = serde_json::from_slice(reply.candidate.as_deref().unwrap())?;
        reply = tests::bind(c, r, Some(&blob))?;
    }
    let rx = v
        .selected(c)?
        .finish_delivery(v.id(), Observation::from_wire(Ok(reply)), &d)?;
    assert_eq!(rx["observation"], "invalid_response");
    assert_eq!(
        v.op(run, "decide")?["decision"],
        "at_receive.invalid_response"
    );
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    let stages: &[&str] = if key == "task_id" {
        v.failed_notification(run, "stop.invalid", "at_receive.invalid_response")?;
        reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
        &[
            "issue",
            "consume",
            "receive",
            "decide",
            "cancel",
            "cancel_rpc",
        ]
    } else {
        COMPLETE
    };
    before.reports(run, "E invalid synthetic response", stages.len() as i64, 0)?;
    p.counts(run, [stages.len() as i64, 0, 0, 0])?;
    v.verify(
        run,
        "synthetic invalid",
        stages,
        Some("at_receive.invalid_response"),
        None,
    )
}

pub(super) fn denials(run: &Run, c: &Contracts) -> Result<Value> {
    let p = Person::new(run, 7, "E")?;
    let a = p.advance(run, 3)?;
    let base = Snapshot::take(run, "E before original issue")?;
    a.issue(run)?;
    base.reports(run, "E original issue", 1, 0)?;
    rights(run, &a, c)?;
    let b = p.advance(run, 5)?;
    let before = Snapshot::take(run, "E old registration")?;
    setup::sql_rejection(run, a.dist.enroll(run, &p, 3), "division by zero")?;
    reject(
        run,
        a.prepare_cli(run)?,
        "series preparation requires current head",
    )?;
    before.same(run, "E rejected historical registration")?;
    assert_eq!(a.op(run, "recover")?["decision"], "advanced");
    a.op(run, "retire")?;
    reject(
        run,
        a.cli(run, "cancel", &["after", "1", NO_NOTIFY, &a.keys()])?,
        "wrong or retired series request",
    )?;
    b.issue(run)?;
    before.reports(run, "E advanced, retired and issued next", 2, 1)?;
    wrong_route(run, &a, &b)?;
    let before = Snapshot::take(run, "E one writer")?;
    run.owner.replace_writer(&p.agent, b.branch())?;
    reject(run, b.dispatch(run, UNROUTED)?, "writer_changed")?;
    before.only(run, "E writer replaced", &["emo_store.agent_heads"])?;
    let changed = Snapshot::take(run, "E new writer")?;
    assert_eq!(b.op(run, "recover")?["decision"], "writer_changed");
    changed.reports(run, "E writer denial", 1, 0)?;
    let writer = b.verify(
        run,
        "derived writer changed",
        CLOSED,
        Some("writer_changed"),
        None,
    )?;
    p.counts(run, [4, 1, 0, 0])?;

    let q = Person::new(run, 8, "E expiration")?;
    let x = q.advance(run, 3)?;
    let (worker, addr) = x.guarded(run)?;
    let before = Snapshot::take(run, "E expiration")?;
    x.issue(run)?;
    assert!(x.op(run, "recover")?["decision"].is_null());
    reject(run, x.cli(run, "retire", &[])?, "request is not releasable")?;
    sleep(Duration::from_secs(8));
    reject(run, x.dispatch(run, &addr)?, clock::INVALID)?;
    assert_eq!(x.op(run, "recover")?["decision"], clock::INVALID);
    let mut selected = x.selected(c)?;
    let stale: String = selected
        .db
        .query_one("SELECT emo_delivery.fingerprint()", &[])?
        .get(0);
    let cancel = x.ack(x.cli(run, "cancel", &["expired.8", "3", &addr, &x.keys()])?)?;
    assert_eq!(cancel["decision"], clock::INVALID);
    assert_eq!(cancel["cancel_rpc"], false);
    assert_eq!(cancel["cancellation"], 3);
    let err = selected
        .db
        .query_one(
            "SELECT emo_delivery.disposition($1,'never_consumed',true)",
            &[&stale],
        )
        .unwrap_err();
    assert_eq!(
        err.as_db_error().unwrap().message(),
        "series evidence changed"
    );
    run.evidence(json!({"stale_fingerprint_rejected":stale}))?;
    assert_eq!(
        fs::read(x.path("inputs/control.json"))?,
        serde_json::to_vec(&x.m["control"])?
    );
    let stderr = worker.stderr.clone();
    worker.stop()?;
    assert!(!fs::read_to_string(stderr)?.contains("execute_started"));
    x.op(run, "retire")?;
    before.reports(run, "E expired", 4, 1)?;
    q.counts(run, [4, 1, 0, 0])?;
    let expiry = x.verify(
        run,
        "elapsed",
        &["issue", "decide", "cancel", "cancel_rpc"],
        Some(clock::INVALID),
        Some("never_consumed"),
    )?;
    Ok(json!({"writer":writer,"expiration":expiry,
       "task":invalid_receipt(run,c,9,"task_id")?,"attempt":invalid_receipt(run,c,10,"attempt_id")?,
       "digest":invalid_receipt(run,c,11,"digest")?}))
}
