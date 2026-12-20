use super::*;

const NOWHERE: &str = "127.0.0.1:1";
const CLOSED: &[&str] = &[
    "issue",
    "consume",
    "receive",
    "cancel",
    "cancel_rpc",
    "decide",
];

fn dispatch(lab: &Lab, life: &Life) -> Result<Process> {
    // No key directory. A bug attempting a second connection here will also
    // surface as changed journal state. No endpoint is contacted.
    life.cli(lab, "dispatch", &[NOWHERE, "absent-keys", "absent-blobs"])
}

pub fn publication(lab: &Lab, c: &Contracts, other: &str) -> Result<()> {
    let life = Life::new(lab, 2, "publication")?;
    let mut session = life.session(c)?;
    assert!(session.lock(Some(other)).is_err());
    assert!(
        session
            .db
            .query("SELECT * FROM emo_delivery.my_events", &[])?
            .is_empty()
    );
    assert!(
        session
            .db
            .query(
                "SELECT * FROM emo_episode.my_reports WHERE id=$1",
                &[&other]
            )?
            .is_empty()
    );
    assert!(
        life.receiver
            .connect()?
            .query_one("SELECT emo_episode.accept($1)", &[&other])
            .is_err()
    );
    // Stop a real issuer while it is waiting for the life lock.
    let mut db = lab.owner.connect()?;
    let mut guard = db.transaction()?;
    guard.query_one("SELECT pg_advisory_xact_lock($1)", &[&life.life])?;
    let issuer = life.cli(lab, "issue", &[&life.inputs()])?;
    wait_for(lab, &life, 1)?;
    issuer.stop()?;
    guard.commit()?;
    {
        let mut locked = session.lock(Some(life.id()))?;
        locked.issue(Path::new(&life.inputs()), Window::start()?)?;
        // Simulate a lost transaction after the actual INSERT, before COMMIT.
    }
    assert!(life.events(lab)?.is_empty());
    assert!(
        String::from_utf8(dispatch(lab, &life)?.wait(false)?)?.contains("no committed request")
    );
    let input = life.dir.join("inputs/task.json");
    let original = fs::read(&input)?;
    let mut changed = life.material["task"].clone();
    changed["attempt_id"] = json!("substitute");
    fs::write(&input, serde_json::to_vec(&changed)?)?;
    let denied = life.cli(lab, "issue", &[&life.inputs()])?.wait(false)?;
    assert!(String::from_utf8(denied)?.contains("prepared inputs differ"));
    fs::write(&input, &original)?;
    // Commit but deliberately do not use the acknowledgment to trigger work.
    drop(life.cli(lab, "issue", &[&life.inputs()])?.wait(true)?);
    let pending = life.cli(lab, "recover", &[])?.json()?;
    assert!(
        pending["issued"] == true && pending["consumed"] == false && pending["decision"].is_null()
    );
    let once = life.events(lab)?;
    life.issue(lab)?;
    assert_eq!(life.events(lab)?, once);
    {
        let mut locked = session.lock(Some(life.id()))?;
        assert!(locked.consume()?);
    }
    assert_eq!(life.events(lab)?, once);
    // Use the same real publisher connection and compiled schemas for these
    // eight rollbacks. Every operate() still opens a fresh transaction.
    let backend: i32 = session.db.query_one("SELECT pg_backend_pid()", &[])?.get(0);
    for part in contract::PARTS {
        let file = life.dir.join(format!("inputs/{part}.json"));
        let bytes = fs::read(&file)?;
        let mut replaced = bytes.clone();
        replaced.push(b' ');
        for (op, name, expected) in [
            (
                Operation::Dispatch {
                    report: life.id().into(),
                    address: NOWHERE.parse()?,
                    keys: "absent-keys".into(),
                    blobs: "absent-blobs".into(),
                },
                "dispatch",
                "inputs_changed",
            ),
            (
                Operation::Issue {
                    report: life.id().into(),
                    inputs: life.inputs().into(),
                },
                "issue",
                "prepared inputs differ",
            ),
        ] {
            fs::write(&file, &replaced)?;
            let denied = session.operate(op);
            fs::write(&file, &bytes)?;
            assert_eq!(fs::read(&file)?, bytes);
            let reason = denied.unwrap_err().to_string();
            assert_eq!(reason, expected);
            let unchanged = life.events(lab)?;
            assert_eq!(unchanged, once);
            assert_eq!(unchanged.len(), 1);
            assert_eq!(unchanged[0]["stage"], "issue");
            lab.evidence(json!({"case_number":2,"life":life.life,"backend_pid":backend,"part":part,
                "operation":name,"rejected":reason,"restored":sha256(&bytes),"changed":sha256(&replaced),
                "issuer_event_sha":unchanged[0]["body_sha256"],"consumed":false,"execute":0}))?;
        }
    }
    assert_eq!(
        session
            .db
            .query_one("SELECT pg_backend_pid()", &[])?
            .get::<_, i32>(0),
        backend
    );
    life.consume(c)?;
    let ack = life.receive(c, true)?;
    assert_eq!(ack["observation"], "eligible");
    let first = life.events(lab)?;
    life.receive(c, true)?;
    assert!(life.receive(c, false).is_err());
    assert_eq!(life.events(lab)?, first);
    // Fail the decision INSERT after emo_episode.offer has run. Both rows
    // must disappear, and no permitted sentence may already be in the queue.
    db.batch_execute("ALTER TABLE emo_delivery.events ADD CONSTRAINT reject_decision CHECK(stage<>'decide') NOT VALID")?;
    let error = life.cli(lab, "decide", &[])?.wait(false)?;
    assert!(String::from_utf8(error)?.contains("reject_decision"));
    db.batch_execute("ALTER TABLE emo_delivery.events DROP CONSTRAINT reject_decision")?;
    assert_eq!(life.counts(lab)?, (0, 0));
    assert_eq!(life.events(lab)?, first);
    for (_, result) in compete(lab, &life, "recover", &[])? {
        assert_eq!(result["decision"], "offered");
    }
    receive_once(lab, &life)?;
    let before = life.events(lab)?;
    assert_eq!(dispatch(lab, &life)?.json()?["decision"], "offered");
    life.cli(lab, "decide", &[])?.json()?;
    assert_eq!(life.events(lab)?, before);
    lab.evidence(json!({"case_number":2,"life":life.life,"stopped_before_issue":true,"issue_and_claim_rollbacks":2,"input_substitutions":4,"rollback_operations":8,
       "duplicate_receipt_unchanged":true,"conflicting_receipt_denied":true,"failed_decision_and_offer_rolled_back":true}))?;
    life.finish(lab, "offered", COMPLETE)
}

pub fn expire_and_reorder(lab: &Lab, c: &Contracts) -> Result<()> {
    for (n, label, writer, after) in [
        (3, "delivery-hold", false, false),
        (4, "advance-after", false, true),
        (5, "writer-before", true, false),
        (6, "writer-after", true, true),
    ] {
        let mut life = Life::new(lab, n, label)?;
        life.issue(lab)?;
        let mut publisher = life.session(c)?;
        let (_, delivery) = publisher.begin_delivery(life.id())?;
        let delivery = delivery.ok_or("no delivery")?;
        let (submission, _) = delivery.send?;
        assert_eq!(
            submission.request.payload_sha256,
            life.material["control"]["task_sha256"]
        );
        let reply = Observation::from_wire(Ok(tests::proposal(c, &life.material, true)?));
        let mut pending = Some(reply);
        if after {
            assert_eq!(
                publisher.finish_delivery(life.id(), pending.take().unwrap(), &delivery.timing)?["observation"],
                "eligible"
            );
        }
        let initial = life.events(lab)?;
        lab.evidence(json!({"hold":n,"after_receipt":after,"events_before":initial.len()}))?;
        if writer {
            life.writer(lab, !after)?;
        } else {
            life.advance(lab)?;
        }
        assert_eq!(initial, life.events(lab)?);
        lab.evidence(json!({"release":n,"core_already_committed":!writer}))?;
        let reason = if writer { "writer_changed" } else { "advanced" };
        if let Some(reply) = pending {
            assert_eq!(
                publisher.finish_delivery(life.id(), reply, &delivery.timing)?["observation"],
                reason
            );
        }
        let expected = if after {
            reason.into()
        } else {
            format!("at_receive.{reason}")
        };
        assert_eq!(life.cli(lab, "decide", &[])?.json()?["decision"], expected);
        life.finish(lab, &expected, COMPLETE)?;
    }
    Ok(())
}

pub fn cancellations(lab: &Lab, c: &Contracts) -> Result<()> {
    let life = Life::new(lab, 7, "cancel-rpc")?;
    let (worker, addr) = life.guarded(lab)?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    let path = life.dir.join("inputs/control.json");
    let initial = fs::read(&path)?;
    let keys = life.keys();
    let args = ["stop.7", "2", &addr, &keys];
    let ack = life.cli(lab, "cancel", &args)?.json()?;
    assert!(ack["cancellation"] == 2 && ack["cancel_rpc"] == true);
    let log = life.events(lab)?;
    assert_eq!(log[3]["body"]["cancel_id"], "stop.7");
    assert_eq!(log[4]["body"]["ack"]["request_id"], "stop.7");
    assert_eq!(log[4]["body"]["ack"]["disposition"], 3);
    assert_eq!(
        log[4]["body"]["notification"]["cancel_ack"],
        ack["cancellation_ack"]["at"]
    );
    life.cli(lab, "cancel", &args)?.json()?;
    assert_eq!(life.events(lab)?, log);
    for (id, g) in [("stop.7", "3"), ("other", "1")] {
        life.cli(lab, "cancel", &[id, g, &addr, &keys])?
            .wait(false)?;
    }
    assert!(!fs::read_to_string(&worker.stderr)?.contains("execute_started"));
    worker.stop()?;
    fs::write(&path, initial)?;
    life.cli(lab, "issue", &[&life.inputs()])?.wait(false)?;
    life.cli(lab, "decide", &[])?.json()?;
    life.finish(lab, "cancelled", CLOSED)?;

    // Failed Cancel transport and a rolled-back control file cannot restore
    // authority. A reused ID from another life is also rejected.
    let life = Life::new(lab, 8, "failed-cancel")?;
    life.issue(lab)?;
    life.consume(c)?;
    let path = life.dir.join("inputs/control.json");
    let initial = fs::read(&path)?;
    life.cli(lab, "cancel", &["stop.7", "1", NOWHERE, "absent-keys"])?
        .wait(false)?;
    let ack = life
        .cli(lab, "cancel", &["stop.8", "1", NOWHERE, "absent-keys"])?
        .json()?;
    assert!(ack["cancellation"] == 1 && ack["cancel_rpc"] == false);
    fs::write(path, initial)?;
    assert_eq!(life.receive(c, true)?["observation"], "cancelled");
    life.cli(lab, "recover", &[])?.json()?;
    life.finish(
        lab,
        "at_receive.cancelled",
        &[
            "issue",
            "consume",
            "cancel",
            "cancel_rpc",
            "receive",
            "decide",
        ],
    )?;

    let life = Life::new(lab, 9, "decision-first")?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    let mut session = life.session(c)?;
    let mut locked = session.lock(Some(life.id()))?;
    // Contending independent transactions. Readback and cancellation both
    // wait, then see the committed decision even if its ACK goes unused.
    let cancel = life.cli(lab, "cancel", &["stop.9", "1", NOWHERE, "absent-keys"])?;
    let read = life.cli(lab, "inspect", &[])?;
    wait_for(lab, &life, 2)?;
    locked.decide(false)?;
    drop(locked.commit()?);
    for child in [read, cancel] {
        assert_eq!(child.json()?["decision"], "offered");
    }
    life.events(lab)?;
    receive_once(lab, &life)?;
    life.finish(
        lab,
        "offered",
        &[
            "issue",
            "consume",
            "receive",
            "decide",
            "cancel",
            "cancel_rpc",
        ],
    )
}

pub fn lost_and_invalid(lab: &Lab, c: &Contracts) -> Result<()> {
    let life = Life::new(lab, 10, "lost-delivery")?;
    life.issue(lab)?;
    life.consume(c)?;
    assert_eq!(dispatch(lab, &life)?.json()?["observation"], Value::Null);
    assert_eq!(
        life.cli(lab, "recover", &[])?.json()?["decision"],
        "unresolved_delivery"
    );
    assert_eq!(life.events(lab)?.len(), 3);
    assert_eq!(life.receive(c, true)?["observation"], "after_closure");
    life.finish(
        lab,
        "unresolved_delivery",
        &["issue", "consume", "decide", "receive"],
    )?;

    let life = Life::new(lab, 11, "no-connection")?;
    life.issue(lab)?;
    let ack = dispatch(lab, &life)?.json()?;
    assert_eq!(ack["observation"], "no_response");
    let events = life.events(lab)?;
    assert!(events[2]["payload_sha256"].is_null() && events[2]["blob_sha256"].is_null());
    assert!(events[2]["body"]["observed"]["transport_error"].is_string());
    life.cli(lab, "decide", &[])?.json()?;
    life.finish(lab, "at_receive.no_response", COMPLETE)?;

    let life = Life::new(lab, 12, "invalid-raw")?;
    life.issue(lab)?;
    life.consume(c)?;
    let mut reply = tests::proposal(c, &life.material, true)?;
    reply.candidate = None;
    assert_eq!(
        life.record(c, Observation::from_wire(Ok(reply)))?["observation"],
        "invalid_response"
    );
    let events = life.events(lab)?;
    assert!(events[2]["payload_sha256"].is_string() && events[2]["blob_sha256"].is_null());
    life.cli(lab, "decide", &[])?.json()?;
    life.finish(lab, "at_receive.invalid_response", COMPLETE)?;

    let life = Life::new(lab, 13, "spanless")?;
    life.issue(lab)?;
    life.consume(c)?;
    assert_eq!(life.receive(c, false)?["observation"], "no_span");
    life.cli(lab, "decide", &[])?.json()?;
    life.finish(lab, "at_receive.no_span", COMPLETE)?;

    let life = Life::new(lab, 14, "changed-then-restored")?;
    life.issue(lab)?;
    life.consume(c)?;
    let path = life.dir.join("inputs/control.json");
    let bytes = fs::read(&path)?;
    fs::write(&path, b"{}")?;
    assert_eq!(life.receive(c, true)?["observation"], "inputs_changed");
    fs::write(&path, bytes)?;
    life.cli(lab, "decide", &[])?.json()?;
    life.finish(lab, "at_receive.inputs_changed", COMPLETE)
}

pub fn deadline(lab: &Lab, c: &Contracts) -> Result<()> {
    for (n, after) in [(15, true), (16, false)] {
        let life = Life::new(lab, n, "deadline")?;
        life.issue(lab)?;
        life.consume(c)?;
        if after {
            assert_eq!(life.receive(c, true)?["observation"], "eligible");
        }
        // No clock substitution. Both restart paths observe the original end.
        sleep(Duration::from_millis(8001));
        if !after {
            assert_eq!(
                life.receive(c, true)?["observation"],
                "expired_or_unknown_clock"
            );
        }
        life.cli(lab, "recover", &[])?.json()?;
        let expected = if after {
            "expired_or_unknown_clock"
        } else {
            "at_receive.expired_or_unknown_clock"
        };
        life.finish(lab, expected, COMPLETE)?;
    }
    let life = Life::new(lab, 17, "last-read")?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    // SHARE permits replay SELECTs but blocks the tentative offer INSERT.
    // Alter the prepared file during the wait, after the initial validity read.
    let mut db = lab.owner.connect()?;
    let mut lock = db.transaction()?;
    lock.batch_execute("LOCK TABLE emo_episode.candidates IN SHARE MODE")?;
    let decision = life.cli(lab, "decide", &[])?;
    wait_for(lab, &life, 1)?;
    let path = life.dir.join("inputs/view.json");
    let original = fs::read(&path)?;
    fs::write(&path, b"{}")?;
    lock.commit()?;
    assert_eq!(decision.json()?["decision"], "inputs_changed");
    fs::write(path, original)?;
    let events = life.events(lab)?;
    let decision = &events[3]["body"];
    assert_eq!(decision["tentative"]["files"], true);
    assert_eq!(decision["check"]["files"], false);
    assert_eq!(decision["tentative"]["heads"], decision["check"]["heads"]);
    life.finish(lab, "inputs_changed", COMPLETE)
}

pub fn interlocks(lab: &Lab, c: &Contracts) -> Result<()> {
    let life = Life::new(lab, 18, "unused-expired")?;
    life.issue(lab)?;
    sleep(Duration::from_millis(8001));
    let error = dispatch(lab, &life)?.wait(false)?;
    assert!(String::from_utf8(error)?.contains("expired_or_unknown_clock"));
    life.cli(lab, "recover", &[])?.json()?;
    assert_eq!(dispatch(lab, &life)?.json()?["consumed"], false);
    life.finish(lab, "expired_or_unknown_clock", &["issue", "decide"])?;

    let mut life = Life::new(lab, 19, "stale-enrollment")?;
    life.writer(lab, true)?;
    let error = life.cli(lab, "issue", &[&life.inputs()])?.wait(false)?;
    assert!(String::from_utf8(error)?.contains("writer_changed"));
    assert!(life.events(lab)?.is_empty());
    assert_eq!(life.counts(lab)?, (0, 0));
    assert_eq!(life.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    lab.evidence(json!({"finished":life.life,"issue_rejected":"writer_changed","consumed":0}))?;

    // The cancellation transaction wins. Losing its acknowledgment must not
    // undo the fence, even while a concurrent decision was already waiting.
    let life = Life::new(lab, 20, "cancel-first")?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    let mut publisher = life.session(c)?;
    let mut lock = publisher.lock(Some(life.id()))?;
    let pending = life.cli(lab, "decide", &[])?;
    wait_for(lab, &life, 1)?;
    assert!(lock.cancel("stop.20", 1)?.is_some());
    drop(lock.commit()?);
    assert_eq!(pending.json()?["decision"], "cancelled");
    life.finish(
        lab,
        "cancelled",
        &["issue", "consume", "receive", "cancel", "decide"],
    )?;

    // A real next selection waits on the head held by the decision. A later
    // Core commit cannot revoke an already completed private offer.
    let mut life = Life::new(lab, 21, "decision-before-core")?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    assert_eq!(life.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    let mut publisher = life.session(c)?;
    let mut lock = publisher.lock(Some(life.id()))?;
    let next = lab.cli(
        &lab.owner,
        "reference-run",
        &["step", &life.agent, "life", "visit.2"],
    )?;
    wait_login(lab, &life, &lab.owner.user, 1)?;
    lock.decide(false)?;
    assert_eq!(lock.commit()?["decision"], "offered");
    life.verify_advance(lab, next.json()?)?;
    life.events(lab)?;
    receive_once(lab, &life)?;
    life.finish(lab, "offered", COMPLETE)?;

    // The inverse order. Hold the actual head update open until a new
    // decision process has reached FOR UPDATE on that row.
    let mut life = Life::new(lab, 22, "pending-writer")?;
    life.issue(lab)?;
    life.consume(c)?;
    life.receive(c, true)?;
    assert_eq!(life.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    let mut owner = lab.owner.connect()?;
    let mut update = owner.transaction()?;
    assert_eq!(
        update.execute(
            "UPDATE emo_store.agent_heads SET writer_epoch=writer_epoch+1
        WHERE agent_id=$1 AND branch_id='life' AND state_revision=3 AND writer_epoch=2",
            &[&life.agent]
        )?,
        1
    );
    let decide = life.cli(lab, "decide", &[])?;
    wait_for(lab, &life, 1)?;
    update.commit()?;
    assert_eq!(decide.json()?["decision"], "writer_changed");
    life.baseline = life::snapshot(&mut owner)?;
    save(&life.dir.join("after-writer.json"), &life.baseline)?;
    life.finish(lab, "writer_changed", COMPLETE)
}
