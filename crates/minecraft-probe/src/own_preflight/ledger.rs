//! Raw frame storage. SQL compares every byte (all opaque values in this
//! profile are UTF-8) and the database's own generated digests. No claim.
use super::*;
use persistence::{Commit, Delivery, Message, Scope, Source, Store, Writer};
use postgres::Transaction;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub(super) id: String,
    pub(super) cursor: (String, i64, String, String, String, i64),
    pub(super) original: String,
    pub(super) sha256: String,
}

impl Record {
    pub(super) fn new(cfg: &Value, kind: &str, original: &str) -> Result<Self> {
        let world = &cfg["binding"]["world"];
        let (id, source, boot, seq) = match kind {
            "f" | "u" => (
                text(&cfg[kind])?.to_owned(),
                text(&cfg["own"][0])?,
                text(&cfg["own"][1])?,
                if kind == "f" { 2 } else { 3 },
            ),
            "j" => (
                text(&cfg["j"])?.to_owned(),
                "local.capture",
                text(&cfg["binding"]["gateway"])?,
                1,
            ),
            "p" => (
                key(cfg, "choice")?,
                "local.decision",
                text(&cfg["coordinator"][1])?,
                1,
            ),
            _ => eyre::bail!("record kind"),
        };
        Ok(Self {
            id,
            cursor: (
                text(&world[0])?.to_owned(),
                world[1].as_i64().ok_or_eyre("world epoch")?,
                text(&world[2])?.to_owned(),
                source.to_owned(),
                boot.to_owned(),
                seq,
            ),
            original: original.to_owned(),
            sha256: sha(original.as_bytes()),
        })
    }
    pub(super) fn reference(&self) -> Value {
        json!({"id":self.id,"source":self.cursor,"sha256":self.sha256})
    }
    fn source(&self) -> Source<'_> {
        let (world_id, world_epoch, world_boot_id, source_id, source_boot_id, source_seq) =
            &self.cursor;
        Source {
            world_id,
            world_epoch: *world_epoch,
            world_boot_id,
            source_id,
            source_boot_id,
            source_seq: *source_seq,
        }
    }
}

pub(super) fn key(cfg: &Value, prefix: &str) -> Result<String> {
    Ok(format!(
        "{prefix}.{}",
        hud::hash(&serde_json::to_vec(&cfg["binding"])?)
    ))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Blob {
    pub(super) id: String,
    pub(super) revision: i64,
    pub(super) original: String,
    pub(super) sha256: String,
}

impl Blob {
    fn new(id: String, revision: i64, value: &Value) -> Result<Self> {
        let original = serde_json::to_string(value)?;
        let sha256 = sha(original.as_bytes());
        Ok(Self {
            id,
            revision,
            original,
            sha256,
        })
    }

    pub(super) fn parse(&self) -> Result<Value> {
        ensure!(sha(self.original.as_bytes()) == self.sha256, "blob digest");
        let value: Value = serde_json::from_str(&self.original)?;
        ensure!(
            serde_json::to_string(&value)? == self.original,
            "noncanonical blob"
        );
        Ok(value)
    }
}

// One requested atomic transition. Positions are fixed before calling Store.
pub(super) struct Change {
    pub(super) records: Vec<Record>,
    pub(super) frame: Blob,
    message: Option<Blob>,
}

impl Change {
    pub(super) fn new(
        cfg: &Value,
        records: Vec<Record>,
        state: Value,
        outbox: &Value,
    ) -> Result<Self> {
        let revision = state["revision"].as_i64().ok_or_eyre("revision")?;
        let id = format!("{}.{revision}", key(cfg, "frame")?);
        let message = if outbox.is_null() {
            None
        } else {
            Some(Blob::new(
                text(&outbox["message_id"])?.to_owned(),
                revision,
                outbox,
            )?)
        };
        Ok(Self {
            records,
            frame: Blob::new(id, revision, &state)?,
            message,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct History {
    pub(super) agent: String,
    pub(super) branch: String,
    epoch: i64,
    head: i64,
    latest: Option<i64>,
    pub(super) journal: Vec<Record>,
    ingest_seq: Vec<i64>,
    pub(super) utc_us: Vec<u64>,
    pub(super) applications: Vec<(String, i64, i32)>,
    pub(super) frames: Vec<Blob>,
    pub(super) messages: Vec<Blob>,
}

impl History {
    pub(super) fn empty(cfg: &Value) -> Result<Self> {
        let scope = scope(cfg)?;
        Ok(Self {
            agent: scope.agent_id.to_owned(),
            branch: scope.branch_id.to_owned(),
            epoch: 1,
            head: 0,
            latest: None,
            journal: vec![],
            ingest_seq: vec![],
            utc_us: vec![],
            applications: vec![],
            frames: vec![],
            messages: vec![],
        })
    }

    // The server chooses the microsecond within the measured call. Its exact
    // value is frozen at the first read and rechecked on every later read.
    pub(super) fn next(&self, change: &Change, first: i64, utc: &[u64]) -> Result<Self> {
        let mut h = self.clone();
        let rev = h.head + 1;
        ensure!(
            rev == change.frame.revision
                && utc.len() == h.utc_us.len() + change.records.len()
                && utc.starts_with(&h.utc_us),
            "changed or missing receipt"
        );
        h.utc_us = utc.to_vec();
        h.head = rev;
        h.latest = Some(rev);
        h.frames.push(change.frame.clone());
        for (i, record) in change.records.iter().enumerate() {
            h.applications.push((record.id.clone(), rev, i.try_into()?));
            h.ingest_seq.push(first + i64::try_from(h.journal.len())?);
            h.journal.push(record.clone());
        }
        h.messages.extend(change.message.clone());
        Ok(h)
    }

    pub(super) fn evidence(&self, trace: &guard::Trace) -> Result<Value> {
        let frame = self.frames.last().ok_or_eyre("missing frame")?;
        let second = frame.revision == 2;
        let c = trace.span(if second { "R+1" } else { "R" })?.end_ns;
        let t = trace
            .span(if second { "read.R+1" } else { "read.R" })?
            .end_ns;
        let mut r = json!({"writer":self.epoch,"commit_id":frame.id,"sha256":frame.sha256,
            "committed_ns":c,"read_ns":t});
        if second {
            let message = self.messages.first();
            r["parent"] = json!(self.frames[0].id);
            r["revision"] = json!(self.head);
            r["step"] = frame.parse()?["step"].clone();
            r["pending"] = json!(message.is_some());
            r["claims"] = json!(0);
            r["message_id"] = json!(message.map(|m| &m.id));
            r["payload"] = message.map(Blob::parse).transpose()?.unwrap_or(Value::Null);
        }
        Ok(r)
    }
}

pub(super) fn scope(cfg: &Value) -> Result<Scope<'_>> {
    let b = &cfg["binding"];
    Ok(Scope {
        agent_id: text(&b["agent"])?,
        branch_id: text(&b["branch"])?,
    })
}

pub(super) trait Journal {
    fn epoch(&self) -> i64;
    fn ingest(&mut self, record: &Record) -> Result<i64>;
    fn commit(&mut self, change: &Change) -> Result<i64>;
    fn read(&mut self) -> Result<History>;
    fn delivery(&mut self, h: &History) -> Result<()>;
}

pub(super) struct Pg<'a> {
    db: &'a cluster::Db,
    store: Store,
    writer: Writer<'a>,
}
impl<'a> Pg<'a> {
    pub(super) fn open(db: &'a cluster::Db, cfg: &'a Value) -> Result<Self> {
        let mut store = Store::connect(&db.dsn)?;
        let writer = store.acquire(scope(cfg)?)?;
        let mut pg = Self { db, store, writer };
        ensure!(
            writer.epoch == 1 && pg.read()? == History::empty(cfg)?,
            "expected a fresh scope"
        );
        Ok(pg)
    }
}

impl Journal for Pg<'_> {
    fn epoch(&self) -> i64 {
        self.writer.epoch
    }
    fn ingest(&mut self, record: &Record) -> Result<i64> {
        let ack = self.store.ingest(
            self.writer,
            &record.id,
            record.source(),
            record.original.as_bytes(),
        )?;
        ensure!(!ack.duplicate, "duplicate journal entry");
        Ok(ack.sequence)
    }
    fn commit(&mut self, change: &Change) -> Result<i64> {
        let frame = &change.frame;
        let bytes = frame.original.as_bytes();
        let inputs = change
            .records
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>();
        let messages = change
            .message
            .iter()
            .map(|m| Message {
                id: &m.id,
                payload: m.original.as_bytes(),
            })
            .collect::<Vec<_>>();
        Ok(self.store.commit(
            self.writer,
            Commit {
                id: &frame.id,
                expected_revision: frame.revision - 1,
                state: bytes,
                digest: persistence::digest(bytes),
                inputs: &inputs,
                messages: &messages,
            },
        )?)
    }
    fn read(&mut self) -> Result<History> {
        let s = self.writer.scope;
        self.db
            .snapshot()?
            .into_iter()
            .find(|h| h.agent == s.agent_id && h.branch == s.branch_id)
            .ok_or_eyre("scope not visible on independent connection")
    }
    fn delivery(&mut self, h: &History) -> Result<()> {
        let s = self.writer.scope;
        let out = self.store.outbox(s, None)?;
        ensure!(
            self.store.pending_inputs(s)?.is_empty()
                && out.len() == h.messages.len()
                && out
                    .iter()
                    .zip(&h.messages)
                    .all(|(row, msg)| row.id == msg.id
                        && row.committed_epoch == 1
                        && row.revision == 2
                        && row.delivery == Delivery::Pending
                        && row.evidence.is_none()),
            "outbox or unapplied inputs"
        );
        Ok(())
    }
}

pub(super) fn snapshot(tx: &mut Transaction<'_>) -> Result<Vec<History>> {
    let absent=tx.query_one("SELECT
         (SELECT count(*) FROM quarantined_inputs),(SELECT count(*) FROM receiver_reservations),
         (SELECT count(*) FROM dispatch_claims),(SELECT count(*) FROM legacy_dispatch_claims),
         (SELECT count(*) FROM dispatch_admissions),(SELECT count(*) FROM dispatch_receipts),
         (SELECT count(*) FROM input_journal j LEFT JOIN applied_inputs a USING(agent_id,branch_id,record_id)
            WHERE a.record_id IS NULL)",&[])?;
    for i in 0usize..7 {
        ensure!(
            absent.try_get::<_, i64>(i)? == 0,
            "unexpected scoped or dispatch fact {i}"
        );
    }
    let mut histories = Vec::new();
    for head in tx.query(
        "SELECT agent_id,branch_id,writer_epoch,state_revision,latest_frame
         FROM agent_heads ORDER BY agent_id,branch_id",
        &[],
    )? {
        let mut h = History {
            agent: head.try_get(0)?,
            branch: head.try_get(1)?,
            epoch: head.try_get(2)?,
            head: head.try_get(3)?,
            latest: head.try_get(4)?,
            journal: vec![],
            ingest_seq: vec![],
            utc_us: vec![],
            applications: vec![],
            frames: vec![],
            messages: vec![],
        };
        let params: &[&(dyn postgres::types::ToSql + Sync)] = &[&h.agent, &h.branch];
        for row in tx.query(
            "SELECT record_id,world_id,world_epoch,world_boot_id,source_id,source_boot_id,
              source_seq,ingest_seq,(extract(epoch from received_at)*1000000)::bigint,payload,digest
              FROM input_journal WHERE agent_id=$1 AND branch_id=$2 ORDER BY ingest_seq",
            params,
        )? {
            let bytes: Vec<u8> = row.try_get(9)?;
            ensure!(
                row.try_get::<_, &[u8]>(10)? == persistence::digest(&bytes),
                "journal digest"
            );
            h.journal.push(Record {
                id: row.try_get(0)?,
                cursor: (
                    row.try_get(1)?,
                    row.try_get(2)?,
                    row.try_get(3)?,
                    row.try_get(4)?,
                    row.try_get(5)?,
                    row.try_get(6)?,
                ),
                sha256: sha(&bytes),
                original: String::from_utf8(bytes)?,
            });
            h.ingest_seq.push(row.try_get(7)?);
            h.utc_us.push(row.try_get::<_, i64>(8)?.try_into()?);
        }
        for row in tx.query(
            "SELECT record_id,revision,position FROM applied_inputs
            WHERE agent_id=$1 AND branch_id=$2 ORDER BY revision,position",
            params,
        )? {
            h.applications
                .push((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?));
        }
        for row in tx.query(
            "SELECT commit_id,revision,state_bytes,state_digest,writer_epoch FROM core_frames
            WHERE agent_id=$1 AND branch_id=$2 ORDER BY revision",
            params,
        )? {
            ensure!(row.try_get::<_, i64>(4)? == h.epoch, "frame writer");
            h.frames.push(read_blob(row)?);
        }
        for row in tx.query(
            "SELECT message_id,revision,payload,digest FROM outbound_messages
            WHERE agent_id=$1 AND branch_id=$2 ORDER BY revision,message_id",
            params,
        )? {
            h.messages.push(read_blob(row)?);
        }
        histories.push(h);
    }
    Ok(histories)
}

fn read_blob(row: postgres::Row) -> Result<Blob> {
    let bytes: Vec<u8> = row.try_get(2)?;
    ensure!(
        row.try_get::<_, &[u8]>(3)? == persistence::digest(&bytes),
        "saved bytes digest"
    );
    Ok(Blob {
        id: row.try_get(0)?,
        revision: row.try_get(1)?,
        sha256: sha(&bytes),
        original: String::from_utf8(bytes)?,
    })
}
