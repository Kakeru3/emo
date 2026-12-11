//! Researcher's private resource trial. Player children receive only their claimed step and own observations.
use super::*;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
const ACTOR: &str = "ResourcePlayer";
fn db(store: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let o = Command::new(store).args(args).output()?;
    ensure!(
        o.status.success(),
        "store {}: {}",
        args[0],
        String::from_utf8_lossy(&o.stderr)
    );
    Ok(o.stdout)
}
fn rows(path: &Path) -> Result<Vec<Value>> {
    fs::read_to_string(path)?
        .split_inclusive('\n')
        .filter(|l| l.ends_with('\n'))
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}
fn row(child: &mut OwnedChild, path: &Path, kind: &str, id: &str) -> Result<Value> {
    let end = Instant::now() + Duration::from_secs(if kind == "enqueued" { 4 } else { 20 });
    loop {
        let messages = rows(path)?;
        if let Some(denied) = messages
            .iter()
            .filter_map(|r| r.get("rejected"))
            .find(|v| v["intent"]["step_id"] == id)
        {
            eyre::bail!("resource enqueue rejected for {id}: {}", denied["reason"]);
        }
        if let Some(value) = messages.into_iter().find_map(|r| {
            let v = r.get(kind)?;
            let key = if kind == "intent" {
                &v["step_id"]
            } else {
                &v["intent"]["step_id"]
            };
            (key == id).then(|| v.clone())
        }) {
            return Ok(value);
        }
        ensure!(
            child.child.try_wait()?.is_none() && Instant::now() < end,
            "missing {kind} {id} in {}",
            path.display()
        );
        sleep(Duration::from_millis(25));
    }
}
struct TrialResource {
    root: PathBuf,
    store: PathBuf,
    scope: String,
    epoch: String,
    port: u16,
    rev: i64,
}
impl TrialResource {
    fn path(&self, s: &str) -> PathBuf {
        self.root.join(s)
    }
    fn player(&self, mode: &str, tag: &str) -> Result<OwnedChild> {
        let bin = std::env::current_exe()?.with_file_name("emo-minecraft-probe");
        let name = if mode == "fixture-hold" {
            "ResourceSetup"
        } else {
            ACTOR
        };
        let mut command = Command::new(bin);
        command
            .args([mode, &self.port.to_string(), name])
            .current_dir(self.path("player"))
            .env_remove("EMO_DATABASE_URL")
            .env_remove("EMO_TEST_DATABASE_URL")
            .env_remove("EMO_BODY_DATABASE_URL")
            .env("EMO_RESOURCE_SCOPE", &self.scope)
            .env("EMO_RESOURCE_EPOCH", &self.epoch)
            .stdin(Stdio::piped())
            .stdout(File::create(self.path(&format!("{tag}.jsonl")))?)
            .stderr(File::create(self.path(&format!("{tag}.log")))?);
        if mode.starts_with("_resource-") {
            respawn_admission::spawn(
                &mut command,
                ACTOR,
                self.scope.clone(),
                self.epoch.parse()?,
                "step_id",
            )
        } else {
            OwnedChild::spawn(&mut command, false)
        }
    }
    fn commit_intent(&mut self, id: &str, raw: &[u8], expiry: u64) -> Result<()> {
        use persistence::{Commit, Error, Message, Scope, Store, Writer};
        let mut store = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
        let writer = Writer {
            scope: Scope {
                agent_id: ACTOR,
                branch_id: &self.scope,
            },
            epoch: self.epoch.parse()?,
        };
        let digest = persistence::digest(raw);
        let messages = [Message { id, payload: raw }];
        loop {
            ensure!(
                lifecycle_clock::millis()? < expiry,
                "resource proposal expired before commit"
            );
            let commit = Commit {
                id,
                expected_revision: self.rev,
                state: raw,
                digest,
                inputs: &[],
                messages: &messages,
            };
            match store.commit(writer, commit) {
                Ok(revision) => {
                    self.rev = revision;
                    return Ok(());
                }
                // The independently committed Core frame is immutable. Retain
                // its revision and retry only the unpublished local transaction.
                Err(Error::StaleRevision { actual, .. }) if actual > self.rev => self.rev = actual,
                Err(error) => return Err(error.into()),
            }
        }
    }
    fn dispatch(
        &mut self,
        child: &mut OwnedChild,
        tag: &str,
        id: &str,
        interrupt: bool,
    ) -> Result<()> {
        let path = self.path(&format!("{tag}.jsonl"));
        let intent = row(child, &path, "intent", id)?;
        ensure!(
            intent["scope"] == self.scope
                && intent["writer_epoch"] == self.epoch.parse::<u64>()?
                && intent["actor"] == ACTOR
                && intent["body_epoch"] == 1
                && intent["profile"] == "private_resource.v1",
            "wrong player grant"
        );
        let file = self.path(&format!("{id}.intent.json"));
        let raw = serde_json::to_vec(&intent)?;
        fs::write(&file, &raw)?;
        let expiry = intent["expiry_ms"]
            .as_u64()
            .ok_or_else(|| eyre!("missing expiry"))?;
        self.commit_intent(id, &raw, expiry)?;
        let claim = db(&self.store, &["claim", ACTOR, &self.scope, &self.epoch, id])?;
        ensure!(claim == raw, "durable claim bytes differ");
        // Stdin transfers immutable claim bytes. The separate, private
        // authority guards the player's exact local enqueue and ACK.
        let stdin = child
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("stdin absent"))?;
        stdin.write_all(&claim)?;
        writeln!(stdin)?;
        stdin.flush()?;
        let ack = row(child, &path, "enqueued", id)?;
        ensure!(ack["intent"] == intent, "enqueue acknowledgement differs");
        let enqueue_packet = ack["packet"]
            .as_u64()
            .ok_or_else(|| eyre!("missing enqueue watermark"))?;
        if !interrupt {
            let receipt = row(child, &path, "receipt", id)?;
            ensure!(
                receipt["intent"] == intent && receipt["enqueue_packet"] == enqueue_packet,
                "receipt lineage mismatch"
            );
            verify_receipt(&receipt)?;
            let path = self.path(&format!("{id}.receipt.json"));
            fs::write(&path, serde_json::to_vec(&receipt)?)?;
            let source = format!("evidence.{id}");
            db(
                &self.store,
                &[
                    "ingest",
                    ACTOR,
                    &self.scope,
                    &self.epoch,
                    &source,
                    "ordinary.resource",
                    "1",
                    &self.scope,
                    "world.resource",
                    &self.scope,
                    &self.rev.to_string(),
                    path.to_str().ok_or_else(|| eyre!("path"))?,
                ],
            )?;
            db(
                &self.store,
                &[
                    "confirm",
                    ACTOR,
                    &self.scope,
                    &self.epoch,
                    id,
                    path.to_str().ok_or_else(|| eyre!("path"))?,
                ],
            )?;
        } else {
            wait_log(
                &self.path(&format!("{tag}.log")),
                "grid click reached server",
                child,
            )?;
            child.child.kill()?;
            ensure!(
                !child.poll(3)?.success(),
                "injected interruption did not terminate player"
            );
            let newer = String::from_utf8(db(&self.store, &["acquire", ACTOR, &self.scope])?)?;
            let retry = Command::new(&self.store)
                .args(["claim", ACTOR, &self.scope, newer.trim(), id])
                .output()?;
            ensure!(
                !retry.status.success() && retry.stdout.is_empty(),
                "unknown click retransmitted"
            );
        }
        Ok(())
    }
}
pub(super) fn launch(binary: &Path, root: &Path, label: &str) -> Result<OwnedChild> {
    let log = File::create(root.join(label))?;
    OwnedChild::spawn(
        Command::new(binary)
            .current_dir(root.join("server"))
            .env_remove("EMO_DATABASE_URL")
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log),
        true,
    )
}
fn n(v: &Value) -> Result<u64> {
    v.as_u64()
        .ok_or_else(|| eyre!("missing packet or quantity"))
}
fn held(rows: &[Value], name: &str, qty: u64, range: std::ops::RangeInclusive<u64>) -> bool {
    rows.len() == 1
        && rows[0]["item_ref"] == name
        && rows[0]["quantity"] == qty
        && range
            .into_iter()
            .any(|i| rows[0]["slot_id"] == format!("slot.{i}"))
}
fn grid(rows: &[Value]) -> bool {
    rows.len() == 2
        && held(&rows[0..1], "minecraft:oak_planks", 4, 0..=0)
        && held(&rows[1..2], "minecraft:oak_log", 1, 1..=1)
}
fn verify_receipt(receipt: &Value) -> Result<()> {
    let intent = &receipt["intent"];
    let input = &intent["input"];
    let pre = &input["own"];
    let after = &receipt["after"];
    let issued = n(&receipt["enqueue_packet"])?;
    let end = n(&after["sample_packet"])?;
    let post_revision = n(&after["inventory_revision"])?;
    ensure!(
        0 < n(&pre["absolute_inventory_packet"])?
            && n(&pre["absolute_inventory_packet"])? <= n(&pre["inventory_revision"])?
            && n(&pre["inventory_revision"])? <= issued
            && issued < post_revision
            && post_revision <= end
            && 0 < n(&after["absolute_inventory_packet"])?
            && n(&after["absolute_inventory_packet"])? <= post_revision,
        "receipt inventory is stale or incomplete"
    );
    let before = pre["slots"]
        .as_array()
        .ok_or_else(|| eyre!("missing prior stock"))?;
    let stock = after["slots"]
        .as_array()
        .ok_or_else(|| eyre!("missing resulting stock"))?;
    let ok = match intent["step_id"].as_str() {
        Some("break") => {
            let t = &after["trace"];
            let spawn = n(&t["spawn"][0])?;
            let item = n(&t["item_seq"])?;
            let pickup = n(&t["pickup_seq"])?;
            let air = n(&t["air_seq"])?;
            input["material"] == "oak_log"
                && input["target"] == t["target"]
                && t["ambiguous"] == false
                && before.is_empty()
                && held(stock, "minecraft:oak_log", 1, 36..=44)
                && issued < spawn
                && spawn < item
                && item < pickup
                && pickup <= post_revision
                && issued < air
                && air <= end
        }
        Some("grid") => {
            let slot = n(&input["source_slot"])?;
            input["craft_slot"] == 1
                && (36..45).contains(&slot)
                && held(before, "minecraft:oak_log", 1, slot..=slot)
                && grid(stock)
        }
        Some("take") => {
            input["result_slot"] == 0
                && input["quantity"] == 4
                && input["expected"] == "minecraft:oak_planks"
                && grid(before)
                && held(stock, "minecraft:oak_planks", 4, 9..=44)
        }
        _ => false,
    };
    ensure!(
        ok,
        "resource receipt does not demonstrate the issued operation"
    );
    Ok(())
}
/// Read the immutable frame, claimed payload and physical receipt from one
/// read-only database snapshot. Each row belongs to this one dispatcher.
pub(super) fn inspect(scope: &str) -> Result<Value> {
    ensure!(
        scope.starts_with("resources-") && scope.len() < 100,
        "invalid scope"
    );
    let mut conn = postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
    let mut tx = conn.build_transaction().read_only(true).start()?;
    let records=tx.query("SELECT o.revision,o.message_id,f.writer_epoch,f.commit_id,f.state_bytes,o.payload,
                c.claimed_epoch,r.confirmed_epoch,r.evidence,j.payload
             FROM emo_store.outbound_messages o
             JOIN emo_store.core_frames f USING(agent_id,branch_id,revision)
             LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
             LEFT JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
             LEFT JOIN emo_store.input_journal j ON j.agent_id=o.agent_id AND j.branch_id=o.branch_id
                    AND j.record_id='evidence.'||o.message_id
             WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id IN ('break','grid','take') ORDER BY o.revision", &[&ACTOR,&scope])?;
    ensure!(
        !records.is_empty() && records.len() <= 3,
        "no valid resource history"
    );
    let mut steps = Vec::<Value>::new();
    for (i, row) in records.iter().enumerate() {
        let id = ["break", "grid", "take"][i];
        let rev: i64 = row.get(0);
        let epoch: i64 = row.get(2);
        let original: &[u8] = row.get(4);
        let payload: &[u8] = row.get(5);
        let claimed: Option<i64> = row.get(6);
        let confirmed: Option<i64> = row.get(7);
        ensure!(
            rev > 0
                && steps.last().is_none_or(|s| s["revision"]
                    .as_i64()
                    .is_some_and(|previous| previous < rev))
                && row.get::<_, &str>(1) == id
                && row.get::<_, &str>(3) == id
                && original == payload,
            "resource commit and operation differ"
        );
        let intent: Value = serde_json::from_slice(payload)?;
        ensure!(
            intent["profile"] == "private_resource.v1"
                && intent["actor"] == ACTOR
                && intent["writer_epoch"] == epoch
                && intent["scope"] == scope
                && intent["body_epoch"] == 1
                && intent["step_id"] == id
                && intent["session"].as_str().is_some_and(|v| !v.is_empty())
                && intent["expiry_ms"].is_u64(),
            "wrong resource lineage"
        );
        if let Some(previous) = steps.last() {
            ensure!(
                previous["status"] == "CONFIRMED",
                "action followed an unresolved step"
            );
            let prior = &previous["receipt"];
            if id == "take" {
                ensure!(
                    intent["session"] == prior["intent"]["session"]
                        && intent["input"]["own"] == prior["after"],
                    "craft session changed"
                );
            } else {
                ensure!(
                    intent["session"] != prior["intent"]["session"]
                        && intent["input"]["own"]["slots"] == prior["after"]["slots"],
                    "cold log ownership changed"
                );
            }
        }
        let (status, receipt) = match (claimed, confirmed, row.get::<_, Option<&[u8]>>(8)) {
            (None, None, None) => ("PENDING", Value::Null),
            (Some(c), None, None) if c == epoch => ("UNKNOWN", Value::Null),
            (Some(c), Some(r), Some(raw)) if c == epoch && r == epoch => {
                ensure!(
                    row.get::<_, Option<&[u8]>>(9) == Some(raw),
                    "durable receipt differs from ordinary source"
                );
                let receipt: Value = serde_json::from_slice(raw)?;
                ensure!(
                    receipt["intent"] == intent,
                    "receipt belongs to different intent"
                );
                verify_receipt(&receipt)?;
                ("CONFIRMED", receipt)
            }
            _ => eyre::bail!("invalid dispatch epoch or receipt"),
        };
        steps.push(json!({"step":id,"status":status,"revision":rev,"writer_epoch":epoch,"source":intent,"receipt":receipt}));
    }
    tx.commit()?;
    Ok(json!({"scope":scope,"steps":steps}))
}
pub(super) fn run(
    pumpkin: &Path,
    store: &Path,
    root: &Path,
    port: NonZeroU16,
    interrupt: bool,
) -> Result<()> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    let store = fs::canonicalize(store)?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    fs::create_dir(root.join("server"))?;
    fs::create_dir(root.join("player"))?;
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let scope = format!(
        "resources-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    db(&store, &["init"])?;
    let epoch = String::from_utf8(db(&store, &["acquire", ACTOR, &scope])?)?
        .trim()
        .to_string();
    let mut f = TrialResource {
        root: root.clone(),
        store,
        scope,
        epoch,
        port: port.get(),
        rev: 0,
    };
    fs::write(f.path("scope.txt"), &f.scope)?;
    let mut hashes = File::create(f.path("binaries.sha256"))?;
    for bin in [
        &pumpkin,
        &f.store,
        &std::env::current_exe()?,
        &std::env::current_exe()?.with_file_name("emo-minecraft-probe"),
    ] {
        writeln!(hashes, "{}  {}", digest(bin)?, bin.display())?;
    }
    let mut server = launch(&pumpkin, &root, "server.log")?;
    let log = f.path("server.log");
    wait_log(&log, "Server is now running", &mut server)?;
    let mut con = Console {
        audit: File::create(f.path("commands"))?,
    };
    let mut command =
        |s: &mut OwnedChild, cmd: &str| con.send(s.child.stdin.as_mut().unwrap(), cmd);
    command(
        &mut server,
        "execute in minecraft:overworld run forceload add 0 0",
    )?;
    let mut setup = f.player("fixture-hold", "setup")?;
    wait_log(&f.path("setup.log"), "gateway spawned", &mut setup)?;
    wait_log(&log, "ResourceSetup joined the game", &mut server)?;
    command(&mut server, "tp ResourceSetup 8.5 70 5.5")?;
    sleep(Duration::from_secs(2));
    command(
        &mut server,
        "execute in minecraft:overworld run fill 1 199 1 15 199 15 glowstone",
    )?;
    wait_log(&log, "Successfully filled", &mut server)?;
    command(
        &mut server,
        "execute in minecraft:overworld run setblock 8 200 5 oak_log",
    )?;
    wait_log(&log, "Changed the block at 8, 200, 5", &mut server)?;
    command(
        &mut server,
        "execute in minecraft:overworld run setworldspawn 8 200 5",
    )?;
    command(&mut server, "gamerule minecraft:respawn_radius 0")?;
    command(
        &mut server,
        "execute in minecraft:overworld if block 8 199 5 minecraft:glowstone run say RSC_FLOOR",
    )?;
    wait_log(&log, "[Server] RSC_FLOOR", &mut server)?;
    command(
        &mut server,
        "execute in minecraft:overworld if block 8 200 5 minecraft:oak_log run say RSC_BEFORE_LOG",
    )?;
    wait_log(&log, "[Server] RSC_BEFORE_LOG", &mut server)?;
    // This setup observer holds no resources or dispatcher grant.
    drop(setup);
    // Start the ordinary player from a fully saved and reloaded platform.
    server.stop()?;
    server = launch(&pumpkin, &root, "trial-server.log")?;
    let log = f.path("trial-server.log");
    wait_log(&log, "Server is now running", &mut server)?;
    let mut miner = f.player("_resource-break", "mine")?;
    f.dispatch(&mut miner, "mine", "break", false)?;
    miner.finish(8)?;
    command(
        &mut server,
        "execute in minecraft:overworld if block 8 200 5 minecraft:air run say RSC_AFTER_AIR",
    )?;
    wait_log(&log, "[Server] RSC_AFTER_AIR", &mut server)?;
    let mut crafter = f.player(
        if interrupt {
            "_resource-interrupt"
        } else {
            "_resource-craft"
        },
        "craft",
    )?;
    f.dispatch(&mut crafter, "craft", "grid", interrupt)?;
    if !interrupt {
        f.dispatch(&mut crafter, "craft", "take", false)?;
        crafter.finish(8)?;
    }
    server.stop()?;
    let mut cold = launch(&pumpkin, &root, "cold-server.log")?;
    wait_log(
        &f.path("cold-server.log"),
        "Server is now running",
        &mut cold,
    )?;
    let mut reader = f.player("_inventory", "cold")?;
    wait_log(&f.path("cold.log"), "gateway spawned", &mut reader)?;
    if !interrupt {
        command(&mut cold, "clear ResourcePlayer minecraft:oak_planks 0")?;
        wait_log(
            &f.path("cold-server.log"),
            "Found 4 matching item(s) on player ResourcePlayer",
            &mut cold,
        )?;
    }
    reader.finish(10)?;
    cold.stop()?;
    let observed = rows(&f.path("cold.jsonl"))?
        .pop()
        .ok_or_else(|| eyre!("no cold reader"))?;
    if !interrupt {
        let occupied = observed["inventory"]["occupied"]
            .as_array()
            .ok_or_else(|| eyre!("unknown cold inventory"))?;
        ensure!(
            occupied.len() == 1
                && occupied[0]["item_ref"] == "minecraft:oak_planks"
                && occupied[0]["quantity"] == 4,
            "unexpected cold inventory"
        );
    }
    let report = json!({"profile":"private_resource.v1","scope":f.scope,"interrupted":interrupt,"cold":observed,"history":inspect(&f.scope)?});
    fs::write(f.path("report.json"), serde_json::to_vec_pretty(&report)?)?;
    println!("{report}");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires disposable local PostgreSQL and Linux procfs"]
    fn resource_admission_preserves_same_branch_state_and_the_next_intent() -> Result<()> {
        use persistence::{Commit, EnqueueAuthority, Scope, Store};
        let url = std::env::var("EMO_TEST_DATABASE_URL")?;
        let mut db = Store::connect(&url)?;
        db.init()?;
        let branch = format!(
            "resources-test-{}",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        );
        let writer = db.acquire(Scope {
            agent_id: ACTOR,
            branch_id: &branch,
        })?;
        let mut trial = TrialResource {
            root: PathBuf::new(),
            store: PathBuf::new(),
            scope: branch.clone(),
            epoch: writer.epoch.to_string(),
            port: 1,
            rev: 0,
        };
        let mut authority = EnqueueAuthority::connect(&url, std::process::id())?;
        let mine = br#"{"step_id":"break"}"#;
        let grid = br#"{"step_id":"grid"}"#;
        trial.commit_intent("break", mine, u64::MAX)?;
        let claimed = db.claim(writer, "break")?;
        let gate = authority.begin(writer, "break", &claimed)?;
        let state = b"body still running";
        ensure!(
            db.commit(
                writer,
                Commit {
                    id: "body.tick",
                    expected_revision: 1,
                    state,
                    digest: persistence::digest(state),
                    inputs: &[],
                    messages: &[]
                }
            )? == 2,
            "same-branch Core progress"
        );
        gate.close()?;
        trial.commit_intent("grid", grid, u64::MAX)?;
        ensure!(
            trial.rev == 3 && db.frame(writer.scope, Some(2))?.unwrap().state == state,
            "independent revision lost"
        );
        let claim = db.claim(writer, "grid")?;
        db.acquire(writer.scope)?;
        ensure!(
            authority.begin(writer, "grid", &claim).is_err(),
            "old grid admitted after takeover"
        );
        Ok(())
    }

    #[test]
    fn credited_log_requires_fresh_air_identified_drop_own_pickup_and_stock() {
        let mut receipt = json!({"intent":{"step_id":"break","input":{"material":"oak_log","target":[8,201,6],"own":{
            "absolute_inventory_packet":25,"inventory_revision":31,"slots":[]}}},"enqueue_packet":190,"after":{
            "sample_packet":300,"absolute_inventory_packet":25,"inventory_revision":274,
            "slots":[{"slot_id":"slot.36","item_ref":"minecraft:oak_log","quantity":1}],
            "trace":{"target":[8,201,6],"air_seq":266,"spawn":[257,17],"item_seq":258,"pickup_seq":271,"ambiguous":false}}});
        verify_receipt(&receipt).unwrap();
        for (field, value) in [
            ("air_seq", json!(190)),
            ("item_seq", json!(257)),
            ("pickup_seq", json!(290)),
            ("ambiguous", json!(true)),
            ("target", json!([1, 2, 3])),
        ] {
            let mut stale = receipt.clone();
            stale["after"]["trace"][field] = value;
            assert!(verify_receipt(&stale).is_err());
        }
        receipt["after"]["slots"][0]["quantity"] = json!(2);
        assert!(verify_receipt(&receipt).is_err());
    }
}
