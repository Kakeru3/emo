mod observer;
mod schedule;
mod state;
use clap::{Parser, Subcommand};
use persistence::Store;
use reference_run::{Run, StopAfter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use state::{Life, Spec};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
type Result<T> = reference_run::Result<T>;
const BASE: &str = "854d4835f1f9879d3b55642cccd8d1c513faebc0";
fn source_hash() -> String {
    env!("EMO_REFERENCE_INPUTS").to_owned()
}
#[derive(Parser)]
#[command(about = "Own and observe one bounded local PostgreSQL reference life")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Start a fresh scope in the foreground. It stays available for observation until stopped.
    Start {
        state: PathBuf,
        agent: String,
        branch: String,
        #[arg(long, default_value_t = 3)]
        steps: u32,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
        /// Leave the first selected operation at this reference boundary for a cold-recovery exercise.
        #[arg(long, value_enum)]
        pause_after: Option<StopAfter>,
    },
    /// Verify every saved frame and continue the saved budget in the foreground.
    Resume { state: PathBuf },
    /// Read the current durable lifecycle and the generation that owns the private state directory.
    Status { state: PathBuf },
    /// Ask the current local generation to stop, then wait for its ownership release.
    Stop { state: PathBuf },
}
#[derive(Clone, Serialize, Deserialize)]
struct Runtime {
    generation: String,
    phase: String,
    owner_pid: u32,
    executable_sha256: String,
    observer_url: Option<String>,
    observer_sha256: Option<String>,
}
static TERMINATE: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: libc::c_int) {
    TERMINATE.store(true, Ordering::Relaxed);
}
fn install_signals() {
    unsafe {
        libc::signal(libc::SIGTERM, signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, signal as *const () as libc::sighandler_t);
    }
}
fn active(lock: &File) -> Result<bool> {
    match lock.try_lock_shared() {
        Ok(()) => {
            lock.unlock()?;
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}
#[derive(Serialize, Deserialize)]
struct Marker {
    run_id: String,
    revision: i64,
    sha256: String,
}
fn remember(dir: &Path, life: &Life, frame: &Value) -> Result<()> {
    state::publish(
        dir,
        "accepted.json",
        &Marker {
            run_id: life.run_id.clone(),
            revision: schedule::validate(life, frame)?,
            sha256: frame["frame_sha256"]
                .as_str()
                .ok_or("missing accepted digest")?
                .into(),
        },
    )
}
fn status(dir: &Path, url: &str) -> Result<Value> {
    let life: Life = state::read(&dir.join("life.json"))?;
    let (mut db, identity) = state::connect(url)?;
    state::verify(&mut db, dir, &life, &identity)?;
    let running = active(&state::existing_lock(dir)?)?;
    let rt: Option<Runtime> = state::optional(dir, "runtime.json")?;
    let owner = if running {
        rt.as_ref().map_or("starting", |r| r.phase.as_str())
    } else if rt.as_ref().is_some_and(|r| r.phase == "stopped") {
        "stopped"
    } else {
        "interrupted"
    };
    let mut run = Run::connect(url)?;
    let mut store = Store::connect(url)?;
    let mut stable = None;
    for _ in 0..4 {
        let frame = run.inspect(life.spec.scope(), None)?;
        let candidate = schedule::summary(&mut store, &life, &frame);
        if store.frame(life.spec.scope(), None)?.is_some_and(|last| {
            hex::encode(last.digest) == frame["frame_sha256"].as_str().unwrap_or_default()
        }) {
            stable = Some(candidate?);
            break;
        }
    }
    let snap = stable.ok_or("branch changed during inspection; retry status")?;
    Ok(
        json!({"version":1,"mode":"REFERENCE_ONLY","life":life,"owner":owner,"active":running,
        "observer_url":rt.as_ref().filter(|_|running).and_then(|r|r.observer_url.clone()),"runtime":rt,"state":snap}),
    )
}
fn stop(dir: &Path) -> Result<Value> {
    let lock = state::existing_lock(dir)?;
    if !active(&lock)? {
        return Ok(json!({"active":false,"result":"already_stopped"}));
    }
    let end = Instant::now() + Duration::from_secs(15);
    let rt = loop {
        if let Some(runtime) = state::optional::<Runtime>(dir, "runtime.json")?
            && runtime.phase != "stopped"
        {
            break runtime;
        }
        if !active(&lock)? {
            return Ok(json!({"active":false,"result":"already_stopped"}));
        }
        if Instant::now() >= end {
            return Err("runner generation unavailable".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    // An old stop command can affect only the generation whose file it writes.
    fs::write(dir.join(format!("stop.{}", rt.generation)), b"stop")?;
    while active(&lock)? {
        let current: Option<Runtime> = state::optional(dir, "runtime.json")?;
        if current.is_some_and(|c| c.generation != rt.generation) {
            return Ok(json!({"generation":rt.generation,"result":"generation_changed"}));
        }
        if Instant::now() > end {
            return Err(
                "runner did not acknowledge this generation's stop within 15 seconds".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(json!({"generation":rt.generation,"result":"stopped"}))
}
fn owner(
    dir: &Path,
    url: &str,
    new: Option<(String, String, u32, u64)>,
    pause: Option<StopAfter>,
) -> Result<()> {
    install_signals();
    let lock = state::open_lock(dir)?;
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(TryLockError::WouldBlock) => {
                return Err("state directory already has an active runner".into());
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    let (mut db, identity) = state::connect(url)?;
    let observer_url = std::env::var("EMO_OBSERVER_DATABASE_URL")
        .map_err(|_| "set EMO_OBSERVER_DATABASE_URL to the scoped read-only login")?;
    let life = if let Some((agent, branch, total_steps, interval_ms)) = new {
        if dir.join("life.json").exists() {
            return Err("state already exists; resume its saved scope".into());
        }
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name();
            let leftover = name
                .to_str()
                .and_then(|s| s.strip_prefix(".life.json."))
                .and_then(|s| s.strip_suffix(".tmp"))
                .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
            if name != "owner.lock" && !leftover {
                return Err("start needs a fresh state directory".into());
            }
        }
        let s = Spec {
            version: 1,
            mode: "REFERENCE_ONLY".into(),
            reference_base: BASE.into(),
            source_sha256: source_hash(),
            agent,
            branch,
            total_steps,
            interval_ms,
            database: identity.clone(),
        };
        s.check()?;
        state::lock_scope(&mut db, &s)?;
        let life = state::register(&mut db, dir, s)?;
        state::publish(dir, "life.json", &life)?;
        life
    } else {
        let life: Life = state::read(&dir.join("life.json"))?;
        state::verify(&mut db, dir, &life, &identity)?;
        state::lock_scope(&mut db, &life.spec)?;
        life
    };
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(std::env::current_exe()?)?, &mut hash)?;
    let mut rt = Runtime {
        generation: db.query_one("SELECT gen_random_uuid()::text", &[])?.get(0),
        phase: "starting".into(),
        owner_pid: std::process::id(),
        executable_sha256: hex::encode(hash.finalize()),
        observer_url: None,
        observer_sha256: None,
    };
    state::publish(dir, "runtime.json", &rt)?;
    let mut run = Run::connect(url)?;
    let scope = life.spec.scope();
    if let Some(marker) = state::optional::<Marker>(dir, "accepted.json")? {
        if marker.run_id != life.run_id
            || !(1..=1 + 2 * i64::from(life.spec.total_steps)).contains(&marker.revision)
            || run.inspect(scope, Some(marker.revision))?["frame_sha256"] != marker.sha256
        {
            return Err(
                "database history disagrees with the last locally accepted revision".into(),
            );
        }
    } else {
        run.init(scope)?;
    }
    let mut head = schedule::prefix(&mut run, &life)?;
    let first = run.inspect(scope, Some(1))?;
    let mut observer = observer::Observer::spawn(
        &life.spec,
        &identity,
        &observer_url,
        dir,
        first["frame_sha256"].as_str().ok_or("no genesis hash")?,
    )?;
    let mut store = Store::connect(url)?;
    let mut snap = schedule::summary(&mut store, &life, &head)?;
    if snap["phase"] == "unresolved" {
        head = run.resume(scope)?;
        snap = schedule::summary(&mut store, &life, &head)?;
    }
    remember(dir, &life, &head)?;
    rt.phase = "serving".into();
    rt.observer_url = Some(format!("http://{}", observer.address));
    rt.observer_sha256 = Some(observer.sha256.clone());
    state::publish(dir, "runtime.json", &rt)?;
    println!(
        "{}",
        json!({"mode":"REFERENCE_ONLY","run_id":life.run_id,"observer":rt.observer_url,"state":snap})
    );
    let marker = dir.join(format!("stop.{}", rt.generation));
    let mut next = Instant::now() + Duration::from_millis(life.spec.interval_ms);
    let mut pause = pause;
    while !TERMINATE.load(Ordering::Relaxed) && !marker.exists() {
        observer.alive()?;
        if Instant::now() >= next && snap["phase"] == "ready" {
            // A lost ownership connection fails before a new logical operation.
            db.simple_query("SELECT 1")?;
            let id = schedule::request(
                &life,
                snap["completed_steps"]
                    .as_i64()
                    .ok_or("invalid completed count")?
                    + 1,
            );
            head = run.step(scope, &id, pause.take())?;
            snap = schedule::summary(&mut store, &life, &head)?;
            remember(dir, &life, &head)?;
            next = Instant::now() + Duration::from_millis(life.spec.interval_ms);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(observer);
    rt.phase = "stopped".into();
    rt.observer_url = None;
    state::publish(dir, "runtime.json", &rt)?;
    if marker.exists() {
        fs::remove_file(marker)?;
    }
    Ok(())
}
fn run() -> Result<()> {
    let command = Cli::parse().command;
    if let Cmd::Stop { state } = command {
        println!("{}", stop(&state::directory(&state, false)?)?);
        return Ok(());
    }
    let url = std::env::var("EMO_DATABASE_URL")
        .map_err(|_| "set EMO_DATABASE_URL to the dedicated local PostgreSQL database")?;
    match command {
        Cmd::Start {
            state,
            agent,
            branch,
            steps,
            interval_ms,
            pause_after,
        } => owner(
            &state::directory(&state, true)?,
            &url,
            Some((agent, branch, steps, interval_ms)),
            pause_after,
        ),
        Cmd::Resume { state } => owner(&state::directory(&state, false)?, &url, None, None),
        Cmd::Status { state } => {
            println!("{}", status(&state::directory(&state, false)?, &url)?);
            Ok(())
        }
        Cmd::Stop { .. } => unreachable!(),
    }
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            let mut cause = e.source();
            while let Some(next) = cause {
                eprintln!("{next}");
                cause = next.source();
            }
            std::process::ExitCode::FAILURE
        }
    }
}
