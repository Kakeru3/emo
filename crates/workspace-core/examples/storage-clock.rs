//! Single-scope reference clock. See ../STORAGE_CLOCK.md for the evidence layout.
#[path = "storage_clock/audit.rs"]
mod audit;
#[path = "storage_clock/pg.rs"]
mod pg;
#[path = "storage_clock/state.rs"]
mod state;
#[cfg(test)]
#[path = "storage_clock/tests.rs"]
mod tests;
#[path = "storage_clock/timing.rs"]
mod timing;

use anyhow::{Context, Result, ensure};
use burn::tensor::Device;
use clap::Parser;
use emo_training_model::{Forward, Profile, RecurrentPass, checkpoint::Manifest};
use persistence::{Commit, FrameStorage, Scope, Source, Store, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use state::{BRANCH, Run, Sample};
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{self, Command, ExitStatus, Stdio},
    time::{Instant, SystemTime},
};
use timing::{Tick, now};
use trace_export::sha;

const MANIFEST: &str = "aac54bd926dd952512ddca6d517c800a147d1eeb046670125d3cc95a88cdce47";
const WEIGHTS: &str = "eb0e44987f56ad2082f7380b7f627bf5cf7e0ca4ce0aadf4af7a450ecf1c4da2";
const AFTER_ACK: i32 = 86;

#[derive(Parser)]
enum Cli {
    /// Create one isolated reference history. Never attach to a previous database.
    Prove {
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=36000))]
        ticks: u32,
        #[arg(long)]
        paced: bool,
    },
}

fn put(dir: &Path, name: &str, report: &Value) -> Result<()> {
    let mut out = File::create_new(dir.join(name))?;
    serde_json::to_writer_pretty(&mut out, report)?;
    writeln!(out)?;
    out.sync_all()?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn read(dir: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(dir.join(name))?)?)
}

// The supervisor only passes a newly created cluster's connection via a pipe.
// No user-facing subcommand accepts an existing database, scope or output path.
#[derive(Serialize, Deserialize)]
struct Trial {
    agent: String,
    dir: PathBuf,
    ticks: u32,
    paced: bool,
    plan_sha256: String,
}

impl Trial {
    fn child(&self, url: &str, writer: bool) -> Result<ExitStatus> {
        let mut child = Command::new(env::current_exe()?)
            .arg("--internal-phase")
            .env_remove("EMO_DATABASE_URL")
            .env_remove("EMO_TEST_DATABASE_URL")
            .env_remove("DATABASE_URL")
            .stdin(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().context("phase pipe")?;
        serde_json::to_writer(input, &(self, url, writer, process::id()))?;
        Ok(child.wait()?)
    }

    fn write_history(&self, url: &str) -> Result<()> {
        let warmup = Instant::now();
        let path = PathBuf::from(env::var("EMO_CLOCK_MODEL")?);
        ensure!(
            sha(&fs::read(path.join("manifest.json"))?) == MANIFEST,
            "model manifest pin mismatch"
        );
        let device = Device::flex();
        let (manifest, model) = Manifest::inference(&path, &device).map_err(anyhow::Error::msg)?;
        ensure!(
            manifest.weights_sha256 == WEIGHTS
                && manifest.profile == Profile::Full
                && manifest.stage == 2
                && manifest.backend == "burn-0.22.1-flex-f32"
                && sha(&fs::read(path.join("manifest.json"))?) == MANIFEST,
            "wrong candidate"
        );
        let mut run = Run {
            forward: Forward::new(Profile::Full, &device),
            pass: RecurrentPass::inference(&model, &device),
            previous: None,
            parent_sha256: None,
            plan_sha256: self.plan_sha256.clone(),
        };
        let mut db = postgres::Client::connect(url, postgres::NoTls)?;
        let data: String = db.query_one("SHOW data_directory", &[])?.try_get(0)?;
        ensure!(
            Path::new(&data) == self.dir.join("pgdata")
                && db
                    .query_one("SELECT to_regnamespace('emo_store') IS NULL", &[])?
                    .try_get::<_, bool>(0)?,
            "writer requires this trial's virgin PGDATA"
        );
        let mut store = Store::connect(url)?;
        store.init_with_frame_storage(Some(FrameStorage::Raw))?;
        let mut samples = vec![timing::sample(&self.dir, url, 0)?];
        let writer = store.acquire(Scope {
            agent_id: &self.agent,
            branch_id: BRANCH,
        })?;
        ensure!(writer.epoch == 1, "unexpected writer epoch");
        let mut log = File::create_new(self.dir.join("ticks.jsonl"))?;
        let setup_ns = now(warmup);
        let mut origin = Instant::now();
        for t in 0..=self.ticks {
            let due_ns = timing::scheduled(t, t > 0 && self.paced);
            timing::wait(origin, due_ns);
            let start_ns = now(origin);
            let sample =
                Sample::observe(&self.agent, t, run.previous.as_ref().map(|s| &s.workspace))?;
            let payload = sample.payload()?;
            let id = state::id(t);
            let mut inputs = Vec::new();
            let before_ingest = now(origin);
            if let Some(raw) = &payload {
                let source = Source {
                    world_id: "synthetic",
                    world_epoch: 1,
                    world_boot_id: &self.agent,
                    source_id: "energy",
                    source_boot_id: &self.agent,
                    source_seq: i64::from(t),
                };
                let ack = store.ingest(writer, &id, source, raw)?;
                ensure!(
                    !ack.duplicate && ack.sequence == i64::from(t),
                    "unexpected ingest at {t}"
                );
                inputs.push(id.as_str());
            }
            let after_ingest = now(origin);
            let snapshot = sample.step(&mut run, payload.as_deref().map(sha))?;
            let state = postcard::to_allocvec(&snapshot)?;
            let hash = digest(&state);
            let value = snapshot.core.ledger().state();
            let rev = t + 1;
            let request = Commit {
                id: &format!("rev-{rev}"),
                expected_revision: i64::from(t),
                state: &state,
                digest: hash,
                inputs: &inputs,
                messages: &[],
            };
            let before_commit = now(origin);
            let result = store.commit(writer, request)?;
            let ack = Instant::now();
            let ack_ns = ack.duration_since(origin).as_nanos() as u64;
            ensure!(result == i64::from(rev), "wrong commit acknowledgment");
            if t == 0 {
                origin = ack;
            }
            let tick = Tick {
                tick: t,
                due_ns,
                start_ns,
                ack_ns,
                ingest_ns: after_ingest - before_ingest,
                compute_encode_ns: before_commit - after_ingest,
                commit_ns: ack_ns - before_commit,
                state_bytes: state.len() as u64,
                payload_bytes: payload.as_ref().map_or(0, |raw| raw.len() as u64),
                state_sha256: hex::encode(hash),
                episodes: snapshot.workspace.episodes.len(),
                credits: value.total_unique_credited_outcomes,
                weight_updates: value.weight_update_count,
            };
            serde_json::to_writer(&mut log, &tick)?;
            writeln!(log)?;
            run.parent_sha256 = Some(tick.state_sha256);
            run.previous = Some(snapshot);
            if t > 0 && (t.is_multiple_of(600) || t == self.ticks) {
                log.sync_all()?;
                samples.push(timing::sample(&self.dir, url, t)?);
                eprintln!(
                    "commit {rev}, tick {t}/{}, {} bytes",
                    self.ticks,
                    state.len()
                );
            }
        }
        let receipt = json!({"phase":"acknowledged_before_export","writer_pid":process::id(),
            "revision":self.ticks+1,"head_sha256":run.parent_sha256,"plan_sha256":self.plan_sha256,
            "log_sha256":sha(&fs::read(self.dir.join("ticks.jsonl"))?),
            "setup_ns":setup_ns,"manifest":manifest,"samples":samples});
        put(&self.dir, "ack.json", &receipt)?;
        // Deliberately bypass destructors, including the live Store connection.
        process::exit(AFTER_ACK);
    }

    fn recovery(&self, url: &str) -> Result<()> {
        let start = Instant::now();
        let ack = read(&self.dir, "ack.json")?;
        let log = fs::read(self.dir.join("ticks.jsonl"))?;
        ensure!(
            ack["plan_sha256"] == self.plan_sha256 && ack["log_sha256"] == sha(&log),
            "writer receipt mismatch"
        );
        let ticks = serde_json::Deserializer::from_slice(&log)
            .into_iter::<Tick>()
            .collect::<serde_json::Result<Vec<_>>>()?;
        ensure!(
            ticks.len() == self.ticks as usize + 1,
            "incomplete timing receipts"
        );
        let mut audit = audit::Audit::default();
        let archive = pg::recover(
            &self.dir,
            url,
            &self.agent,
            self.ticks,
            |t, bytes, payload| {
                let tick = &ticks[t as usize];
                ensure!(
                    tick.tick == t
                        && tick.state_bytes == bytes.len() as u64
                        && tick.payload_bytes == payload.map_or(0, |p| p.len() as u64),
                    "receipt size mismatch"
                );
                audit.visit(
                    &self.agent,
                    &self.plan_sha256,
                    t,
                    bytes,
                    payload,
                    &tick.state_sha256,
                )
            },
        )?;
        let semantics = audit.finish(self.ticks)?;
        let timing = timing::report(
            &ticks,
            ack["samples"].as_array().context("PG samples")?,
            self.paced,
            &archive,
        )?;
        put(
            &self.dir,
            "readback.json",
            &json!({"reader_pid":process::id(),"semantics":semantics,
            "archive":archive,"timing":timing,"recovery_us":start.elapsed().as_micros()}),
        )
    }

    fn prove(&self) -> Result<Value> {
        let mut cluster = pg::Cluster::new(&self.dir)?;
        let status = self.child(&cluster.url, true)?;
        ensure!(
            status.code() == Some(AFTER_ACK),
            "writer failed before planned interruption: {status}"
        );
        let ack = read(&self.dir, "ack.json")?;
        let mut db = postgres::Client::connect(&cluster.reader_url, postgres::NoTls)?;
        let head = db.query_one(
            "SELECT f.revision,encode(f.state_digest,'hex') FROM emo_store.agent_heads h
            JOIN emo_store.core_frames f USING(agent_id,branch_id)
            WHERE h.state_revision=f.revision AND h.agent_id=$1 AND h.branch_id='clock'",
            &[&self.agent],
        )?;
        ensure!(
            ack["phase"] == "acknowledged_before_export"
                && ack["revision"] == self.ticks + 1
                && head.try_get::<_, i64>(0)? == i64::from(self.ticks) + 1
                && ack["head_sha256"] == head.try_get::<_, &str>(1)?
                && !self.dir.join("parquet").try_exists()?
                && !self.dir.join("manifest.sha256").try_exists()?,
            "wrong interruption boundary"
        );
        drop(db);
        let fingerprint = pg::fingerprint(&cluster.reader_url)?;
        let boundary = json!({"writer_pid":ack["writer_pid"],"writer_exit":AFTER_ACK,"revision":ack["revision"],
            "head_sha256":ack["head_sha256"],"archive_absent":true,"tables_sha256":fingerprint});
        put(&self.dir, "boundary.json", &boundary)?;
        let restart = cluster.restart()?;
        let status = self.child(&cluster.reader_url, false)?;
        ensure!(status.success(), "recovery failed: {status}");
        let after = pg::fingerprint(&cluster.reader_url)?;
        ensure!(
            after == fingerprint,
            "database changed during restart or recovery"
        );
        cluster.stop()?;
        let mut report = read(&self.dir, "readback.json")?;
        report["plan"] = read(&self.dir, "plan.json")?;
        report["plan_sha256"] = json!(self.plan_sha256);
        report["interruption"] = boundary;
        report["restart"] = restart;
        report["post_recovery_tables_sha256"] = json!(after);
        report["setup_ns"] = ack["setup_ns"].clone();
        report["complete"] = json!(true);
        Ok(report)
    }
}

fn internal_phase() -> Result<()> {
    let (trial, url, writer, parent): (Trial, String, bool, u32) =
        serde_json::from_reader(io::stdin())?;
    let actual = fs::read_to_string("/proc/self/status")?;
    let role = if writer {
        "clock_owner"
    } else {
        "clock_reader"
    };
    let socket = url
        .strip_prefix("host=/tmp/emo-clock-")
        .and_then(|u| u.strip_suffix(&format!(" port=5432 dbname=postgres user={role}")));
    ensure!(
        actual.lines().any(|l| l == format!("PPid:\t{parent}"))
            && fs::read_link(format!("/proc/{parent}/exe"))? == env::current_exe()?
            && socket
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric()))
            && trial.dir == fs::canonicalize(env::var("EMO_CLOCK_ROOT")?)?.join(&trial.agent)
            && sha(&fs::read(trial.dir.join("plan.json"))?) == trial.plan_sha256,
        "unregistered internal phase"
    );
    if writer {
        trial.write_history(&url)
    } else {
        trial.recovery(&url)
    }
}

fn main() -> Result<()> {
    if env::args().nth(1).as_deref() == Some("--internal-phase") {
        return internal_phase();
    }
    let Cli::Prove { ticks, paced } = Cli::parse();
    let root = fs::canonicalize(env::var("EMO_CLOCK_ROOT")?)?;
    let dir = tempfile::Builder::new()
        .prefix("clock-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?
        .keep();
    let agent = dir
        .file_name()
        .context("trial name")?
        .to_str()
        .context("agent")?
        .to_owned();
    eprintln!("REFERENCE_ONLY trial {agent} at {}", dir.display());
    let design = json!({"id":"emotion-ai-2026-12-08-v2","schema_version":2,
        "workspace_format":emo_workspace_core::FORMAT,"value_axis":"body_balance",
        "measurement":"observed-unit-energy-change/v1","confidence":1,
        "weight_gate":{"outcomes":20,"elapsed_ms":600000},
        "latent_unit":"dimensionless f32","timing_unit":"ns since birth ack"});
    let plan = json!({"format":state::FORMAT,"design":design,"trial":agent,"agent":agent,"branch":BRANCH,
        "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","candidate":"slow16",
        "manifest_sha256":MANIFEST,"weights_sha256":WEIGHTS,"model_backend":"burn-0.22.1-flex-f32",
        "model":"Full","input_profile":emo_training_model::INPUT_PROFILE,"dims":Profile::Full.dims(),
        "update_period_ticks":emo_training_model::RATES,"state_initialization":"zero",
        "workspace":"TwoPass","store":"raw","archive":"emo.core-trace.parquet.v2",
        "codec":trace_export::Codec::Zstd3,"chunk_rows":600,"tick_ms":100,"ticks":ticks,
        "revisions":[1,ticks+1],"logical_ms":[0,state::ms(ticks)],"paced":paced,
        "energy":{"initial":500,"unit":"per thousand","range":[0,1000],"source":"energy",
            "world":"synthetic","epoch":1,"boot":agent,"recover":1,"spend":-1,
            "selection":"1+300k","receipt":"2+300k","context":["Recovery","Rest"]},
        "executable_sha256":sha(&fs::read(env::current_exe()?)?),"debug_assertions":cfg!(debug_assertions),
        "started_unix_us":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_micros(),
        "initial_free_bytes":timing::free_bytes(&dir)?});
    put(&dir, "plan.json", &plan)?;
    let trial = Trial {
        plan_sha256: sha(&fs::read(dir.join("plan.json"))?),
        agent,
        dir,
        ticks,
        paced,
    };
    let report = trial
        .prove()
        .context("incomplete trial, retain all evidence")?;
    put(&trial.dir, "report.tmp", &report)?;
    fs::rename(trial.dir.join("report.tmp"), trial.dir.join("report.json"))?;
    File::open(&trial.dir)?.sync_all()?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
