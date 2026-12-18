//! PostgreSQL boundary for synthetic, opaque Core frames. All rows are scoped to a life branch.
pub mod diagnostics;
mod enqueue;
mod frame_storage;
use diagnostics::{CommitWait, Kind, finish};
pub use enqueue::{EnqueueAuthority, EnqueueGuard};
pub use frame_storage::FrameStorage;
use postgres::{Client, NoTls, Row, Transaction};
use sha2::{Digest, Sha256};
use thiserror::Error;

const MIGRATION: &str = include_str!("../migrations/0001_state_store.sql");
const ANCHORED: &str = include_str!("../migrations/anchored_v1.sql");
const RESERVATION: &str = include_str!("../migrations/0003_receiver_reservation_v1.sql");

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] postgres::Error),
    #[error(transparent)]
    LocalProcess(#[from] std::io::Error),
    #[error("database migrations do not match this build")]
    MigrationMismatch,
    #[error("frame storage profile is fixed at creation of a new emo_store schema")]
    FrameProfileMismatch,
    #[error(
        "anchored-v1 requires a fresh dedicated database; database {database:?} contains {object}"
    )]
    DatabaseNotEmpty { database: String, object: String },
    #[error("frame exceeds the supported PostgreSQL bytea size")]
    FrameTooLarge,
    #[error("writer epoch is no longer current")]
    Fenced,
    #[error("expected revision {expected}, current revision {actual}")]
    StaleRevision { expected: i64, actual: i64 },
    #[error("SHA-256 mismatch")]
    DigestMismatch,
    #[error("conflicting input saved in quarantine as {0}")]
    ConflictingInput(i64),
    #[error("a cycle can apply at most 32 inputs")]
    TooManyInputs,
    #[error("unknown message")]
    MissingMessage,
    #[error("message already claimed; inspect its recorded status")]
    AlreadyClaimed,
    #[error("message was committed under an earlier writer epoch")]
    PriorEpoch,
    #[error("enqueue requires a current, claimed, unconfirmed, byte-matched and unused operation")]
    AdmissionDenied,
    #[error("receipt conflicts with the stored evidence")]
    ReceiptConflict,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    pub agent_id: &'a str,
    pub branch_id: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub struct Writer<'a> {
    pub scope: Scope<'a>,
    pub epoch: i64,
}

pub struct Source<'a> {
    pub world_id: &'a str,
    pub world_epoch: i64,
    pub world_boot_id: &'a str,
    pub source_id: &'a str,
    pub source_boot_id: &'a str,
    pub source_seq: i64,
}

#[derive(Debug, Eq, PartialEq)]
pub struct IngestAck {
    pub sequence: i64,
    pub duplicate: bool,
}

pub struct Message<'a> {
    /// Stable internal identifier for one logical action step or task.
    pub id: &'a str,
    pub payload: &'a [u8],
}

pub struct Commit<'a> {
    pub id: &'a str,
    pub expected_revision: i64,
    pub state: &'a [u8],
    pub digest: [u8; 32],
    pub inputs: &'a [&'a str],
    pub messages: &'a [Message<'a>],
}

#[derive(Debug, Eq, PartialEq)]
pub struct Frame {
    pub revision: i64,
    pub writer_epoch: i64,
    pub commit_id: String,
    pub state: Vec<u8>,
    pub digest: [u8; 32],
    /// Application order, as supplied by the coordinator.
    pub inputs: Vec<String>,
    pub message_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Delivery {
    Pending,
    Unknown,
    Confirmed,
}

#[derive(Debug)]
pub struct DispatchRecord {
    pub id: String,
    pub revision: i64,
    pub committed_epoch: i64,
    pub delivery: Delivery,
    pub evidence: Option<Vec<u8>>,
}

pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub struct Store(Client);

impl Store {
    /// Local connection. Deployments crossing host boundaries require a separate TLS adapter.
    pub fn connect(connection: &str) -> Result<Self> {
        let mut client = Client::connect(connection, NoTls)?;
        client.batch_execute(
            "SET search_path TO emo_store, pg_catalog; SET synchronous_commit TO on",
        )?;
        Ok(Self(client))
    }

    pub fn init(&mut self) -> Result<()> {
        self.init_with_frame_storage(None)
    }

    /// With no explicit profile, open the existing profile or create a raw store.
    pub fn init_with_frame_storage(&mut self, requested: Option<FrameStorage>) -> Result<()> {
        self.initialize(requested, false)
    }

    /// Create a dedicated store in an empty local PG17 database, or check an
    /// existing one. No upgrade path from an ordinary store, even without data.
    pub fn init_with_receiver_reservation(&mut self, profile: FrameStorage) -> Result<()> {
        self.initialize(Some(profile), true)
    }

    fn initialize(&mut self, requested: Option<FrameStorage>, reservation: bool) -> Result<()> {
        let mut tx = self.0.transaction()?;
        tx.query_one("SELECT pg_advisory_xact_lock(7104383441792380)", &[])?;
        let fresh: bool = tx
            .query_one("SELECT to_regnamespace('emo_store') IS NULL", &[])?
            .get(0);
        let create_anchor = fresh && requested == Some(FrameStorage::AnchoredV1);
        if (create_anchor || (reservation && fresh))
            && let Some(row) = tx.query_opt(include_str!("first_anchored_object.sql"), &[])?
        {
            return Err(Error::DatabaseNotEmpty {
                database: row.get(0),
                object: row.get(1),
            });
        }
        if !fresh {
            let registered: bool = tx
                .query_one(
                    "SELECT to_regclass('emo_store.receiver_registration') IS NOT NULL",
                    &[],
                )?
                .get(0);
            if reservation != registered {
                return Err(Error::MigrationMismatch);
            }
        }
        if !reservation || fresh {
            tx.batch_execute("CREATE SCHEMA IF NOT EXISTS emo_store;
            CREATE TABLE IF NOT EXISTS emo_store.schema_versions (
                version integer PRIMARY KEY, sql_digest bytea NOT NULL CHECK (octet_length(sql_digest) = 32)
            )")?;
        }
        let versions = tx.query(
            "SELECT version, sql_digest FROM schema_versions ORDER BY version",
            &[],
        )?;
        let existing_anchor: bool = tx
            .query_one(
                "SELECT to_regclass('emo_store.frame_storage_registration') IS NOT NULL",
                &[],
            )?
            .get(0);
        let anchored = existing_anchor || create_anchor;
        if requested.is_some_and(|p| (p == FrameStorage::AnchoredV1) != anchored) {
            return Err(Error::FrameProfileMismatch);
        }
        let migrations = [
            MIGRATION,
            include_str!("../migrations/0002_enqueue_admission.sql"),
        ];
        if (reservation && !fresh && versions.len() != 3)
            || (!reservation && versions.len() > migrations.len())
        {
            return Err(Error::MigrationMismatch);
        }
        for (i, migration) in migrations.into_iter().enumerate() {
            let version = i as i32 + 1;
            let hash = digest(migration.as_bytes());
            if let Some(row) = versions.get(i) {
                if row.get::<_, i32>(0) != version || row.get::<_, &[u8]>(1) != hash {
                    return Err(Error::MigrationMismatch);
                }
            } else {
                tx.batch_execute(migration)?;
                tx.execute(
                    "INSERT INTO schema_versions VALUES ($1,$2)",
                    &[&version, &hash.as_slice()],
                )?;
            }
        }
        if anchored {
            let hash = digest(ANCHORED.as_bytes());
            if existing_anchor {
                let row = tx.query_opt("SELECT sql_digest FROM emo_store.frame_storage_registration WHERE profile='anchored-v1'", &[])?;
                if !row.is_some_and(|r| r.get::<_, &[u8]>(0) == hash) {
                    return Err(Error::MigrationMismatch);
                }
            } else {
                tx.batch_execute(ANCHORED)?;
                tx.execute(
                    "INSERT INTO frame_storage_registration VALUES ('anchored-v1',$1)",
                    &[&hash.as_slice()],
                )?;
            }
        }
        if reservation {
            let hash = digest(RESERVATION.as_bytes());
            if fresh {
                tx.execute(
                    "INSERT INTO schema_versions VALUES (3,$1)",
                    &[&hash.as_slice()],
                )?;
                tx.batch_execute(RESERVATION)?;
            } else if versions[2].get::<_, i32>(0) != 3 || versions[2].get::<_, &[u8]>(1) != hash {
                return Err(Error::MigrationMismatch);
            }
            use std::os::unix::fs::MetadataExt;
            let row = tx
                .query_opt(
                    "SELECT sockets FROM emo_store.current_receiver_database WHERE anchored=$1",
                    &[&anchored],
                )?
                .ok_or(Error::MigrationMismatch)?;
            let socket = std::path::Path::new(row.get::<_, &str>(0));
            let metadata = std::fs::symlink_metadata(socket)?;
            if socket.canonicalize()? != socket
                || !metadata.is_dir()
                || metadata.uid() != std::fs::metadata("/proc/self")?.uid()
                || metadata.mode() & 0o777 != 0o700
            {
                return Err(Error::MigrationMismatch);
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Each completed acquisition supersedes the previous epoch, including after a restart.
    pub fn acquire<'a>(&mut self, scope: Scope<'a>) -> Result<Writer<'a>> {
        let row = self.0.query_one(
            "INSERT INTO agent_heads (agent_id, branch_id, writer_epoch) VALUES ($1, $2, 1)
             ON CONFLICT (agent_id, branch_id) DO UPDATE SET writer_epoch = agent_heads.writer_epoch + 1
             RETURNING writer_epoch",
            &[&scope.agent_id, &scope.branch_id],
        )?;
        Ok(Writer {
            scope,
            epoch: row.get(0),
        })
    }

    pub fn ingest(
        &mut self,
        writer: Writer,
        record_id: &str,
        source: Source,
        bytes: &[u8],
    ) -> Result<IngestAck> {
        self.ingest_inner(writer, record_id, source, bytes, None)
    }

    fn ingest_inner<'a>(
        &mut self,
        writer: Writer<'a>,
        record_id: &str,
        source: Source,
        bytes: &[u8],
        waits: Option<&mut Vec<CommitWait<'a>>>,
    ) -> Result<IngestAck> {
        let mut tx = self.0.transaction()?;
        lock_head(&mut tx, writer)?;
        let parameters: &[&(dyn postgres::types::ToSql + Sync)] = &[
            &writer.scope.agent_id,
            &writer.scope.branch_id,
            &record_id,
            &source.world_id,
            &source.world_epoch,
            &source.world_boot_id,
            &source.source_id,
            &source.source_boot_id,
            &source.source_seq,
            &bytes,
        ];
        let row = tx.query_opt(
            "INSERT INTO input_journal
             (agent_id, branch_id, record_id, world_id, world_epoch, world_boot_id, source_id, source_boot_id, source_seq, payload)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT DO NOTHING RETURNING ingest_seq",
            parameters,
        )?;
        let ack = if let Some(row) = row {
            IngestAck { sequence: row.get(0), duplicate: false }
        } else if let Some(row) = tx.query_opt(
            "SELECT ingest_seq FROM input_journal WHERE
             (agent_id,branch_id,record_id,world_id,world_epoch,world_boot_id,source_id,source_boot_id,source_seq,payload)
             = ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)", parameters,
        )? {
            IngestAck { sequence: row.get(0), duplicate: true }
        } else {
            let row = tx.query_one(
                "INSERT INTO quarantined_inputs
                 (agent_id,branch_id,record_id,world_id,world_epoch,world_boot_id,source_id,source_boot_id,source_seq,payload)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING quarantine_id", parameters,
            )?;
            finish(tx, writer, Kind::Quarantine, source.source_seq, waits)?;
            return Err(Error::ConflictingInput(row.get(0)));
        };
        finish(tx, writer, Kind::Journal, source.source_seq, waits)?;
        Ok(ack)
    }

    pub fn commit(&mut self, writer: Writer, commit: Commit) -> Result<i64> {
        self.commit_inner(writer, commit, None)
    }

    fn commit_inner<'a>(
        &mut self,
        writer: Writer<'a>,
        commit: Commit,
        waits: Option<&mut Vec<CommitWait<'a>>>,
    ) -> Result<i64> {
        if digest(commit.state) != commit.digest {
            return Err(Error::DigestMismatch);
        }
        if commit.inputs.len() > 32 {
            return Err(Error::TooManyInputs);
        }
        let mut tx = self.0.transaction()?;
        let head = lock_head(&mut tx, writer)?;
        if head != commit.expected_revision {
            return Err(Error::StaleRevision {
                expected: commit.expected_revision,
                actual: head,
            });
        }
        let revision = head + 1;
        let Scope {
            agent_id,
            branch_id,
        } = writer.scope;
        let anchored: bool = tx
            .query_one(
                "SELECT relkind='v' FROM pg_catalog.pg_class WHERE oid='emo_store.core_frames'::regclass",
                &[],
            )?
            .get(0);
        if anchored {
            frame_storage::insert(&mut tx, writer, revision, &commit)?;
        } else {
            tx.execute("INSERT INTO core_frames (agent_id,branch_id,revision,writer_epoch,commit_id,state_bytes)
                        VALUES ($1,$2,$3,$4,$5,$6)", &[&agent_id,&branch_id,&revision,&writer.epoch,&commit.id,&commit.state])?;
        }
        for (position, id) in commit.inputs.iter().enumerate() {
            tx.execute(
                "INSERT INTO applied_inputs (agent_id,branch_id,revision,record_id,position)
                        VALUES ($1,$2,$3,$4,$5)",
                &[&agent_id, &branch_id, &revision, id, &(position as i32)],
            )?;
        }
        for message in commit.messages {
            tx.execute(
                "INSERT INTO outbound_messages (agent_id,branch_id,revision,message_id,payload)
                        VALUES ($1,$2,$3,$4,$5)",
                &[
                    &agent_id,
                    &branch_id,
                    &revision,
                    &message.id,
                    &message.payload,
                ],
            )?;
        }
        tx.execute(
            "UPDATE agent_heads SET state_revision=$3 WHERE agent_id=$1 AND branch_id=$2",
            &[&agent_id, &branch_id, &revision],
        )?;
        finish(tx, writer, Kind::State, commit.expected_revision, waits)?;
        Ok(revision)
    }

    pub fn frame(&mut self, scope: Scope, revision: Option<i64>) -> Result<Option<Frame>> {
        let row = self.0.query_opt(
            "SELECT f.revision, f.writer_epoch, f.commit_id, f.state_bytes, f.state_digest,
                ARRAY(SELECT a.record_id FROM applied_inputs a WHERE
                  (a.agent_id,a.branch_id,a.revision)=(f.agent_id,f.branch_id,f.revision) ORDER BY position),
                ARRAY(SELECT o.message_id FROM outbound_messages o WHERE
                  (o.agent_id,o.branch_id,o.revision)=(f.agent_id,f.branch_id,f.revision) ORDER BY message_id)
             FROM core_frames f JOIN agent_heads h USING (agent_id,branch_id)
             WHERE f.agent_id=$1 AND f.branch_id=$2 AND f.revision=coalesce($3,h.state_revision)",
            &[&scope.agent_id,&scope.branch_id,&revision],
        )?;
        row.map(|r| {
            let state: Vec<u8> = r.get(3);
            let hash = digest(&state);
            if r.get::<_, &[u8]>(4) != hash {
                return Err(Error::DigestMismatch);
            }
            Ok(Frame {
                revision: r.get(0),
                writer_epoch: r.get(1),
                commit_id: r.get(2),
                state,
                digest: hash,
                inputs: r.get(5),
                message_ids: r.get(6),
            })
        })
        .transpose()
    }

    pub fn committed_revision(&mut self, scope: Scope, commit_id: &str) -> Result<Option<i64>> {
        Ok(self.0.query_opt("SELECT revision FROM core_frames WHERE agent_id=$1 AND branch_id=$2 AND commit_id=$3",
            &[&scope.agent_id,&scope.branch_id,&commit_id])?.map(|row|row.get(0)))
    }

    /// Return bytes only after the one-time dispatch claim is durable.
    pub fn claim(&mut self, writer: Writer, id: &str) -> Result<Vec<u8>> {
        let mut tx = self.0.transaction()?;
        lock_head(&mut tx, writer)?;
        let parameters: &[&(dyn postgres::types::ToSql + Sync)] =
            &[&writer.scope.agent_id, &writer.scope.branch_id, &id];
        let row = tx.query_opt(
            "SELECT f.writer_epoch, o.payload, o.digest FROM outbound_messages o
             JOIN core_frames f USING (agent_id,branch_id,revision) WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",
             parameters)?.ok_or(Error::MissingMessage)?;
        if row.get::<_, i64>(0) != writer.epoch {
            return Err(Error::PriorEpoch);
        }
        let payload: Vec<u8> = row.get(1);
        if digest(&payload) != row.get::<_, &[u8]>(2) {
            return Err(Error::DigestMismatch);
        }
        if tx.execute(
            "INSERT INTO dispatch_claims (agent_id,branch_id,message_id,claimed_epoch)
                       VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
            &[
                &writer.scope.agent_id,
                &writer.scope.branch_id,
                &id,
                &writer.epoch,
            ],
        )? == 0
        {
            return Err(Error::AlreadyClaimed);
        }
        tx.commit()?;
        Ok(payload)
    }

    /// The caller has reconciled the claimed effect and supplies immutable evidence.
    pub fn confirm(&mut self, writer: Writer, id: &str, evidence: &[u8]) -> Result<()> {
        let mut tx = self.0.transaction()?;
        lock_head(&mut tx, writer)?;
        let Scope {
            agent_id,
            branch_id,
        } = writer.scope;
        let inserted = tx.execute(
            "INSERT INTO dispatch_receipts (agent_id,branch_id,message_id,confirmed_epoch,evidence)
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            &[&agent_id, &branch_id, &id, &writer.epoch, &evidence],
        )?;
        if inserted == 0 {
            let row = tx.query_one("SELECT evidence FROM dispatch_receipts WHERE agent_id=$1 AND branch_id=$2 AND message_id=$3",
                &[&agent_id,&branch_id,&id])?;
            if row.get::<_, &[u8]>(0) != evidence {
                return Err(Error::ReceiptConflict);
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Inspect committed intents and their receipts. Inspection never authorizes sending.
    pub fn outbox(&mut self, scope: Scope, id: Option<&str>) -> Result<Vec<DispatchRecord>> {
        let rows = self.0.query(
            "SELECT o.message_id, o.revision, f.writer_epoch, c.claimed_epoch, r.evidence
             FROM outbound_messages o JOIN core_frames f USING (agent_id,branch_id,revision)
             LEFT JOIN dispatch_claims c USING (agent_id,branch_id,message_id)
             LEFT JOIN dispatch_receipts r USING (agent_id,branch_id,message_id)
             WHERE o.agent_id=$1 AND o.branch_id=$2 AND ($3::text IS NULL OR o.message_id=$3)
             ORDER BY o.revision, o.message_id",
            &[&scope.agent_id, &scope.branch_id, &id],
        )?;
        Ok(rows.into_iter().map(dispatch_record).collect())
    }

    /// Next cycle-sized batch of durable, unapplied journal entries.
    pub fn pending_inputs(&mut self, scope: Scope) -> Result<Vec<(i64, String)>> {
        let rows = self.0.query(
            "SELECT j.ingest_seq, j.record_id FROM input_journal j
            LEFT JOIN applied_inputs a USING (agent_id,branch_id,record_id)
            WHERE j.agent_id=$1 AND j.branch_id=$2 AND a.record_id IS NULL
            ORDER BY j.ingest_seq LIMIT 32",
            &[&scope.agent_id, &scope.branch_id],
        )?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    pub fn input(&mut self, scope: Scope, id: &str) -> Result<Option<Vec<u8>>> {
        let row = self.0.query_opt("SELECT payload, digest FROM input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3",
            &[&scope.agent_id,&scope.branch_id,&id])?;
        row.map(|r| {
            let payload: Vec<u8> = r.get(0);
            if digest(&payload) != r.get::<_, &[u8]>(1) {
                return Err(Error::DigestMismatch);
            }
            Ok(payload)
        })
        .transpose()
    }
}

fn lock_head(tx: &mut Transaction, writer: Writer) -> Result<i64> {
    let row = tx
        .query_opt(
            "SELECT writer_epoch, state_revision FROM agent_heads
                            WHERE agent_id=$1 AND branch_id=$2 FOR UPDATE",
            &[&writer.scope.agent_id, &writer.scope.branch_id],
        )?
        .ok_or(Error::Fenced)?;
    if row.get::<_, i64>(0) != writer.epoch {
        return Err(Error::Fenced);
    }
    Ok(row.get(1))
}

fn dispatch_record(row: Row) -> DispatchRecord {
    let evidence: Option<Vec<u8>> = row.get(4);
    let delivery = if evidence.is_some() {
        Delivery::Confirmed
    } else if row.get::<_, Option<i64>>(3).is_some() {
        Delivery::Unknown
    } else {
        Delivery::Pending
    };
    DispatchRecord {
        id: row.get(0),
        revision: row.get(1),
        committed_epoch: row.get(2),
        delivery,
        evidence,
    }
}
