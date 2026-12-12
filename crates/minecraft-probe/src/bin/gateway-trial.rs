//! Researcher-only harness for a fresh, local protocol-777 fixture.
use eyre::{Result, WrapErr, bail, ensure, eyre};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    num::NonZeroU16,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
const CONFIG: &str = include_str!("../../fixture/pumpkin.toml");
struct OwnedChild {
    child: Child,
    server: bool,
}
impl OwnedChild {
    fn spawn(cmd: &mut Command, server: bool) -> Result<Self> {
        // Linux kills this direct child if the trial owner itself is terminated.
        // The parent-ID check closes the race before prctl takes effect.
        let parent = std::process::id() as libc::pid_t;
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::other("trial runner exited"));
                }
                Ok(())
            });
        }
        Ok(Self {
            child: cmd.spawn()?,
            server,
        })
    }
    fn poll(&mut self, seconds: u64) -> Result<ExitStatus> {
        let end = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            sleep(Duration::from_millis(50));
        }
        bail!("child {} did not exit within {seconds}s", self.child.id())
    }
    fn finish(&mut self, seconds: u64) -> Result<()> {
        let status = self.poll(seconds)?;
        ensure!(
            status.success(),
            "child {} exited {status}",
            self.child.id()
        );
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        if let Some(stdin) = &mut self.child.stdin {
            writeln!(stdin, "stop")?;
        }
        self.finish(15)
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        if self.server && self.stop().is_ok() {
            return;
        }
        let _ = self.child.kill();
        let _ = self.poll(3);
    }
}
fn wait_log(path: &Path, needle: &str, child: &mut OwnedChild) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(25);
    while Instant::now() < end {
        if fs::read_to_string(path).is_ok_and(|s| s.contains(needle)) {
            return Ok(());
        }
        ensure!(
            child.child.try_wait()?.is_none(),
            "child exited while awaiting {needle} in {}",
            path.display()
        );
        sleep(Duration::from_millis(75));
    }
    bail!("missing {needle} in {}", path.display())
}
struct Console {
    audit: File,
}
impl Console {
    fn send(&mut self, stdin: &mut ChildStdin, cmd: &str) -> Result<()> {
        writeln!(self.audit, "{cmd}")?;
        writeln!(stdin, "{cmd}")?;
        stdin.flush()?;
        Ok(())
    }
}
fn digest(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    let mut input = File::open(path)?;
    let mut buf = [0u8; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    let mut encoded = String::with_capacity(64);
    for byte in sha.finalize() {
        use std::fmt::Write;
        write!(encoded, "{byte:02x}")?;
    }
    Ok(encoded)
}
struct Trial {
    client: PathBuf,
    port: NonZeroU16,
    audit: PathBuf,
    agent: PathBuf,
}
impl Trial {
    fn session(&self, mode: &str, output: PathBuf, log: &str) -> Result<OwnedChild> {
        OwnedChild::spawn(
            Command::new(&self.client)
                .args([mode, &self.port.to_string(), "ViewAgent"])
                .current_dir(&self.agent)
                .stdin(Stdio::null())
                .stdout(File::create(output)?)
                .stderr(File::create(self.audit.join(log))?),
            false,
        )
    }
}
#[path = "../continuous_trial.rs"]
mod continuous_trial;
#[path = "../decision_case.rs"]
mod decision_case;
#[path = "../decision_read.rs"]
mod decision_read;
#[path = "../decision_trial.rs"]
mod decision_trial;
#[path = "../decision_worker.rs"]
mod decision_worker;
#[path = "../g02_trial.rs"]
mod g02_trial;
#[path = "../home_build_archive.rs"]
mod home_build_archive;
#[path = "../home_build_state.rs"]
mod home_build_state;
#[path = "../home_build_trial.rs"]
mod home_build_trial;
#[path = "../hud_trial.rs"]
mod hud_trial;
#[path = "../lifecycle_clock.rs"]
mod lifecycle_clock;
#[path = "../movement_trial.rs"]
mod movement_trial;
#[path = "../resource_trial.rs"]
mod resource_trial;
#[path = "../respawn_admission.rs"]
mod respawn_admission;
#[path = "../respawn_trial.rs"]
mod respawn_trial;
#[path = "../world_actions_trial.rs"]
mod world_actions_trial;
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [mode, root, receipt] = args.as_slice()
        && mode == "home-build-check"
    {
        println!(
            "{}",
            home_build_archive::check(
                Path::new(root),
                receipt.to_str().ok_or_else(|| eyre!("receipt"))?
            )?
        );
        return Ok(());
    }
    if let [mode, scope] = args.as_slice()
        && mode == "home-build-read"
    {
        println!(
            "{}",
            home_build_state::audit(scope.to_str().ok_or_else(|| eyre!("scope"))?, false)?
        );
        return Ok(());
    }
    if let [mode, pumpkin, root, port] = args.as_slice()
        && mode == "home-build"
    {
        return home_build_trial::run(
            Path::new(pumpkin),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
        );
    }
    if let [mode, root] = args.as_slice()
        && mode == "_home-build-resume"
    {
        return home_build_trial::resume(Path::new(root));
    }
    if let [m, scope] = args.as_slice()
        && m == "decision-read"
    {
        println!(
            "{}",
            decision_read::inspect(scope.to_str().ok_or_else(|| eyre!("scope"))?)?
        );
        return Ok(());
    }
    if let [m, worker, ck, scope, tick, out] = args.as_slice()
        && m == "decision-recompute"
    {
        println!(
            "{}",
            decision_read::recompute(
                Path::new(worker),
                Path::new(ck),
                scope.to_str().ok_or_else(|| eyre!("scope"))?,
                tick.to_str().ok_or_else(|| eyre!("tick"))?.parse()?,
                Path::new(out)
            )?
        );
        return Ok(());
    }
    if let [mode, game, root, port, worker, ck] = args.as_slice()
        && mode == "continuous-decision"
    {
        return decision_trial::campaign(
            Path::new(game),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
            Path::new(worker),
            Path::new(ck),
        );
    }
    if let [mode, pumpkin, root, port, model, checkpoint] = args.as_slice()
        && mode == "continuous-hud"
    {
        return continuous_trial::run(
            Path::new(pumpkin),
            Path::new(root),
            port.to_str()
                .ok_or_else(|| eyre!("invalid port"))?
                .parse()?,
            Path::new(model),
            Path::new(checkpoint),
        );
    }
    if let [m, bin, root, port] = args.as_slice()
        && m == "g02"
    {
        println!(
            "{}",
            g02_trial::run(
                Path::new(bin),
                Path::new(root),
                port.to_str().ok_or_else(|| eyre!("port"))?.parse()?
            )?
        );
        return Ok(());
    }
    if let [m, root] = args.as_slice()
        && m == "g02-read"
    {
        println!("{}", g02_trial::inspect(Path::new(root))?);
        return Ok(());
    }
    if let [m, pumpkin, root, port, exe, checkpoint, fit] = args.as_slice()
        && m == "hud-transfer"
    {
        let model =
            hud_trial::transfer::Model::new(Path::new(exe), Path::new(checkpoint), Path::new(fit))?;
        return hud_trial::transfer::run(
            &model,
            Path::new(pumpkin),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
        );
    }
    if let [m, study, exe, checkpoint, fit] = args.as_slice()
        && m == "hud-transfer-read"
    {
        let model =
            hud_trial::transfer::Model::new(Path::new(exe), Path::new(checkpoint), Path::new(fit))?;
        println!(
            "{}",
            hud_trial::transfer::inspect(&model, study.to_str().ok_or_else(|| eyre!("study"))?)?
        );
        return Ok(());
    }
    if let [m, server, root, port] = args.as_slice()
        && m == "hud-meal"
    {
        return hud_trial::run(
            Path::new(server),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
        );
    }
    if let [m, scope] = args.as_slice()
        && m == "hud-meal-read"
    {
        println!(
            "{}",
            hud_trial::inspect(scope.to_str().ok_or_else(|| eyre!("scope"))?)?
        );
        return Ok(());
    }
    if let [mode, pumpkin, store, root, port] = args.as_slice()
        && (mode == "resources" || mode == "resources-interrupt")
    {
        return resource_trial::run(
            Path::new(pumpkin),
            Path::new(store),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
            mode == "resources-interrupt",
        );
    }
    if let [mode, scope] = args.as_slice()
        && mode == "resources-read"
    {
        println!(
            "{}",
            resource_trial::inspect(scope.to_str().ok_or_else(|| eyre!("scope"))?)?
        );
        return Ok(());
    }
    if let [mode, server, root, port] = args.as_slice()
        && mode == "movement"
    {
        return movement_trial::run(
            Path::new(server),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
        );
    }
    if let [mode, root] = args.as_slice()
        && mode == "movement-timeline"
    {
        println!("{}", movement_trial::timeline(Path::new(root))?);
        return Ok(());
    }
    if let [mode, root, receipt] = args.as_slice()
        && mode == "movement-read"
    {
        println!(
            "{}",
            movement_trial::read(
                Path::new(root),
                receipt.to_str().ok_or_else(|| eyre!("receipt digest"))?
            )?
        );
        return Ok(());
    }
    if let [mode, pumpkin, store, contracts, root, port] = args.as_slice()
        && mode == "respawn"
    {
        return respawn_trial::run(
            Path::new(pumpkin),
            Path::new(store),
            Path::new(contracts),
            Path::new(root),
            port.to_str().ok_or_else(|| eyre!("port"))?.parse()?,
        );
    }
    if let [mode, store, scope] = args.as_slice()
        && mode == "respawn-read"
    {
        println!(
            "{}",
            serde_json::to_string_pretty(&respawn_trial::read(
                Path::new(store),
                scope.to_str().ok_or_else(|| eyre!("scope"))?
            )?)?
        );
        return Ok(());
    }
    if let [mode, store, scope, writer, id, session, deadline] = args.as_slice()
        && mode == "_respawn-claim-crash"
    {
        return respawn_trial::claim_and_crash(
            Path::new(store),
            scope.to_str().unwrap(),
            writer.to_str().unwrap(),
            id.to_str().unwrap(),
            session.to_str().unwrap(),
            deadline.to_str().unwrap(),
        );
    }
    if let [mode, pumpkin, store, root, port] = args.as_slice()
        && mode == "actions"
    {
        return world_actions_trial::run(
            Path::new(pumpkin),
            Path::new(store),
            Path::new(root),
            port.to_str()
                .ok_or_else(|| eyre!("invalid port"))?
                .parse()?,
        );
    }
    let [pumpkin, root, port] = args.as_slice() else {
        bail!("usage: gateway-trial /absolute/path/to/pumpkin NEW_DIRECTORY PORT")
    };
    let pumpkin = fs::canonicalize(pumpkin)?;
    let port: NonZeroU16 = port
        .to_str()
        .ok_or_else(|| eyre!("invalid port"))?
        .parse()?;
    let bin = std::env::current_exe()?
        .parent()
        .ok_or_else(|| eyre!("missing binary directory"))?
        .to_owned();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root)
        .wrap_err("fresh trial directory required")?;
    let root = fs::canonicalize(root)?;
    let work = root.join("server");
    let audit = root.join("audit");
    let agent = root.join("agent");
    for path in [&work, &audit, &agent] {
        fs::create_dir(path)?;
    }
    let t = Trial {
        client: fs::canonicalize(bin.join("emo-minecraft-probe"))?,
        port,
        audit,
        agent,
    };
    let checker = fs::canonicalize(bin.join("gateway-fixture-check"))?;
    let mut hashes = File::create(t.audit.join("binaries.sha256"))?;
    for path in [&pumpkin, &t.client, &checker] {
        writeln!(hashes, "{}  {}", digest(path)?, path.display())?;
    }
    fs::write(
        work.join("pumpkin.toml"),
        CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}")),
    )?;
    let serverlog = t.audit.join("server.log");
    let logfile = File::create(&serverlog)?;
    let mut server = OwnedChild::spawn(
        Command::new(pumpkin)
            .current_dir(work)
            .stdin(Stdio::piped())
            .stdout(logfile.try_clone()?)
            .stderr(logfile),
        true,
    )?;
    let mut console = Console {
        audit: File::create(t.audit.join("commands"))?,
    };
    wait_log(&serverlog, "Server is now running", &mut server)?;
    console.send(
        server.child.stdin.as_mut().unwrap(),
        "execute in minecraft:overworld run forceload add 0 0",
    )?;
    let mut setup = t.session("fixture-hold", t.audit.join("setup.json"), "setup.log")?;
    wait_log(&t.audit.join("setup.log"), "gateway spawned", &mut setup)?;
    console.send(
        server.child.stdin.as_mut().unwrap(),
        "tp ViewAgent 8.5 205 5.5",
    )?;
    sleep(Duration::from_secs(4));
    for cmd in [
        "execute at ViewAgent run fill 1 199 1 15 199 15 stone",
        "execute at ViewAgent run setblock 8 201 11 glowstone",
        "execute at ViewAgent run setblock 11 201 13 sea_lantern",
        "execute at ViewAgent run fill 9 200 9 12 203 9 stone",
        "execute at ViewAgent run setblock 8 201 2 shroomlight",
        "tp ViewAgent 8.5 200 5.5",
        "give ViewAgent apple 3",
    ] {
        console.send(server.child.stdin.as_mut().unwrap(), cmd)?;
    }
    for oracle in [
        "Gave 3 [Apple] to ViewAgent",
        "Changed the block at 8, 201, 11",
        "Changed the block at 11, 201, 13",
        "Changed the block at 8, 201, 2",
        "Successfully filled 16 block(s)",
    ] {
        wait_log(&serverlog, oracle, &mut server)?;
    }
    setup.finish(35)?;
    let report = t.agent.join("report.json");
    let open = t.agent.join("unblocked.json");
    let mut observer = t.session("gateway", report.clone(), "connection.log")?;
    wait_log(
        &t.audit.join("connection.log"),
        "gateway spawned",
        &mut observer,
    )?;
    sleep(Duration::from_secs(1));
    console.send(server.child.stdin.as_mut().unwrap(), "damage ViewAgent 2")?;
    observer.finish(35)?;
    console.send(
        server.child.stdin.as_mut().unwrap(),
        "execute in minecraft:overworld run fill 9 200 9 12 203 9 air",
    )?;
    t.session("gateway", open.clone(), "unblocked.log")?
        .finish(45)?;
    let switched = t.agent.join("vision.json");
    let mut vision = t.session("_sight-switch", switched.clone(), "vision.log")?;
    wait_log(
        &t.audit.join("vision.log"),
        "vision baseline sampled",
        &mut vision,
    )?;
    console.send(
        server.child.stdin.as_mut().unwrap(),
        "effect give ViewAgent minecraft:blindness 60 0 true",
    )?;
    console.send(server.child.stdin.as_mut().unwrap(), "damage ViewAgent 1")?;
    wait_log(
        &serverlog,
        "Applied effect Blindness to ViewAgent",
        &mut server,
    )?;
    wait_log(
        &t.audit.join("vision.log"),
        "vision restriction sampled",
        &mut vision,
    )?;
    console.send(
        server.child.stdin.as_mut().unwrap(),
        "effect clear ViewAgent minecraft:blindness",
    )?;
    vision.finish(20)?;
    let check = t.audit.join("check.json");
    OwnedChild::spawn(
        Command::new(checker)
            .arg(report)
            .arg(open)
            .arg(switched)
            .stdin(Stdio::null())
            .stdout(File::create(&check)?)
            .stderr(File::create(t.audit.join("check.log"))?),
        false,
    )?
    .finish(5)?;
    server.stop()?;
    print!("{}", fs::read_to_string(check)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_trial_reaps_its_pending_child() {
        let pending = OwnedChild::spawn(Command::new("sleep").arg("60"), false).unwrap();
        let pid = pending.child.id();
        let start = Instant::now();
        drop(pending);
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}
