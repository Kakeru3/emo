//! REFERENCE_ONLY. One local start and a pre-authorized stop on connection
//! loss. The hand-off, physical lifetime and uncertain effect are distinct.
mod process;
mod protocol;

use anyhow::{Context, Result, ensure};
use persistence::{FrameStorage, Scope, Writer, digest};
use postgres::{Client, IsolationLevel, NoTls, Transaction};
use process::Identity;
pub use protocol::{CHILD_ARGUMENT, Mode, Receiver, Signal, child_main};
use serde::{Deserialize, Serialize};
use std::path::Path;

const OPERATION: &str =
    "reference/v1:start-once;stop-once-on-backend-loss;before-request-plus-600ms";

fn identity_hash(bytes: &[u8]) -> String {
    hex::encode(digest(bytes))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    operation: String,
    database: String,
    agent: String,
    branch: String,
    epoch: i64,
    revision: i64,
    message: String,
    receiver: Identity,
}

impl Plan {
    fn new(
        db: &Supervisor,
        writer: Writer<'_>,
        revision: i64,
        id: &str,
        receiver: Identity,
    ) -> Self {
        Self {
            operation: OPERATION.into(),
            database: db.identity.clone(),
            agent: writer.scope.agent_id.into(),
            branch: writer.scope.branch_id.into(),
            epoch: writer.epoch,
            revision,
            message: id.into(),
            receiver,
        }
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            self.operation == OPERATION && bytes.len() <= 8192,
            "invalid local operation"
        );
        Ok(bytes)
    }

    fn matches(&self, scope: Scope<'_>, id: &str, db: &str) -> bool {
        self.database == db
            && self.agent == scope.agent_id
            && self.branch == scope.branch_id
            && self.message == id
    }
}

/// Only produced after synchronous COMMIT. Neither Clone nor serializable.
pub struct Permit {
    ticket: i64,
    backend: i32,
    request: protocol::Request,
}

/// An observation, never a send capability.
#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    pub ticket: i64,
    pub closed_by: Option<String>,
    pub holding: bool,
}

/// A single explicit backend to a private local database.
pub struct Supervisor {
    client: Client,
    identity: String,
    profile: FrameStorage,
    backend: i32,
}

// Stabilize the live registration through validation and the short operation,
// including against a concurrent TRUNCATE and reload.
fn registration(tx: &mut Transaction<'_>, profile: FrameStorage) -> Result<postgres::Row> {
    tx.batch_execute(
        "LOCK TABLE emo_store.schema_versions, emo_store.receiver_registration IN SHARE MODE",
    )?;
    let versions = [
        digest(include_bytes!(
            "../../persistence/migrations/0001_state_store.sql"
        )),
        digest(include_bytes!(
            "../../persistence/migrations/0002_enqueue_admission.sql"
        )),
        digest(include_bytes!(
            "../../persistence/migrations/0003_receiver_reservation_v1.sql"
        )),
    ];
    // The view checks the exact version keys and corresponding current digests.
    // Bind the fingerprint to the migrations compiled into this binary.
    let row = tx
        .query_opt(
            "SELECT encode(sha256(convert_to(row_to_json(r)::text,'UTF8')),'hex'),
                pg_backend_pid(),r.database_name,r.sockets
         FROM emo_store.current_receiver_database r
         WHERE r.anchored=$1 AND r.migration_digests=ARRAY[$2::bytea,$3::bytea,$4::bytea]",
            &[
                &(profile == FrameStorage::AnchoredV1),
                &versions[0].as_slice(),
                &versions[1].as_slice(),
                &versions[2].as_slice(),
            ],
        )?
        .context("not the dedicated database")?;
    if profile == FrameStorage::AnchoredV1 {
        tx.batch_execute("LOCK TABLE emo_store.frame_storage_registration IN SHARE MODE")?;
        let expected = digest(include_bytes!(
            "../../persistence/migrations/anchored_v1.sql"
        ));
        ensure!(tx.query_opt(
            "SELECT FROM emo_store.frame_storage_registration WHERE profile='anchored-v1' AND sql_digest=$1",
            &[&expected.as_slice()])?.is_some(),"wrong anchored storage registration");
    }
    Ok(row)
}

fn check_database(tx: &mut Transaction<'_>, profile: FrameStorage, identity: &str) -> Result<()> {
    ensure!(
        registration(tx, profile)?.get::<_, &str>(0) == identity,
        "not the dedicated database"
    );
    Ok(())
}

fn begin(client: &mut Client) -> Result<Transaction<'_>> {
    Ok(client
        .build_transaction()
        .isolation_level(IsolationLevel::ReadCommitted)
        .start()?)
}

fn checked_read(db: &mut Supervisor) -> Result<Transaction<'_>> {
    let mut tx = begin(&mut db.client)?;
    check_database(&mut tx, db.profile, &db.identity)?;
    Ok(tx)
}

fn transaction<'a>(
    db: &'a mut Supervisor,
    scope: Scope<'_>,
) -> Result<(Transaction<'a>, i64, i64)> {
    let mut tx = begin(&mut db.client)?;
    tx.query_one(
        "SELECT lock_enqueue_scope($1,$2)",
        &[&scope.agent_id, &scope.branch_id],
    )?;
    let row = tx
        .query_opt(
            "SELECT writer_epoch,state_revision FROM agent_heads
        WHERE agent_id=$1 AND branch_id=$2 FOR UPDATE",
            &[&scope.agent_id, &scope.branch_id],
        )?
        .context("unknown scope")?;
    check_database(&mut tx, db.profile, &db.identity)?;
    Ok((tx, row.get(0), row.get(1)))
}

impl Supervisor {
    pub fn connect(socket: &Path, database: &str, profile: FrameStorage) -> Result<Self> {
        process::private(socket)?;
        let mut client = Client::configure()
            .host_path(socket)
            .dbname(database)
            .connect(NoTls)?;
        client.batch_execute(
            "SET search_path=emo_store,pg_catalog;
            SET synchronous_commit=on; SET lock_timeout='2s'; SET statement_timeout='5s'",
        )?;
        let path = socket.to_str().context("socket path")?;
        let mut tx = begin(&mut client)?;
        let row = registration(&mut tx, profile)?;
        ensure!(
            row.get::<_, &str>(2) == database && row.get::<_, &str>(3) == path,
            "not the dedicated database"
        );
        tx.commit()?;
        Ok(Self {
            client,
            identity: row.get(0),
            profile,
            backend: row.get(1),
        })
    }

    pub fn backend(&self) -> i32 {
        self.backend
    }

    /// Compare the caller's request, the exact child and the committed bytes.
    /// The destination is fixed at launch. All contenders acquire the same
    /// advisory mutex before the head row, then release both before hand-off.
    pub fn reserve(
        &mut self,
        receiver: &Receiver,
        writer: Writer<'_>,
        revision: i64,
        id: &str,
        original: &[u8],
    ) -> Result<Permit> {
        let p = &receiver.plan;
        ensure!(
            p.matches(writer.scope, id, &self.identity)
                && p.epoch == writer.epoch
                && p.revision == revision
                && original == p.encode()?,
            "request does not match the receiver"
        );
        let requested = receiver.since.context("receiver has not requested")?;
        let backend = self.backend;
        let (mut tx, current, head) = transaction(self, writer.scope)?;
        ensure!(
            current == writer.epoch && head == revision,
            "writer or head changed"
        );
        let hash = digest(original);
        let a = &p.agent;
        let b = &p.branch;
        ensure!(tx.query_opt(
            "SELECT FROM outbound_messages o JOIN core_frames f USING(agent_id,branch_id,revision)
             WHERE (o.agent_id,o.branch_id,o.message_id,o.revision,f.writer_epoch)=($1,$2,$3,$4,$5)
               AND o.payload=$6 AND o.digest=$7 AND sha256(o.payload)=o.digest
               AND f.state_digest=sha256(f.state_bytes)
               AND EXISTS(SELECT FROM applied_inputs i JOIN input_journal j USING(agent_id,branch_id,record_id)
                   WHERE i.agent_id=$1 AND i.branch_id=$2 AND i.revision=$4 AND sha256(j.payload)=j.digest)
               AND NOT EXISTS(SELECT FROM dispatch_claims WHERE agent_id=$1 AND branch_id=$2)
               AND NOT EXISTS(SELECT FROM legacy_dispatch_claims WHERE agent_id=$1 AND branch_id=$2)
               AND NOT EXISTS(SELECT FROM dispatch_receipts WHERE agent_id=$1 AND branch_id=$2)
               AND NOT EXISTS(SELECT FROM receiver_reservations WHERE agent_id=$1 AND branch_id=$2)
               AND NOT EXISTS(SELECT FROM dispatch_admissions WHERE agent_id=$1 AND branch_id=$2)",
            &[a,b,&id,&revision,&current,&original,&hash.as_slice()])?.is_some(),"ineligible original");
        receiver.inspect()?;
        let r = &p.receiver;
        let h = &r.host;
        tx.execute(
            "INSERT INTO receiver_reservations (agent_id,branch_id,message_id,issued_epoch,holding_epoch,
                revision,original_digest,connection_id,actuator_host,actuator_boot,pid_namespace,
                actuator_uid,actuator_pid,process_start,requested_ns)
             VALUES($1,$2,$3,$4,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            &[a,b,&id,&current,&revision,&hash.as_slice(),&r.connection,&h.machine,&h.boot,
                &h.pid_namespace,&h.uid,&r.pid,&r.start,&requested])?;
        tx.execute(
            "INSERT INTO dispatch_claims(agent_id,branch_id,message_id,claimed_epoch,connection_id)
             VALUES($1,$2,$3,$4,$5)",
            &[a, b, &id, &current, &r.connection],
        )?;
        let ticket=tx.query_one(
            "INSERT INTO dispatch_admissions(agent_id,branch_id,message_id,connection_id,actuator_host,
                actuator_boot,pid_namespace,actuator_uid,actuator_pid,process_start)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING ticket",
            &[a,b,&id,&r.connection,&h.machine,&h.boot,&h.pid_namespace,&h.uid,&r.pid,&r.start])?.get(0);
        tx.commit()?;
        protocol::grant(receiver, ticket, backend)
    }

    /// No database transaction while awaiting the child's private ACK.
    /// Loss signals just that child. Retirement still requires exit evidence.
    pub fn acknowledge(&mut self, receiver: &mut Receiver) -> Result<()> {
        ensure!(
            receiver.backend == Some(self.backend) && receiver.plan.database == self.identity,
            "wrong supervisor"
        );
        ensure!(!receiver.acknowledged(), "already received");
        let ack = match receiver.ack() {
            Ok(ack) => ack,
            Err(error) => {
                receiver.signal()?;
                return Err(error);
            }
        };
        ensure!(!receiver.loss_sent(), "backend lost, boundary remains open");
        let proof = digest(&serde_json::to_vec(&ack)?);
        let p = &receiver.plan;
        let (ticket, _) = receiver.delivery.context("missing admission")?;
        let scope = Scope {
            agent_id: &p.agent,
            branch_id: &p.branch,
        };
        let (mut tx, current, _) = transaction(self, scope)?;
        ensure!(
            current == p.epoch
                && tx.execute(
                    "UPDATE dispatch_admissions SET closed_by='gateway_boundary',boundary_proof=$1
                WHERE ticket=$2 AND connection_id=$3 AND closed_by IS NULL",
                    &[&proof.as_slice(), &ticket, &p.receiver.connection]
                )? == 1,
            "no open boundary"
        );
        tx.commit()?;
        Ok(())
    }

    /// One health observation on the original session. No reconnect and no
    /// new permission on the loss path. A second notification is inert.
    pub fn observe_disconnect(&mut self, receiver: &mut Receiver) -> Result<bool> {
        ensure!(
            receiver.backend == Some(self.backend) && receiver.plan.database == self.identity,
            "wrong supervisor"
        );
        let error = self
            .client
            .simple_query("SELECT 1")
            .err()
            .context("backend still connected")?;
        ensure!(
            self.client.is_closed()
                || error.is_closed()
                || error.code() == Some(&postgres::error::SqlState::ADMIN_SHUTDOWN),
            "unexpected backend failure: {error}"
        );
        receiver.disconnected()
    }

    pub fn status(&mut self, scope: Scope<'_>, id: &str) -> Result<Option<Status>> {
        let mut tx = checked_read(self)?;
        let row = tx.query_opt(
            "SELECT d.ticket,d.closed_by,r.holding_epoch IS NOT NULL FROM receiver_reservations r
             JOIN dispatch_admissions d USING(agent_id,branch_id,message_id,connection_id)
             WHERE r.agent_id=$1 AND r.branch_id=$2 AND r.message_id=$3",
            &[&scope.agent_id, &scope.branch_id, &id],
        )?;
        tx.commit()?;
        Ok(row.map(|r| Status {
            ticket: r.get(0),
            closed_by: r.get(1),
            holding: r.get(2),
        }))
    }

    /// Recovery never signals or grants. Reopen the original witness and
    /// prove disappearance before entering the short, serialized update.
    pub fn retire(&mut self, scope: Scope<'_>, id: &str) -> Result<Status> {
        let a = &scope.agent_id;
        let b = &scope.branch_id;
        let mut tx = checked_read(self)?;
        let row=tx.query_opt(
            "SELECT o.payload,o.digest,r.connection_id,r.issued_epoch,r.holding_epoch,r.revision,
                    d.ticket,d.closed_by,r.actuator_host,r.actuator_boot,r.pid_namespace,
                    r.actuator_uid,r.actuator_pid,r.process_start
             FROM receiver_reservations r JOIN dispatch_admissions d USING(agent_id,branch_id,message_id,connection_id)
             JOIN outbound_messages o USING(agent_id,branch_id,message_id,revision)
             WHERE r.agent_id=$1 AND r.branch_id=$2 AND r.message_id=$3",&[a,b,&id])?.context("missing reservation")?;
        tx.commit()?;
        let bytes: &[u8] = row.get(0);
        let hash = digest(bytes);
        let p: Plan = serde_json::from_slice(bytes)?;
        let r = &p.receiver;
        let h = &r.host;
        ensure!(
            p.matches(scope, id, &self.identity)
                && p.encode()? == bytes
                && hash == row.get::<_, &[u8]>(1)
                && r.connection == row.get::<_, &str>(2)
                && p.epoch == row.get::<_, i64>(3)
                && p.revision == row.get::<_, i64>(5)
                && h.machine == row.get::<_, &str>(8)
                && h.boot == row.get::<_, &str>(9)
                && h.pid_namespace == row.get::<_, &str>(10)
                && h.uid == row.get::<_, i64>(11)
                && r.pid == row.get::<_, i32>(12)
                && r.start == row.get::<_, &str>(13),
            "reservation mismatch"
        );
        let ticket: i64 = row.get(6);
        if row.get::<_, Option<i64>>(4).is_none() {
            return Ok(Status {
                ticket,
                closed_by: row.get(7),
                holding: false,
            });
        }
        let _witness = r.departed()?;
        let proof = digest(&[hash.as_slice(), &ticket.to_be_bytes(), b"gone+unlocked"].concat());
        let (mut tx, current, _) = transaction(self, scope)?;
        ensure!(current == p.epoch, "writer changed");
        tx.execute(
            "UPDATE dispatch_admissions SET closed_by='observed_exit',boundary_proof=$1
             WHERE ticket=$2 AND connection_id=$3 AND closed_by IS NULL",
            &[&proof.as_slice(), &ticket, &r.connection],
        )?;
        ensure!(tx.execute(
            "UPDATE receiver_reservations SET holding_epoch=NULL,retired_ticket=$1,
                exit_proof=$2,retired_at=clock_timestamp()
             WHERE agent_id=$3 AND branch_id=$4 AND message_id=$5 AND holding_epoch=$6 AND connection_id=$7",
            &[&ticket,&proof.as_slice(),a,b,&id,&current,&r.connection])?==1,"not holding");
        tx.commit()?;
        self.status(scope, id)?.context("missing retirement")
    }
}

/// Diagnostic only. Exercises the same fail-closed observation with altered
/// host/PID metadata, without contacting a database or granting any rights.
#[doc(hidden)]
pub fn check_departure(original: &[u8]) -> Result<()> {
    let p: Plan = serde_json::from_slice(original)?;
    let _witness = p.receiver.departed()?;
    Ok(())
}
