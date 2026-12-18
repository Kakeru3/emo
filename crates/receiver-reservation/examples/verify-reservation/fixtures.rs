use crate::pg::{Cluster, Db, other};
use anyhow::{Context, Result, ensure};
use persistence::{
    Commit, Delivery, EnqueueAuthority, Error, Message, Scope, Source, Store, Writer, digest,
};
use postgres::Client;
use serde_json::json;
use std::{
    env, fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const ID: &str = "pulse";

pub fn scope(agent: &str) -> Scope<'_> {
    Scope {
        agent_id: agent,
        branch_id: "main",
    }
}

pub fn state(agent: &str, revision: i64) -> Vec<u8> {
    let mut bytes = vec![0x43; 8192];
    bytes[128..128 + agent.len()].copy_from_slice(agent.as_bytes());
    bytes[2048..2056].copy_from_slice(&revision.to_be_bytes());
    bytes
}

pub fn advance(
    store: &mut Store,
    writer: Writer<'_>,
    revision: i64,
    messages: &[Message<'_>],
) -> Result<()> {
    let agent = writer.scope.agent_id;
    let record = format!("eye-{revision}");
    let input = format!("reference/{agent}/{revision}");
    let ack = store.ingest(
        writer,
        &record,
        Source {
            world_id: "synthetic",
            world_epoch: 1,
            world_boot_id: "fixed",
            source_id: "eye",
            source_boot_id: "first",
            source_seq: revision,
        },
        input.as_bytes(),
    )?;
    ensure!(
        !ack.duplicate
            && ack.sequence > 0
            && store.input(writer.scope, &record)?.as_deref() == Some(input.as_bytes()),
        "missing ingest"
    );
    let bytes = state(agent, revision);
    let stored = store.commit(
        writer,
        Commit {
            id: &format!("frame-{revision}"),
            expected_revision: revision - 1,
            state: &bytes,
            digest: digest(&bytes),
            inputs: &[&record],
            messages,
        },
    )?;
    let frame = store.frame(writer.scope, None)?.context("missing frame")?;
    ensure!(
        stored == revision
            && frame.state == bytes
            && frame.inputs == [record]
            && frame.writer_epoch == writer.epoch
            && frame.revision == revision,
        "incomplete Core commit"
    );
    Ok(())
}

pub fn wait_block(db: &Db, observer: &mut Client, waiter: i32, blocker: i32) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(1);
    loop {
        if let Some(row) = observer.query_opt(
            "SELECT query,wait_event,pg_blocking_pids(pid)
            FROM pg_stat_activity WHERE pid=$1 AND $2=ANY(pg_blocking_pids(pid))",
            &[&waiter, &blocker],
        )? {
            return db.event(json!({"waiting":waiter,"blockers":row.get::<_,Vec<i32>>(2),
                "query":row.get::<_,&str>(0),"wait_event":row.get::<_,Option<String>>(1)}));
        }
        ensure!(
            Instant::now() < end,
            "no synchronized wait of pid {waiter} for {blocker}"
        );
        thread::sleep(Duration::from_millis(1));
    }
}

pub fn pid(sql: &mut Client) -> Result<i32> {
    Ok(sql.query_one("SELECT pg_backend_pid()", &[])?.get(0))
}

fn wait_init(sql: &mut Client, db: &Db, count: usize) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let waiters=sql.query("SELECT pid,pg_blocking_pids(pid) FROM pg_stat_activity
            WHERE datname=current_database() AND query='SELECT pg_advisory_xact_lock(7104383441792380)'
            AND cardinality(pg_blocking_pids(pid))>0",&[])?;
        if waiters.len() == count {
            let proof: Vec<_> = waiters
                .iter()
                .map(|r| (r.get::<_, i32>(0), r.get::<_, Vec<i32>>(1)))
                .collect();
            return db.event(json!({"init_waiters":proof}));
        }
        ensure!(Instant::now() < end, "init never waited");
        thread::sleep(Duration::from_millis(2));
    }
}

fn init_race(db: &Db, dedicated_first: bool) -> Result<()> {
    let mut observer = db.sql()?;
    let mut blocker = db.sql()?;
    let mut tx = blocker.transaction()?;
    tx.query_one("SELECT pg_advisory_xact_lock(7104383441792380)", &[])?;
    let normal = || Store::connect(&db.url)?.init_with_frame_storage(Some(db.profile));
    let dedicated = || Store::connect(&db.url)?.init_with_receiver_reservation(db.profile);
    let (first, second) = thread::scope(|threads| -> Result<_> {
        let a = threads.spawn(|| {
            if dedicated_first {
                dedicated()
            } else {
                normal()
            }
        });
        wait_init(&mut observer, db, 1)?;
        let b = threads.spawn(|| {
            if dedicated_first {
                normal()
            } else {
                dedicated()
            }
        });
        wait_init(&mut observer, db, 2)?;
        tx.commit()?;
        Ok((a.join().unwrap(), b.join().unwrap()))
    })?;
    first?;
    ensure!(
        matches!(second, Err(Error::MigrationMismatch)),
        "mixed init"
    );
    let versions: i64 = observer
        .query_one("SELECT count(*) FROM schema_versions", &[])?
        .get(0);
    ensure!(
        versions == if dedicated_first { 3 } else { 2 },
        "wrong version count"
    );
    db.event(json!({"dedicated_first":dedicated_first,"registrations":versions}))
}

pub fn init_checks(cluster: &Cluster, db: &Db, ordinary: &Db) -> Result<()> {
    init_race(db, true)?;
    init_race(ordinary, false)?;
    let mut store = db.store()?;
    store.init_with_receiver_reservation(db.profile)?;
    ensure!(
        matches!(
            store.init_with_receiver_reservation(other(db.profile)),
            Err(Error::FrameProfileMismatch)
        ),
        "wrong profile"
    );
    ensure!(
        matches!(store.init(), Err(Error::MigrationMismatch)),
        "ordinary init accepted"
    );
    let empty = cluster.database("objects", db.profile)?;
    let mut sql = empty.sql()?;
    sql.batch_execute("CREATE TABLE public.other_object(n int)")?;
    ensure!(
        matches!(
            empty.store()?.init_with_receiver_reservation(db.profile),
            Err(Error::DatabaseNotEmpty { .. })
        ),
        "existing object accepted"
    );
    sql.batch_execute("DROP TABLE public.other_object; CREATE SCHEMA emo_store")?;
    ensure!(
        matches!(
            empty.store()?.init_with_receiver_reservation(db.profile),
            Err(Error::MigrationMismatch)
        ),
        "empty schema accepted"
    );
    let damaged = cluster.database("damaged", db.profile)?;
    let mut store = damaged.store()?;
    store.init_with_receiver_reservation(db.profile)?;
    crate::cases::registration_replacement(&damaged)?;
    let mut sql = damaged.sql()?;
    let mut reject = |change: &str, undo: &str| -> Result<()> {
        sql.batch_execute(change)?;
        ensure!(
            matches!(
                store.init_with_receiver_reservation(db.profile),
                Err(Error::MigrationMismatch)
            ) && damaged.supervisor().is_err(),
            "accepted incomplete store: {change}"
        );
        damaged.event(json!({"rejected":change}))?;
        if !undo.is_empty() {
            sql.batch_execute(undo)?;
            store.init_with_receiver_reservation(db.profile)?;
        }
        Ok(())
    };
    reject(
        "ALTER TABLE receiver_reservations DISABLE TRIGGER retire_once",
        "ALTER TABLE receiver_reservations ENABLE TRIGGER retire_once",
    )?;
    reject(
        "ALTER TABLE receiver_reservations RENAME TO missing_physical",
        "ALTER TABLE missing_physical RENAME TO receiver_reservations",
    )?;
    let relation = if db.profile == persistence::FrameStorage::Raw {
        "core_frames"
    } else {
        "anchor_frames_v1"
    };
    reject(
        &format!("ALTER TABLE {relation} RENAME TO wrong_frame"),
        &format!("ALTER TABLE wrong_frame RENAME TO {relation}"),
    )?;
    reject("ALTER TABLE schema_versions DISABLE TRIGGER version_fact;
        UPDATE schema_versions SET sql_digest=sha256('wrong') WHERE version=3;
        ALTER TABLE schema_versions ENABLE TRIGGER version_fact",
        "ALTER TABLE schema_versions DISABLE TRIGGER version_fact;
        UPDATE schema_versions SET sql_digest=(SELECT migration_digests[3] FROM receiver_registration) WHERE version=3;
        ALTER TABLE schema_versions ENABLE TRIGGER version_fact")?;
    reject("ALTER TABLE schema_versions DISABLE TRIGGER version_fact;
        DELETE FROM schema_versions WHERE version=3; ALTER TABLE schema_versions ENABLE TRIGGER version_fact",
        "INSERT INTO schema_versions SELECT 3,migration_digests[3] FROM receiver_registration")?;
    reject(
        "ALTER TABLE receiver_reservations DROP CONSTRAINT live_writer",
        "",
    )?;
    Ok(())
}

fn delivery(store: &mut Store, writer: Writer<'_>, id: &str, expected: Delivery) -> Result<()> {
    let records = store.outbox(writer.scope, Some(id))?;
    ensure!(
        records.len() == 1
            && records[0].delivery == expected
            && records[0].committed_epoch == writer.epoch,
        "wrong delivery {id}"
    );
    Ok(())
}

pub fn ordinary(cluster: &Cluster, db: &Db) -> Result<()> {
    cluster.regression(db)?;
    cluster.legacy(db, &["init"], None)?;
    ensure!(
        cluster.legacy(db, &["acquire", "standard", "main"], None)? == b"1\n",
        "legacy acquire"
    );
    let mut store = db.store()?;
    let writer = Writer {
        scope: scope("standard"),
        epoch: 1,
    };
    let messages = ["pending", "unknown", "confirmed", "open"].map(|id| Message {
        id,
        payload: id.as_bytes(),
    });
    advance(&mut store, writer, 1, &messages)?;
    advance(&mut store, writer, 2, &[])?;
    ensure!(
        cluster.legacy(db, &["replay", "standard", "main"], None)? == state("standard", 2),
        "replay"
    );
    for id in ["unknown", "confirmed", "open"] {
        ensure!(
            cluster.legacy(db, &["claim", "standard", "main", "1", id], None)? == id.as_bytes(),
            "old claim"
        );
    }
    let evidence = db.area.join(format!("{}.receipt", db.name));
    fs::write(&evidence, b"ordinary-only")?;
    cluster.legacy(
        db,
        &[
            "confirm",
            "standard",
            "main",
            "1",
            "confirmed",
            evidence.to_str().context("path")?,
        ],
        None,
    )?;
    let mut guard = EnqueueAuthority::connect(&db.url, std::process::id())?;
    guard.begin(writer, "unknown", b"unknown")?.close()?;
    let mut child = Command::new(env::current_exe()?)
        .arg("--idle")
        .env_clear()
        .stdin(Stdio::piped())
        .spawn()?;
    db.event(json!({"idle":child.id(),"args":["--idle"]}))?;
    let mut guard = EnqueueAuthority::connect(&db.url, child.id())?;
    drop(guard.begin(writer, "open", b"open")?);
    ensure!(
        matches!(
            store.init_with_receiver_reservation(db.profile),
            Err(Error::MigrationMismatch)
        ),
        "converted ordinary"
    );
    ensure!(
        matches!(
            store.recover_enqueue(writer.scope, "open"),
            Err(Error::AdmissionDenied)
        ),
        "live recovery"
    );
    let status = child.wait()?;
    ensure!(status.success(), "idle child failed");
    db.event(json!({"idle_reaped":child.id(),"status":status.to_string()}))?;
    cluster.legacy(db, &["recover-enqueue", "standard", "main", "open"], None)?;
    for (id, expected) in [
        ("pending", Delivery::Pending),
        ("unknown", Delivery::Unknown),
        ("confirmed", Delivery::Confirmed),
        ("open", Delivery::Unknown),
    ] {
        delivery(&mut store, writer, id, expected)?;
    }
    let row=db.sql()?.query_one("SELECT closed_by,(SELECT evidence FROM dispatch_receipts WHERE agent_id='standard'),
        (SELECT count(*) FROM schema_versions) FROM dispatch_admissions WHERE agent_id='standard' AND message_id='open'",&[])?;
    ensure!(
        row.get::<_, &str>(0) == "observed_exit"
            && row.get::<_, &[u8]>(1) == b"ordinary-only"
            && row.get::<_, i64>(2) == 2,
        "ordinary history"
    );
    ensure!(store.acquire(writer.scope)?.epoch == 2, "ordinary takeover");
    Ok(())
}

pub fn migration(db: &Db) -> Result<()> {
    const ORIGINAL: &str = include_str!("../../../persistence/migrations/0001_state_store.sql");
    let mut sql = db.sql()?;
    sql.batch_execute("CREATE SCHEMA emo_store;
        CREATE TABLE schema_versions(version integer PRIMARY KEY,sql_digest bytea NOT NULL CHECK(octet_length(sql_digest)=32))")?;
    sql.batch_execute(ORIGINAL)?;
    sql.execute(
        "INSERT INTO schema_versions VALUES(1,$1)",
        &[&digest(ORIGINAL.as_bytes()).as_slice()],
    )?;
    let mut store = db.store()?;
    let writer = store.acquire(scope("legacy"))?;
    let messages = ["pending", "unknown", "confirmed"].map(|id| Message {
        id,
        payload: id.as_bytes(),
    });
    advance(&mut store, writer, 1, &messages)?;
    store.claim(writer, "unknown")?;
    store.claim(writer, "confirmed")?;
    store.confirm(writer, "confirmed", b"before migration")?;
    ensure!(
        matches!(
            store.init_with_receiver_reservation(db.profile),
            Err(Error::MigrationMismatch)
        ),
        "old migration upgraded"
    );
    store.init()?;
    store.init()?;
    let mut old = EnqueueAuthority::connect(&db.url, std::process::id())?;
    ensure!(
        matches!(
            old.begin(writer, "unknown", b"unknown"),
            Err(Error::AdmissionDenied)
        ),
        "legacy admitted"
    );
    ensure!(
        store.claim(writer, "pending")? == b"pending",
        "pending bytes"
    );
    old.begin(writer, "pending", b"pending")?.close()?;
    ensure!(
        matches!(store.claim(writer, "pending"), Err(Error::AlreadyClaimed))
            && matches!(
                old.begin(writer, "pending", b"pending"),
                Err(Error::AdmissionDenied)
            ),
        "repeated legacy"
    );
    let row = sql.query_one(
        "SELECT (SELECT count(*) FROM legacy_dispatch_claims),
        (SELECT count(*) FROM dispatch_admissions),(SELECT count(*) FROM schema_versions),
        (SELECT evidence FROM dispatch_receipts)",
        &[],
    )?;
    ensure!(
        row.get::<_, i64>(0) == 2
            && row.get::<_, i64>(1) == 1
            && row.get::<_, i64>(2) == 2
            && row.get::<_, &[u8]>(3) == b"before migration",
        "migration rows"
    );
    delivery(&mut store, writer, "unknown", Delivery::Unknown)?;
    delivery(&mut store, writer, "confirmed", Delivery::Confirmed)?;
    db.event(json!({"legacy":2,"pending_admitted":1,"new_legacy_admissions":0}))
}
