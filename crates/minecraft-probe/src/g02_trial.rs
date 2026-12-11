//! Private, finite G02 life. Server inventory counts are researcher-only.
//! Individuals receive their own observations and the exact committed action.
use super::*;
use persistence::{Commit, Message, Scope, Store, Writer};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
#[path = "g02_clock.rs"]
mod clock;
#[path = "g02_evidence.rs"]
mod evidence;
const AUDIT: &str = "G02ResearchArchive";
const A: &str = "G02Resident";
const B: &str = "G02Partner";
fn save(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}
fn load(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn completed_stage(bytes: &[u8], name: &str) -> Result<Option<Value>> {
    let mut result = None;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        let row: Value = serde_json::from_slice(line)?;
        if row["stage"] == name {
            ensure!(result.is_none(), "duplicate completed G02 stage");
            result = Some(
                row.get("value")
                    .ok_or_else(|| eyre!("missing stage value"))?
                    .clone(),
            );
        }
    }
    Ok(result)
}
struct Player {
    child: OwnedChild,
    path: PathBuf,
    account: &'static str,
    started: Value,
    process: Value,
}
impl Player {
    fn stage(&mut self, name: &str) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if let Some(value) = completed_stage(&fs::read(&self.path)?, name)? {
                return Ok(value);
            }
            ensure!(
                self.child.child.try_wait()?.is_none(),
                "player exited before {name} in {}",
                self.path.display()
            );
            ensure!(
                Instant::now() < deadline,
                "no complete {name} in {}",
                self.path.display()
            );
            sleep(Duration::from_millis(50));
        }
    }
    fn send(&mut self, v: &Value) -> Result<()> {
        let pipe = self
            .child
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("closed actor"))?;
        writeln!(pipe, "{}", serde_json::to_string(v)?)?;
        pipe.flush()?;
        Ok(())
    }
    fn finish(&mut self, seconds: u64) -> Result<()> {
        self.child.finish(seconds)?;
        save(
            &self.path.with_extension("process.json"),
            &json!({"actor":self.account,"process":self.process,
            "start":self.started,"exit":clock::stamp()?,"exit_code":0}),
        )
    }
    fn leave(&mut self) -> Result<()> {
        self.send(&json!("leave"))?;
        self.finish(12)?;
        ensure!(
            fs::read_to_string(&self.path)?.contains("\"ordinary_logout_requested\":true"),
            "missing normal logout"
        );
        Ok(())
    }
}
struct Trial {
    root: PathBuf,
    bin: PathBuf,
    server: OwnedChild,
    console: Console,
    db: Store,
    branch: String,
    port: u16,
    a_epoch: i64,
    b_epoch: i64,
}
impl Trial {
    fn player(&self, account: &'static str, phase: &str, label: &str) -> Result<Player> {
        let path = self.root.join(format!("{label}.jsonl"));
        let mut cmd = Command::new(&self.bin);
        cmd.env_remove("EMO_DATABASE_URL")
            .env("EMO_G02_BRANCH", &self.branch)
            .args([phase, &self.port.to_string(), account])
            .current_dir(self.root.join(account))
            .stdin(Stdio::piped())
            .stdout(File::create(&path)?)
            .stderr(File::create(self.root.join(format!("{label}.log")))?);
        let started = clock::stamp()?;
        let child = if matches!(phase, "_g02-eat" | "_g02-supply" | "_g02-drop") {
            let epoch = if account == A {
                self.a_epoch
            } else {
                self.b_epoch
            };
            respawn_admission::spawn(&mut cmd, account, self.branch.clone(), epoch, "step_id")?
        } else {
            OwnedChild::spawn(&mut cmd, false)?
        };
        let process = evidence::identity(child.child.id())?;
        Ok(Player {
            started,
            process,
            child,
            path,
            account,
        })
    }
    fn command(&mut self, cmd: &str) -> Result<()> {
        self.console.send(
            self.server
                .child
                .stdin
                .as_mut()
                .ok_or_else(|| eyre!("server input"))?,
            cmd,
        )
    }
    fn oracle(&mut self, account: &str, label: &str) -> Result<()> {
        let start = format!("G02_BEGIN_{label}");
        let end = format!("G02_END_{label}");
        self.command(&format!("say {start}"))?;
        self.command(&format!("clear {account} minecraft:apple 0"))?;
        self.command(&format!("say {end}"))?;
        wait_log(
            &self.root.join("server.log"),
            &format!("[Server] {end}"),
            &mut self.server,
        )
    }
    fn commit(&mut self, owner: &str, id: &str, value: &Value, proposal: bool) -> Result<()> {
        let scope = Scope {
            agent_id: owner,
            branch_id: &self.branch,
        };
        let epoch = if owner == A {
            self.a_epoch
        } else {
            self.b_epoch
        };
        let writer = Writer { scope, epoch };
        let previous = self.db.frame(scope, None)?.map_or(0, |f| f.revision);
        let bytes = serde_json::to_vec(value)?;
        let msg = [Message {
            id,
            payload: &bytes,
        }];
        self.db.commit(
            writer,
            Commit {
                id,
                expected_revision: previous,
                state: &bytes,
                digest: persistence::digest(&bytes),
                inputs: &[],
                messages: if proposal { &msg } else { &[] },
            },
        )?;
        Ok(())
    }
    fn persist_own(&mut self, p: &mut Player, stage: &str, id: &str) -> Result<Value> {
        let v = p.stage(stage)?;
        ensure!(v["owner"] == p.account, "wrong observation owner");
        self.commit(p.account, id, &v, false)?;
        Ok(v)
    }
    fn action(&mut self, p: &mut Player, id: &str) -> Result<()> {
        let v = p.stage("proposal")?;
        ensure!(
            v["actor"] == p.account && v["branch"] == self.branch,
            "mis-scoped player proposal"
        );
        self.commit(p.account, id, &v, true)?;
        let w = Writer {
            scope: Scope {
                agent_id: p.account,
                branch_id: &self.branch,
            },
            epoch: if p.account == A {
                self.a_epoch
            } else {
                self.b_epoch
            },
        };
        let claim_start = clock::stamp()?;
        let claim = self.db.claim(w, id)?;
        let claim_end = clock::stamp()?;
        save(
            &p.path.with_extension("claim.json"),
            &json!({"actor":p.account,"branch":self.branch,
            "message_id":id,"writer_epoch":w.epoch,"start":claim_start,"end":claim_end}),
        )?;
        ensure!(claim == serde_json::to_vec(&v)?, "claim changed");
        p.send(&serde_json::from_slice(&claim)?)?;
        ensure!(p.stage("sent")? == v, "different action sent");
        Ok(())
    }
    fn resolve(&mut self, previous_id: &str, gap_id: &str, fresh: &Value, id: &str) -> Result<()> {
        let previous = stored(&mut self.db, &self.branch, A, previous_id)?;
        let missing = stored(&mut self.db, &self.branch, A, gap_id)?;
        let resolved = reconcile(&previous, &missing, fresh)?;
        self.commit(A, id, &resolved, false)
    }
    fn setup(&mut self) -> Result<()> {
        self.command("execute in minecraft:overworld run forceload add 0 0")?;
        let mut a = self.player(A, "fixture-hold", "setup-a")?;
        let mut b = self.player(B, "fixture-hold", "setup-b")?;
        for (p, name) in [(&mut a, "setup-a"), (&mut b, "setup-b")] {
            wait_log(
                &self.root.join(format!("{name}.log")),
                "gateway spawned",
                &mut p.child,
            )?;
        }
        for cmd in ["tp G02Resident 8.5 205 5.5", "tp G02Partner 6.5 205 5.5"] {
            self.command(cmd)?;
        }
        sleep(Duration::from_secs(4));
        for cmd in [
            "execute at G02Resident run fill 1 199 1 15 199 15 stone",
            "execute at G02Resident run fill 5 200 3 5 202 7 stone",
            "execute at G02Resident run fill 9 200 3 9 202 7 stone",
            "tp G02Resident 8.5 200 5.5",
            "tp G02Partner 6.5 200 5.5",
            "give G02Partner apple 3",
            "difficulty normal",
            "effect give G02Resident minecraft:hunger 3 255 true",
        ] {
            self.command(cmd)?;
        }
        a.finish(25)?;
        b.finish(25)?;
        Ok(())
    }
    fn life(&mut self) -> Result<()> {
        let mut a = self.player(A, "_g02-take", "acquire")?;
        let mut b = self.player(B, "_g02-supply", "supply")?;
        self.persist_own(&mut a, "ready", "acquire.before")?;
        self.persist_own(&mut b, "ready", "supply.before")?;
        self.oracle(A, "acquire_before")?;
        self.oracle(B, "supply_before")?;
        self.action(&mut b, "supply")?;
        self.persist_own(&mut a, "received", "acquire.pickup")?;
        self.persist_own(&mut b, "after", "supply.after")?;
        self.oracle(A, "acquire_after")?;
        self.oracle(B, "supply_after")?;
        a.leave()?;
        b.leave()?;
        let mut a = self.player(A, "_g02-eat", "eat")?;
        let meal_before = self.persist_own(&mut a, "ready", "eat.before")?;
        self.oracle(A, "eat_before")?;
        self.action(&mut a, "eat")?;
        let meal_after = a.stage("after")?;
        save(&self.root.join("withheld-meal-sample.json"), &meal_after)?;
        self.commit(A, "eat.observation-gap", &gap(&meal_before), false)?;
        ensure!(
            count(&meal_before)? == 3
                && count(&meal_after)? == 2
                && meal_after["inventory"]["revision"].as_u64() > meal_before["watermark"].as_u64()
                && meal_after["food"]["points"].as_u64() > meal_before["food"]["points"].as_u64()
                && meal_after["food"]["packet"].as_u64() > meal_before["watermark"].as_u64(),
            "meal not observed in actor inventory and HUD; stop this routine"
        );
        self.oracle(A, "eat_after")?;
        a.leave()?;
        let mut b = self.player(B, "_g02-receive", "receive")?;
        let mut a = self.player(A, "_g02-drop", "transfer")?;
        self.persist_own(&mut b, "ready", "receive.before")?;
        let transfer_before = self.persist_own(&mut a, "ready", "transfer.before")?;
        self.resolve(
            "eat.before",
            "eat.observation-gap",
            &transfer_before,
            "eat.resynchronized",
        )?;
        self.oracle(A, "transfer_before")?;
        self.action(&mut a, "transfer")?;
        self.persist_own(&mut b, "received", "receive.pickup")?;
        let hidden = a.stage("after")?;
        save(&self.root.join("withheld-actor-sample.json"), &hidden)?;
        self.commit(A, "transfer.observation-gap", &gap(&transfer_before), false)?;
        self.oracle(A, "transfer_after")?;
        self.oracle(B, "receive_after")?;
        a.leave()?;
        b.leave()?;
        for (owner, label) in [(A, "resident_final"), (B, "partner_final")] {
            let mut p = self.player(owner, "_g02-absolute", label)?;
            let fresh = self.persist_own(&mut p, "ready", "reconnect.absolute")?;
            if owner == A {
                self.resolve(
                    "transfer.before",
                    "transfer.observation-gap",
                    &fresh,
                    "transfer.resynchronized",
                )?;
            }
            self.oracle(owner, label)?;
            p.leave()?;
        }
        Ok(())
    }
}
fn url() -> Result<String> {
    let url = std::env::var("EMO_DATABASE_URL")?;
    let cfg: postgres::Config = url.parse()?;
    ensure!(
        !cfg.get_hosts().is_empty()
            && cfg.get_hostaddrs().is_empty()
            && cfg
                .get_hosts()
                .iter()
                .all(|h| matches!(h,postgres::config::Host::Unix(p)if p.is_absolute())),
        "G02 requires a private local PostgreSQL socket"
    );
    Ok(url)
}
pub(super) fn run(pumpkin: &Path, root: &Path, port: NonZeroU16) -> Result<Value> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    let mut db = Store::connect(&url()?)?;
    db.init()?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    for name in ["server", A, B] {
        fs::create_dir(root.join(name))?;
    }
    fs::write(
        root.join("server/pumpkin.toml"),
        CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}")),
    )?;
    fs::write(
        root.join("protocol.md"),
        include_bytes!("../fixture/g02-food-v1.md"),
    )?;
    fs::write(
        root.join("capture-protocol.md"),
        include_bytes!("../fixture/g02-capture-v2.md"),
    )?;
    let branch = format!(
        "g02-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let ea = db
        .acquire(Scope {
            agent_id: A,
            branch_id: &branch,
        })?
        .epoch;
    let eb = db
        .acquire(Scope {
            agent_id: B,
            branch_id: &branch,
        })?
        .epoch;
    let bin = std::env::current_exe()?.with_file_name("emo-minecraft-probe");
    save(
        &root.join("registration.json"),
        &json!({"profile":"private.g02.v2","capture_sha256":digest(&root.join("capture-protocol.md"))?,"clock_domain":crate::lifecycle_clock::domain()?,"protocol":777,"branch":branch,"port":port.get(),"pumpkin_sha256":digest(&pumpkin)?,"actor_binary_sha256":digest(&bin)?,"runner_sha256":digest(&std::env::current_exe()?)?,"actors":[A,B],"choices":"fixed experimental food routine","food":"minecraft:apple","initial_donor_supply":3,"registration_sha256":digest(&root.join("protocol.md"))?,"gap":"withhold resident post-meal and post-transfer samples until their next ordinary login"}),
    )?;
    let server = resource_trial::launch(&pumpkin, &root, "server.log")?;
    let console = Console {
        audit: File::create(root.join("console.log"))?,
    };
    let mut f = Trial {
        root: root.clone(),
        bin,
        server,
        console,
        db,
        branch,
        a_epoch: ea,
        b_epoch: eb,
        port: port.get(),
    };
    wait_log(
        &root.join("server.log"),
        "Server is now running",
        &mut f.server,
    )?;
    let binding = json!({"profile":"private.g02.registration.v1","registration_sha256":digest(&root.join("registration.json"))?});
    for owner in [A, B] {
        f.commit(owner, "study.open", &binding, false)?;
    }
    f.setup()?;
    f.life()?;
    f.server.stop()?;
    let seal = evidence::seal(&root, &f.branch)?;
    let writer = f.db.acquire(Scope {
        agent_id: AUDIT,
        branch_id: &f.branch,
    })?;
    let bytes = serde_json::to_vec(&seal)?;
    f.db.commit(
        writer,
        Commit {
            id: "archive.sealed",
            expected_revision: 0,
            state: &bytes,
            digest: persistence::digest(&bytes),
            inputs: &[],
            messages: &[],
        },
    )?;
    save(&root.join("seal.json"), &seal)?;
    let report = inspect(&root)?;
    save(&root.join("report.json"), &report)?;
    Ok(report)
}
#[path = "g02_archive.rs"]
mod archive;
pub(super) use archive::inspect;
use archive::{count, gap, reconcile, stored};

#[cfg(test)]
mod stream_tests {
    use super::*;
    #[test]
    fn waits_for_newline_before_consuming_a_partial_player_sample() {
        let half: &[u8] = br#"{"stage":"ready","value":"pa"#;
        assert!(completed_stage(half, "ready").unwrap().is_none());
        let full = [half, b"rtial\"}\n", br#"{"stage":"after","value":"new"#].concat();
        assert_eq!(
            completed_stage(&full, "ready").unwrap(),
            Some(json!("partial"))
        );
        assert!(completed_stage(&full, "after").unwrap().is_none());
    }
}
