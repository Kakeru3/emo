//! Isolated ordinary-player actions. This controller alone owns the server console and store.
use super::*;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

const ACTOR: &str = "ActPlayer";
const RECEIVER: &str = "ReceivePlayer";

struct Fixture {
    client: PathBuf,
    root: PathBuf,
    port: u16,
    store: PathBuf,
    branch: String,
    epoch: String,
    revision: u64,
}

fn lines(path: &Path) -> Result<Vec<Value>> {
    fs::read_to_string(path)?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}
fn quantity(inv: &Value, kind: &str) -> Result<u64> {
    inv["occupied"]
        .as_array()
        .ok_or_else(|| eyre!("missing occupied slots in {inv}"))?
        .iter()
        .filter(|s| {
            s["item_ref"]
                .as_str()
                .is_some_and(|name| name.trim_start_matches("minecraft:") == kind)
        })
        .try_fold(0u64, |n, x| {
            x["quantity"]
                .as_u64()
                .and_then(|v| n.checked_add(v))
                .ok_or_else(|| eyre!("bad count"))
        })
}

fn pickup_delta(receiver: &Value) -> Result<bool> {
    let before = receiver["before"]["revision"]
        .as_u64()
        .ok_or_else(|| eyre!("missing before revision"))?;
    let after = receiver["after"]["revision"]
        .as_u64()
        .ok_or_else(|| eyre!("missing after revision"))?;
    let events = receiver["after"]["own_events"]
        .as_array()
        .ok_or_else(|| eyre!("missing pickup evidence"))?;
    Ok(after > before
        && events.iter().any(|e| {
            e["kind"] == "own_item_pickup"
                && e["amount"] == 1
                && e["client_packet_seq"]
                    .as_u64()
                    .is_some_and(|seq| seq > before && seq <= after)
        }))
}
impl Fixture {
    fn path(&self, id: &str, ext: &str) -> PathBuf {
        self.root.join(format!("{id}.{ext}"))
    }
    fn client(&self, mode: &str, account: &str, id: &str) -> Result<OwnedChild> {
        OwnedChild::spawn(
            Command::new(&self.client)
                .args([mode, &self.port.to_string(), account])
                .env("EMO_ACTION_ID", id)
                .env("EMO_ACTION_BRANCH", &self.branch)
                .env("EMO_ACTION_WRITER_EPOCH", &self.epoch)
                .env_remove("EMO_DATABASE_URL")
                .current_dir(self.root.join("agents").join(account))
                .stdin(Stdio::piped())
                .stdout(File::create(self.path(id, "jsonl"))?)
                .stderr(File::create(self.path(id, "log"))?),
            false,
        )
    }
    fn db(&self, args: &[&str]) -> Result<Vec<u8>> {
        let result = Command::new(&self.store).args(args).output()?;
        ensure!(
            result.status.success(),
            "store {}: {}",
            args[0],
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(result.stdout)
    }
    fn outbox(&self, id: &str, status: &str) -> Result<String> {
        let value = String::from_utf8(self.db(&["outbox", ACTOR, &self.branch, id])?)?;
        ensure!(
            value
                .trim_end()
                .split('\t')
                .eq([id, &self.revision.to_string(), &self.epoch, status]),
            "outbox status: {value}"
        );
        Ok(value.trim_end().into())
    }
    fn dispatch(&mut self, mode: &str, id: &str, lost: bool) -> Result<Value> {
        let mut child = self.client(mode, ACTOR, id)?;
        let path = self.path(id, "jsonl");
        wait_log(&path, "\"proposed\":", &mut child)?;
        let proposed = lines(&path)?
            .first()
            .ok_or_else(|| eyre!("missing proposal"))?["proposed"]
            .clone();
        ensure!(
            proposed["fixture"] == self.branch
                && proposed["action_id"] == id
                && proposed["actor"] == ACTOR
                && proposed["step_id"] == format!("step.{id}")
                && proposed["writer_epoch"].as_u64() == Some(self.epoch.parse()?)
                && proposed["embodiment_epoch"] == 1,
            "action scope mismatch"
        );
        if mode == "_place" {
            ensure!(
                proposed["target"]["expected_placed_at"] == json!([8, 201, 7])
                    && proposed["verb"] == "place_one_on_visible_face",
                "outside fixture"
            );
        } else {
            ensure!(proposed["verb"] == "drop_one", "unexpected verb");
        }
        let message = self.path(id, "intent.json");
        let state = self.path(id, "state.json");
        let expected = self.revision.to_string();
        self.revision += 1;
        fs::write(&message, serde_json::to_vec(&proposed)?)?;
        fs::write(
            &state,
            serde_json::to_vec(
                &json!({"fixture":self.branch,"revision":self.revision,"writer_epoch":self.epoch,"intent":proposed}),
            )?,
        )?;
        let msg = format!("{id}={}", message.display());
        let committed = String::from_utf8(self.db(&[
            "commit",
            ACTOR,
            &self.branch,
            &self.epoch,
            &expected,
            id,
            state.to_str().unwrap(),
            &digest(&state)?,
            "--message",
            &msg,
        ])?)?;
        ensure!(
            committed.trim() == self.revision.to_string(),
            "unexpected commit revision"
        );
        let pending = self.outbox(id, "PENDING")?;
        let claim = self.db(&["claim", ACTOR, &self.branch, &self.epoch, id])?;
        ensure!(claim == fs::read(message)?, "claim payload mismatch");
        let unknown = self.outbox(id, "UNKNOWN")?;
        let stdin = child
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("no action input"))?;
        stdin.write_all(&claim)?;
        writeln!(stdin)?;
        stdin.flush()?;
        wait_log(
            &self.path(id, "log"),
            "ordinary action dispatched once",
            &mut child,
        )?;
        if lost {
            let _ = child.poll(10)?;
            let retry = Command::new(&self.store)
                .args(["claim", ACTOR, &self.branch, &self.epoch, id])
                .output()?;
            ensure!(
                !retry.status.success() && retry.stdout.is_empty(),
                "unknown claim resent"
            );
            let receipt = self.receipt(id, None)?;
            fs::write(self.path(id, "receipt.json"), serde_json::to_vec(&receipt)?)?;
            return Ok(
                json!({"action_id":id,"pending":pending,"claimed":unknown,"retry_refused":true,"final":self.outbox(id,"UNKNOWN")?,"receipt":receipt}),
            );
        }
        child.finish(25)?;
        let result = lines(&path)?
            .pop()
            .ok_or_else(|| eyre!("missing action sample"))?;
        Ok(json!({"action_id":id,"pending":pending,"claimed":unknown,"sample":result}))
    }
    fn receipt(&self, id: &str, evidence_id: Option<&str>) -> Result<Value> {
        let refs: Vec<&str> = evidence_id.into_iter().collect();
        let reconciled = !refs.is_empty();
        Ok(json!({
            "profile":"private_world_receipt.v1","action_id":id,"step_id":format!("step.{id}"),
            "fixture":self.branch,"writer_epoch":self.epoch.parse::<u64>()?,"embodiment_epoch":1,
            "status":if reconciled{"succeeded"}else{"unknown"}, "evidence_event_ids":refs,
            "resources_reconciled":reconciled,"failure_reason":(!reconciled).then_some("connection_lost_before_confirmation")
        }))
    }
    fn confirm(&self, id: &str, evidence: &Value) -> Result<Value> {
        // Only the reconciled receipt crosses into the actor's Store. The
        // server oracle and the other account's stock stay with the auditor.
        let evidence_id = format!("{}.{}.evidence", self.branch, id);
        let mut file = File::create(self.path(id, "evidence.json"))?;
        serde_json::to_writer(
            &mut file,
            &json!({"record_id":evidence_id,"audit":evidence}),
        )?;
        file.sync_all()?;
        File::open(&self.root)?.sync_all()?;
        let receipt = self.receipt(id, Some(&evidence_id))?;
        let path = self.path(id, "receipt.json");
        fs::write(&path, serde_json::to_vec(&receipt)?)?;
        self.db(&[
            "confirm",
            ACTOR,
            &self.branch,
            &self.epoch,
            id,
            path.to_str().ok_or_else(|| eyre!("UTF-8 path required"))?,
        ])?;
        Ok(json!({"outbox":self.outbox(id,"CONFIRMED")?,"receipt":receipt}))
    }
    fn reobserve(
        &self,
        account: &str,
        id: &str,
        mut audit: impl FnMut() -> Result<()>,
    ) -> Result<Value> {
        let mut child = self.client("_inventory", account, id)?;
        wait_log(&self.path(id, "log"), "gateway spawned", &mut child)?;
        audit()?;
        child.finish(20)?;
        lines(&self.path(id, "jsonl"))?
            .pop()
            .ok_or_else(|| eyre!("missing snapshot"))
    }
}

pub(super) fn run(pumpkin: &Path, store: &Path, root: &Path, port: NonZeroU16) -> Result<()> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    let store = fs::canonicalize(store)?;
    let client = std::env::current_exe()?.with_file_name("emo-minecraft-probe");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root)
        .wrap_err("fresh experiment directory required")?;
    let root = fs::canonicalize(root)?;
    let work = root.join("server");
    fs::create_dir(&work)?;
    for actor in [ACTOR, RECEIVER] {
        fs::create_dir_all(root.join("agents").join(actor))?;
    }
    let config = CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"));
    fs::write(work.join("pumpkin.toml"), config)?;
    let mut hashes = File::create(root.join("binaries.sha256"))?;
    for binary in [&pumpkin, &client, &store, &std::env::current_exe()?] {
        writeln!(hashes, "{}  {}", digest(binary)?, binary.display())?;
    }
    let branch = format!(
        "world-actions-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let mut f = Fixture {
        client,
        store,
        root: root.clone(),
        port: port.get(),
        branch,
        epoch: String::new(),
        revision: 0,
    };
    f.db(&["init"])?;
    f.epoch = String::from_utf8(f.db(&["acquire", ACTOR, &f.branch])?)?
        .trim()
        .into();
    fs::write(
        root.join("scope.txt"),
        format!("{ACTOR} {} {}\n", f.branch, f.epoch),
    )?;
    let serverlog = root.join("server.log");
    let log = File::create(&serverlog)?;
    let mut server = OwnedChild::spawn(
        Command::new(&pumpkin)
            .env_remove("EMO_DATABASE_URL")
            .current_dir(&work)
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log),
        true,
    )?;
    let mut c = Console {
        audit: File::create(root.join("commands"))?,
    };
    wait_log(&serverlog, "Server is now running", &mut server)?;
    let mut command =
        |server: &mut OwnedChild, cmd: &str| c.send(server.child.stdin.as_mut().unwrap(), cmd);
    command(
        &mut server,
        "execute in minecraft:overworld run forceload add 0 0",
    )?;
    let mut a = f.client("fixture-hold", ACTOR, "setup-actor")?;
    let mut b = f.client("fixture-hold", RECEIVER, "setup-receiver")?;
    wait_log(&f.path("setup-actor", "log"), "gateway spawned", &mut a)?;
    wait_log(&f.path("setup-receiver", "log"), "gateway spawned", &mut b)?;
    command(&mut server, "tp ActPlayer 8.5 205 5.5")?;
    command(&mut server, "tp ReceivePlayer 6.5 205 5.5")?;
    sleep(Duration::from_secs(4));
    for cmd in [
        "execute at ActPlayer run fill 1 199 1 15 199 15 stone",
        "execute at ActPlayer run fill 5 200 3 5 202 7 stone",
        "execute at ActPlayer run setblock 8 201 8 glowstone",
        "tp ActPlayer 8.5 200 5.5",
        "tp ReceivePlayer 6.5 200 5.5",
        "give ActPlayer stone 3",
        "give ActPlayer apple 3",
    ] {
        command(&mut server, cmd)?;
    }
    for msg in [
        "Gave 3 [Stone] to ActPlayer",
        "Gave 3 [Apple] to ActPlayer",
        "Changed the block at 8, 201, 8",
    ] {
        wait_log(&serverlog, msg, &mut server)?;
    }
    a.finish(30)?;
    b.finish(30)?;
    // A researcher-controlled negative case. Mask sight before target
    // selection. The ordinary process must exit before proposing any action.
    let mut blind = f.client("_place", ACTOR, "blind-placement")?;
    wait_log(
        &f.path("blind-placement", "log"),
        "gateway spawned",
        &mut blind,
    )?;
    command(
        &mut server,
        "effect give ActPlayer minecraft:blindness 60 0 true",
    )?;
    wait_log(
        &serverlog,
        "Applied effect Blindness to ActPlayer",
        &mut server,
    )?;
    ensure!(
        !blind.poll(15)?.success(),
        "blinded placement process succeeded"
    );
    let refusal = fs::read_to_string(f.path("blind-placement", "log"))?;
    ensure!(
        refusal.contains("missing sight snapshot")
            && !refusal.contains("ordinary action dispatched")
            && fs::metadata(f.path("blind-placement", "jsonl"))?.len() == 0,
        "blinded actor proposed or dispatched"
    );
    f.reobserve(ACTOR, "clear-blindness", || {
        command(&mut server, "effect clear ActPlayer minecraft:blindness")
    })?;
    let oracle = |block: &str, marker: &str| {
        format!(
            "execute in minecraft:overworld if block 8 201 7 minecraft:{block} run say {marker}"
        )
    };
    command(&mut server, &oracle("air", "OA_BEFORE_AIR"))?;
    wait_log(&serverlog, "[Server] OA_BEFORE_AIR", &mut server)?;
    let mut place = f.dispatch("_place", "place-1", false)?;
    command(&mut server, &oracle("stone", "OA_AFTER_STONE"))?;
    wait_log(&serverlog, "[Server] OA_AFTER_STONE", &mut server)?;
    let actor_after = f.reobserve(ACTOR, "placed-actor-inventory", || {
        command(&mut server, "clear ActPlayer minecraft:stone 0")
    })?;
    wait_log(
        &serverlog,
        "Found 2 matching item(s) on player ActPlayer",
        &mut server,
    )?;
    ensure!(
        quantity(&place["sample"]["before"], "stone")? == 3
            && quantity(&actor_after["inventory"], "stone")? == 2,
        "placement inventory mismatch"
    );
    place["reconnected_actor"] = actor_after;
    place["server_oracle"] = json!(["OA_BEFORE_AIR", "OA_AFTER_STONE"]);
    place["final"] = json!(f.confirm("place-1", &place)?);
    let mut witness = f.client("_receiver", RECEIVER, "receiver-transfer")?;
    wait_log(
        &f.path("receiver-transfer", "jsonl"),
        "\"receiver_ready\":true",
        &mut witness,
    )?;
    let mut transfer = f.dispatch("_drop", "drop-1", false)?;
    witness.finish(25)?;
    let receiver = lines(&f.path("receiver-transfer", "jsonl"))?
        .pop()
        .ok_or_else(|| eyre!("missing receiver observation"))?;
    let actor_after = f.reobserve(ACTOR, "drop-actor-inventory", || {
        command(&mut server, "clear ActPlayer minecraft:apple 0")
    })?;
    let recipient_after = f.reobserve(RECEIVER, "drop-receiver-inventory", || {
        command(&mut server, "clear ReceivePlayer minecraft:apple 0")
    })?;
    wait_log(
        &serverlog,
        "Found 1 matching item(s) on player ReceivePlayer",
        &mut server,
    )?;
    ensure!(
        quantity(&transfer["sample"]["before"], "apple")? == 3
            && quantity(&actor_after["inventory"], "apple")? == 2
            && quantity(&receiver["before"], "apple")? == 0
            && quantity(&receiver["after"], "apple")? == 1
            && quantity(&recipient_after["inventory"], "apple")? == 1
            && pickup_delta(&receiver)?,
        "transfer inventory mismatch"
    );
    transfer["receiver"] = receiver;
    transfer["reconnected_receiver"] = recipient_after;
    transfer["server_oracle"] = json!("Found 1 matching item(s) on player ReceivePlayer");
    transfer["reconnected_actor"] = actor_after;
    transfer["final"] = json!(f.confirm("drop-1", &transfer)?);
    let lost = f.dispatch("_drop-lost", "drop-2", true)?;
    let reconnect = f.reobserve(ACTOR, "lost-actor-inventory", || Ok(()))?;
    ensure!(
        f.outbox("drop-2", "UNKNOWN")?.ends_with("UNKNOWN"),
        "lost outcome changed"
    );
    server.stop()?;
    let report = json!({"profile":"private_world_actions.v1","blinded_placement_prevented":true,"scope":f.branch,"port":port,"place":place,"transfer":transfer,"disconnect":lost,"post_disconnect_observation":reconnect});
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_needs_pickup_from_the_current_observation_interval() {
        let mut account = json!({"before":{"revision":12},"after":{"revision":15,"own_events":[{"kind":"own_item_pickup","amount":1,"client_packet_seq":14}]}});
        assert!(pickup_delta(&account).unwrap());
        for seq in [11, 12, 16] {
            account["after"]["own_events"][0]["client_packet_seq"] = json!(seq);
            assert!(!pickup_delta(&account).unwrap());
        }
        account["after"]["own_events"][0] =
            json!({"kind":"own_hurt_animation","amount":1,"client_packet_seq":14});
        assert!(!pickup_delta(&account).unwrap());
    }
}
