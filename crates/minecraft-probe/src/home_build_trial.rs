//! Three ordinary placement actions in one retained private home. Only this controller can see the oracle.
use super::*;
use home_build_state::{Life, PEER, PLAN, RES, TARGETS, custody};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture {
    root: PathBuf,
    player: PathBuf,
    port: NonZeroU16,
    branch: String,
    world: String,
}
impl Fixture {
    fn start_player(
        &self,
        mode: &str,
        who: &'static str,
        tag: &str,
        epoch: i64,
    ) -> Result<OwnedChild> {
        let mut cmd = Command::new(&self.player);
        cmd.env_clear()
            .env("HOME", self.root.join(who))
            .env("EMO_HOME_SCOPE", &self.branch)
            .env("EMO_HOME_WORLD", &self.world)
            .env("EMO_HOME_EPOCH", epoch.to_string())
            .args([mode, &self.port.to_string(), who])
            .current_dir(self.root.join(who))
            .stdin(Stdio::piped())
            .stdout(File::create(self.root.join(format!("{tag}.jsonl")))?)
            .stderr(File::create(self.root.join(format!("{tag}.log")))?);
        if matches!(mode, "_home-left" | "_home-middle" | "_home-right") {
            respawn_admission::spawn(&mut cmd, who, self.branch.clone(), epoch, "id")
        } else {
            OwnedChild::spawn(&mut cmd, false)
        }
    }
    fn await_stage(&self, p: &mut OwnedChild, tag: &str, stage: &str) -> Result<Value> {
        let limit = Instant::now() + Duration::from_secs(38);
        loop {
            for line in fs::read_to_string(self.root.join(format!("{tag}.jsonl")))?
                .split_inclusive('\n')
                .filter(|l| l.ends_with('\n'))
            {
                let row: Value = serde_json::from_str(line)?;
                if row["stage"] == stage {
                    return Ok(row["value"].clone());
                }
            }
            ensure!(
                p.child.try_wait()?.is_none() && Instant::now() < limit,
                "missing {tag}/{stage}: {}",
                fs::read_to_string(self.root.join(format!("{tag}.log")))?
            );
            sleep(Duration::from_millis(20));
        }
    }
    fn scene(&self, who: &'static str, tag: &str) -> Result<Value> {
        let mut p = self.start_player("_home-read", who, tag, 0)?;
        let data = self.await_stage(&mut p, tag, "read")?;
        p.finish(12)?;
        Ok(data)
    }
    fn place(
        &self,
        life: &mut Life,
        who: &'static str,
        tag: &str,
        x: i32,
        before: usize,
        stock: u64,
    ) -> Result<Value> {
        let expected = match who {
            RES if x == 8 => ("fit.middle", "_home-middle"),
            RES if x == 9 => ("fit.right", "_home-right"),
            PEER if x == 7 => ("fit.left", "_home-left"),
            _ => return Err(eyre!("no planned panel")),
        };
        ensure!(
            life.state["goal"]["targets"] == json!(TARGETS) && life.state["pending"].is_null(),
            "no pending step may be resent"
        );
        let mut p = self.start_player(expected.1, who, tag, life.writer.epoch)?;
        let process = custody::process(p.child.id())?;
        let origin = self.await_stage(&mut p, tag, "origin")?;
        let req = self.await_stage(&mut p, tag, "intent")?;
        let id = expected.0;
        let input = format!("origin.{id}");
        life.observe(&input, &origin, before, stock)?;
        ensure!(
            life.next_panel()? == [x, 201, 7],
            "placement is not the next observable part of this home goal"
        );
        ensure!(
            req["id"] == id
                && req["profile"] == "home.placement.v1"
                && req["actor"] == who
                && req["scope"] == self.branch
                && req["world"] == self.world
                && req["writer_epoch"] == life.writer.epoch
                && req["session"] == origin["session"]
                && req["uuid"] == origin["uuid"]
                && req["origin_packet"] == origin["frame"]["client_packet_seq"]
                && req["selected"]["quantity"] == stock
                && req["target"]["expected_placed_at"] == json!([x, 201, 7])
                && req["target"]["visible"]["position"] == json!([x, 201, 8])
                && req["target"]["face"] == "north"
                && req["inventory_revision"] == origin["frame"]["own_inventory"]["revision"],
            "intent diverges from actor, enabled goal or source"
        );
        life.state["pending"] = req.clone();
        life.commit(id, &[&input], Some(&req))?;
        let mut ledger = custody::connect()?;
        let before = custody::stamp()?;
        let raw = life.db.claim(life.writer, id)?;
        let after = custody::stamp()?;
        let claimed = custody::claim_us(&mut ledger, life.writer.scope, id)?;
        let mut certificate = json!({"profile":custody::PROFILE,"id":id,"actor":who,"scope":self.branch,
            "revision":life.rev,"writer_epoch":life.writer.epoch,"session":origin["session"],"process":process,
            "sha256":custody::digest_hex(&raw),"before":before,"after":after,"claimed_us":claimed});
        ensure!(raw == serde_json::to_vec(&req)?, "claim mismatch");
        let ingress=ledger.query_one("SELECT (extract(epoch from received_at)*1000000)::bigint FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3", &[&who,&self.branch,&input])?.get(0);
        custody::release(&origin, &req, ingress, &certificate)?;
        if who == RES && life.state["format"] == "g03.home.v4" {
            let prior = if id == "fit.middle" {
                "fit.left"
            } else {
                "fit.middle"
            };
            let captured: Value = serde_json::from_slice(&fs::read(
                self.root.join(format!("custody-{prior}.json")),
            )?)?;
            custody::successor(&captured, &origin, Some(&certificate))?;
        }
        let stdin = p
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("no fixture inlet"))?;
        stdin.write_all(&raw)?;
        writeln!(stdin)?;
        stdin.flush()?;
        let ack = self.await_stage(&mut p, tag, "enqueued")?;
        ensure!(ack["intent"] == req, "enqueue differs");
        life.state["local_submission"] = ack;
        p.finish(10)?;
        certificate["ticket"] = json!(custody::ticket(&mut ledger, life.writer.scope, id)?);
        Ok(certificate)
    }
    fn disk(&self, key: &str, v: &Value) -> Result<()> {
        Ok(fs::write(self.root.join(key), serde_json::to_vec(v)?)?)
    }
}
// Stable within one boot, including when a later process reuses the same PID or port.
fn generation(pid: u32, root: &Path) -> Result<Value> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let stat = fs::read_to_string(proc.join("stat"))?;
    let start: u64 = stat
        .rsplit_once(") ")
        .and_then(|(_, fields)| fields.split_ascii_whitespace().nth(19))
        .ok_or_else(|| eyre!("server process identity absent"))?
        .parse()?;
    ensure!(
        fs::canonicalize(proc.join("cwd"))? == fs::canonicalize(root.join("server"))?,
        "server is not serving this retained directory"
    );
    Ok(
        json!({"pid":pid,"start_ticks":start,"boot":fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),"exe":digest(&proc.join("exe"))?}),
    )
}
fn restore(root: &Path) -> Result<Fixture> {
    let root = fs::canonicalize(root)?;
    let id: Value = serde_json::from_slice(&fs::read(root.join("world.json"))?)?;
    let operator = std::env::current_exe()?;
    let player = operator.with_file_name("emo-minecraft-probe");
    ensure!(
        id["operator"] == digest(&operator)?
            && id["player"] == digest(&player)?
            && id["registration"] == PLAN,
        "different continuation binaries or registered study"
    );
    let pid = id["server_pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| eyre!("missing original server PID"))?;
    ensure!(
        generation(pid, &root)? == id["server_generation"]
            && id["server"] == id["server_generation"]["exe"],
        "original world incarnation is not live"
    );
    Ok(Fixture {
        root,
        player,
        port: id["port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .and_then(NonZeroU16::new)
            .ok_or_else(|| eyre!("unknown port"))?,
        branch: id["scope"]
            .as_str()
            .ok_or_else(|| eyre!("scope missing"))?
            .into(),
        world: id["world"]
            .as_str()
            .ok_or_else(|| eyre!("world missing"))?
            .into(),
    })
}
pub(super) fn resume(root: &Path) -> Result<()> {
    let f = restore(root)?;
    let mut lock = postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
    ensure!(
        lock.query_one(
            "SELECT pg_try_advisory_lock(hashtextextended($1, 528003))",
            &[&f.branch]
        )?
        .get::<_, bool>(0),
        "another home continuation is active"
    );
    let mid = home_build_state::audit(&f.branch, true)?;
    home_build_archive::check_custody(&f.root, &mid)?;
    let mut life = Life::open(RES, &f.branch, &f.world, true)?;
    let previous = life.state.clone();
    let witness = f.scene(RES, "restart-read")?;
    if mid["format"] == "g03.home.read.v4" {
        custody::successor(
            &serde_json::from_slice(&fs::read(f.root.join("custody-fit.middle.json"))?)?,
            &witness,
            None,
        )?;
    }
    life.observe("restart.read", &witness, 2, 1)?;
    ensure!(
        life.state["goal"] == previous["goal"]
            && previous["inputs"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["id"] == "joint.watched")),
        "lost original collaboration or purpose"
    );
    life.commit("resumed", &["restart.read"], None)?;
    let next = life.next_panel()?;
    let claim = f.place(&mut life, RES, "right", next[0], 2, 1)?;
    let last = f.scene(RES, "complete-read")?;
    f.disk(
        "custody-fit.right.json",
        &life.settle("complete", "fit.right", &last, 3, 0, claim)?,
    )?;
    println!(
        "{}",
        json!({"scope":f.branch,"world":f.world,"state":life.state,"revision":life.rev,"writer_epoch":life.writer.epoch})
    );
    Ok(())
}
fn server_read(
    c: &mut Console,
    server: &mut OwnedChild,
    fixture: &Fixture,
    log: &mut File,
    tag: &str,
    cmd: &str,
    prefix: &str,
) -> Result<String> {
    let path = fixture.root.join("server.log");
    let offset = fs::metadata(&path)?.len() as usize;
    c.send(server.child.stdin.as_mut().unwrap(), cmd)?;
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let text = fs::read_to_string(&path)?;
        if let Some(s) = text.get(offset..)
            && let Some(line) = s
                .split_inclusive('\n')
                .find(|s| s.starts_with(prefix) && s.ends_with('\n'))
        {
            writeln!(
                log,
                "{}",
                json!({"stage":tag,"command":cmd,"server_log_offset":offset+s.find(line).unwrap(),"line":line})
            )?;
            log.flush()?;
            return Ok(line.trim_end().to_string());
        }
        ensure!(
            Instant::now() < deadline,
            "server oracle condition not observed for {tag} {cmd}"
        );
        sleep(Duration::from_millis(30));
    }
}
fn stock_observation(
    f: &Fixture,
    who: &'static str,
    tag: &str,
    qty: u64,
    c: &mut Console,
    srv: &mut OwnedChild,
    out: &mut File,
) -> Result<Value> {
    let mut child = f.start_player("_home-audit-read", who, tag, 0)?;
    let own = f.await_stage(&mut child, tag, "read")?;
    let line = server_read(
        c,
        srv,
        f,
        out,
        tag,
        &format!("data get entity {who} Inventory"),
        &format!("{who} has the following entity data: "),
    )?;
    ensure!(
        home_build_archive::server_stock(&line, who)? == qty,
        "server stock disagrees with checkpoint"
    );
    writeln!(child.child.stdin.as_mut().unwrap(), "done")?;
    child.finish(8)?;
    Ok(own)
}
fn oracle(
    c: &mut Console,
    srv: &mut OwnedChild,
    f: &Fixture,
    out: &mut File,
    tag: &str,
    panels: usize,
) -> Result<()> {
    for (i, p) in TARGETS.iter().enumerate() {
        let m = if i < panels { "stone" } else { "air" };
        let cmd = format!(
            "execute in minecraft:overworld if block {} {} {} minecraft:{m} run time query gametime",
            p[0], p[1], p[2]
        );
        server_read(c, srv, f, out, tag, &cmd, "The game time is ")?;
    }
    Ok(())
}
pub(super) fn run(pumpkin: &Path, root: &Path, port: NonZeroU16) -> Result<()> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    let server_sha = digest(&pumpkin)?;
    ensure!(
        server_sha == "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9",
        "unregistered server"
    );
    let op = std::env::current_exe()?;
    let player = op.with_file_name("emo-minecraft-probe");
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    for dir in ["server", RES, PEER] {
        fs::create_dir(root.join(dir))?;
    }
    fs::write(root.join("registration.md"), PLAN)?;
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let branch = format!(
        "g03-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let mut srv = resource_trial::launch(&pumpkin, &root, "server.log")?;
    wait_log(&root.join("server.log"), "Server is now running", &mut srv)?;
    let world = format!("{branch}.{}", srv.child.id());
    let f = Fixture {
        root,
        player,
        port,
        branch,
        world,
    };
    f.disk("world.json",&json!({"scope":f.branch,"world":f.world,"server_pid":srv.child.id(),"server_generation":generation(srv.child.id(),&f.root)?,"port":port.get(),"dispatch_custody":custody::PROFILE,"operator":digest(&op)?,
       "player":digest(&f.player)?,"server":server_sha,"registration":PLAN,"mode":"REFERENCE_ONLY"}))?;
    let mut c = Console {
        audit: File::create(f.root.join("commands"))?,
    };
    let mut ext = File::create(f.root.join("oracle.jsonl"))?;
    let inlet = srv
        .child
        .stdin
        .as_mut()
        .ok_or_else(|| eyre!("no prep console"))?;
    c.send(
        inlet,
        "execute in minecraft:overworld run forceload add 0 0",
    )?;
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        c.send(
            srv.child.stdin.as_mut().unwrap(),
            "execute in minecraft:overworld if loaded 8 199 3 run time query gametime",
        )?;
        sleep(Duration::from_millis(200));
        if fs::read_to_string(f.root.join("server.log"))?
            .lines()
            .any(|l| l.starts_with("The game time is "))
        {
            break;
        }
        ensure!(Instant::now() < until, "prep chunk unavailable");
    }
    for (cmd, mark) in [
        (
            "execute in minecraft:overworld run fill 1 199 1 15 199 15 stone",
            "Successfully filled 225 block(s)",
        ),
        (
            "execute in minecraft:overworld run fill 6 200 9 10 202 9 oak_planks",
            "Successfully filled 15 block(s)",
        ),
        (
            "execute in minecraft:overworld run fill 7 201 8 9 201 8 glowstone",
            "Successfully filled 3 block(s)",
        ),
    ] {
        c.send(srv.child.stdin.as_mut().unwrap(), cmd)?;
        wait_log(&f.root.join("server.log"), mark, &mut srv)?;
    }
    c.send(srv.child.stdin.as_mut().unwrap(), "difficulty peaceful")?;
    let mut setups = Vec::new();
    for (who, x) in [(RES, 8.7), (PEER, 6.7)] {
        let tag = format!("setup-{who}");
        let mut p = f.start_player("fixture-hold", who, &tag, 0)?;
        wait_log(
            &f.root.join(format!("{tag}.log")),
            "gateway spawned",
            &mut p,
        )?;
        wait_log(
            &f.root.join("server.log"),
            &format!("{who} joined the game"),
            &mut srv,
        )?;
        c.send(
            srv.child.stdin.as_mut().unwrap(),
            &format!("tp {who} {x} 205 4.8 0 0"),
        )?;
        setups.push(p);
    }
    sleep(Duration::from_secs(4));
    for (who, x, qty) in [(RES, 8.7, 2), (PEER, 6.7, 1)] {
        c.send(
            srv.child.stdin.as_mut().unwrap(),
            &format!("tp {who} {x} 200 4.8 0 0"),
        )?;
        c.send(
            srv.child.stdin.as_mut().unwrap(),
            &format!("give {who} minecraft:stone {qty}"),
        )?;
    }
    sleep(Duration::from_secs(1));
    for who in [RES, PEER] {
        server_read(
            &mut c,
            &mut srv,
            &f,
            &mut ext,
            "prepared",
            &format!("data get entity {who} Pos"),
            &format!("{who} has the following entity data: "),
        )?;
    }
    for mut p in setups {
        p.finish(25)?;
    }
    oracle(&mut c, &mut srv, &f, &mut ext, "before", 0)?;
    {
        let mut db = persistence::Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
        db.init()?;
    }
    let mut life = Life::open(RES, &f.branch, &f.world, false)?;
    let mut peer = Life::open(PEER, &f.branch, &f.world, false)?;
    let mut watch = f.start_player("_home-watch", RES, "watch", 0)?;
    let from = f.await_stage(&mut watch, "watch", "watching")?;
    life.observe("joint.before", &from, 0, 2)?;
    life.commit("joint.before", &["joint.before"], None)?;
    let left = f.place(&mut peer, PEER, "partner-left", 7, 0, 1)?;
    let changed = f.await_stage(&mut watch, "watch", "observed")?;
    watch.finish(12)?;
    ensure!(
        changed["origin"] == from
            && changed["scope"] == f.branch
            && changed["world"] == f.world
            && changed["session"] == from["session"]
            && changed["after"] == json!(TARGETS[0])
            && changed["source"] == "observed"
            && changed["observed_partner_identity"].is_null(),
        "collaboration witness diverged"
    );
    life.input("joint.watched", &changed)?;
    life.commit("joint.watched", &["joint.watched"], None)?;
    let ps = f.scene(PEER, "partner-check")?;
    f.disk(
        "custody-fit.left.json",
        &peer.settle("peer.checked", "fit.left", &ps, 1, 0, left)?,
    )?;
    let middle = f.place(&mut life, RES, "middle", 8, 1, 2)?;
    let mid = stock_observation(&f, RES, "midpoint-read", 1, &mut c, &mut srv, &mut ext)?;
    f.disk(
        "custody-fit.middle.json",
        &life.settle("midpoint", "fit.middle", &mid, 2, 1, middle)?,
    )?;
    oracle(&mut c, &mut srv, &f, &mut ext, "midpoint", 2)?;
    drop(life);
    drop(peer);
    let output = Command::new(&op)
        .args(["_home-build-resume"])
        .arg(&f.root)
        .output()?;
    fs::write(f.root.join("continuation.stderr"), &output.stderr)?;
    fs::write(f.root.join("continuation.json"), &output.stdout)?;
    ensure!(
        output.status.success(),
        "cold continuation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    oracle(&mut c, &mut srv, &f, &mut ext, "finished", 3)?;
    for actor in [RES, PEER] {
        let v = stock_observation(
            &f,
            actor,
            &format!("final-stock-{actor}"),
            0,
            &mut c,
            &mut srv,
            &mut ext,
        )?;
        let (panels, stock) = home_build_state::observation(&v, actor, &f.branch, &f.world)?;
        ensure!(
            panels == [true, true, true] && stock == 0,
            "final ordinary audit differs"
        );
    }
    srv.stop()?;
    let receipt = home_build_archive::seal(&f.root)?;
    let checked = home_build_archive::check(&f.root, &receipt)?;
    println!(
        "{}",
        json!({"scope":f.branch,"world":f.world,"physical_home_panels":3,"output":f.root,"receipt_sha256":receipt,"attested_oracle_rows":checked["oracle_rows"]})
    );
    Ok(())
}
