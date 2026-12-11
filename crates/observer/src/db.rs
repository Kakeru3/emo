use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_postgres::{Client, Config, NoTls, Row};

use crate::{Error, Result};

pub const PREVIEW: i32 = 16 * 1024;
pub const EXPORT_CHUNK: i32 = 64 * 1024;
pub const PAGE: usize = 24;

pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=128).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(c))
}

#[derive(Clone)]
pub struct Source {
    pub agent: String,
    pub branch: String,
    pub config: Config,
    pub connections: Arc<Semaphore>,
}

pub struct Reader {
    client: Client,
    agent: String,
    branch: String,
    _permit: OwnedSemaphorePermit,
}

impl Source {
    pub async fn open(&self) -> Result<Reader> {
        let permit = self
            .connections
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Busy)?;
        let (client, connection) = self.config.connect(NoTls).await?;
        tokio::spawn(async move {
            if let Err(e) = connection.await {
                eprintln!("observer database connection: {e}");
            }
        });
        client
            .batch_execute("SET default_transaction_read_only = on; SET statement_timeout = '10s'")
            .await?;
        Ok(Reader {
            client,
            agent: self.agent.clone(),
            branch: self.branch.clone(),
            _permit: permit,
        })
    }
}

pub struct Frame {
    pub revision: i64,
    pub epoch: i64,
    pub commit: String,
    pub digest: String,
    pub size: i32,
}
fn frame(row: Row) -> Frame {
    Frame {
        revision: row.get(0),
        epoch: row.get(1),
        commit: row.get(2),
        digest: row.get(3),
        size: row.get(4),
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    State,
    Input,
    Command,
    Receipt,
}

impl Kind {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "state" => Ok(Self::State),
            "input" => Ok(Self::Input),
            "command" => Ok(Self::Command),
            "receipt" => Ok(Self::Receipt),
            _ => Err(Error::Missing),
        }
    }
    pub fn slug(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::Input => "input",
            Self::Command => "command",
            Self::Receipt => "receipt",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::State => "保存状態",
            Self::Input => "適用入力",
            Self::Command => "操作内容",
            Self::Receipt => "確認根拠",
        }
    }
    fn columns(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::State => (
                "core_frames",
                "state_bytes",
                "state_digest",
                "revision=$3::text::bigint",
            ),
            Self::Input => ("input_journal", "payload", "digest", "record_id=$3"),
            Self::Command => ("outbound_messages", "payload", "digest", "message_id=$3"),
            Self::Receipt => (
                "dispatch_receipts",
                "evidence",
                "sha256(evidence)",
                "message_id=$3",
            ),
        }
    }
}

pub struct Object {
    pub size: i32,
    pub hash: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct Action {
    pub id: String,
    pub claimed: bool,
    pub confirmed: bool,
}

pub struct Input {
    pub id: String,
    pub source: String,
    pub seq: i64,
    pub ingest: i64,
}

// Both connections must identify the same live postmaster and physical database.
pub const DATABASE_INSTANCE: &str = "SELECT json_build_array(current_database(),(SELECT oid::bigint FROM pg_database WHERE datname=current_database()),extract(epoch FROM pg_postmaster_start_time()))::text";
impl Reader {
    pub async fn database_instance(&self) -> Result<String> {
        Ok(self.client.query_one(DATABASE_INSTANCE, &[]).await?.get(0))
    }

    pub async fn latest(&self) -> Result<Option<i64>> {
        Ok(self
            .client
            .query_opt(
                "SELECT latest_frame FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id=$2",
                &[&self.agent, &self.branch],
            )
            .await?
            .and_then(|r| r.get(0)))
    }

    pub async fn frame(&self, rev: i64) -> Result<Frame> {
        self.client.query_opt("SELECT revision,writer_epoch,commit_id,encode(state_digest,'hex'),octet_length(state_bytes)
            FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision=$3",
            &[&self.agent,&self.branch,&rev]).await?.map(frame).ok_or(Error::Missing)
    }

    pub async fn history(&self, before: i64) -> Result<Vec<Frame>> {
        Ok(self.client.query("SELECT revision,writer_epoch,commit_id,encode(state_digest,'hex'),octet_length(state_bytes)
            FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision<$3
            ORDER BY revision DESC LIMIT 25",&[&self.agent,&self.branch,&before]).await?.into_iter().map(frame).collect())
    }

    pub async fn inputs(&self, rev: i64) -> Result<Vec<Input>> {
        Ok(self.client.query("SELECT j.record_id,j.source_id,j.source_seq,j.ingest_seq
            FROM emo_store.applied_inputs a JOIN emo_store.input_journal j USING (agent_id,branch_id,record_id)
            WHERE a.agent_id=$1 AND a.branch_id=$2 AND a.revision=$3 ORDER BY a.position LIMIT 32",
            &[&self.agent,&self.branch,&rev]).await?.into_iter().map(|r|Input{id:r.get(0),source:r.get(1),seq:r.get(2),ingest:r.get(3)}).collect())
    }

    pub async fn actions(&self, rev: i64, after: &str) -> Result<Vec<Action>> {
        Ok(self.client.query("SELECT o.message_id,c.message_id IS NOT NULL,r.message_id IS NOT NULL
            FROM emo_store.outbound_messages o LEFT JOIN emo_store.dispatch_claims c USING (agent_id,branch_id,message_id)
            LEFT JOIN emo_store.dispatch_receipts r USING (agent_id,branch_id,message_id)
            WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.revision=$3 AND o.message_id>$4
            ORDER BY o.message_id LIMIT 25",
            &[&self.agent,&self.branch,&rev,&after]).await?.into_iter()
            .map(|r|Action{id:r.get(0),claimed:r.get(1),confirmed:r.get(2)}).collect())
    }

    pub async fn object(&self, kind: Kind, id: &str, offset: i32) -> Result<Object> {
        let (table, bytes, digest, key) = kind.columns();
        // The SQL identifiers and fragments are constants selected by the enum.
        let sql = format!(
            "SELECT octet_length({bytes}),encode({digest},'hex'),substr({bytes},$4,$5)
            FROM emo_store.{table} WHERE agent_id=$1 AND branch_id=$2 AND {key}"
        );
        let row = self
            .client
            .query_opt(
                &sql,
                &[&self.agent, &self.branch, &id, &(offset + 1), &PREVIEW],
            )
            .await?
            .ok_or(Error::Missing)?;
        Ok(Object {
            size: row.get(0),
            hash: row.get(1),
            bytes: row.get(2),
        })
    }

    pub async fn chunk(&self, kind: Kind, id: &str, offset: i32) -> Result<Vec<u8>> {
        let (table, bytes, _, key) = kind.columns();
        let sql = format!(
            "SELECT substr({bytes},$4,$5) FROM emo_store.{table}
            WHERE agent_id=$1 AND branch_id=$2 AND {key}"
        );
        Ok(self
            .client
            .query_opt(
                &sql,
                &[&self.agent, &self.branch, &id, &(offset + 1), &EXPORT_CHUNK],
            )
            .await?
            .ok_or(Error::Missing)?
            .get(0))
    }
}
