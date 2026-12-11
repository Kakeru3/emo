//! Private researcher-only oracle and bounded ordinary player process driver.
use super::*;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
const ACTOR: &str = "MoveResident";
const PLAN: &str = include_str!("../fixture/movement-g01.md");
const CORRECTIONS: &str = include_str!("../fixture/movement-g01-corrections.md");
const PUMPKIN: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const PHASES: [&str; 6] = [
    "start",
    "turned",
    "free_stop",
    "held",
    "stopped",
    "rejoined",
];
const READY: &str = "execute in minecraft:overworld if loaded 8 199 3 run time query gametime";
const PREP: [&str; 7] = [
    "execute in minecraft:overworld run forceload add 0 0",
    "tp MoveResident 8.5 205 3.5",
    "execute at MoveResident run fill 1 199 1 15 199 15 stone",
    "execute at MoveResident run fill 6 200 11 10 203 11 glowstone",
    "execute at MoveResident run setblock 8 201 1 shroomlight",
    "tp MoveResident 8.5 200 3.5 0 0",
    "difficulty peaceful",
];
const GEOMETRY: [&str; 3] = [
    "execute in minecraft:overworld run fill 1 199 1 15 199 15 stone",
    "execute in minecraft:overworld run fill 6 200 11 10 203 11 glowstone",
    "execute in minecraft:overworld run setblock 8 201 1 shroomlight",
];
const SETUP_FILES: [&str; 2] = ["setup.jsonl", "setup-oracle.jsonl"];
const FIELDS: [(&str, &str); 7] = [
    ("position", "data get entity MoveResident Pos"),
    ("rotation", "data get entity MoveResident Rotation"),
    ("health", "data get entity MoveResident Health"),
    ("uuid", "data get entity MoveResident UUID"),
    ("clock", "time query gametime"),
    (
        "wall",
        "execute in minecraft:overworld if block 8 201 11 minecraft:glowstone run time query gametime",
    ),
    (
        "rear",
        "execute in minecraft:overworld if block 8 201 1 minecraft:shroomlight run time query gametime",
    ),
];
fn record(f: &mut File, data: &Value) -> Result<()> {
    writeln!(f, "{data}")?;
    f.flush()?;
    Ok(())
}
fn save(root: &Path, name: &str, data: &Value) -> Result<()> {
    fs::write(root.join(name), serde_json::to_vec(data)?)?;
    Ok(())
}
fn loaded(root: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(name))?)?)
}
fn rows(root: &Path, name: &str) -> Result<Vec<Value>> {
    fs::read_to_string(root.join(name))?
        .lines()
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}
fn oracle(
    c: &mut Console,
    server: &mut OwnedChild,
    root: &Path,
    phase: &str,
    out: &mut File,
) -> Result<()> {
    let log = root.join("server.log");
    for (field, cmd) in FIELDS {
        let start = fs::metadata(&log)?.len() as usize;
        let request_ms = crate::lifecycle_clock::millis()?;
        c.send(server.child.stdin.as_mut().unwrap(), cmd)?;
        let prefix = if cmd.starts_with("data") {
            "MoveResident has the following entity data: "
        } else {
            "The game time is "
        };
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let text = fs::read_to_string(&log)?;
            let suffix = text
                .get(start..)
                .ok_or_else(|| eyre!("server log rotated"))?;
            if let Some(line) = suffix
                .split_inclusive('\n')
                .find(|l| l.starts_with(prefix) && l.ends_with('\n'))
            {
                let offset = start + suffix.find(line).unwrap();
                record(
                    out,
                    &json!({"phase":phase,"field":field,"command":cmd,"offset":offset,"line":line,"request_ms":request_ms,"observed_ms":crate::lifecycle_clock::millis()?}),
                )?;
                break;
            }
            ensure!(
                Instant::now() < end,
                "incomplete oracle {phase}/{field}: {suffix}"
            );
            sleep(Duration::from_millis(12));
        }
    }
    Ok(())
}
fn await_phase(root: &Path, file: &str, p: &mut OwnedChild, phase: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(9);
    loop {
        let content = fs::read_to_string(root.join(file))?;
        if content
            .lines()
            .next_back()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .is_some_and(|r| r["phase"] == phase)
        {
            return Ok(());
        }
        ensure!(
            p.child.try_wait()?.is_none() && Instant::now() < end,
            "missing client checkpoint {phase}"
        );
        sleep(Duration::from_millis(15));
    }
}
const CLOCK_PROFILE: &str = "g01.local-processes.monotonic-ms.v1";
const CLOCK_FILE: &str = "session-clock.jsonl";
const R3_REGISTRATION: &str = "fee70f74be319c69c7ebd7bf33357fc402f1e656eb9ecd12e6ae281511e8ee5e";
const EVIDENCE: [&str; 10] = [
    "registration.md",
    "identity.json",
    "startup.json",
    "commands",
    "server.log",
    "walk.jsonl",
    "rejoin.jsonl",
    "oracle.jsonl",
    "walk.stderr",
    "rejoin.stderr",
];
pub(super) fn run(pumpkin: &Path, root: &Path, port: NonZeroU16) -> Result<()> {
    let pumpkin = pumpkin.canonicalize()?;
    ensure!(
        digest(&pumpkin)? == PUMPKIN,
        "unregistered Pumpkin artifact"
    );
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = root.canonicalize()?;
    let scope = format!(
        "g01-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    fs::write(root.join("registration.md"), PLAN)?;
    fs::write(root.join("correction-registration.md"), CORRECTIONS)?;
    for dir in ["server", "player"] {
        fs::create_dir(root.join(dir))?;
    }
    let config = CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"));
    fs::write(root.join("server/pumpkin.toml"), config)?;
    let log = root.join("server.log");
    let log_out = File::create(&log)?;
    let mut server = OwnedChild::spawn(
        Command::new(&pumpkin)
            .current_dir(root.join("server"))
            .stdin(Stdio::piped())
            .stdout(log_out.try_clone()?)
            .stderr(log_out),
        true,
    )?;
    wait_log(&log, "Server is now running", &mut server)?;
    let mut c = Console {
        audit: File::create(root.join("commands"))?,
    };
    c.send(server.child.stdin.as_mut().unwrap(), PREP[0])?;
    let exe = std::env::current_exe()?;
    let player = exe.with_file_name("emo-minecraft-probe");
    let identity = json!({"scope":scope,"setup_profile":"preloaded-grounded.v2","clock_profile":CLOCK_PROFILE,"clock_domain":crate::lifecycle_clock::domain()?,"account":ACTOR,"motion_profile":"protocol777.motion.v3","corrections_sha256":digest(&root.join("correction-registration.md"))?,"pumpkin_sha256":PUMPKIN,"probe_sha256":digest(&player)?,"operator_sha256":digest(&exe)?,"port":port.get(),"server_pid":server.child.id(),"plan_sha256":digest(&root.join("registration.md"))?,"azalea_revision":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7","pumpkin_revision":"78a398a077bf4dbc74e42f718a9b042478a47a65","model":null,"mode":"REFERENCE_ONLY"});
    save(&root, "identity.json", &identity)?;
    let output = Command::new(&player)
        .args(["status", &port.to_string()])
        .output()?;
    ensure!(output.status.success(), "status process failed");
    fs::write(root.join("startup.json"), output.stdout)?;
    let spawn = |mode: &str, stem: &str| -> Result<OwnedChild> {
        OwnedChild::spawn(
            Command::new(&player)
                .args([mode, &port.to_string(), ACTOR])
                .env_clear()
                .env("EMO_G01_SCOPE", &scope)
                .env("HOME", root.join("player"))
                .current_dir(root.join("player"))
                .stdin(Stdio::piped())
                .stdout(File::create(root.join(format!("{stem}.jsonl")))?)
                .stderr(File::create(root.join(format!("{stem}.stderr")))?),
            false,
        )
    };
    // Prepare complete server geometry before the first login can cache the region.
    let offset = fs::metadata(&log)?.len() as usize;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        c.send(server.child.stdin.as_mut().unwrap(), READY)?;
        sleep(Duration::from_millis(250));
        let raw = fs::read_to_string(&log)?;
        if raw
            .get(offset..)
            .is_some_and(|s| s.lines().any(|l| l.starts_with("The game time is ")))
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "destination chunk never became ready"
        );
    }
    for (cmd, ack) in GEOMETRY.into_iter().zip([
        "Successfully filled 225 block(s)",
        "Successfully filled 20 block(s)",
        "Changed the block at 8, 201, 1",
    ]) {
        c.send(server.child.stdin.as_mut().unwrap(), cmd)?;
        wait_log(&log, ack, &mut server)?;
    }
    c.send(server.child.stdin.as_mut().unwrap(), PREP[6])?;
    let mut sessions = File::create(root.join(CLOCK_FILE))?;
    let save_session = |file: &mut File, stem: &str, launched: u64| -> Result<()> {
        let finished = crate::lifecycle_clock::millis()?;
        let capture = rows(&root, &format!("{stem}.jsonl"))?;
        let last = capture
            .last()
            .ok_or_else(|| eyre!("missing process completion"))?;
        record(
            file,
            &json!({"mode":stem, "source_session":last["source_session"], "launched_ms":launched, "finished_ms":finished}),
        )
    };
    let launched = crate::lifecycle_clock::millis()?;
    let mut setup = spawn("_g01-setup", "setup")?;
    wait_log(&root.join("setup.stderr"), "gateway spawned", &mut setup)?;
    wait_log(&log, "MoveResident joined the game", &mut server)?;
    c.send(server.child.stdin.as_mut().unwrap(), PREP[1])?;
    await_phase(&root, "setup.jsonl", &mut setup, "terrain")?;
    c.send(server.child.stdin.as_mut().unwrap(), PREP[5])?;
    writeln!(setup.child.stdin.as_mut().unwrap(), "continue")?;
    await_phase(&root, "setup.jsonl", &mut setup, "setup_grounded")?;
    let mut setup_oracle = File::create(root.join("setup-oracle.jsonl"))?;
    oracle(
        &mut c,
        &mut server,
        &root,
        "setup_grounded",
        &mut setup_oracle,
    )?;
    movement_check::setup_grounded(&root)?;
    writeln!(setup.child.stdin.as_mut().unwrap(), "continue")?;
    setup.finish(8)?;
    save_session(&mut sessions, "setup", launched)?;
    let mut out = File::create(root.join("oracle.jsonl"))?;
    for (mode, stem, phases) in [
        ("_g01-walk", "walk", &PHASES[..5]),
        ("_g01-rejoin", "rejoin", &PHASES[5..]),
    ] {
        let launched = crate::lifecycle_clock::millis()?;
        let mut p = spawn(mode, stem)?;
        for &phase in phases {
            await_phase(&root, &format!("{stem}.jsonl"), &mut p, phase)?;
            if phase == "start" {
                let records = rows(&root, "walk.jsonl")?;
                movement_check::admit_start(records.last().ok_or_else(|| eyre!("missing start"))?)?;
            }
            oracle(&mut c, &mut server, &root, phase, &mut out)?;
            writeln!(p.child.stdin.as_mut().unwrap(), "continue")?;
        }
        p.finish(10)?;
        save_session(&mut sessions, stem, launched)?;
        sleep(Duration::from_millis(250));
        ensure!(
            server.child.try_wait()?.is_none(),
            "server exited during reconnection"
        );
    }
    server.stop()?;
    let mut manifest = serde_json::Map::new();
    for name in EVIDENCE.into_iter().chain(SETUP_FILES).chain([CLOCK_FILE]) {
        manifest.insert(name.into(), json!(digest(&root.join(name))?));
    }
    manifest.insert(
        "correction-registration.md".into(),
        json!(digest(&root.join("correction-registration.md"))?),
    );
    save(&root, "receipt.json", &Value::Object(manifest))?;
    let receipt = digest(&root.join("receipt.json"))?;
    let result = read(&root, &receipt)?;
    println!(
        "{}",
        json!({"receipt_sha256":receipt,"measurements":result})
    );
    Ok(())
}
/// Display available raw rows from any run, including failed preparation.
/// Only the independent receipt reader can produce a validated measurement.
pub(super) fn timeline(root: &Path) -> Result<Value> {
    let mut files = serde_json::Map::new();
    let mut windows = serde_json::Map::new();
    for name in [
        "setup.jsonl",
        "walk.jsonl",
        "rejoin.jsonl",
        "setup-oracle.jsonl",
        "oracle.jsonl",
    ] {
        if !root.join(name).is_file() {
            files.insert(name.into(), Value::Null);
            continue;
        }
        let records = rows(root, name)?;
        if name.ends_with("oracle.jsonl") {
            files.insert(
                name.into(),
                json!({"sha256":digest(&root.join(name))?,"records":records}),
            );
            continue;
        }
        if name == "walk.jsonl" {
            for (phase, start, end) in [("clear", 1, 8), ("toward_wall", 25, 32)] {
                let indexed = |i| {
                    records
                        .iter()
                        .find(|r| r["phase"] == phase && r["index"] == i)
                };
                if let (Some(first), Some(last)) = (indexed(start), indexed(end)) {
                    let (ms, dz) = movement_check::displacement(first, last)?;
                    windows.insert(
                        phase.into(),
                        json!({"from_index":start,"to_index":end,"elapsed_ms":ms,"z_delta":dz}),
                    );
                }
            }
        }
        let samples:Vec<_>=records.iter().filter(|r|r.get("phase").is_some()).map(|r|
            json!({"phase":r["phase"],"index":r["index"],"source_session":r["source_session"],"stamp_ms":r["stamp_ms"],"game_tick":r["game_tick"],"position":r["body"]["position"],"grounded":r["body"]["grounded"],"forward":r["forward"],"sent_forward":r["sent_forward"],"horizontal_collision":r["collision"],"motion_packets":r["motion_packets"]})
        ).collect();
        files.insert(
            name.into(),
            json!({"sha256":digest(&root.join(name))?,"samples":samples,"terminal_motion_packets":records.last().and_then(|r|r.get("motion_packets"))}),
        );
    }
    Ok(
        json!({"kind":"raw_diagnostic_timeline","validated":false,"identity":loaded(root,"identity.json")?,"files":files,"raw_windows":windows}),
    )
}
pub(super) fn read(root: &Path, receipt: &str) -> Result<Value> {
    ensure!(
        digest(&root.join("receipt.json"))? == receipt,
        "receipt mismatch"
    );
    let m = loaded(root, "receipt.json")?;
    let identity = loaded(root, "identity.json")?;
    if identity["clock_profile"] == CLOCK_PROFILE {
        ensure!(
            m[CLOCK_FILE] == digest(&root.join(CLOCK_FILE))?,
            "session clock digest mismatch"
        );
    } else {
        ensure!(
            identity.get("clock_profile").is_none()
                && identity.get("clock_domain").is_none()
                && !root.join(CLOCK_FILE).exists()
                && m.get(CLOCK_FILE).is_none(),
            "unknown session clock registration"
        );
    }
    if loaded(root, "identity.json")?["setup_profile"] == "preloaded-grounded.v2" {
        for f in SETUP_FILES {
            ensure!(m[f] == digest(&root.join(f))?, "setup artifact mismatch");
        }
    }
    if m.get("correction-registration.md").is_some() {
        ensure!(
            m["correction-registration.md"] == digest(&root.join("correction-registration.md"))?,
            "motion registration digest mismatch"
        );
    }
    for file in EVIDENCE {
        ensure!(
            m[file] == digest(&root.join(file))?,
            "artifact mismatch {file}"
        );
    }
    verify_records(root)
}
#[path = "movement_check.rs"]
mod movement_check;
use movement_check::verify_records;
