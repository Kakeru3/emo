//! Operator owns the fresh private fixture and database. Only bounded own-player
//! records enter this resident's stream. Server logs and settings stay here.
use super::*;
use emo_minecraft_probe::hud::arm::Arm;
use emo_minecraft_probe::hud::{self, ACTOR, Hud, OP, PROFILE, hash};
use persistence::{Commit, Delivery, Message, Scope, Source, Store, Writer};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
fn scope(branch: &str) -> Result<Scope<'_>> {
    ensure!(
        branch.starts_with("hudmeal-")
            && branch.len() < 96
            && branch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid N8 scope"
    );
    Ok(Scope {
        agent_id: ACTOR,
        branch_id: branch,
    })
}
fn b(value: &Value) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(value)?)
}
fn sample(v: &Value) -> Result<Hud> {
    Ok(serde_json::from_value(v.clone())?)
}
fn intent(writer: Writer, h: &Hud) -> Result<Value> {
    Ok(
        json!({"format":"hud.use.v1","actor":ACTOR,"scope":writer.scope.branch_id,"writer_epoch":writer.epoch,
    "id":OP,"session":h.session,"generation":h.generation,"from":"hud.pre","pre_sha256":hash(&b(&json!(h))?),"expiry_ms":h.stamp_ms.checked_add(4000).ok_or_else(||eyre!("clock overflow"))?}),
    )
}
fn state1(writer: Writer, pre: &Hud) -> Result<(Value, Option<Value>)> {
    let choice = hud::decision(pre, false)?;
    let selected = choice["choice"]["selected"] == "meal";
    let authorized = match Arm::scope(writer.scope.branch_id) {
        Some(arm) => {
            arm.permits_use()
                && arm
                    .origin_failure(pre, writer.scope.branch_id, writer.epoch)
                    .is_none()
        }
        None => pre.transfer.is_none(),
    };
    let op = (selected && authorized)
        .then(|| intent(writer, pre))
        .transpose()?;
    Ok((
        json!({"version":"hud.resident.v1","scope":writer.scope.branch_id,"revision":1,"input":"hud.pre","hud":pre,"decision":choice,
      "profile_sha256":hash(PROFILE.as_bytes()),"decision_id":"choice.1","eligibility":pre.eligibility(),"initial_use":if op.is_some(){"SELECTED"}else{"PRECONDITION_DENIED"},"intent":op,"credit":hud::credits(),"elapsed_ms":0}),
        op,
    ))
}
pub(super) fn check_ordinary_packet(
    pre: &Hud,
    operation: &Value,
    physical: &Value,
) -> Result<(Hud, u64)> {
    use azalea::{
        buf::{AzBuf, Ctx},
        protocol::packets::game::{ServerboundUseItem, s_interact::InteractionHand},
    };
    let e = sample(&physical["own_at_enqueue"])?;
    let stamp = physical["enqueue_ms"]
        .as_u64()
        .ok_or_else(|| eyre!("missing enqueue clock"))?;
    ensure!(
        *operation == physical["operation"]
            && physical["actor"] == ACTOR
            && physical["kind"] == "ordinary.use_item_air"
            && physical["hand"] == "main"
            && physical["protocol"] == 777
            && physical["outgoing_ordinal"] == 1
            && pre.eligibility() == "eligible"
            && e.eligibility() == "eligible"
            && pre.same_body(&e)
            && pre.food() == e.food()
            && pre.main == e.main
            && pre.offhand == e.offhand
            && pre.stamp_ms <= e.stamp_ms
            && e.stamp_ms <= stamp
            && stamp < operation["expiry_ms"].as_u64().unwrap()
            && e.watermark >= pre.watermark
            && physical["downlink_lower_bound"] == e.watermark,
        "wrong scoped physical use"
    );
    let packet: Vec<u8> = serde_json::from_value(physical["packet_body"].clone())?;
    let mut bytes = Vec::new();
    ServerboundUseItem {
        hand: InteractionHand::MainHand,
        seq: serde_json::from_value(physical["sequence"].clone())?,
        x_rot: serde_json::from_value(physical["x_rot"].clone())?,
        y_rot: serde_json::from_value(physical["y_rot"].clone())?,
    }
    .azalea_write(Ctx::default(), &mut bytes)?;
    ensure!(packet == bytes, "outgoing packet bytes disagree");
    Ok((e, stamp))
}
fn state2(writer: Writer, pre: &Hud, physical: &Value, post: &Hud) -> Result<Value> {
    let (e, stamp) = check_ordinary_packet(pre, &intent(writer, pre)?, physical)?;
    ensure!(post.stamp_ms >= stamp, "non-monotonic sample");
    let fresh = post.fresh_after(&e);
    let mut current = post.clone();
    if !fresh {
        current.hud = None;
    }
    let decision = hud::decision(&current, true)?;
    let status = if fresh {
        "fresh_absolute"
    } else if post.eligibility() == "known_dead" {
        "known_dead"
    } else {
        "missing_or_conflicting"
    };
    Ok(
        json!({"version":"hud.resident.v1","scope":writer.scope.branch_id,"revision":2,"decision_id":"choice.2","input":"hud.post","physical_input":"use.local","input_sha256":hash(&b(&json!(post))?),
        "observed":post,"status":status,"fresh_change":fresh && post.food_changed.is_some_and(|p|p>e.watermark),"decision":decision,
        "elapsed_ms":post.stamp_ms-pre.stamp_ms,"original":OP,"operation_status":"UNKNOWN","credit":hud::credits(),
        "comparison":if fresh {hud::comparisons(post,pre.food())?}else{Value::Null}}),
    )
}
fn state3(writer: Writer, old: &Hud, cold: &Hud) -> Result<Value> {
    ensure!(
        old.session != cold.session && old.actor == cold.actor && cold.actor == ACTOR,
        "cold read requires a new own login"
    );
    Ok(
        json!({"version":"hud.resident.v1","scope":writer.scope.branch_id,"revision":3,"input":"hud.cold","observed":cold,"nutrition":cold.food(),"previous_decision":"choice.2","original":OP,
        "operation_status":"UNKNOWN","credit":hud::credits(),"elapsed_ms_applied":0,"cross_login_packet_comparison":false}),
    )
}
fn save(db: &mut Store, w: Writer, id: &str, raw: &Value, session: &str, seq: i64) -> Result<()> {
    db.ingest(
        w,
        id,
        Source {
            world_id: w.scope.branch_id,
            world_epoch: 1,
            world_boot_id: session,
            source_id: id,
            source_boot_id: session,
            source_seq: seq,
        },
        &b(raw)?,
    )?;
    Ok(())
}
fn publish(
    db: &mut Store,
    w: Writer,
    state: &Value,
    ids: &[&str],
    op: Option<&Value>,
) -> Result<()> {
    let bytes = b(state)?;
    let rev = state["revision"]
        .as_i64()
        .ok_or_else(|| eyre!("missing revision"))?;
    let payload = op.map(b).transpose()?;
    let messages = payload
        .as_ref()
        .map(|p| Message { id: OP, payload: p })
        .into_iter()
        .collect::<Vec<_>>();
    db.commit(
        w,
        Commit {
            id: &format!("resident.{rev}"),
            expected_revision: rev - 1,
            state: &bytes,
            digest: persistence::digest(&bytes),
            inputs: ids,
            messages: &messages,
        },
    )?;
    Ok(())
}
fn verify_frame(
    f: &persistence::Frame,
    expected: &Value,
    ids: &[&str],
    messages: &[&str],
) -> Result<()> {
    ensure!(
        f.state == b(expected)?
            && f.revision == expected["revision"].as_i64().unwrap_or(-1)
            && f.inputs == ids
            && f.message_ids == messages
            && f.commit_id == format!("resident.{}", f.revision),
        "durable frame/source disagreement"
    );
    Ok(())
}
pub(super) fn inspect(branch: &str) -> Result<Value> {
    let url = std::env::var("EMO_DATABASE_URL")?;
    let mut db = Store::connect(&url)?;
    let s = scope(branch)?;
    let f = db
        .frame(s, Some(1))?
        .ok_or_else(|| eyre!("no resident choice"))?;
    let w = Writer {
        scope: s,
        epoch: f.writer_epoch,
    };
    let mut origin = postgres::Client::connect(&url, postgres::NoTls)?;
    origin.batch_execute("SET default_transaction_read_only TO on")?;
    let mut read = |db: &mut Store, id: &str| -> Result<Value> {
        let raw = db
            .input(s, id)?
            .ok_or_else(|| eyre!("missing input {id}"))?;
        let v: Value = serde_json::from_slice(&raw)?;
        let (session, ordinal) = if id == "use.local" {
            (&v["own_at_enqueue"]["session"], &v["outgoing_ordinal"])
        } else {
            (&v["session"], &v["watermark"])
        };
        let row=origin.query_one("SELECT world_id, world_epoch, world_boot_id, source_id, source_boot_id, source_seq FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3",&[&ACTOR,&branch,&id])?;
        ensure!(
            row.get::<_, &str>(0) == branch
                && row.get::<_, i64>(1) == 1
                && session == row.get::<_, &str>(2)
                && id == row.get::<_, &str>(3)
                && session == row.get::<_, &str>(4)
                && ordinal == row.get::<_, i64>(5)
                && b(&v)? == raw,
            "input source envelope disagrees with original bytes"
        );
        Ok(v)
    };
    let pre = sample(&read(&mut db, "hud.pre")?)?;
    let (first, op) = state1(w, &pre)?;
    verify_frame(
        &f,
        &first,
        &["hud.pre"],
        if op.is_some() { &[OP] } else { &[] },
    )?;
    let out = db.outbox(s, None)?;
    let mut frames =
        vec![json!({"sha256":hash(&f.state),"state":serde_json::from_slice::<Value>(&f.state)?})];
    let operation = if let Some(op) = op {
        let [m] = out.as_slice() else {
            bail!("expected one use")
        };
        ensure!(
            m.id == OP && m.revision == 1 && m.committed_epoch == w.epoch && m.evidence.is_none(),
            "changed scoped operation"
        );
        let mut conn = postgres::Client::connect(&url, postgres::NoTls)?;
        let row=conn.query_one("SELECT o.payload,c.claimed_epoch FROM emo_store.outbound_messages o LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id) WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",&[&ACTOR,&branch,&OP])?;
        ensure!(
            row.get::<_, &[u8]>(0) == b(&op)?,
            "persisted payload changed"
        );
        let status = match (m.delivery, row.get::<_, Option<i64>>(1)) {
            (Delivery::Unknown, Some(ep)) if ep == w.epoch => "UNKNOWN",
            (Delivery::Pending, None) => "PENDING",
            _ => bail!("unexpected use delivery"),
        };
        if let Some(f2) = db.frame(s, Some(2))? {
            let physical = read(&mut db, "use.local")?;
            let post = sample(&read(&mut db, "hud.post")?)?;
            ensure!(
                status == "UNKNOWN",
                "ordinary classified source lacks open claim"
            );
            let next = state2(w, &pre, &physical, &post)?;
            verify_frame(&f2, &next, &["use.local", "hud.post"], &[])?;
            frames.push(
                json!({"sha256":hash(&f2.state),"state":serde_json::from_slice::<Value>(&f2.state)?,"outgoing_packet_record":physical}),
            );
            if let Some(f3) = db.frame(s, Some(3))? {
                let cold = sample(&read(&mut db, "hud.cold")?)?;
                let state = state3(w, &post, &cold)?;
                verify_frame(&f3, &state, &["hud.cold"], &[])?;
                frames.push(json!({"sha256":hash(&f3.state),"state":serde_json::from_slice::<Value>(&f3.state)?}));
            }
        }
        json!({"id":OP,"status":status,"payload_sha256":hash(&b(&op)?),"receipt":null})
    } else {
        ensure!(out.is_empty(), "denied action has an outbox");
        json!({"status":"PRECONDITION_DENIED"})
    };
    ensure!(
        db.frame(s, None)?
            .is_some_and(|f| f.revision == frames.len() as i64),
        "unrecognized newer history"
    );
    Ok(json!({"scope":branch,"frames":frames,"original_operation":operation}))
}
#[path = "hud_transfer.rs"]
pub(super) mod transfer;
struct Fixture {
    player_binary: PathBuf,
    incarnation: Option<String>,
    root: PathBuf,
    port: NonZeroU16,
}
impl Fixture {
    fn player(&self, w: Writer, mode: &str, tag: &str) -> Result<OwnedChild> {
        self.player_at(w, mode, tag, None)
    }
    fn player_at(
        &self,
        w: Writer,
        mode: &str,
        tag: &str,
        origin: Option<u64>,
    ) -> Result<OwnedChild> {
        let mut cmd = Command::new(&self.player_binary);
        cmd.env_clear()
            .args([mode, &self.port.to_string(), ACTOR])
            .current_dir(self.root.join("player"))
            .env("EMO_HUD_SCOPE", w.scope.branch_id)
            .env("EMO_HUD_EPOCH", w.epoch.to_string())
            .stdin(Stdio::piped())
            .stdout(File::create(self.root.join(format!("{tag}.jsonl")))?)
            .stderr(File::create(self.root.join(format!("{tag}.log")))?);
        if let Some(incarnation) = &self.incarnation {
            cmd.env("EMO_HUD_WORLD", incarnation);
        }
        if let Some(origin) = origin {
            cmd.env("EMO_HUD_ORIGIN", origin.to_string());
        }
        let meal_capability = if self.incarnation.is_some() {
            Arm::scope(w.scope.branch_id).is_some_and(Arm::permits_use)
        } else {
            true
        };
        if mode == "_hud-meal" && meal_capability {
            respawn_admission::spawn(&mut cmd, ACTOR, w.scope.branch_id.into(), w.epoch, "id")
        } else {
            OwnedChild::spawn(&mut cmd, false)
        }
    }
    fn row(&self, c: &mut OwnedChild, tag: &str, key: &str) -> Result<Value> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            for l in fs::read_to_string(self.root.join(format!("{tag}.jsonl")))?
                .split_inclusive('\n')
                .filter(|l| l.ends_with('\n'))
            {
                let v: Value = serde_json::from_str(l)?;
                if let Some(out) = v.get(key) {
                    return Ok(out.clone());
                }
            }
            ensure!(
                c.child.try_wait()?.is_none() && Instant::now() < end,
                "missing {tag}.{key}"
            );
            sleep(Duration::from_millis(20));
        }
    }
    fn attempt(&self, db: &mut Store, w: Writer, tag: &str) -> Result<Option<Hud>> {
        self.attempt_with(db, w, tag, |_| Ok(None))
    }
    fn attempt_with(
        &self,
        db: &mut Store,
        w: Writer,
        tag: &str,
        before: impl FnOnce(&Hud) -> Result<Option<Value>>,
    ) -> Result<Option<Hud>> {
        let mut child = self.player(w, "_hud-meal", tag)?;
        let pre = sample(&self.row(&mut child, tag, "pre")?)?;
        let arm = Arm::scope(w.scope.branch_id);
        if let Some(arm) = arm {
            let expected_world = self
                .incarnation
                .as_deref()
                .ok_or_else(|| eyre!("unbound prospective world"))?;
            if let Some(reason) = transfer::origin_failure(w, arm, &pre, expected_world) {
                save(
                    db,
                    w,
                    "hud.pre",
                    &json!(pre),
                    &pre.session,
                    pre.watermark.try_into()?,
                )?;
                let failed = transfer::rejected_origin(w, arm, &pre, expected_world, reason);
                publish(db, w, &failed, &["hud.pre"], None)?;
                bail!("registered origin rejected: {reason}");
            }
        }
        let transfer = before(&pre)?;
        let (mut selected, op) = state1(w, &pre)?;
        if let Some(receipt) = &transfer {
            selected["shadow_receipt_sha256"] = json!(hash(&b(receipt)?));
            selected["selection_ms"] = json!(lifecycle_clock::millis()?);
        }
        save(
            db,
            w,
            "hud.pre",
            &json!(pre),
            &pre.session,
            pre.watermark.try_into()?,
        )?;
        if let Some(receipt) = transfer {
            save(
                db,
                w,
                "shadow.receipt",
                &receipt,
                &pre.session,
                pre.watermark.try_into()?,
            )?;
            publish(
                db,
                w,
                &selected,
                &["hud.pre", "shadow.receipt"],
                op.as_ref(),
            )?;
        } else {
            publish(db, w, &selected, &["hud.pre"], op.as_ref())?;
        }
        let Some(op) = op else {
            if arm == Some(Arm::Full) {
                let denied = self.row(&mut child, tag, "no_use")?;
                ensure!(
                    denied == transfer::no_use(w, &pre)?,
                    "control packet count or identity differs"
                );
                save(
                    db,
                    w,
                    "use.absent",
                    &denied,
                    &pre.session,
                    pre.watermark.try_into()?,
                )?;
            }
            ensure!(
                self.row(&mut child, tag, "precondition_denied")? == pre.eligibility(),
                "denial disagreement"
            );
            child.finish(10)?;
            return Ok(None);
        };
        ensure!(
            self.row(&mut child, tag, "intent")? == op,
            "different local selection"
        );
        ensure!(
            lifecycle_clock::millis()?
                < op["expiry_ms"]
                    .as_u64()
                    .ok_or_else(|| eyre!("missing action expiry"))?,
            "original selection has expired before claim"
        );
        let claim = db.claim(w, OP)?;
        ensure!(claim == b(&op)?, "different claim");
        let input = child
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("no private child stdin"))?;
        input.write_all(&claim)?;
        writeln!(input)?;
        input.flush()?;
        let physical = self.row(&mut child, tag, "physical")?;
        save(
            db,
            w,
            "use.local",
            &physical,
            &pre.session,
            physical["outgoing_ordinal"]
                .as_i64()
                .ok_or_else(|| eyre!("no outgoing ordinal"))?,
        )?;
        let post = sample(&self.row(&mut child, tag, "post")?)?;
        save(
            db,
            w,
            "hud.post",
            &json!(post),
            &post.session,
            post.watermark.try_into()?,
        )?;
        let next = state2(w, &pre, &physical, &post)?;
        publish(db, w, &next, &["use.local", "hud.post"], None)?;
        child.finish(10)?;
        Ok(Some(post))
    }
}
pub(super) fn run(pumpkin: &Path, root: &Path, port: NonZeroU16) -> Result<()> {
    let pumpkin = fs::canonicalize(pumpkin)?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    for name in ["server", "player"] {
        fs::create_dir(root.join(name))?;
    }
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let fixture = Fixture {
        player_binary: std::env::current_exe()?.with_file_name("emo-minecraft-probe"),
        incarnation: None,
        root: root.clone(),
        port,
    };
    let name = format!(
        "hudmeal-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let full = format!("{name}-full");
    let hungry = format!("{name}-hungry");
    fs::write(
        root.join("branches.json"),
        b(&json!({"full":full,"hungry":hungry}))?,
    )?;
    fs::write(root.join("preregistered.json"), PROFILE)?;
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    db.init()?;
    let fw = db.acquire(scope(&full)?)?;
    let hw = db.acquire(scope(&hungry)?)?;
    let mut server = resource_trial::launch(&pumpkin, &root, "server.log")?;
    let log = root.join("server.log");
    wait_log(&log, "Server is now running", &mut server)?;
    let mut con = Console {
        audit: File::create(root.join("commands"))?,
    };
    let mut send = |cmd: &str| con.send(server.child.stdin.as_mut().unwrap(), cmd);
    send("execute in minecraft:overworld run forceload add 0 0")?;
    let mut platform = fixture.player(fw, "fixture-hold", "platform")?;
    wait_log(&root.join("platform.log"), "gateway spawned", &mut platform)?;
    send("tp HudResident 8.5 205 5.5")?;
    sleep(Duration::from_secs(4));
    for cmd in [
        "execute at HudResident run fill 1 199 1 15 199 15 stone",
        "tp HudResident 8.5 200 5.5",
        "give HudResident apple 1",
        "difficulty normal",
    ] {
        send(cmd)?;
    }
    platform.finish(25)?;
    fixture.attempt(&mut db, fw, "full")?;
    let full_record = inspect(&full)?;
    ensure!(
        full_record["frames"][0]["state"]["eligibility"] == "full"
            && full_record["original_operation"]["status"] == "PRECONDITION_DENIED",
        "full control failed"
    );
    let mut hunger = fixture.player(hw, "fixture-hold", "hunger-setup")?;
    wait_log(
        &root.join("hunger-setup.log"),
        "gateway spawned",
        &mut hunger,
    )?;
    send("effect give HudResident minecraft:hunger 3 255 true")?;
    hunger.finish(25)?;
    let post = fixture
        .attempt(&mut db, hw, "hungry")?
        .ok_or_else(|| eyre!("no ordinary use selected"))?;
    server.stop()?;
    let mut restarted = resource_trial::launch(&pumpkin, &root, "server-restarted.log")?;
    wait_log(
        &root.join("server-restarted.log"),
        "Server is now running",
        &mut restarted,
    )?;
    let mut reader = fixture.player(hw, "_hud-read", "cold")?;
    let cold = sample(&fixture.row(&mut reader, "cold", "cold")?)?;
    reader.finish(10)?;
    restarted.stop()?;
    save(
        &mut db,
        hw,
        "hud.cold",
        &json!(cold),
        &cold.session,
        cold.watermark.try_into()?,
    )?;
    publish(&mut db, hw, &state3(hw, &post, &cold)?, &["hud.cold"], None)?;
    drop(db);
    for branch in [&full, &hungry] {
        let result = Command::new(std::env::current_exe()?)
            .args(["hud-meal-read", branch])
            .output()?;
        ensure!(
            result.status.success(),
            "cold inspector failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::write(root.join(format!("{branch}.json")), &result.stdout)?;
        if branch == &hungry {
            verify_study(&serde_json::from_slice(&result.stdout)?)?;
        }
    }
    println!(
        "{}",
        json!({"hungry":hungry,"full":full,"profile_sha256":hash(PROFILE.as_bytes()),"output":root})
    );
    Ok(())
}

/// Acceptance uses the registered profile and own records after they have been
/// durably published. A non-discriminating physical pair remains inspectable.
fn verify_study(history: &Value) -> Result<()> {
    let frames = history["frames"]
        .as_array()
        .ok_or_else(|| eyre!("missing frames"))?;
    ensure!(
        frames.len() == 3 && history["original_operation"]["status"] == "UNKNOWN",
        "missing complete ordinary history"
    );
    let first = &frames[0]["state"];
    let next = &frames[1]["state"];
    let cold = &frames[2]["state"];
    let chosen = &next["decision"]["choice"]["selected"];
    ensure!(
        first["decision"]["choice"]["selected"] == "meal"
            && next["status"] == "fresh_absolute"
            && next["fresh_change"] == true
            && (chosen == "observe" || chosen == "rest")
            && cold["nutrition"] == next["observed"]["hud"][2]
            && cold["nutrition"].is_number(),
        "fresh nutrition and next choice were not demonstrated"
    );
    let pairs = next["comparison"]["pairs"]
        .as_array()
        .ok_or_else(|| eyre!("missing controlled comparisons"))?;
    ensure!(
        pairs.len() >= 3
            && pairs[0]["food_override"] == json!([6, 10])
            && pairs[0]["left"]["choice"]["selected"] == "rest"
            && pairs[0]["right"]["choice"]["selected"] == "observe"
            && pairs[1]["left"]["choice"]["selected"] == pairs[1]["right"]["choice"]["selected"]
            && pairs[2]["left"]["choice"]["selected"] == pairs[2]["right"]["choice"]["selected"],
        "preregistered controls failed"
    );
    Ok(())
}
