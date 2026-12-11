//! Private physical source and independent paced model process; no return channel to the player.
use super::*;
use serde_json::json;
use std::{
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    time::{SystemTime, UNIX_EPOCH},
};
const ACTOR: &str = "HudResident";
pub(super) fn run(
    pumpkin: &Path,
    root: &Path,
    port: NonZeroU16,
    model: &Path,
    checkpoint: &Path,
) -> Result<()> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    let model = fs::canonicalize(model)?;
    let checkpoint = fs::canonicalize(checkpoint)?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    for dir in ["server", "player"] {
        fs::create_dir(root.join(dir))?;
    }
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let scope = format!(
        "continuous-hud-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let exe = std::env::current_exe()?.with_file_name("emo-minecraft-probe");
    fs::write(root.join("scope.txt"), &scope)?;
    fs::write(
        root.join("binaries.json"),
        serde_json::to_vec(
            &json!({"pumpkin":digest(&pumpkin)?,"player":digest(&exe)?,"model_runner":digest(&model)?,"operator":digest(&std::env::current_exe()?)?}),
        )?,
    )?;
    let mut server = resource_trial::launch(&pumpkin, &root, "server.log")?;
    wait_log(
        &root.join("server.log"),
        "Server is now running",
        &mut server,
    )?;
    let world = format!("{}.{}.{}", scope, server.child.id(), std::process::id());
    let player = |mode: &str, tag: &str| -> Result<Command> {
        let mut cmd = Command::new(&exe);
        cmd.env_clear()
            .args([mode, &port.to_string(), ACTOR])
            .env("EMO_HUD_SCOPE", &scope)
            .env("EMO_HUD_EPOCH", "1")
            .env("EMO_HUD_WORLD", &world)
            .current_dir(root.join("player"))
            .stdin(Stdio::null())
            .stderr(File::create(root.join(format!("{tag}.log")))?);
        Ok(cmd)
    };
    let mut setup = OwnedChild::spawn(
        player("fixture-hold", "setup")?.stdout(File::create(root.join("setup.jsonl"))?),
        false,
    )?;
    wait_log(&root.join("setup.log"), "gateway spawned", &mut setup)?;
    let mut console = Console {
        audit: File::create(root.join("setup-commands"))?,
    };
    let inlet = server
        .child
        .stdin
        .as_mut()
        .ok_or_else(|| eyre!("private setup console unavailable"))?;
    for command in [
        "execute in minecraft:overworld run forceload add 0 0",
        "tp HudResident 8.5 205 5.5",
    ] {
        console.send(inlet, command)?;
    }
    sleep(Duration::from_secs(4));
    for command in [
        "execute at HudResident run fill 1 199 1 15 199 15 glowstone",
        "tp HudResident 8.5 200 5.5",
        "difficulty easy",
        "effect give HudResident minecraft:hunger 53 9 true",
    ] {
        console.send(inlet, command)?;
    }
    setup.finish(25)?;
    let (read, write) = UnixStream::pair()?;
    read.shutdown(Shutdown::Write)?;
    write.shutdown(Shutdown::Read)?;
    let mut core = OwnedChild::spawn(
        Command::new(&model)
            .args([
                "follow",
                checkpoint
                    .to_str()
                    .ok_or_else(|| eyre!("bad checkpoint path"))?,
                &scope,
            ])
            .env("RAYON_NUM_THREADS", "1")
            .stdin(Stdio::from(OwnedFd::from(read)))
            .stdout(File::create(root.join("follow.json"))?)
            .stderr(File::create(root.join("model.log"))?),
        false,
    )?;
    wait_log(
        &root.join("model.log"),
        "continuous model ready epoch=1",
        &mut core,
    )?;
    let mut source = OwnedChild::spawn(
        player("_hud-continuous", "capture")?.stdout(Stdio::from(OwnedFd::from(write))),
        false,
    )?;
    let captured = source.poll(83)?;
    let inference = core.poll(15)?;
    server.stop()?;
    ensure!(
        captured.success() && inference.success(),
        "capture {captured}, model {inference}; retained prefix {scope}"
    );
    println!(
        "{}",
        json!({"scope":scope,"mode":"REFERENCE_ONLY","model_action_count":0})
    );
    Ok(())
}
