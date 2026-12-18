//! Fixed inputs only. These records are neither receipts nor body inputs.
use crate::lifecycle_clock::{domain, millis};
use emo_minecraft_probe::hud::{ACTOR, hash};
use eyre::{Result, WrapErr, bail, ensure, eyre};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod audit;
mod console;
mod contract;
mod database;
#[path = "../use_route/machine.rs"]
mod machine;
mod overlay;
mod server;
#[path = "../use_route/unique.rs"]
mod unique;

use contract::*;
use machine::{Owned, Process, Sockets};
use server::{Attempt, Plan, Scenario, Suite, World};

const CONTROL: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const MAX: u64 = 16 * 1024 * 1024;

fn mkdir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    machine::private(dir)
}
fn write_new(path: &Path, value: &impl Serialize) -> Result<()> {
    let raw = serde_json::to_vec(value)?;
    ensure!(raw.len() as u64 <= MAX, "oversized original");
    let mut file = File::create_new(path)?;
    file.write_all(&raw)?;
    file.sync_all()?;
    Ok(())
}
fn append(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut f = File::options().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(value)?)?;
    Ok(())
}
fn read_raw(path: &Path) -> Result<Vec<u8>> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_file() && m.len() <= MAX, "invalid original file");
    Ok(fs::read(path)?)
}
fn text(path: &Path) -> Result<String> {
    Ok(String::from_utf8(read_raw(path)?)?)
}
fn rows<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let raw = text(path)?;
    ensure!(
        raw.ends_with('\n') || (raw.is_empty() && path.ends_with("effects.jsonl")),
        "partial original"
    );
    raw.lines()
        .map(|s| Ok(unique::decode(s.as_bytes())?))
        .collect()
}
fn random() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .replace('-', ""))
}
fn utc() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_micros()
        .try_into()?)
}
fn digest(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    ensure!(f.metadata()?.is_file(), "regular file required");
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
fn sha(value: &impl Serialize) -> Result<String> {
    Ok(hash(&serde_json::to_vec(value)?))
}
fn probe_path() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("emo-minecraft-probe"))
}

fn description() -> Value {
    json!({"contract":"private-use-writes.v1","mode":"REFERENCE_ONLY","actor":ACTOR,"visitor":VISITOR,
        "protocol":777,"java":"26.3","azalea":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7",
        "pumpkin":"78a398a077bf4dbc74e42f718a9b042478a47a65",
        "plan":hash(include_bytes!("../../fixture/use-effects-v1.md")),
        "observer":{"version":2,"max_records":4096,"max_bytes":4096,"terminal":"end"},
        "cuts":["first_changed_food_packet","post_3600ms"],"trace_limit":4096,
        "lock":hash(include_bytes!("../../Cargo.lock")),"config":hash(include_bytes!("../../fixture/pumpkin.toml")),
        "clock":"CLOCK_MONOTONIC milliseconds"})
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    suite: Suite,
    description: Value,
    id: String,
    owner: Process,
    probe: String,
    domain: String,
    build: Value,
    plans: Vec<Plan>,
    registered_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    registration: Registration,
    pg: database::Identity,
    worlds: Vec<World>,
    store: database::Snapshot,
}

fn physical(root: &Path, id: String, suite: Suite) -> Result<Value> {
    let build = overlay::build(root)?;
    let image = build["instrumented_sha256"]
        .as_str()
        .ok_or_else(|| eyre!("no instrumented image"))?;
    ensure!(
        image != CONTROL && build["control_sha256"] == CONTROL,
        "wrong executable family"
    );
    let mut plans = vec![];
    let mut ports = vec![];
    for scenario in suite.scenarios() {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let sha = if scenario == Scenario::Control {
            CONTROL
        } else {
            image
        };
        plans.push(Plan::new(scenario, port.local_addr()?.port(), sha.into())?);
        ports.push(port);
    }
    let registration = Registration {
        suite,
        description: description(),
        id,
        owner: Process::read(std::process::id())?,
        domain: domain()?,
        probe: digest(&probe_path()?)?,
        build,
        plans,
        registered_ms: millis()?,
    };
    write_new(&root.join("registration.json"), &registration)?;
    let db = database::Cluster::start(root, None)?;
    let pg = db.identity.clone();
    pg.check(&registration.owner)?;
    write_new(&root.join("database.json"), &pg)?;
    let mut worlds = vec![];
    for (plan, port) in registration.plans.iter().zip(ports) {
        let world = server::run(root, &registration, plan, port, &db.dsn)?;
        worlds.push(world);
    }
    let store = database::Snapshot::read(&db.dsn, suite)?;
    db.stop()?;
    let proof = Proof {
        registration,
        pg,
        worlds,
        store,
    };
    write_new(&root.join("proof.json"), &proof)?;
    let outcome = audit::evaluate(&proof)?;
    audit::originals(root, &proof)?;
    let digest = sha(&proof)?;
    let saved = root.with_extension("sha256");
    let mut file = File::create_new(&saved)?;
    writeln!(file, "{digest}")?;
    file.sync_all()?;
    Ok(json!({"run":root,"digest":digest,"saved":saved,"outcome":outcome}))
}

fn run(suite: Suite) -> Result<Value> {
    let base = PathBuf::from(std::env::var("EMO_USE_ROOT")?);
    machine::private(&base)?;
    ensure!(
        !base.starts_with(env!("CARGO_MANIFEST_DIR"))
            && !base.ancestors().any(|d| d.join(".git").exists()),
        "checkout output"
    );
    let id = random()?;
    let dir = base.join(format!("effects-{id}"));
    mkdir(&dir)?;
    eprintln!("private use-effects {suite:?} {}", dir.display());
    physical(&dir, id, suite).inspect_err(|e| {
        let _ = write_new(
            &dir.join("failure.json"),
            &json!({"error":format!("{e:#}"),"ms":millis().ok()}),
        );
    })
}

fn parse(raw: &[u8], expected: &str) -> Result<Proof> {
    ensure!(
        raw.len() as u64 <= MAX && hash(raw) == expected,
        "external digest"
    );
    Ok(unique::decode(raw)?)
}

fn read(root: &Path, external: &str) -> Result<Value> {
    machine::private(root)?;
    ensure!(!root.join("failure.json").try_exists()?, "incomplete run");
    let proof = parse(&read_raw(&root.join("proof.json"))?, external)?;
    ensure!(
        root.ends_with(format!("effects-{}", proof.registration.id))
            && read_raw(&root.join("database.json"))? == serde_json::to_vec(&proof.pg)?,
        "run mismatch"
    );
    let outcome = audit::evaluate(&proof)?;
    audit::originals(root, &proof)?;
    overlay::verify(root, &proof.registration.build)?;
    let db = database::Cluster::start(root, Some(&proof.pg))?;
    let suite = proof.registration.suite;
    let before = database::Snapshot::read(&db.dsn, suite)?;
    ensure!(before == proof.store, "changed PG history");
    let reloaded = Proof {
        store: before,
        ..proof
    };
    ensure!(
        audit::evaluate(&reloaded)? == outcome
            && database::Snapshot::read(&db.dsn, suite)? == reloaded.store,
        "cold replay changed"
    );
    db.stop()?;
    Ok(outcome)
}

pub fn command(args: &[String]) -> Result<Value> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        ["run"] => run(Suite::Full),
        ["diagnostic", "1"] => run(Suite::FirstProbe),
        ["diagnostic", "2"] => run(Suite::SecondProbe),
        ["read", root, external] => read(Path::new(root), external),
        // Isolated mutation tests. Never starts a process or returns a result.
        ["check-copy", external] => {
            let mut raw = vec![];
            std::io::stdin().take(MAX + 1).read_to_end(&mut raw)?;
            audit::evaluate(&parse(&raw, external)?)?;
            Ok(json!({"structure_only":true}))
        }
        _ => bail!("use-effects run | diagnostic 1|2 | read RUN SAVED_DIGEST | check-copy SHA256"),
    }
}
