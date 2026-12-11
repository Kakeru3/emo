use persistence::{Commit, Delivery, Error, Message, Scope, Source, Store, digest};
use postgres::{Client, NoTls};
use std::{env, sync::Barrier, thread, time::SystemTime};

fn url() -> String {
    env::var("EMO_TEST_DATABASE_URL").expect("set EMO_TEST_DATABASE_URL to a disposable database")
}

fn connection() -> Store {
    Store::connect(&url()).unwrap()
}

fn test_store() -> Store {
    let mut store = connection();
    store.init().unwrap();
    store
}

fn unique(prefix: &str) -> String {
    let ns = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}-{}-{ns}", std::process::id())
}

fn scope(agent_id: &str) -> Scope<'_> {
    Scope {
        agent_id,
        branch_id: "control",
    }
}

fn source(seq: i64) -> Source<'static> {
    Source {
        world_id: "world",
        world_epoch: 1,
        world_boot_id: "server-1",
        source_id: "eye",
        source_boot_id: "eye-1",
        source_seq: seq,
    }
}

fn commit<'a>(
    id: &'a str,
    expected_revision: i64,
    state: &'a [u8],
    inputs: &'a [&'a str],
    messages: &'a [Message],
) -> Commit<'a> {
    Commit {
        id,
        expected_revision,
        state,
        digest: digest(state),
        inputs,
        messages,
    }
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn journal_preserves_original_bytes_and_source_identity() {
    let mut store = test_store();
    let agent = unique("journal");
    let writer = store.acquire(scope(&agent)).unwrap();
    let original = br#"{"a":1}"#;
    let first = store.ingest(writer, "r1", source(1), original).unwrap();
    let repeated = store.ingest(writer, "r1", source(1), original).unwrap();
    assert!(!first.duplicate);
    assert!(repeated.duplicate);
    assert_eq!(first.sequence, repeated.sequence);
    for (id, seq, payload) in [
        ("r1", 1, &br#"{ "a":1}"#[..]),
        ("different", 1, original),
        ("r1", 2, original),
    ] {
        let Error::ConflictingInput(qid) =
            store.ingest(writer, id, source(seq), payload).unwrap_err()
        else {
            panic!("conflict must be quarantined")
        };
        let mut sql = Client::connect(&url(), NoTls).unwrap();
        assert_eq!(
            sql.query_one(
                "SELECT payload FROM emo_store.quarantined_inputs WHERE quarantine_id=$1",
                &[&qid]
            )
            .unwrap()
            .get::<_, &[u8]>(0),
            payload
        );
    }
    let next = Source {
        world_boot_id: "server-2",
        ..source(1)
    };
    let second = store.ingest(writer, "r2", next, b"next").unwrap();
    assert!(second.sequence > first.sequence);
    assert_eq!(store.input(scope(&agent), "r1").unwrap().unwrap(), original);
    assert_eq!(
        store.pending_inputs(scope(&agent)).unwrap(),
        [
            (first.sequence, "r1".into()),
            (second.sequence, "r2".into())
        ]
    );
    let mut sql = Client::connect(&url(), NoTls).unwrap();
    assert!(
        sql.execute(
            "UPDATE emo_store.input_journal SET payload=''::bytea WHERE agent_id=$1",
            &[&agent]
        )
        .is_err()
    );
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn transaction_failure_rolls_back_frame_consumption_and_outbox() {
    let mut store = test_store();
    let agent = unique("rollback");
    let writer = store.acquire(scope(&agent)).unwrap();
    store.ingest(writer, "evt", source(3), b"A").unwrap();
    let state = [255, 0, 1, 200];
    let bad_messages = [
        Message {
            id: "step",
            payload: b"first",
        },
        Message {
            id: "step",
            payload: b"second",
        },
    ];
    assert!(
        store
            .commit(writer, commit("tx", 0, &state, &["evt"], &bad_messages))
            .is_err()
    );
    assert!(store.frame(scope(&agent), None).unwrap().is_none());
    assert!(store.outbox(scope(&agent), None).unwrap().is_empty());
    assert_eq!(store.pending_inputs(scope(&agent)).unwrap().len(), 1);
    let messages = &bad_messages[..1];
    let bad_digest = Commit {
        digest: [0; 32],
        ..commit("tx", 0, &state, &["evt"], messages)
    };
    assert!(matches!(
        store.commit(writer, bad_digest),
        Err(Error::DigestMismatch)
    ));
    assert_eq!(
        store
            .commit(writer, commit("tx", 0, &state, &["evt"], messages))
            .unwrap(),
        1
    );
    drop(store);
    let mut store = connection();
    assert_eq!(
        store.committed_revision(scope(&agent), "tx").unwrap(),
        Some(1)
    );
    let frame = store.frame(scope(&agent), None).unwrap().unwrap();
    assert_eq!(frame.state, state);
    assert_eq!(frame.digest, digest(&state));
    assert_eq!(frame.inputs, ["evt"]);
    assert_eq!(frame.message_ids, ["step"]);
    assert!(store.pending_inputs(scope(&agent)).unwrap().is_empty());
    assert!(
        store
            .commit(writer, commit("again", 1, b"invalid", &["evt"], &[]))
            .is_err()
    );
    assert!(
        store
            .commit(writer, commit("orphan", 1, b"invalid", &["missing"], &[]))
            .is_err()
    );
    assert_eq!(
        store
            .commit(writer, commit("next", 1, b"v2", &[], &[]))
            .unwrap(),
        2
    );
    assert_eq!(store.frame(scope(&agent), Some(1)).unwrap().unwrap(), frame);
    assert_eq!(
        store.frame(scope(&agent), None).unwrap().unwrap().state,
        b"v2"
    );
    let other = Scope {
        branch_id: "separate",
        ..scope(&agent)
    };
    assert!(store.frame(other, None).unwrap().is_none());
    assert!(store.input(other, "evt").unwrap().is_none());
    assert!(store.outbox(other, None).unwrap().is_empty());
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn concurrent_compare_and_swap_and_claim_only_allow_one_winner() {
    let mut store = test_store();
    let agent = unique("races");
    let writer = store.acquire(scope(&agent)).unwrap();
    let messages = [Message {
        id: "step",
        payload: b"unique",
    }];
    let gate = Barrier::new(2);
    let commit_once = || {
        let mut store = connection();
        gate.wait();
        store.commit(writer, commit("same-tx", 0, b"opaque", &[], &messages))
    };
    thread::scope(|pool| {
        let a = pool.spawn(commit_once);
        let b = pool.spawn(commit_once);
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(results.iter().filter(|r| matches!(r, Ok(1))).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Err(Error::StaleRevision { actual: 1, .. })))
                .count(),
            1
        );
    });
    assert!(store.confirm(writer, "step", b"too-early").is_err());
    assert_eq!(
        store.outbox(scope(&agent), Some("step")).unwrap()[0].delivery,
        Delivery::Pending
    );
    let claim_once = || {
        let mut store = connection();
        gate.wait();
        store.claim(writer, "step")
    };
    thread::scope(|pool| {
        let a = pool.spawn(claim_once);
        let b = pool.spawn(claim_once);
        let res = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(
            res.iter()
                .filter(|v| v.as_ref().is_ok_and(|x| x == b"unique"))
                .count(),
            1
        );
        assert_eq!(
            res.iter()
                .filter(|v| matches!(v, Err(Error::AlreadyClaimed)))
                .count(),
            1
        );
    });
    // Both dispatcher connections have disappeared without producing a receipt.
    let mut reopened = connection();
    assert_eq!(
        reopened.outbox(scope(&agent), None).unwrap()[0].delivery,
        Delivery::Unknown
    );
    let new = reopened.acquire(scope(&agent)).unwrap();
    assert!(matches!(
        store.confirm(writer, "step", b"old"),
        Err(Error::Fenced)
    ));
    reopened.confirm(new, "step", b"receipt").unwrap();
    reopened.confirm(new, "step", b"receipt").unwrap();
    assert!(matches!(
        reopened.confirm(new, "step", b"different"),
        Err(Error::ReceiptConflict)
    ));
    let record = &reopened.outbox(scope(&agent), None).unwrap()[0];
    assert_eq!(record.delivery, Delivery::Confirmed);
    assert_eq!(record.evidence.as_deref(), Some(&b"receipt"[..]));
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn simultaneous_takeovers_fence_stale_writes() {
    let mut store = test_store();
    let agent = unique("fencing");
    let scope = scope(&agent);
    let old = store.acquire(scope).unwrap();
    store
        .commit(
            old,
            commit(
                "old",
                0,
                b"v1",
                &[],
                &[Message {
                    id: "earlier-intent",
                    payload: b"old epoch",
                }],
            ),
        )
        .unwrap();
    let gate = Barrier::new(2);
    let takeover = || {
        let mut store = connection();
        gate.wait();
        store.acquire(scope).unwrap()
    };
    let current = thread::scope(|pool| {
        let a = pool.spawn(takeover);
        let b = pool.spawn(takeover);
        let mut tokens = [a.join().unwrap(), b.join().unwrap()];
        tokens.sort_by_key(|w| w.epoch);
        assert_eq!(tokens.map(|w| w.epoch), [old.epoch + 1, old.epoch + 2]);
        assert!(matches!(
            store.commit(tokens[0], commit("fenced", 1, b"no", &[], &[])),
            Err(Error::Fenced)
        ));
        tokens[1]
    });
    assert!(matches!(
        store.ingest(old, "late", source(0), b""),
        Err(Error::Fenced)
    ));
    assert!(matches!(
        store.claim(old, "earlier-intent"),
        Err(Error::Fenced)
    ));
    assert!(matches!(
        store.claim(current, "earlier-intent"),
        Err(Error::PriorEpoch)
    ));
    assert_eq!(
        store
            .commit(current, commit("new", 1, b"v2", &[], &[]))
            .unwrap(),
        2
    );
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn disconnect_during_commit_discards_its_unpublished_changes() {
    let mut store = test_store();
    let agent = unique("disconnect");
    let scope = scope(&agent);
    let writer = store.acquire(scope).unwrap();
    store
        .commit(writer, commit("baseline", 0, b"before", &[], &[]))
        .unwrap();
    store.ingest(writer, "evt", source(0), b"waiting").unwrap();

    // Hold the unique message key in an independent, uncommitted transaction.
    // The writer blocks on its final insert, after its frame and input application.
    let mut blocker = Client::connect(&url(), NoTls).unwrap();
    let blocker_pid: i32 = blocker
        .query_one("SELECT pg_backend_pid()", &[])
        .unwrap()
        .get(0);
    let mut tx = blocker.transaction().unwrap();
    tx.execute(
        "INSERT INTO emo_store.outbound_messages
        (agent_id,branch_id,message_id,revision,payload) VALUES ($1,$2,'step',1,'hold')",
        &[&agent, &scope.branch_id],
    )
    .unwrap();

    let mut observer = Client::connect(&url(), NoTls).unwrap();
    thread::scope(|pool| {
        let trying = pool.spawn(|| {
            let mut store = connection();
            store.commit(
                writer,
                commit(
                    "lost",
                    1,
                    b"after",
                    &["evt"],
                    &[Message {
                        id: "step",
                        payload: b"action",
                    }],
                ),
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let blocked = loop {
            let rows = observer
                .query(
                    "SELECT pid FROM pg_catalog.pg_stat_activity
                WHERE $1 = ANY(pg_catalog.pg_blocking_pids(pid))",
                    &[&blocker_pid],
                )
                .unwrap();
            if let Some(row) = rows.first() {
                break Some(row.get::<_, i32>(0));
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        if let Some(pid) = blocked {
            assert!(
                observer
                    .query_one("SELECT pg_terminate_backend($1)", &[&pid])
                    .unwrap()
                    .get::<_, bool>(0)
            );
        }
        tx.rollback().unwrap();
        assert!(
            blocked.is_some(),
            "writer never reached the blocked outbox insertion"
        );
        assert!(trying.join().unwrap().is_err());
    });

    assert_eq!(store.frame(scope, None).unwrap().unwrap().state, b"before");
    assert_eq!(store.committed_revision(scope, "lost").unwrap(), None);
    assert!(store.outbox(scope, None).unwrap().is_empty());
    assert_eq!(store.pending_inputs(scope).unwrap().len(), 1);
    assert_eq!(
        store
            .commit(
                writer,
                commit(
                    "lost",
                    1,
                    b"after",
                    &["evt"],
                    &[Message {
                        id: "step",
                        payload: b"action"
                    }]
                )
            )
            .unwrap(),
        2
    );
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database"]
fn local_enqueue_excludes_takeover_but_preserves_same_branch_core_progress() {
    use persistence::EnqueueAuthority;
    use std::{sync::mpsc, time::Duration};
    let agent = unique("local-enqueue");
    let mut store = test_store();
    let writer = store.acquire(scope(&agent)).unwrap();
    let messages = [
        Message {
            id: "first",
            payload: b"respawn",
        },
        Message {
            id: "other",
            payload: b"look",
        },
    ];
    store
        .commit(writer, commit("origin", 0, b"body", &[], &messages))
        .unwrap();
    let mut admission = EnqueueAuthority::connect(&url(), std::process::id()).unwrap();
    assert!(admission.begin(writer, "first", b"respawn").is_err());
    store.claim(writer, "first").unwrap();
    store.claim(writer, "other").unwrap();
    assert!(admission.begin(writer, "first", b"changed bytes").is_err());
    let grant = admission.begin(writer, "first", b"respawn").unwrap();
    let mut sql = Client::connect(&url(), NoTls).unwrap();
    let pid:i32=sql.query_one("SELECT pid FROM pg_locks WHERE locktype='advisory' AND objsubid=2
        AND classid=hashtext('emo.enqueue/' || $1)::oid AND objid=hashtext('control')::oid AND granted",
        &[&agent]).unwrap().get(0);
    thread::scope(|threads| {
        let (tx, rx) = mpsc::channel();
        let takeover = threads.spawn(move || {
            let mut successor = connection();
            tx.send(successor.acquire(writer.scope).map(|w| w.epoch))
                .unwrap();
        });
        let end = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if sql.query_one("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))",&[&pid]).unwrap().get::<_,bool>(0) { break; }
            assert!(
                std::time::Instant::now() < end,
                "expected a queued writer takeover"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            store
                .commit(writer, commit("body.next", 1, b"independent", &[], &[]))
                .unwrap(),
            2
        );
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        grant.close().unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            writer.epoch + 1
        );
        takeover.join().unwrap();
    });
    assert!(admission.begin(writer, "other", b"look").is_err());
    assert!(admission.begin(writer, "first", b"respawn").is_err());
    assert_eq!(
        store.outbox(writer.scope, Some("first")).unwrap()[0].delivery,
        Delivery::Unknown
    );
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 database and Linux procfs"]
fn database_session_loss_keeps_interlock_until_exact_actuator_exit() {
    use persistence::EnqueueAuthority;
    let mut child = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .unwrap();
    let agent = unique("local-disconnect");
    let mut store = test_store();
    let writer = store.acquire(scope(&agent)).unwrap();
    store
        .commit(
            writer,
            commit(
                "origin",
                0,
                b"v1",
                &[],
                &[Message {
                    id: "one",
                    payload: b"respawn",
                }],
            ),
        )
        .unwrap();
    let mut admission = EnqueueAuthority::connect(&url(), child.id()).unwrap();
    let bytes = store.claim(writer, "one").unwrap();
    let guard = admission.begin(writer, "one", &bytes).unwrap();
    let mut observer = Client::connect(&url(), NoTls).unwrap();
    let killed:bool=observer.query_one("SELECT pg_terminate_backend(pid,1000) FROM pg_locks WHERE locktype='advisory' AND objsubid=2
        AND classid=hashtext('emo.enqueue/' || $1)::oid AND objid=hashtext('control')::oid AND granted",&[&agent]).unwrap().get(0);
    assert!(killed);
    assert!(guard.close().is_err());
    assert!(store.acquire(writer.scope).is_err());
    assert!(store.recover_enqueue(writer.scope, "one").is_err());
    assert_eq!(
        store
            .commit(writer, commit("body.next", 1, b"body", &[], &[]))
            .unwrap(),
        2
    );
    child.kill().unwrap();
    child.wait().unwrap();
    store.recover_enqueue(writer.scope, "one").unwrap();
    store.recover_enqueue(writer.scope, "one").unwrap();
    let new = store.acquire(writer.scope).unwrap();
    assert_eq!(new.epoch, writer.epoch + 1);
    assert!(store.claim(new, "one").is_err());
    assert_eq!(
        store.outbox(writer.scope, Some("one")).unwrap()[0].delivery,
        Delivery::Unknown
    );
}
