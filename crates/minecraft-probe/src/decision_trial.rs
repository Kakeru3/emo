//! Controlled two-world campaign. The normal player continues to capture even while a numeric process restarts.
use super::*;
use decision_case as state;
use decision_worker::Numeric;
use emo_minecraft_probe::hud::{ACTOR, continuous_case as case};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    time::{SystemTime, UNIX_EPOCH},
};
pub(super) struct Toolset {
    pub server: PathBuf,
    pub player: PathBuf,
    pub worker: PathBuf,
    pub checkpoint: PathBuf,
    pub manifest: Value,
}
impl Toolset {
    fn load(server: &Path, worker: &Path, checkpoint: &Path) -> Result<Self> {
        let server = fs::canonicalize(server)?;
        let worker = fs::canonicalize(worker)?;
        let checkpoint = fs::canonicalize(checkpoint)?;
        let op = std::env::current_exe()?;
        let player = op.with_file_name("emo-minecraft-probe");
        let manifest = json!({"server":digest(&server)?,"player":digest(&player)?,"worker":digest(&worker)?,"operator":digest(&op)?,"checkpoint_manifest":digest(&checkpoint.join("manifest.json"))?});
        ensure!(
            manifest["server"]
                == "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9"
                && manifest["checkpoint_manifest"]
                    == "31c4301443135ea884348587605ba439a69e1790c2b81ab28c339af195cf6013"
                && emo_minecraft_probe::hud::hash(case::PLAN.as_bytes()) == case::REG
                && emo_minecraft_probe::hud::hash(case::RUNTIME.as_bytes()) == case::RUNTIME_SHA,
            "unregistered experiment"
        );
        Ok(Self {
            server,
            player,
            worker,
            checkpoint,
            manifest,
        })
    }
}
fn newfile(root: &Path, key: &str, value: &Value) -> Result<()> {
    let mut f = File::options()
        .write(true)
        .create_new(true)
        .open(root.join(key))?;
    serde_json::to_writer(&mut f, value)?;
    f.sync_all()?;
    File::open(root)?.sync_all()?;
    Ok(())
}
struct Tail {
    input: BufReader<File>,
    ended: bool,
}
impl Tail {
    fn next(&mut self, source: &mut OwnedChild, end: Instant) -> Result<String> {
        let mut line = String::new();
        loop {
            let n = self.input.read_line(&mut line)?;
            if n > 0 && line.ends_with('\n') {
                line.pop();
                return Ok(line);
            }
            ensure!(
                Instant::now() < end && !self.ended,
                "capture budget/stream ended without a complete sample"
            );
            // On exit, drain all original bytes through the final newline before classifying a gap.
            self.ended = source.child.try_wait()?.is_some();
            sleep(Duration::from_millis(2));
        }
    }
}
fn player(
    tools: &Toolset,
    root: &Path,
    port: NonZeroU16,
    scope: &str,
    world: &str,
    mode: &str,
    tag: &str,
) -> Result<Command> {
    let mut cmd = Command::new(&tools.player);
    cmd.env_clear()
        .args([mode, &port.to_string(), ACTOR])
        .current_dir(root.join("player"))
        .env("EMO_HUD_SCOPE", scope)
        .env("EMO_HUD_EPOCH", "1")
        .env("EMO_HUD_WORLD", world)
        .stdin(Stdio::piped())
        .stdout(File::create(root.join(format!("{tag}.jsonl")))?)
        .stderr(File::create(root.join(format!("{tag}.log")))?);
    Ok(cmd)
}
fn run_arm(
    tools: &Toolset,
    root: &Path,
    port: NonZeroU16,
    branch: &str,
    cohort: &Value,
) -> Result<Value> {
    let started = Instant::now();
    let end = started + Duration::from_secs(150);
    fs::create_dir(root)?;
    fs::create_dir(root.join("server"))?;
    fs::create_dir(root.join("player"))?;
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let mut server = resource_trial::launch(&tools.server, root, "server.log")?;
    wait_log(
        &root.join("server.log"),
        "Server is now running",
        &mut server,
    )?;
    let world = format!("{branch}.{}.{}", server.child.id(), std::process::id());
    let arm = case::arm(branch)?;
    let mut setup = OwnedChild::spawn(
        &mut player(tools, root, port, branch, &world, "fixture-hold", "setup")?,
        false,
    )?;
    wait_log(&root.join("setup.log"), "gateway spawned", &mut setup)?;
    wait_log(
        &root.join("server.log"),
        "HudResident joined the game",
        &mut server,
    )?;
    let mut console = Console {
        audit: File::create(root.join("setup-commands"))?,
    };
    let inlet = server
        .child
        .stdin
        .as_mut()
        .ok_or_else(|| eyre!("missing prepare console"))?;
    for cmd in [
        "execute in minecraft:overworld run forceload add 0 0",
        "tp HudResident 8.5 205 5.5",
    ] {
        console.send(inlet, cmd)?;
    }
    sleep(Duration::from_secs(4));
    for cmd in [
        "execute at HudResident run fill 1 199 1 15 199 15 glowstone",
        "tp HudResident 8.5 200 5.5",
        "give HudResident apple 1",
        "difficulty normal",
    ] {
        console.send(inlet, cmd)?;
    }
    if arm == "hungry" {
        console.send(inlet, "effect give HudResident minecraft:hunger 3 255 true")?;
    }
    setup.finish(25)?;
    let mut db = state::db()?;
    db.init()?;
    let scope = state::scope(branch)?;
    ensure!(db.frame(scope, None)?.is_none(), "scope previously used");
    let w = db.acquire(scope)?;
    ensure!(w.epoch == 1, "ineligible writer epoch");
    let mut worker = Numeric::load(&tools.worker, &tools.checkpoint)?;
    let mut history = state::empty();
    let birth = json!({"format":"decision.birth.v1","scope":branch,"world":world,"epoch":w.epoch,"registration":state::config(),"cohort":cohort,"tools":tools.manifest,"identity":worker.ready["identity"],"snapshot":worker.ready["zero"],
        "snapshot_sha256":emo_minecraft_probe::hud::hash(worker.ready["zero"].as_str().unwrap().as_bytes()),"history":history});
    state::commit(&mut db, w, 0, "birth", &birth, None, None)?;
    let mut cmd = player(
        tools,
        root,
        port,
        branch,
        &world,
        "_hud-decision",
        "capture",
    )?;
    let mut body = if arm == "hungry" {
        respawn_admission::spawn(&mut cmd, ACTOR, branch.into(), w.epoch, "id")?
    } else {
        OwnedChild::spawn(&mut cmd, false)?
    };
    let mut reader = Tail {
        input: BufReader::new(File::open(root.join("capture.jsonl"))?),
        ended: false,
    };
    let mut count = 0;
    let mut ack = state::now()?;
    let mut rejected = Value::Null;
    let mut restart = Value::Null;
    let operation = (|| -> Result<()> {
        for tick in 1..=930 {
            let raw = reader.next(&mut body, end)?;
            let row: Value = serde_json::from_str(&raw)?;
            let received = state::now()?;
            rejected = json!({"expected_tick":tick,"source":row});
            let capture = row["cycle"]["capture_ms"]
                .as_u64()
                .ok_or_else(|| eyre!("physical capture ended: {raw}"))?;
            ensure!(
                received.checked_sub(capture).is_some_and(|v| v < 4000),
                "expired source while worker unavailable"
            );
            ensure!(
                row["cycle"]["world_incarnation"] == world
                    && row["person"]["clock_domain"] == cohort["clock_domain"]
                    && row["cycle"]["host_boot"] == cohort["host_boot"],
                "different world or player source"
            );
            ensure!(
                case::runtime_witness(&row["person"]["runtime_witness"]),
                "missing actual registered thread pools"
            );
            let e = state::step(&mut worker, &history, &raw, branch, tick)?;
            state::ingest(&mut db, w, tick, &raw, &row)?;
            let frame = json!({"format":"decision.step.v1","scope":branch,"tick":tick,"sample_sha256":emo_minecraft_probe::hud::hash(raw.as_bytes()),"parent_revision":tick,"parent_ack_ms":ack,"received_ms":received,"issued_ms":e.issued,"selected_ms":e.selected,
              "snapshot_sha256":e.state["snapshot_sha256"],"snapshot":e.state["snapshot"],"history":e.history,"worker_restart":restart});
            let id = format!("hud.{tick}");
            state::commit(
                &mut db,
                w,
                tick.try_into()?,
                &format!("step.{tick}"),
                &frame,
                Some(&id),
                e.operation.as_ref(),
            )?;
            ack = state::now()?;
            count = tick;
            history = e.history;
            rejected = Value::Null;
            if let Some(op) = e.operation {
                ensure!(
                    ack < op["expiry_ms"].as_u64().unwrap(),
                    "authorization expired before single claim"
                );
                let bytes = db.claim(w, "meal.605")?;
                ensure!(
                    bytes == serde_json::to_vec(&op)?,
                    "different claimed operation"
                );
                let stdin = body
                    .child
                    .stdin
                    .as_mut()
                    .ok_or_else(|| eyre!("no ordinary action inlet"))?;
                stdin.write_all(&bytes)?;
                writeln!(stdin)?;
                stdin.flush()?;
            }
            if tick == 610 {
                let old_pid = worker.pid();
                // Release the former model process before loading its replacement.
                worker.shutdown()?;
                let mut fresh = Numeric::load(&tools.worker, &tools.checkpoint)?;
                ensure!(
                    fresh.ready == worker.ready && fresh.pid() != old_pid,
                    "fresh worker differs from original model"
                );
                let durable = db
                    .frame(scope, Some(tick as i64 + 1))?
                    .ok_or_else(|| eyre!("committed restart point missing"))?;
                ensure!(
                    durable.writer_epoch == w.epoch
                        && durable.commit_id == format!("step.{tick}")
                        && durable.inputs == [format!("hud.{tick}")]
                        && durable.digest == persistence::digest(&durable.state),
                    "wrong durable restart point"
                );
                let restored: Value = serde_json::from_slice(&durable.state)?;
                ensure!(
                    restored == frame,
                    "durable state differs after worker shutdown"
                );
                history = restored["history"].clone();
                decision_worker::restore(&mut fresh, tick, &restored)?;
                restart = json!({"restored_tick":tick,"snapshot_sha256":frame["snapshot_sha256"],"durable_frame_sha256":emo_minecraft_probe::hud::hash(&durable.state),"old_pid":old_pid,"fresh_pid":fresh.pid(),"ack_ms":state::now()?});
                worker = fresh;
            }
        }
        let final_row: Value = serde_json::from_str(&reader.next(&mut body, end)?)?;
        ensure!(
            final_row["capture_finished"] == 930,
            "missing capture closure"
        );
        body.finish(4)?;
        Ok(())
    })();
    state::commit(
        &mut db,
        w,
        count as i64 + 1,
        "end",
        &json!({"format":"decision.end.v1","scope":branch,"completed":operation.is_ok(),"error":operation.as_ref().err().map(ToString::to_string),"unapplied":rejected,"samples":count,"parent_ack_ms":ack,"history":history,"worker_restart":restart,"credit":emo_minecraft_probe::hud::credits()}),
        None,
        None,
    )?;
    worker.shutdown()?;
    server.stop()?;
    ensure!(
        started.elapsed() <= Duration::from_secs(150),
        "registered case elapsed"
    );
    operation?;
    Ok(
        json!({"scope":branch,"samples":count,"case":arm,"history":history,"duration_ms":started.elapsed().as_millis(),"restart":restart}),
    )
}
pub(super) fn campaign(
    server: &Path,
    root: &Path,
    port: NonZeroU16,
    worker: &Path,
    checkpoint: &Path,
) -> Result<()> {
    let tools = Toolset::load(server, worker, checkpoint)?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    let seq = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let cases = ["hungry", "full"].map(|arm| format!("decision-{seq}-{arm}"));
    let cohort = json!({"format":"decision.cohort.v2","clock_domain":lifecycle_clock::domain()?,"host_boot":fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),"cases":cases,"runtime":case::runtime(),"registration":state::config(),"tools":tools.manifest,"registered_ms":state::now()?});
    newfile(&root, "registration.json", &cohort)?;
    let mut failed = false;
    let mut results = vec![];
    for branch in cases {
        let arm = case::arm(&branch)?;
        let r = run_arm(&tools, &root.join(arm), port, &branch, &cohort);
        let v = match r {
            Ok(v) => v,
            Err(e) => {
                failed = true;
                json!({"scope":branch,"error":e.to_string()})
            }
        };
        newfile(&root, &format!("{arm}.json"), &v)?;
        results.push(v);
    }
    let report = json!({"cohort":cohort,"results":results});
    newfile(&root, "results.json", &report)?;
    println!("{report}");
    ensure!(!failed, "one or more registered cases incomplete");
    Ok(())
}
