use crate::{
    fixtures::{ID, advance, pid, scope, state, wait_block},
    pg::{Cluster, Db},
};
use anyhow::{Context, Result, ensure};
use emo_receiver_reservation::{Mode, Permit, Receiver, Signal, Supervisor, check_departure};
use persistence::{Delivery, EnqueueAuthority, Error, Message, Store, Writer};
use postgres::{Client, error::SqlState};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    os::unix::process::ExitStatusExt,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const TAKEOVER:&str="INSERT INTO agent_heads (agent_id,branch_id,writer_epoch) VALUES($1,'main',1)
    ON CONFLICT(agent_id,branch_id) DO UPDATE SET writer_epoch=agent_heads.writer_epoch+1 RETURNING writer_epoch";
const DIRECT: &str =
    "UPDATE agent_heads SET writer_epoch=writer_epoch+1 WHERE agent_id=$1 AND branch_id='main'";

fn now() -> Result<i64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: one valid timespec. Use the same host clock as the child.
    ensure!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) } == 0,
        "clock"
    );
    Ok(t.tv_sec * 1_000_000_000 + t.tv_nsec)
}

fn postgres_refusal(db: &Db, error: postgres::Error, code: &SqlState, reason: &str) -> Result<()> {
    let failure = error.as_db_error().context("no server error")?;
    ensure!(
        failure.code() == code
            && (failure.message().contains(reason)
                || failure.constraint() == Some(reason)
                || failure.column() == Some(reason)),
        "wrong refusal: {error:?}"
    );
    db.event(json!({"sqlstate":code.code(),"message":failure.message(),"reason":reason}))
}

fn refused<T>(db: &Db, result: Result<T>, reason: &str) -> Result<()> {
    let error = result.err().context("unexpected success")?;
    ensure!(
        format!("{error:#}").contains(reason),
        "expected {reason}, got {error:#}"
    );
    db.event(json!({"refused":format!("{error:#}")}))
}

fn inspect(db: &Db, receiver: &Receiver) -> Result<()> {
    let child = receiver.pid();
    let cmdline = fs::read(format!("/proc/{child}/cmdline"))?;
    let paths = receiver.inspect()?;
    let mut measured = Vec::new();
    for entry in fs::read_dir(format!("/proc/{child}/fd"))? {
        let entry = entry?;
        let fd = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("fd"))?;
        let flags = fs::read_to_string(format!("/proc/{child}/fdinfo/{fd}"))?;
        let flags = flags
            .lines()
            .find_map(|s| s.strip_prefix("flags:"))
            .context("missing flags")?;
        ensure!(
            i32::from_str_radix(flags.trim(), 8)? & libc::O_CLOEXEC != 0,
            "inheritable fd"
        );
        measured.push(format!("{fd}:{}", fs::read_link(entry.path())?.display()));
    }
    measured.sort();
    ensure!(
        paths == measured
            && paths.len() == 4
            && fs::read(format!("/proc/{child}/environ"))?.is_empty()
            && fs::read_dir(format!("/proc/{child}/task"))?.count() == 1
            && fs::read_to_string(format!("/proc/{child}/task/{child}/children"))?
                .trim()
                .is_empty(),
        "independent receiver check"
    );
    db.event(json!({"child":child,"argv":std::str::from_utf8(&cmdline)?.split_terminator('\0').collect::<Vec<_>>(),
        "fds":measured,"cloexec":true,"audit":receiver.audit(),"empty_environment":true,"descendants":0}))
}

fn markers(receiver: &Receiver) -> Result<String> {
    Ok(fs::read_to_string(receiver.audit())?
        .lines()
        .filter(|l| *l == "S" || *l == "T")
        .collect())
}

fn verify_counts(db: &Db, agent: &str, expected: i64) -> Result<()> {
    let row = db.sql()?.query_one(
        "SELECT (SELECT count(*) FROM receiver_reservations WHERE agent_id=$1),
            (SELECT count(*) FROM dispatch_claims WHERE agent_id=$1),
            (SELECT count(*) FROM dispatch_admissions WHERE agent_id=$1),
            (SELECT count(*) FROM dispatch_receipts WHERE agent_id=$1),
            (SELECT writer_epoch FROM agent_heads WHERE agent_id=$1)",
        &[&agent],
    )?;
    let counts: [i64; 4] = std::array::from_fn(|i| row.get(i));
    ensure!(
        counts == [expected, expected, expected, 0],
        "wrong protected row counts"
    );
    db.event(json!({"scope":agent,"reservations_claims_tickets_receipts":counts,"epoch":row.get::<_,i64>(4)}))
}

struct Fixture {
    writer: Writer<'static>,
    store: Store,
    supervisor: Supervisor,
    receiver: Receiver,
    bytes: Vec<u8>,
}

impl Fixture {
    fn new(db: &Db, agent: &'static str, mode: Mode) -> Result<Self> {
        let mut store = db.store()?;
        let writer = store.acquire(scope(agent))?;
        ensure!(writer.epoch == 1, "not fresh");
        let supervisor = db.supervisor()?;
        let receiver = Receiver::launch(&supervisor, &db.area, writer, 1, ID, mode)?;
        inspect(db, &receiver)?;
        let bytes = receiver.original()?;
        advance(
            &mut store,
            writer,
            1,
            &[Message {
                id: ID,
                payload: &bytes,
            }],
        )?;
        let outbox = store.outbox(writer.scope, Some(ID))?;
        ensure!(
            outbox.len() == 1
                && outbox[0].delivery == Delivery::Pending
                && outbox[0].revision == 1
                && outbox[0].committed_epoch == writer.epoch,
            "not pending"
        );
        db.event(
            json!({"origin":agent,"message":ID,"sha256":hex::encode(persistence::digest(&bytes)),
            "pid":receiver.pid(),"backend":supervisor.backend()}),
        )?;
        Ok(Self {
            writer,
            store,
            supervisor,
            receiver,
            bytes,
        })
    }

    fn ask(&mut self, db: &Db) -> Result<i64> {
        let since = self.receiver.ask()?;
        db.event(json!({"scope":self.writer.scope.agent_id,"requested_ns":since}))?;
        Ok(since)
    }

    fn reserve(&mut self) -> Result<Permit> {
        self.supervisor
            .reserve(&self.receiver, self.writer, 1, ID, &self.bytes)
    }

    fn finish(&mut self, db: &Db, expected: &str) -> Result<()> {
        self.receiver.finish()?;
        ensure!(markers(&self.receiver)? == expected, "wrong local actions");
        db.event(json!({"reaped":self.receiver.pid(),"exit":0,"markers":expected}))
    }

    fn held(&mut self, db: &Db, boundary: Option<&str>) -> Result<()> {
        let status = self
            .supervisor
            .status(self.writer.scope, ID)?
            .context("reservation missing")?;
        ensure!(
            status.holding && status.closed_by.as_deref() == boundary && status.ticket > 0,
            "unexpected status"
        );
        db.event(json!({"holding":self.writer.scope.agent_id,"ticket":status.ticket,"closed_by":boundary}))
    }

    fn retire(&mut self, db: &Db, closed_by: &str) -> Result<()> {
        let a = self.writer.scope;
        let status = self.supervisor.retire(a, ID)?;
        ensure!(
            !status.holding
                && status.closed_by.as_deref() == Some(closed_by)
                && self.supervisor.retire(a, ID)? == status,
            "retirement mismatch"
        );
        let record = self.store.outbox(a, Some(ID))?;
        ensure!(
            record.len() == 1
                && record[0].delivery == Delivery::Unknown
                && record[0].evidence.is_none(),
            "spurious reconciliation"
        );
        verify_counts(db, a.agent_id, 1)?;
        db.event(json!({"retired":a.agent_id,"ticket":status.ticket,"closed_by":closed_by,"delivery":"UNKNOWN"}))
    }
}

// Replace a registration without changing the table's identity or disabling
// any UPDATE / DELETE guard. Change one registered fact at a time.
fn replace_versions(sql: &mut Client, last: i32, bad_digest: bool) -> Result<()> {
    let mut tx = sql.transaction()?;
    tx.batch_execute("TRUNCATE schema_versions")?;
    ensure!(
        tx.execute(
            "INSERT INTO schema_versions(version,sql_digest)
         SELECT CASE WHEN i=3 THEN $1::integer ELSE i END,
                CASE WHEN i=3 AND $2 THEN sha256('wrong') ELSE r.migration_digests[i] END
         FROM receiver_registration r CROSS JOIN generate_series(1,3) g(i)",
            &[&last, &bad_digest]
        )? == 3,
        "incomplete version fixture"
    );
    tx.commit()?;
    Ok(())
}

fn replace_anchor(sql: &mut Client, bytes: Option<&[u8]>) -> Result<()> {
    let mut tx = sql.transaction()?;
    tx.batch_execute("TRUNCATE frame_storage_registration")?;
    if let Some(bytes) = bytes {
        tx.execute(
            "INSERT INTO frame_storage_registration VALUES('anchored-v1',$1)",
            &[&bytes],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn ledger(sql: &mut Client) -> Result<String> {
    let row = sql.query_one(
        "SELECT encode(sha256(convert_to(jsonb_build_array(
            (SELECT jsonb_agg(to_jsonb(r) ORDER BY agent_id) FROM receiver_reservations r),
            (SELECT jsonb_agg(to_jsonb(c) ORDER BY agent_id) FROM dispatch_claims c),
            (SELECT jsonb_agg(to_jsonb(d) ORDER BY ticket) FROM dispatch_admissions d),
            (SELECT jsonb_agg(to_jsonb(x) ORDER BY agent_id) FROM dispatch_receipts x),
            (SELECT jsonb_agg(to_jsonb(h) ORDER BY agent_id) FROM agent_heads h),
            (SELECT jsonb_agg(to_jsonb(o) ORDER BY agent_id) FROM outbound_messages o)
        )::text,'UTF8')),'hex')",
        &[],
    )?;
    Ok(row.get(0))
}

pub fn registration_replacement(db: &Db) -> Result<()> {
    let mut sql = db.sql()?;
    // An already-retired ticket and an open ticket whose actual child has
    // exited. With intact registration both recovery calls would succeed.
    let mut retired = Fixture::new(db, "retired", Mode::Normal)?;
    retired.ask(db)?;
    drop(retired.reserve()?);
    retired.finish(db, "")?;
    retired.retire(db, "observed_exit")?;
    let mut open = Fixture::new(db, "open", Mode::Normal)?;
    open.ask(db)?;
    drop(open.reserve()?);
    open.finish(db, "")?;
    open.held(db, None)?;
    let anchor = Sha256::digest(include_bytes!(
        "../../../persistence/migrations/anchored_v1.sql"
    ));
    let mut cases = vec!["wrong_version", "wrong_digest"];
    if db.profile == persistence::FrameStorage::AnchoredV1 {
        cases.extend(["anchor_missing", "anchor_wrong"]);
    }
    db.event(json!({"registration_cases":cases}))?;
    for case in cases {
        let mut pending = Fixture::new(db, case, Mode::Normal)?;
        let scope = pending.writer.scope;
        ensure!(
            pending.supervisor.status(scope, ID)?.is_none(),
            "unexpected baseline ticket"
        );
        let before = ledger(&mut sql)?;
        pending.ask(db)?;
        let anchor_case = case.starts_with("anchor_");
        let last = if case == "wrong_version" { 4 } else { 3 };
        let bad_digest = case == "wrong_digest";
        let mut actual_anchor = None;
        if anchor_case {
            let wrong = Sha256::digest(b"wrong");
            let replacement = (case == "anchor_wrong").then_some(wrong.as_slice());
            replace_anchor(&mut sql, replacement)?;
            let actual = sql
                .query_opt(
                    "SELECT sql_digest FROM frame_storage_registration WHERE profile='anchored-v1'",
                    &[],
                )?
                .map(|row| row.get::<_, Vec<u8>>(0));
            ensure!(actual.as_deref() == replacement, "wrong anchor control");
            actual_anchor = actual.map(hex::encode);
        } else {
            replace_versions(&mut sql, last, bad_digest)?;
        }
        let facts = sql.query_one(
            "SELECT ARRAY(SELECT version FROM schema_versions ORDER BY version),
            migration_digests=ARRAY(SELECT sql_digest FROM schema_versions ORDER BY version),
            catalog_digest=receiver_layout_digest() FROM receiver_registration",
            &[],
        )?;
        let versions: Vec<i32> = facts.get(0);
        let matching: bool = facts.get(1);
        ensure!(
            versions == [1, 2, last] && matching != bad_digest && facts.get::<_, bool>(2),
            "registration control changed unrelated metadata"
        );
        db.event(json!({"registration_case":case,"versions":versions,"same_migration_digests":matching,
            "anchor_digest":actual_anchor,"catalog_unchanged":true,"backend":pending.supervisor.backend()}))?;
        let reason = if anchor_case {
            "wrong anchored storage registration"
        } else {
            "not the dedicated database"
        };
        for store in [&mut pending.store, &mut db.store()?] {
            ensure!(
                matches!(
                    store.init_with_receiver_reservation(db.profile),
                    Err(Error::MigrationMismatch)
                ),
                "Store accepted replaced registration"
            );
        }
        refused(db, db.supervisor(), reason)?;
        refused(db, pending.reserve(), reason)?;
        refused(db, pending.supervisor.status(scope, ID), reason)?;
        refused(db, pending.supervisor.retire(scope, ID), reason)?;
        for f in [&mut open, &mut retired] {
            refused(db, f.supervisor.status(f.writer.scope, ID), reason)?;
            refused(db, f.supervisor.retire(f.writer.scope, ID), reason)?;
        }
        verify_counts(db, case, 0)?;
        ensure!(
            before == ledger(&mut sql)? && markers(&pending.receiver)?.is_empty(),
            "registration refusal altered the ledger or signalled a receiver"
        );
        pending.finish(db, "")?;
        if anchor_case {
            replace_anchor(&mut sql, Some(anchor.as_slice()))?;
        } else {
            replace_versions(&mut sql, 3, false)?;
        }
        db.store()?.init_with_receiver_reservation(db.profile)?;
        ensure!(
            pending.supervisor.status(scope, ID)?.is_none()
                && db.supervisor()?.status(scope, ID)?.is_none()
                && pending.store.outbox(scope, Some(ID))?[0].delivery == Delivery::Pending,
            "reopen control"
        );
        open.held(db, None)?;
        retired.retire(db, "observed_exit")?;
        ensure!(
            before == ledger(&mut sql)?,
            "ledger changed on registration repair"
        );
        db.event(
            json!({"registration_passed":case,"ledger_before_and_after":before,
            "store_rejected":["existing","new"],"supervisor_rejected":["existing","new"],
            "reservation_rows_added":0,"status_and_retire_rejected":["pending","open","retired"],
            "no_signal":true,"intact_control_reopened":true}),
        )?;
    }
    open.retire(db, "observed_exit")
}

pub fn invalid_requests(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "invalid", Mode::Normal)?;
    let w = f.writer;
    let mut other = Receiver::launch(&f.supervisor, &db.area, w, 1, ID, Mode::Normal)?;
    inspect(db, &other)?;
    other.ask()?;
    refused(db, f.reserve(), "has not requested")?;
    f.ask(db)?;
    for (case, writer, revision, id) in [
        (
            "scope",
            Writer {
                scope: scope("foreign"),
                ..w
            },
            1,
            ID,
        ),
        (
            "writer",
            Writer {
                epoch: w.epoch + 1,
                ..w
            },
            1,
            ID,
        ),
        ("revision", w, 2, ID),
        ("message", w, 1, "foreign"),
    ] {
        db.event(json!({"wrong":case}))?;
        refused(
            db,
            f.supervisor
                .reserve(&f.receiver, writer, revision, id, &f.bytes),
            "does not match",
        )?;
    }
    let correct: Value = serde_json::from_slice(&f.bytes)?;
    let foreign: Value = serde_json::from_slice(&other.original()?)?;
    for field in ["pid", "connection"] {
        // Change one field, keeping the canonical order and all other bytes.
        let from = format!("\"{field}\":{}", correct["receiver"][field]);
        let to = format!("\"{field}\":{}", foreign["receiver"][field]);
        let wrong = std::str::from_utf8(&f.bytes)?.replacen(&from, &to, 1);
        ensure!(wrong.as_bytes() != f.bytes, "bad negative control");
        db.event(json!({"wrong":field}))?;
        refused(
            db,
            f.supervisor
                .reserve(&f.receiver, w, 1, ID, wrong.as_bytes()),
            "does not match",
        )?;
    }
    refused(
        db,
        f.supervisor.reserve(&other, w, 1, ID, &f.bytes),
        "does not match",
    )?;
    refused(
        db,
        f.supervisor.reserve(&other, w, 1, ID, &other.original()?),
        "ineligible original",
    )?;
    other.finish()?;
    ensure!(markers(&other)?.is_empty(), "other receiver acted");
    db.event(json!({"reaped":other.pid(),"exit":0}))?;
    advance(&mut f.store, w, 2, &[])?;
    refused(db, f.reserve(), "head changed")?;
    verify_counts(db, w.scope.agent_id, 0)?;
    f.finish(db, "")?;

    let pending = f.store.acquire(scope("uncommitted"))?;
    let mut reserved = Receiver::launch(&f.supervisor, &db.area, pending, 1, ID, Mode::Normal)?;
    inspect(db, &reserved)?;
    let original = reserved.original()?;
    reserved.ask()?;
    let mut sql = db.sql()?;
    let blocker = pid(&mut sql)?;
    let mut tx = sql.transaction()?;
    tx.query_one(
        "SELECT writer_epoch FROM agent_heads WHERE agent_id='uncommitted' FOR UPDATE",
        &[],
    )?;
    tx.execute(
        "INSERT INTO core_frames(agent_id,branch_id,writer_epoch,revision,commit_id,state_bytes)
        VALUES('uncommitted','main',1,1,'rollback','transient')",
        &[],
    )?;
    tx.execute(
        "INSERT INTO outbound_messages(agent_id,branch_id,revision,message_id,payload)
        VALUES('uncommitted','main',1,$1,$2)",
        &[&ID, &original],
    )?;
    let waiter = f.supervisor.backend();
    thread::scope(|threads| -> Result<()> {
        let reserve = threads.spawn(|| f.supervisor.reserve(&reserved, pending, 1, ID, &original));
        wait_block(db, &mut db.sql()?, waiter, blocker)?;
        tx.rollback()?;
        refused(db, reserve.join().unwrap(), "head changed")
    })?;
    ensure!(
        f.store.frame(pending.scope, None)?.is_none()
            && f.store.outbox(pending.scope, None)?.is_empty(),
        "uncommitted visible"
    );
    verify_counts(db, "uncommitted", 0)?;
    reserved.finish()?;
    ensure!(markers(&reserved)?.is_empty(), "uncommitted delivery");
    db.event(json!({"reaped":reserved.pid(),"exit":0}))
}

pub fn takeover_first(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "first", Mode::Normal)?;
    let mut sql = db.sql()?;
    let blocker = pid(&mut sql)?;
    let mut tx = sql.transaction()?;
    let next: i64 = tx.query_one(TAKEOVER, &[&"first"])?.get(0);
    ensure!(next == 2, "wrong epoch");
    let mut observer = db.sql()?;
    let waiter = f.supervisor.backend();
    f.ask(db)?;
    thread::scope(|threads| -> Result<()> {
        let reserve = threads.spawn(|| f.reserve());
        wait_block(db, &mut observer, waiter, blocker)?;
        tx.commit()?;
        refused(db, reserve.join().unwrap(), "writer or head changed")
    })?;
    verify_counts(db, "first", 0)?;
    f.finish(db, "")
}

pub fn rollback(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "rollback", Mode::Normal)?;
    let mut sql = db.sql()?;
    let blocker = pid(&mut sql)?;
    let mut tx = sql.transaction()?;
    tx.batch_execute("LOCK TABLE dispatch_admissions IN SHARE MODE")?;
    let mut observer = db.sql()?;
    let waiter = f.supervisor.backend();
    f.ask(db)?;
    thread::scope(|threads| -> Result<()> {
        let reserve = threads.spawn(|| f.reserve());
        wait_block(db, &mut observer, waiter, blocker)?;
        let query: String = observer
            .query_one(
                "SELECT query FROM pg_stat_activity WHERE pid=$1",
                &[&waiter],
            )?
            .get(0);
        ensure!(
            query.starts_with("INSERT INTO dispatch_admissions"),
            "failed before ticket insert"
        );
        terminate(&mut observer, waiter)?;
        tx.rollback()?;
        let error = reserve.join().unwrap().err().context("unexpected commit")?;
        ensure!(
            error.downcast_ref::<postgres::Error>().is_some(),
            "wrong transaction failure"
        );
        db.event(json!({"lost_reservation_backend":waiter,"failure":format!("{error:#}")}))
    })?;
    verify_counts(db, "rollback", 0)?;
    ensure!(
        f.store.outbox(f.writer.scope, Some(ID))?[0].delivery == Delivery::Pending,
        "partial claim"
    );
    f.finish(db, "")
}

fn terminate(sql: &mut Client, backend: i32) -> Result<()> {
    let row=sql.query_one("SELECT pg_terminate_backend(pid,1000) FROM pg_stat_activity
        WHERE datname=current_database() AND backend_type='client backend' AND pid=$1 AND pid<>pg_backend_pid()",&[&backend])?;
    ensure!(row.get::<_, bool>(0), "backend still live");
    Ok(())
}

fn denial(db: &Db, sql: &mut Client, agent: &str, closed: bool) -> Result<()> {
    let old = sql.query_one(TAKEOVER, &[&agent]).unwrap_err();
    if closed {
        postgres_refusal(db, old, &SqlState::FOREIGN_KEY_VIOLATION, "live_writer")?;
    } else {
        postgres_refusal(
            db,
            old,
            &SqlState::RAISE_EXCEPTION,
            "unclosed local enqueue",
        )?;
    }
    postgres_refusal(
        db,
        sql.execute(DIRECT, &[&agent]).unwrap_err(),
        &SqlState::FOREIGN_KEY_VIOLATION,
        "live_writer",
    )
}

fn old_calls(cluster: &Cluster, db: &Db, f: &mut Fixture, closed: bool) -> Result<()> {
    let agent = f.writer.scope.agent_id;
    let mut sql = db.sql()?;
    denial(db, &mut sql, agent, closed)?;
    let name = if closed {
        "live_writer"
    } else {
        "unclosed local enqueue"
    };
    cluster.legacy(db, &["acquire", agent, "main"], Some(name))?;
    cluster.legacy(
        db,
        &["claim", agent, "main", "1", ID],
        Some("connection_id"),
    )?;
    let evidence = db.area.join(format!("{}.{agent}.forbidden", db.name));
    fs::write(&evidence, b"must not become a receipt")?;
    cluster.legacy(
        db,
        &[
            "confirm",
            agent,
            "main",
            "1",
            ID,
            evidence.to_str().context("path")?,
        ],
        Some("no_reconciliation_v1"),
    )?;
    cluster.legacy(
        db,
        &["recover-enqueue", agent, "main", ID],
        (!closed).then_some("enqueue requires"),
    )?;
    let mut authority = EnqueueAuthority::connect(&db.url, f.receiver.pid())?;
    let Error::Database(error) = authority
        .begin(f.writer, ID, &f.bytes)
        .err()
        .context("legacy admission")?
    else {
        anyhow::bail!("old admission failed before DML")
    };
    postgres_refusal(db, error, &SqlState::NOT_NULL_VIOLATION, "connection_id")?;
    if !closed {
        postgres_refusal(
            db,
            sql.execute(
                "UPDATE dispatch_admissions SET closed_by='gateway_boundary'
            WHERE agent_id=$1 AND closed_by IS NULL",
                &[&agent],
            )
            .unwrap_err(),
            &SqlState::CHECK_VIOLATION,
            "proven_boundary",
        )?;
    }
    for statement in [
        "UPDATE receiver_reservations SET holding_epoch=NULL WHERE agent_id=$1",
        "UPDATE receiver_reservations SET issued_epoch=issued_epoch+1 WHERE agent_id=$1",
        "DELETE FROM receiver_reservations WHERE agent_id=$1",
    ] {
        let error = sql.execute(statement, &[&agent]).unwrap_err();
        postgres_refusal(db, error, &SqlState::RAISE_EXCEPTION, "")?;
    }
    verify_counts(db, agent, 1)?;
    f.held(db, closed.then_some("gateway_boundary"))
}

/// Separate sessions. The already-granted advisory mutex fixes the queue
/// order, and pg_blocking_pids proves each actual wait before release.
fn contest(db: &Db, f: &mut Fixture, watcher: &mut Client) -> Result<Permit> {
    let mut barrier = db.sql()?;
    let blocker = pid(&mut barrier)?;
    let mut old = db.sql()?;
    let takeover = pid(&mut old)?;
    let mut duplicate = db.supervisor()?;
    let second = duplicate.backend();
    let first = f.supervisor.backend();
    let mut tx = barrier.transaction()?;
    tx.query_one("SELECT lock_enqueue_scope('held','main')", &[])?;
    f.ask(db)?;
    thread::scope(|threads| -> Result<Permit> {
        let a = threads.spawn(|| f.supervisor.reserve(&f.receiver, f.writer, 1, ID, &f.bytes));
        wait_block(db, watcher, first, blocker)?;
        let b = threads.spawn(|| old.query_one(TAKEOVER, &[&"held"]));
        wait_block(db, watcher, takeover, blocker)?;
        let c = threads.spawn(|| duplicate.reserve(&f.receiver, f.writer, 1, ID, &f.bytes));
        wait_block(db, watcher, second, blocker)?;
        tx.commit()?;
        let grant = a.join().unwrap()?;
        postgres_refusal(
            db,
            b.join().unwrap().unwrap_err(),
            &SqlState::RAISE_EXCEPTION,
            "unclosed local enqueue",
        )?;
        refused(db, c.join().unwrap(), "ineligible original")?;
        Ok(grant)
    })
}

fn progress(db: &Db, f: &mut Fixture, sql: &mut Client, revision: i64) -> Result<()> {
    let closed = revision == 3;
    f.held(db, closed.then_some("gateway_boundary"))?;
    let end = Instant::now() + Duration::from_millis(50);
    loop {
        let row = sql.query_one(
            "SELECT state='idle' AND xact_start IS NULL,
        NOT EXISTS(SELECT FROM pg_locks WHERE pid=$1 AND locktype='advisory')
        FROM pg_stat_activity WHERE pid=$1",
            &[&f.supervisor.backend()],
        )?;
        if row.get::<_, bool>(0) && row.get::<_, bool>(1) {
            break;
        }
        ensure!(Instant::now() < end, "holding a transaction during handoff");
        thread::sleep(Duration::from_millis(1));
    }
    inspect(db, &f.receiver)?;
    denial(db, sql, "held", closed)?;
    let other = if closed {
        "other_after"
    } else {
        "other_during"
    };
    let message = Message {
        id: other,
        payload: b"not authorized",
    };
    advance(&mut f.store, f.writer, revision, &[message])?;
    ensure!(
        f.store.acquire(scope(other))?.epoch == 1,
        "other scope blocked"
    );
    let Error::Database(error) = f.store.claim(f.writer, other).unwrap_err() else {
        anyhow::bail!("wrong old claim")
    };
    postgres_refusal(db, error, &SqlState::NOT_NULL_VIOLATION, "connection_id")?;
    f.held(db, closed.then_some("gateway_boundary"))?;
    db.event(
        json!({"independent_revision":revision,"scope_taken":other,"acknowledged":closed,
        "no_transaction_or_advisory_lock":true,"at_ns":now()?}),
    )
}

pub fn live(cluster: &mut Cluster, db: &Db) -> Result<()> {
    cluster.legacy(db, &["init"], Some("database migrations do not match"))?;
    ensure!(
        cluster.legacy(db, &["acquire", "legacy_control", "main"], None)? == b"1\n",
        "old acquire control"
    );
    let mut f = Fixture::new(db, "held", Mode::HoldAck)?;
    ensure!(
        cluster.legacy(db, &["replay", "held", "main"], None)? == state("held", 1),
        "wrong legacy bytes"
    );
    cluster.legacy(
        db,
        &["claim", "held", "main", "1", ID],
        Some("connection_id"),
    )?;
    verify_counts(db, "held", 0)?;
    let mut observer = db.sql()?;
    let mut earlier = db.sql()?;
    let mut prior = earlier.transaction()?;
    prior.batch_execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")?;
    ensure!(
        prior
            .query_one(
                "SELECT writer_epoch FROM agent_heads WHERE agent_id='held'",
                &[]
            )?
            .get::<_, i64>(0)
            == 1,
        "prior snapshot"
    );
    let permit = contest(db, &mut f, &mut observer)?;
    let error = prior.execute(DIRECT, &[&"held"]).unwrap_err();
    if error.code() == Some(&SqlState::T_R_SERIALIZATION_FAILURE) {
        postgres_refusal(db, error, &SqlState::T_R_SERIALIZATION_FAILURE, "serialize")?;
    } else {
        postgres_refusal(db, error, &SqlState::FOREIGN_KEY_VIOLATION, "live_writer")?;
    }
    prior.rollback()?;
    let permit_ns = now()?;
    f.receiver.present(permit)?;
    let end = Instant::now() + Duration::from_millis(150);
    while markers(&f.receiver)? != "S" {
        ensure!(Instant::now() < end, "no actual pulse during held ACK");
        thread::sleep(Duration::from_millis(1));
    }
    progress(db, &mut f, &mut observer, 2)?;
    f.supervisor.acknowledge(&mut f.receiver)?;
    let ack_ns = now()?;
    refused(
        db,
        f.supervisor.acknowledge(&mut f.receiver),
        "already received",
    )?;
    progress(db, &mut f, &mut observer, 3)?;
    let backend = f.supervisor.backend();
    let cut_ns = now()?;
    terminate(&mut observer, backend)?;
    let loss_ns = now()?;
    ensure!(
        f.supervisor.observe_disconnect(&mut f.receiver)?,
        "first loss missed"
    );
    let stop_ns = now()?;
    ensure!(
        !f.supervisor.observe_disconnect(&mut f.receiver)?,
        "duplicate stop"
    );
    f.receiver.check_duplicate_start()?;
    ensure!(markers(&f.receiver)? == "ST", "wrong stop order");
    let gone: bool = observer
        .query_one(
            "SELECT NOT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1)",
            &[&backend],
        )?
        .get(0);
    ensure!(gone, "backend survived");
    inspect(db, &f.receiver)?;
    db.event(
        json!({"only_backend_lost":backend,"present_ns":permit_ns,"ack_ns":ack_ns,
        "cut_ns":cut_ns,"terminated_ns":loss_ns,"stop_complete_ns":stop_ns,"local":"ST"}),
    )?;
    f.supervisor = db.supervisor()?;
    old_calls(cluster, db, &mut f, true)?;
    refused(db, f.supervisor.retire(f.writer.scope, ID), "PID occupied")?;
    drop(observer);
    drop(earlier);
    let before = crate::snapshot::snapshot(cluster, db, false)?;
    cluster.restart()?;
    ensure!(
        crate::snapshot::snapshot(cluster, db, false)? == before,
        "cold restart altered the ledger"
    );
    inspect(db, &f.receiver)?;
    f.store = db.store()?;
    f.store.init_with_receiver_reservation(db.profile)?;
    f.supervisor = db.supervisor()?;
    f.held(db, Some("gateway_boundary"))?;
    denial(db, &mut db.sql()?, "held", true)?;
    f.finish(db, "ST")?;
    denial(db, &mut db.sql()?, "held", true)?;
    f.retire(db, "gateway_boundary")?;
    ensure!(
        cluster.legacy(db, &["acquire", "held", "main"], None)? == b"2\n",
        "takeover after retirement"
    );
    let new = Writer {
        epoch: 2,
        ..f.writer
    };
    ensure!(
        matches!(f.store.claim(f.writer, ID), Err(Error::Fenced))
            && matches!(f.store.claim(new, ID), Err(Error::PriorEpoch)),
        "old original revived"
    );
    ensure!(
        matches!(
            f.store.commit(
                f.writer,
                persistence::Commit {
                    id: "stale",
                    expected_revision: 3,
                    state: b"stale",
                    digest: persistence::digest(b"stale"),
                    inputs: &[],
                    messages: &[]
                }
            ),
            Err(Error::Fenced)
        ),
        "stale writer"
    );
    let mut fresh = Receiver::launch(&f.supervisor, &db.area, new, 4, "replacement", Mode::Normal)?;
    inspect(db, &fresh)?;
    let bytes = fresh.original()?;
    advance(
        &mut f.store,
        new,
        4,
        &[Message {
            id: "replacement",
            payload: &bytes,
        }],
    )?;
    fresh.ask()?;
    refused(
        db,
        f.supervisor.reserve(&fresh, new, 4, "replacement", &bytes),
        "ineligible original",
    )?;
    fresh.reject_late(&f.receiver, Signal::Start)?;
    fresh.reject_late(&f.receiver, Signal::BackendLost)?;
    fresh.finish()?;
    ensure!(markers(&fresh)?.is_empty(), "old authority accepted");
    db.event(json!({"reaped":fresh.pid(),"exit":0,"new_writer":2,"revision":4,"late_old_signals":2,"pulses":0}))?;
    verify_counts(db, "held", 1)?;
    ensure!(
        cluster.legacy(db, &["replay", "held", "main"], None)? == state("held", 4),
        "wrong continued history"
    );
    let mut sql = db.sql()?;
    for statement in [
        "DELETE FROM receiver_reservations WHERE agent_id='held'",
        "UPDATE receiver_reservations SET holding_epoch=1 WHERE agent_id='held'",
        "UPDATE agent_heads SET writer_epoch=1 WHERE agent_id='held'",
        "UPDATE agent_heads SET branch_id='renamed' WHERE agent_id='held'",
        "DELETE FROM agent_heads WHERE agent_id='held'",
    ] {
        let error = sql.execute(statement, &[]).unwrap_err();
        postgres_refusal(db, error, &SqlState::RAISE_EXCEPTION, "")?;
    }
    Ok(())
}

pub fn witness(cluster: &Cluster, db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "witness", Mode::RetainWitness)?;
    f.ask(db)?;
    let grant = f.reserve()?;
    // Commit known, but the supervisor fails before presentation.
    drop(grant);
    old_calls(cluster, db, &mut f, false)?;
    let alias = f.store.acquire(scope("alias"))?;
    advance(
        &mut f.store,
        alias,
        1,
        &[Message {
            id: ID,
            payload: &f.bytes,
        }],
    )?;
    let mut sql = db.sql()?;
    for duplicate_connection in [true, false] {
        let error=sql.execute(
            "INSERT INTO receiver_reservations(agent_id,branch_id,message_id,issued_epoch,holding_epoch,
             revision,original_digest,connection_id,actuator_host,actuator_boot,pid_namespace,
             actuator_uid,actuator_pid,process_start,requested_ns)
             SELECT 'alias',branch_id,message_id,issued_epoch,holding_epoch,revision,original_digest,
             CASE WHEN $1 THEN connection_id ELSE repeat('a',64) END,
             actuator_host,actuator_boot,pid_namespace,actuator_uid,actuator_pid,process_start,requested_ns
             FROM receiver_reservations WHERE agent_id='witness'",&[&duplicate_connection]).unwrap_err();
        postgres_refusal(
            db,
            error,
            &SqlState::UNIQUE_VIOLATION,
            "receiver_reservations",
        )?;
    }
    verify_counts(db, "alias", 0)?;
    refused(db, f.reserve(), "ineligible original")?;
    refused(
        db,
        f.supervisor.retire(f.writer.scope, "wrong"),
        "missing reservation",
    )?;
    f.receiver.signal()?;
    f.held(db, None)?;
    refused(db, f.supervisor.retire(f.writer.scope, ID), "PID occupied")?;
    let status = f.receiver.reap()?;
    ensure!(
        status.signal() == Some(libc::SIGKILL) && markers(&f.receiver)?.is_empty(),
        "wrong child status"
    );
    db.event(json!({"reaped":f.receiver.pid(),"exit":status.to_string(),"presented":false}))?;
    cluster.legacy(
        db,
        &["recover-enqueue", "witness", "main", ID],
        Some("proven_boundary"),
    )?;
    refused(
        db,
        f.supervisor.retire(f.writer.scope, ID),
        "holder not released",
    )?;
    f.held(db, None)?;
    f.receiver.release_witness_copy();

    let mut other = Receiver::launch(&f.supervisor, &db.area, f.writer, 1, "other", Mode::Normal)?;
    let other_identity: Value = serde_json::from_slice(&other.original()?)?;
    let original: Value = serde_json::from_slice(&f.bytes)?;
    for key in ["uid", "pid_namespace", "time_namespace", "machine", "boot"] {
        let mut wrong = original.clone();
        wrong["receiver"]["host"][key] = if key == "uid" {
            json!(-1)
        } else {
            json!("wrong")
        };
        db.event(json!({"wrong_exit_context":key}))?;
        refused(
            db,
            check_departure(&serde_json::to_vec(&wrong)?),
            "context changed",
        )?;
    }
    for start in [json!("0"), other_identity["receiver"]["start"].clone()] {
        let mut wrong = original.clone();
        wrong["receiver"]["pid"] = json!(other.pid());
        wrong["receiver"]["start"] = start;
        refused(
            db,
            check_departure(&serde_json::to_vec(&wrong)?),
            "PID occupied",
        )?;
    }
    inspect(db, &other)?;
    other.finish()?;
    db.event(json!({"reaped":other.pid(),"exit":0,"foreign_signals":0}))?;
    let path = original["receiver"]["hold_path"]
        .as_str()
        .context("holder path")?;
    let saved = format!("{path}.saved");
    fs::rename(path, &saved)?;
    let absent = f
        .supervisor
        .retire(f.writer.scope, ID)
        .err()
        .context("missing file accepted")?;
    ensure!(
        absent
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound),
        "not missing holder"
    );
    fs::copy(&saved, path)?;
    refused(
        db,
        f.supervisor.retire(f.writer.scope, ID),
        "holder replaced",
    )?;
    fs::rename(path, format!("{path}.replacement"))?;
    fs::rename(saved, path)?;
    f.held(db, None)?;
    f.retire(db, "observed_exit")?;
    ensure!(
        f.store.acquire(f.writer.scope)?.epoch == 2,
        "recovered takeover"
    );
    Ok(())
}

pub fn ack_loss(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "ack_loss", Mode::LoseAck)?;
    f.ask(db)?;
    let grant = f.reserve()?;
    let begin = Instant::now();
    f.receiver.present(grant)?;
    refused(db, f.supervisor.acknowledge(&mut f.receiver), "ACK timeout")?;
    let waited = begin.elapsed();
    ensure!(
        waited >= Duration::from_millis(740),
        "did not exercise ACK wait"
    );
    f.held(db, None)?;
    denial(db, &mut db.sql()?, "ack_loss", false)?;
    let status = f.receiver.reap()?;
    ensure!(
        status.signal() == Some(libc::SIGKILL) && markers(&f.receiver)? == "S",
        "ACK loss handling"
    );
    db.event(json!({"ack_wait_and_signal_us":waited.as_micros(),"reaped":f.receiver.pid(),"exit":status.to_string()}))?;
    f.retire(db, "observed_exit")?;
    for (agent, mode, refusal) in [
        ("pre_ack_normal", Mode::Normal, "already received"),
        ("pre_ack_hold", Mode::HoldAck, "backend lost"),
        ("pre_ack_loss", Mode::LoseAck, "ACK timeout"),
    ] {
        loss_before_ack(db, agent, mode, refusal)?;
    }
    Ok(())
}

fn loss_before_ack(db: &Db, agent: &'static str, mode: Mode, refusal: &str) -> Result<()> {
    let mut f = Fixture::new(db, agent, mode)?;
    let mut observer = db.sql()?;
    let recovery = db.supervisor()?;
    let backend = f.supervisor.backend();
    let since = f.ask(db)?;
    let grant = f.reserve()?;
    let sent = now()?;
    f.receiver.present(grant)?;
    // No ACK read or wait for a local action before the backend loss.
    terminate(&mut observer, backend)?;
    let cut = now()?;
    ensure!(
        f.supervisor.observe_disconnect(&mut f.receiver)?,
        "missed stop before ACK"
    );
    let stopped = now()?;
    ensure!(
        !f.supervisor.observe_disconnect(&mut f.receiver)?,
        "duplicate stop before ACK"
    );
    ensure!(markers(&f.receiver)? == "ST", "unexpected pre-ACK actions");
    inspect(db, &f.receiver)?;
    refused(db, f.supervisor.acknowledge(&mut f.receiver), refusal)?;
    db.event(
        json!({"loss_before_ack":agent,"backend":backend,"requested_ns":since,
        "present_ns":sent,"terminated_ns":cut,"stop_complete_ns":stopped,
        "ack_result_ns":now()?,"local":"ST"}),
    )?;
    f.supervisor = recovery;
    f.held(db, None)?;
    denial(db, &mut observer, agent, false)?;
    if mode == Mode::LoseAck {
        let status = f.receiver.reap()?;
        ensure!(
            status.signal() == Some(libc::SIGKILL) && markers(&f.receiver)? == "ST",
            "unobserved ACK loss"
        );
        db.event(json!({"reaped":f.receiver.pid(),"exit":status.to_string(),"markers":"ST"}))?;
    } else {
        inspect(db, &f.receiver)?;
        f.finish(db, "ST")?;
    }
    f.held(db, None)?;
    f.retire(db, "observed_exit")
}

pub fn late(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "late_start", Mode::Normal)?;
    f.ask(db)?;
    let grant = f.reserve()?;
    thread::sleep(Duration::from_millis(605));
    f.receiver.present(grant)?;
    refused(
        db,
        f.supervisor.acknowledge(&mut f.receiver),
        "late or negative",
    )?;
    let status = f.receiver.reap()?;
    ensure!(
        status.signal() == Some(libc::SIGKILL) && markers(&f.receiver)?.is_empty(),
        "late start acted"
    );
    db.event(json!({"reaped":f.receiver.pid(),"exit":status.to_string(),"late_start_pulses":0}))?;
    f.held(db, None)?;
    f.retire(db, "observed_exit")?;
    let mut f = Fixture::new(db, "late_stop", Mode::Normal)?;
    f.ask(db)?;
    let grant = f.reserve()?;
    f.receiver.present(grant)?;
    f.supervisor.acknowledge(&mut f.receiver)?;
    thread::sleep(Duration::from_millis(605));
    terminate(&mut db.sql()?, f.supervisor.backend())?;
    ensure!(
        !f.supervisor.observe_disconnect(&mut f.receiver)?,
        "late stop acted"
    );
    f.supervisor = db.supervisor()?;
    f.held(db, Some("gateway_boundary"))?;
    f.finish(db, "S")?;
    f.retire(db, "gateway_boundary")
}

pub fn interrupt(db: &Db) -> Result<()> {
    let mut f = Fixture::new(db, "abandoned", Mode::Normal)?;
    f.ask(db)?;
    // Controlled non-use of the result, distinct from a lost transport.
    // Exit without destructors. The read end's actual EOF ends the receiver.
    let _response = f.reserve();
    std::process::exit(73)
}

pub fn restart_supervisor(cluster: &Cluster, db: &Db) -> Result<()> {
    let mut cmd = Command::new(env::current_exe()?);
    cmd.env_clear()
        .arg("--interrupt")
        .arg(&db.area)
        .arg(&db.name);
    cluster.exec(&mut cmd, 73)?;
    let row = db.sql()?.query_one(
        "SELECT actuator_pid,connection_id FROM receiver_reservations
        WHERE agent_id='abandoned' AND holding_epoch=1",
        &[],
    )?;
    let pid: i32 = row.get(0);
    ensure!(pid > 1, "invalid receiver");
    let end = Instant::now() + Duration::from_secs(3);
    let mut status = 0;
    loop {
        // SAFETY: waitpid accepts only the child adopted by this subreaper.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if result == pid {
            break;
        }
        ensure!(
            result == 0 && Instant::now() < end,
            "abandoned receiver not reaped"
        );
        thread::sleep(Duration::from_millis(1));
    }
    let id: &str = row.get(1);
    let audit = fs::read_to_string(db.area.join(format!("{id}.audit")))?;
    ensure!(
        status == 0 && audit.lines().count() == 1,
        "unexpected action after supervisor exit"
    );
    db.event(
        json!({"supervisor_exit":73,"adopted_receiver":pid,"exit":status,"permission_used":false}),
    )?;
    denial(db, &mut db.sql()?, "abandoned", false)?;
    let mut restarted = db.supervisor()?;
    ensure!(
        restarted
            .retire(scope("abandoned"), ID)?
            .closed_by
            .as_deref()
            == Some("observed_exit"),
        "open ticket after recovery"
    );
    verify_counts(db, "abandoned", 1)
}
