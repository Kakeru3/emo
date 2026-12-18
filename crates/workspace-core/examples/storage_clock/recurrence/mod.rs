//! D-T08y-01. Dedicated registration, artifact format and supervisor.
//! The outer process monitors the entire trial, including postmaster and
//! readback. Only the controller talks to the held workers.
mod controls;
mod cycle;
mod readback;
mod semantics;
#[cfg(test)]
mod tests;
mod worker;
mod write;

use crate::{
    MANIFEST, Trial, WEIGHTS, file_sha, pair::Budget, pg, put, read, registered, supervisor, timing,
};
use anyhow::{Context, Result, ensure};
use burn::tensor::Device;
use emo_training_model::{Model, Profile, checkpoint::Manifest};
use emo_workspace_core::{Profile as Workspace, appraisal};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    time::{Instant, SystemTime},
};
use worker::{Pending, Protocol};

const FORMAT: &str = "emo.reference-recurrence-clock.v1";
const BPK: &str = "1d84dfb4f6e95f108f983d8e30817e5a0a981e9bbf937a8a853d93451e1798e9";
const CUT: u32 = 301;
const END: u32 = 602;
const CUT_EXIT: i32 = 87;

#[derive(Clone, Copy)]
struct Branch<'a> {
    agent: &'a str,
    plan: &'a str,
    name: &'static str,
    profile: Workspace,
}
impl Branch<'_> {
    fn target(self) -> appraisal::Scope {
        appraisal::Scope {
            agent: self.agent.into(),
            branch: self.name.into(),
            target: "energy".into(),
        }
    }
}
fn branches(trial: &Trial) -> [Branch<'_>; 2] {
    [("one", Workspace::OnePass), ("two", Workspace::TwoPass)].map(|(name, profile)| Branch {
        agent: &trial.agent,
        plan: &trial.plan_sha256,
        name,
        profile,
    })
}

fn configuration() -> Value {
    let latent = json!({"name":"slow16","device":"cpu","backend":"burn-0.22.1-flex-f32",
        "profile":Profile::Full,"input_profile":emo_training_model::INPUT_PROFILE,
        "dims":Profile::Full.dims(),"period_ticks":emo_training_model::RATES,"tau_seconds":emo_training_model::TAU_SECONDS,
        "manifest_sha256":MANIFEST,"weights_sha256":WEIGHTS,"model_bpk_sha256":BPK,"training_seed":713,
        "initial_hidden_pool":"zero","row":["Recovery","Rest","nutrition_milli","round(fatigue*1000)"],
        "comparison":"postcard bytes f32 including pool"});
    let body = json!({"initial":body_life::physiology::Body::default(),"activity":"stationary standing rest, no work or threat",
        "comparisons":"one per selected pair in previous ten ticks","active_goals":1,
        "events":"new receipts in last ten ticks including current","loss_error_conflict":null,
        "integrator":"body-life C-020, seconds, f64","verification":"same operation order, exact bytes"});
    let relevance = json!({"format":appraisal::FORMAT,"target":"energy","initial":[0,0,0],
        "continuous":"max(0,(800-energy)/800)","tau_seconds":appraisal::TAU_SECONDS,"gain":appraisal::GAIN,
        "signal":[1,1,1],"recall_scale":appraisal::RECALL_SCALE,"recall_ticks":[301,601],"repeat_at_303":["input-2","recall-301"]});
    json!({"design":"emotion-ai-2026-12-08-v2","schema_version":2,"decision":"D-T08y-01",
        "clock":"100 ms per tick, no pacing","tick_ms":100,"ticks":END,"birth":{"revision":1,"sim_ms":0},
        "branches":[["one",Workspace::OnePass],["two",Workspace::TwoPass]],"workspace_format":emo_workspace_core::FORMAT,
        "selection_ticks":[1,301,601],"energy":{"initial":500,"unit":"per thousand","recover":1,"spend":-1,"receipt_after_ticks":1,
            "method":"observed-unit-energy-change/v1","confidence":1,"axis":0,
            "prior_weights":value_formation::UNIFORM_WEIGHTS,"weight_gate":[20,600000]},
        "store":"PG17 raw socket-only synchronous durable","world":"synthetic","world_epoch":1,"source":"energy",
        "observation":"JSON","state":"postcard 1.1.3","body":body,"latent":latent,"relevance":relevance,
        "input_source_boot":"agent","world_boot":"agent","held_worker_waits":"controller only before t1 and during writer outage",
        "comparison":{"body_relevance":"exact f64 bytes","model":"exact f32 bytes","slots":16,"passes":[1,2]},
        "worker":{"version":worker::VERSION,"task":worker::TASK,"issued_revision":1,"deadline_ms":1000,"hold_through_tick":CUT,
            "cut_exit":CUT_EXIT,"release":"after PG restart","t302":["observation","prediction-1"],"redeliver_tick":303},
        "rng":"no sampling in fixture, choices or inference","physical_clock":"same host CLOCK_MONOTONIC ns"})
}

fn load_model(device: &Device) -> Result<Model> {
    let dir = PathBuf::from(env::var("EMO_CLOCK_MODEL")?);
    ensure!(
        file_sha(dir.join("manifest.json"))? == MANIFEST,
        "model manifest pin"
    );
    let (m, model) = Manifest::inference(&dir, device).map_err(anyhow::Error::msg)?;
    ensure!(
        m.profile == Profile::Full
            && m.backend == "burn-0.22.1-flex-f32"
            && m.stage == 2
            && m.weights_sha256 == WEIGHTS
            && m.file_sha256[0] == BPK
            && m.input_profile == emo_training_model::INPUT_PROFILE
            && file_sha(dir.join("manifest.json"))? == MANIFEST,
        "wrong model"
    );
    Ok(model)
}

fn now_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
fn send(mut out: impl Write, msg: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut out, msg)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
fn receive<T: DeserializeOwned + Serialize>(input: &mut impl BufRead) -> Result<T> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    let raw = line.strip_suffix('\n').context("closed trial pipe")?;
    let msg: T = serde_json::from_str(raw)?;
    ensure!(
        serde_json::to_string(&msg)? == raw,
        "noncanonical pipe record"
    );
    Ok(msg)
}
fn validate(trial: &Trial, parent: u32) -> Result<()> {
    ensure!(!cfg!(debug_assertions), "release only");
    registered(trial, parent)?;
    let plan = read(&trial.dir, "plan.json")?;
    ensure!(
        trial.ticks == END
            && !trial.paced
            && trial.mode.is_none()
            && plan["config"] == configuration()
            && plan["agent"] == trial.agent
            && plan["format"] == FORMAT
            && plan["executable_sha256"] == file_sha("/proc/self/exe")?,
        "unregistered recurrence"
    );
    Ok(())
}

pub(super) fn predict() -> Result<()> {
    worker::predict()
}
pub(super) fn writer() -> Result<()> {
    write::writer()
}

fn run(trial: &Trial, socket: &Path) -> Result<()> {
    let dir = &trial.dir;
    let mut pg = pg::Cluster::new(dir, socket)?;
    let [one, two] = branches(trial);
    let mut first = write::spawn(trial, &pg.url, None)?;
    let initial_writer = first.id();
    let [claim_a, claim_b] = receive(&mut BufReader::new(
        first.stdout.take().context("claim pipe")?,
    ))?;
    let mut a = Pending::spawn(one, claim_a)?;
    let mut b = Pending::spawn(two, claim_b)?;
    put(
        dir,
        "ready.json",
        &json!({"writer":initial_writer,"workers":[a.ready,b.ready]}),
    )?;
    let start_ns = now_ns();
    send(first.stdin.take().context("start pipe")?, &start_ns)?;
    let status = first.wait()?;
    let exited_ns = now_ns();
    ensure!(
        status.code() == Some(CUT_EXIT),
        "writer failed before planned cutoff {status}"
    );
    let stopped = [a.probe()?, b.probe()?];
    let tables_sha256 = pg::fingerprint(&pg.reader_url)?;
    let boundary = readback::boundary(trial, &pg.reader_url, initial_writer)?;
    ensure!(
        pg::fingerprint(&pg.reader_url)? == tables_sha256,
        "boundary mutated"
    );
    put(
        dir,
        "boundary.json",
        &json!({"tables_sha256":tables_sha256,"writer_pid":initial_writer,
        "exit":CUT_EXIT,"heads":boundary,"stopped":stopped,"start_ns":start_ns,"exited_ns":exited_ns,
        "ack_sha256":file_sha(dir.join("writer-1.jsonl"))?}),
    )?;
    let restart_begin_ns = now_ns();
    let restart = pg.restart()?;
    ensure!(
        pg::fingerprint(&pg.reader_url)? == tables_sha256,
        "database changed across restart"
    );
    let restart_end_ns = now_ns();
    let [a0, b0] = stopped;
    let a1 = a.probe()?;
    let b1 = b.probe()?;
    let workers = [
        a.finish(a0, a1, &tables_sha256)?,
        b.finish(b0, b1, &tables_sha256)?,
    ];
    let protocol = Protocol {
        initial_writer,
        start_ns,
        exited_ns,
        restart_begin_ns,
        restart_end_ns,
        tables_sha256,
        workers,
    };
    protocol.check([one, two])?;
    put(dir, "protocol.json", &json!(protocol))?;
    let pin = file_sha(dir.join("protocol.json"))?;
    let mut second = write::spawn(trial, &pg.url, Some(pin.clone()))?;
    let resumed = second.id();
    ensure!(
        initial_writer != resumed && second.wait()?.success(),
        "failed cold continuation"
    );
    validate_files(trial, &protocol, resumed, &pin)?;
    let before = pg::fingerprint(&pg.reader_url)?;
    let verification = readback::verify(trial, &pg.reader_url, &protocol, resumed)?;
    let after = pg::fingerprint(&pg.reader_url)?;
    ensure!(before == after, "database changed during verification");
    pg.stop()?;
    put(
        dir,
        "readback.json",
        &json!({"restart":restart,"boundary":boundary,"protocol_sha256":pin,
        "interruption_tables_sha256":protocol.tables_sha256,"resumed_writer":resumed,
        "final_tables_sha256":[before,after],"verification":verification}),
    )
}

fn validate_files(trial: &Trial, protocol: &Protocol, resumed: u32, pin: &str) -> Result<()> {
    let dir = &trial.dir;
    let boundary = read(dir, "boundary.json")?;
    let ready = read(dir, "ready.json")?;
    let resume = read(dir, "resume.json")?;
    ensure!(
        file_sha(dir.join("protocol.json"))? == pin
            && read(dir, "protocol.json")? == json!(protocol)
            && boundary["exit"] == CUT_EXIT
            && boundary["writer_pid"] == protocol.initial_writer
            && boundary["start_ns"] == protocol.start_ns
            && boundary["exited_ns"] == protocol.exited_ns
            && boundary["ack_sha256"] == file_sha(dir.join("writer-1.jsonl"))?
            && ready
                == json!({"writer":protocol.initial_writer,"workers":protocol.workers.each_ref().map(|x|&x.ready)})
            && boundary["stopped"] == json!(protocol.workers.each_ref().map(|x| &x.stopped))
            && boundary["tables_sha256"] == protocol.tables_sha256
            && resume["writer"] == resumed
            && resume["restored"] == json!(["one", "two"])
            && resume["previous_epoch"] == 1
            && resume["writer_epoch"] == 2
            && resume["old_commit"] == "Fenced"
            && resume["reclaim"] == "PriorEpoch"
            && resume["protocol_sha256"] == pin
            && resume["heads"] == boundary["heads"],
        "external receipts"
    );
    Ok(())
}

pub(super) fn control() -> Result<()> {
    let (trial, socket, parent): (Trial, PathBuf, u32) = receive(&mut io::stdin().lock())?;
    validate(&trial, parent)?;
    if let Err(e) = run(&trial, &socket) {
        put(
            &trial.dir,
            "control-failure.json",
            &json!({"reason":format!("{e:#}")}),
        )?;
        return Err(e);
    }
    Ok(())
}

fn supervise(dir: &Path, budget: &mut Budget) -> Result<()> {
    budget.sample(dir, true)?;
    let agent = dir
        .file_name()
        .and_then(|x| x.to_str())
        .context("trial name")?
        .to_string();
    let config = configuration();
    let plan = json!({"format":FORMAT,"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C17":"NOT_RUN",
        "agent":agent,"trial":agent,"numeric_control":format!("{agent}-continuous"),"budget":budget.report(),
        "config":config,"config_sha256":worker::digest(&config)?,"executable_sha256":file_sha("/proc/self/exe")?,
        "started_unix_us":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_micros(),
        "arch":env::consts::ARCH,"cpu":fs::read_to_string("/proc/cpuinfo")?.lines().find(|x|x.starts_with("model name")),
        "available_parallelism":std::thread::available_parallelism()?.get()});
    put(dir, "plan.json", &plan)?;
    let trial = Trial {
        agent,
        dir: dir.into(),
        ticks: END,
        paced: false,
        mode: None,
        plan_sha256: file_sha(dir.join("plan.json"))?,
    };
    let socket = pg::socket()?;
    let mut child = Command::new("/proc/self/exe")
        .arg("--recurrence-control")
        .stdin(Stdio::piped())
        .stderr(File::create_new(dir.join("runner.log"))?)
        .spawn()?;
    let result = (|| -> Result<()> {
        send(
            child.stdin.take().context("controller pipe")?,
            &(&trial, socket.path(), process::id()),
        )?;
        supervisor::monitor(&mut child, || budget.sample(dir, false))
    })();
    if let Err(e) = result {
        supervisor::stop_all().with_context(|| format!("cleanup after {e:#}"))?;
        return Err(e);
    }
    socket.close()?;
    budget.sample(dir, true)?;
    ensure!(
        trial.plan_sha256 == file_sha(dir.join("plan.json"))? && plan == read(dir, "plan.json")?,
        "plan changed"
    );
    let summary = read(dir, "readback.json")?;
    let mut receipts = json!({});
    for name in [
        "ready.json",
        "boundary.json",
        "protocol.json",
        "resume.json",
        "writer-1.jsonl",
        "writer-2.jsonl",
        "readback.json",
    ] {
        receipts[name] = json!(file_sha(dir.join(name))?);
    }
    let mut report = json!({"complete":true,"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","C17":"NOT_RUN",
        "plan":plan,"plan_sha256":trial.plan_sha256,"receipts":receipts,"readback":summary,"budget":budget.report()});
    put(dir, "report.tmp", &report)?;
    budget.sample(dir, true)?;
    fs::rename(dir.join("report.tmp"), dir.join("report.json"))?;
    File::open(dir)?.sync_all()?;
    report["including_report"] = budget.report();
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}

pub(super) fn prove(start: Instant) -> Result<()> {
    ensure!(
        !cfg!(debug_assertions),
        "prove-recurrence requires a prebuilt release executable"
    );
    supervisor::install()?;
    let root = fs::canonicalize(env::var("EMO_CLOCK_ROOT")?)?;
    ensure!(
        root.metadata()?.permissions().mode() & 0o077 == 0,
        "private trial root required"
    );
    let mut budget = Budget::new(start, timing::free_bytes(&root)?);
    let dir = tempfile::Builder::new()
        .prefix("recurrence-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?
        .keep();
    eprintln!("REFERENCE_ONLY recurrence evidence at {}", dir.display());
    if let Err(error) = supervise(&dir, &mut budget) {
        let _ = budget.sample(&dir, true);
        let detail = read(&dir, "control-failure.json").ok();
        let failed = json!({"complete":false,"reason":format!("{error:#}"),"detail":detail,"budget":budget.report()});
        eprintln!("{failed}");
        put(&dir, "incomplete.json", &failed)?;
        return Err(error);
    }
    Ok(())
}
