//! Source-bound episode memory for one registered synthetic reference life.
mod capture;
mod issuer;
mod verbal;
use clap::{Parser, Subcommand};
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{env, path::PathBuf, process::ExitCode};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Enrolled synthetic speaker sends public-room speech to its resident.
    Speak { event: String, utterance: String },
    /// Trusted curator verifies original reference sources in a registered life.
    Capture {
        agent: String,
        branch: String,
        run: String,
        revision: i64,
        #[arg(long)]
        imagine: Vec<String>,
    },
    /// Recompute the historical authoritative journal and measurement identities.
    Credit {
        agent: String,
        branch: String,
        revision: i64,
    },
    /// Read the actor's history at a revision and optional ingestion ordinal.
    History {
        revision: i64,
        #[arg(long)]
        through: Option<i64>,
    },
    /// Resolve one actor episode through the enrolled visible set at a fixed cursor.
    Read {
        id: String,
        revision: i64,
        #[arg(long)]
        through: Option<i64>,
    },
    /// Resolve both authoritative frames for a recall while preserving the original entry.
    Lineage {
        id: String,
        revision: i64,
        #[arg(long)]
        through: Option<i64>,
    },
    /// Retrieve observed/ascribed records by original event cue and record their use.
    Recall {
        id: String,
        cue: String,
        revision: i64,
        through: i64,
    },
    /// Project only the language material that the publisher can use at this revision.
    Material { revision: i64 },
    /// Run the actual pinned language worker. Eligible spans go to the private recipient.
    Report {
        revision: i64,
        #[arg(long)]
        llama_completion: PathBuf,
        #[arg(long)]
        model: PathBuf,
    },
    /// Registered recipient reads its queue or receives one offered statement.
    Inbox { id: Option<String> },
}
/// Inspect a scoped recall diagnostic separately from its immutable bytes.
fn lineage(db: &mut Client, id: &str, revision: i64, through: i64) -> Result<Value> {
    let row=db.query_opt("SELECT recall_lineage::text FROM emo_episode.my_records WHERE id=$1 AND available<=$2 AND ord<=$3 AND kind='recalled'",
        &[&id,&revision,&through])?.ok_or("recall absent from visible cutoff")?;
    let verified: Option<String> = row.get(0);
    Ok(serde_json::from_str(
        &verified.ok_or("recall frame references unresolved")?,
    )?)
}
fn direct_read(db: &mut Client, bytes: &[u8]) -> Result<Value> {
    let original: Value = serde_json::from_slice(bytes)?;
    if original["kind"] == "recalled" {
        let id = original["id"].as_str().ok_or("missing recall identity")?;
        let diag = lineage(db, id, i64::MAX, i64::MAX)?;
        match diag["status"].as_str(){
            Some("verified_two_frames"|"legacy_same_frame")=>{},
            Some("legacy_admission_hash_in_source_field")=>eprintln!(
                "legacy_admission_hash_in_source_field: original bytes preserved; episode-memory lineage {id} REV resolves source and admission"),
            _=>return Err("inconsistent recall coordinates; inspect the original and diagnostics using history".into()),
        }
    }
    Ok(original)
}
fn run() -> Result<Value> {
    let args = Args::parse();
    let url = env::var("EMO_DATABASE_URL")?;
    let mut db = Client::connect(&url, NoTls)?;
    match args.cmd {
        Cmd::Speak { event, utterance } => Ok(
            json!({"received_at_revision":db.query_one("SELECT emo_episode.speak($1,$2)",&[&event,&utterance])?.get::<_,i64>(0)}),
        ),
        Cmd::Capture {
            agent,
            branch,
            run,
            revision,
            imagine,
        } => capture::capture(
            &mut db,
            &url,
            persistence::Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            &run,
            revision,
            &imagine,
        ),
        Cmd::Credit {
            agent,
            branch,
            revision,
        } => reference_run::Run::connect(&url)?.outcome_evidence(
            persistence::Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            revision,
        ),
        Cmd::History { revision, through } => {
            if revision < 1 || through.is_some_and(|c| c < 0) {
                return Err("invalid history cutoff".into());
            }
            let rows=db.query("SELECT id,ord,entry,encode(digest,'hex'),recall_lineage::text FROM emo_episode.my_records WHERE available<=$1 AND ord<=$2 ORDER BY ord",&[&revision,&through.unwrap_or(i64::MAX)])?;
            let mut records = vec![];
            for row in rows {
                let bytes: Vec<u8> = row.get(2);
                let d: String = row.get(3);
                if emo_contracts::sha256(&bytes) != format!("sha256:{d}") {
                    return Err("corrupt memory".into());
                }
                let mut item = json!({"id":row.get::<_,String>(0),"ordinal":row.get::<_,i64>(1),"sha256":d,"episode":serde_json::from_slice::<Value>(&bytes)?});
                if let Some(info) = row.get::<_, Option<String>>(4) {
                    item["recall_lineage"] = serde_json::from_str(&info)?;
                }
                records.push(item);
            }
            Ok(Value::Array(records))
        }
        Cmd::Read {
            id,
            revision,
            through,
        } => {
            let row=db.query_opt("SELECT entry,encode(digest,'hex') FROM emo_episode.my_records WHERE id=$1 AND available<=$2 AND ord<=$3",&[&id,&revision,&through.unwrap_or(i64::MAX)])?.ok_or("episode absent from visible cutoff")?;
            let bytes: Vec<u8> = row.get(0);
            if emo_contracts::sha256(&bytes) != format!("sha256:{}", row.get::<_, String>(1)) {
                return Err("corrupt episode".into());
            }
            direct_read(&mut db, &bytes)
        }
        Cmd::Lineage {
            id,
            revision,
            through,
        } => lineage(&mut db, &id, revision, through.unwrap_or(i64::MAX)),
        Cmd::Recall {
            id,
            cue,
            revision,
            through,
        } => {
            let bytes: Vec<u8> = db
                .query_one(
                    "SELECT emo_episode.recall($1,$2,$3,$4)",
                    &[&id, &cue, &revision, &through],
                )?
                .get(0);
            direct_read(&mut db, &bytes)
        }
        Cmd::Material { revision } => verbal::material(&mut db, revision),
        Cmd::Report {
            revision,
            llama_completion,
            model,
        } => verbal::report(&mut db, revision, llama_completion, model),
        Cmd::Inbox { id: Some(id) } => Ok(
            json!({"id":id,"heard":db.query_one("SELECT emo_episode.accept($1)",&[&id])?.get::<_,String>(0)}),
        ),
        Cmd::Inbox { id: None } => Ok(Value::Array(
            db.query(
                "SELECT id,sentence FROM emo_episode.receiver_queue ORDER BY id",
                &[],
            )?
            .into_iter()
            .map(|r| json!({"id":r.get::<_,String>(0),"offered":r.get::<_,String>(1)}))
            .collect(),
        )),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(v) => {
            println!("{v}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if let Some(db) = e
                .downcast_ref::<postgres::Error>()
                .and_then(|e| e.as_db_error())
            {
                eprintln!("{}", db.message())
            }
            ExitCode::FAILURE
        }
    }
}
