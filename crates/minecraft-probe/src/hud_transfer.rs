//! Prospective shadow measurement in an operator process, outside the normal chooser.
use super::*;
use std::io::{BufRead, BufReader};
use std::process::ChildStdout;
const PLAN: &str = include_str!("../../training-model/profiles/own-hud-transfer-v1.md");
const REG: &str = "db328e3d1d27e41fec75d560110a2f6ebfff871b4b9778af5e2654c2683a6fc0";
const CASES: [&str; 3] = ["full", "hungry-one", "hungry-two"];
pub(crate) struct Model {
    exe: PathBuf,
    checkpoint: PathBuf,
    fit: PathBuf,
}
impl Model {
    pub(crate) fn new(exe: &Path, checkpoint: &Path, fit: &Path) -> Result<Self> {
        ensure!(hash(PLAN.as_bytes()) == REG, "registration changed");
        Ok(Self {
            exe: fs::canonicalize(exe)?,
            checkpoint: fs::canonicalize(checkpoint)?,
            fit: fs::canonicalize(fit)?,
        })
    }
    fn load(&self) -> Result<Worker> {
        let mut child = OwnedChild::spawn(
            Command::new(&self.exe)
                .args([&self.checkpoint, &self.fit])
                .env_clear()
                .env("RAYON_NUM_THREADS", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped()),
            false,
        )?;
        let out = BufReader::new(
            child
                .child
                .stdout
                .take()
                .ok_or_else(|| eyre!("missing worker stdout"))?,
        );
        let (out, ready) = worker_line(out, Duration::from_secs(20))?;
        let ready: Value = serde_json::from_str(&ready)?;
        ensure!(
            ready["profile"] == "hud-transfer-ready.v1"
                && ready["registration"] == PLAN
                && ready["identity"]["registration_sha256"] == REG,
            "unregistered worker"
        );
        Ok(Worker {
            child,
            out,
            identity: ready["identity"].clone(),
            binary: digest(&self.exe)?,
        })
    }
}
// The owner drops and reaps its worker if no complete line arrives in time.
fn worker_line(
    mut out: BufReader<ChildStdout>,
    budget: Duration,
) -> Result<(BufReader<ChildStdout>, String)> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("forecast-output".into())
        .spawn(move || {
            let mut line = String::new();
            let result = (&mut out)
                .take(256 * 1024)
                .read_line(&mut line)
                .map(|_| (out, line));
            let _ = tx.send(result);
        })?;
    let (out, line) = rx
        .recv_timeout(budget)
        .map_err(|e| eyre!("forecast output timeout/closure: {e}"))??;
    ensure!(line.ends_with('\n'), "incomplete worker line");
    Ok((out, line))
}
struct Worker {
    child: OwnedChild,
    out: BufReader<ChildStdout>,
    identity: Value,
    binary: String,
}
impl Worker {
    fn evaluate(mut self, request: &str, budget: Duration) -> Result<(String, Value, String)> {
        let mut input = self
            .child
            .child
            .stdin
            .take()
            .ok_or_else(|| eyre!("worker input unavailable"))?;
        writeln!(input, "{request}")?;
        drop(input);
        let (_, line) = worker_line(self.out, budget)?;
        self.child.finish(10)?;
        let raw = line
            .strip_suffix('\n')
            .ok_or_else(|| eyre!("missing worker result"))?;
        let v: Value = serde_json::from_str(raw)?;
        ensure!(
            v["origin_sha256"] == hash(request.as_bytes())
                && v["profile"] == "observed-hud-forecast.v1"
                && v["identity"] == self.identity
                && v["horizon_ms"] == 30000
                && v["conditional_action"] == "eat",
            "wrong worker response"
        );
        Ok((raw.into(), v, self.binary))
    }
    fn prospective(self, w: Writer, h: &Hud) -> Result<Value> {
        let start = lifecycle_clock::millis()?;
        let request = serde_json::to_string(
            &json!({"profile":"hud-transfer-origin.v1","scope":w.scope.branch_id,"pre":h}),
        )?;
        let deadline = h
            .stamp_ms
            .checked_add(4000)
            .ok_or_else(|| eyre!("origin clock overflow"))?;
        let (output, _, binary) = self.evaluate(
            &request,
            Duration::from_millis(deadline.saturating_sub(start)),
        )?;
        let end = lifecycle_clock::millis()?;
        Ok(
            json!({"type":"shadow.worker.receipt.v1","origin_bytes":request,"forecast_bytes":output,"origin_sha256":hash(request.as_bytes()),"forecast_sha256":hash(output.as_bytes()),"worker_sha256":binary,"registration_sha256":REG,"started_ms":start,"returned_ms":end,"scope":w.scope.branch_id,"writer_epoch":w.epoch}),
        )
    }
}
fn inc(h: &Hud) -> Result<&Value> {
    h.transfer
        .as_ref()
        .ok_or_else(|| eyre!("missing owned login identity"))
}
fn clock(v: &Value, k: &str) -> Result<u64> {
    v[k].as_u64().ok_or_else(|| eyre!("missing clock {k}"))
}
fn profile(h: &Hud) -> bool {
    h.transfer.as_ref().is_some_and(|v| {
        v["login_profile_name"] == ACTOR
            && v["login_profile_uuid"]
                .as_str()
                .is_some_and(|s| s.len() == 36 && !s.starts_with("00000000-"))
            && v["login_profile_uuid"] == v["entity_uuid"]
            && v["host_boot"].as_str().is_some_and(|s| s.len() == 36)
            && v["world_incarnation"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
    })
}
fn same_person(h: &Hud, other: &Hud) -> bool {
    if !profile(h) || !profile(other) {
        return false;
    }
    let (a, b) = (
        h.transfer.as_ref().unwrap(),
        other.transfer.as_ref().unwrap(),
    );
    [
        "login_profile_uuid",
        "entity_uuid",
        "scope",
        "writer_epoch",
        "world_incarnation",
        "host_boot",
    ]
    .iter()
    .all(|k| a[k] == b[k])
}
fn scores(v: &Value, actual: f64) -> Result<Value> {
    let mut method = serde_json::Map::new();
    for (name, value) in [
        ("bounded", &v["factual"]["nutrition_30s"]),
        ("persistence", &v["persistence"]),
        ("train_eat_ols", &v["train_eat_ols"]),
        (
            "without_current_body",
            &v["without_current_body"]["nutrition_30s"],
        ),
        ("without_recall", &v["without_recall"]["nutrition_30s"]),
    ] {
        let p = value
            .as_f64()
            .filter(|p| p.is_finite())
            .ok_or_else(|| eyre!("missing registered prediction {name}"))?;
        method.insert(
            name.into(),
            json!({"estimate":p,"absolute_error":(p-actual).abs()}),
        );
    }
    Ok(Value::Object(method))
}
/// Score exactly the saved binary32 outputs. The small JSON display values in
/// the committed live summaries remain byte-for-byte available for inspection.
fn raw_bit_methods(forecast: &Value, target: f64) -> Result<Value> {
    let mut exact = forecast.clone();
    for name in ["factual", "without_current_body", "without_recall"] {
        let bits: u32 = serde_json::from_value(forecast[name]["readout_bits"][12].clone())?;
        let prediction = f32::from_bits(bits);
        ensure!(prediction.is_finite(), "nonfinite saved nutrition readout");
        exact[name]["nutrition_30s"] = json!(f64::from(prediction));
    }
    scores(&exact, target)
}
fn result(
    case: &str,
    pre: &Hud,
    post: Option<&Hud>,
    physical: Option<&Value>,
    end: &Hud,
    forecast: &Value,
) -> Result<Value> {
    let transfer = inc(end)?;
    let elapsed = end.stamp_ms.checked_sub(pre.stamp_ms);
    let carrier = clock(transfer, "carrier_received_ms").ok();
    let carrier_elapsed = carrier.and_then(|c| c.checked_sub(pre.stamp_ms));
    let food = end.food();
    let in_window = |t: Option<u64>| t.is_some_and(|n| (30000..30100).contains(&n));
    let valid_timing = in_window(elapsed);
    let pre_scope = inc(pre)?["scope"]
        .as_str()
        .ok_or_else(|| eyre!("missing origin scope"))?;
    let epoch = inc(pre)?["writer_epoch"]
        .as_i64()
        .ok_or_else(|| eyre!("missing origin epoch"))?;
    let arm = Arm::scope(pre_scope)
        .filter(|a| a.name() == case)
        .ok_or_else(|| eyre!("registered scope and arm disagree"))?;
    let reason = if let Some(reason) = arm.origin_failure(pre, pre_scope, epoch) {
        reason
    } else if !arm.permits_use() && (post.is_some() || physical.is_some()) {
        "unexpected_use_in_control"
    } else if !same_person(pre, end)
        || end.session == pre.session
        || !end.survival
        || food.is_none()
    {
        "unwitnessed_living_return"
    } else if !arm.permits_use() {
        "no_eat_request"
    } else if let (Some(post), Some(physical)) = (post, physical) {
        let e = sample(&physical["own_at_enqueue"])?;
        if !same_person(pre, &e)
            || !same_person(pre, post)
            || !e.same_body(post)
            || !post.survival
            || !post.fresh_after(&e)
            || !post.food_changed.is_some_and(|p| p > e.watermark)
            || post.food() == e.food()
        {
            "missing_same_session_transition"
        } else if !valid_timing {
            "endpoint_outside_registered_cell"
        } else if !transfer["login_received_ms"].as_u64().is_some_and(|l| {
            l > post.stamp_ms && carrier.is_some_and(|c| c >= l && c <= end.stamp_ms)
        }) {
            "missing_new_login_absolute_carrier"
        } else {
            "matched_own_hud"
        }
    } else {
        "missing_local_use_or_intermediate"
    };
    let matched = reason == "matched_own_hud";
    let value = matched.then(|| f64::from(food.unwrap()) / 20.);
    let methods = value.map(|y| scores(forecast, y)).transpose()?;
    let strict = matched && in_window(carrier_elapsed);
    Ok(
        json!({"case":case,"reason":reason,"endpoint_elapsed_ms":elapsed,"carrier_elapsed_ms":carrier_elapsed,"carrier_age_at_sample_ms":carrier.and_then(|t|end.stamp_ms.checked_sub(t)),
      "observational_pairs":u8::from(matched),"target":value,"methods":methods,"unmatched_head_cells":30-u8::from(matched),
      "strict_carrier_in_cell_pairs":u8::from(strict),"strict_methods":if strict{methods}else{None},"attributed_target":null,"same_pairs":0,"credit":hud::credits()}),
    )
}
fn read_input(db: &mut Store, w: Writer, id: &str) -> Result<Value> {
    Ok(serde_json::from_slice(
        &db.input(w.scope, id)?
            .ok_or_else(|| eyre!("missing {id}"))?,
    )?)
}
fn verified_input(db: &mut Store, w: Writer, id: &str) -> Result<Value> {
    let raw = db
        .input(w.scope, id)?
        .ok_or_else(|| eyre!("missing {id}"))?;
    let value: Value = serde_json::from_slice(&raw)?;
    ensure!(raw == b(&value)?, "noncanonical original measurement bytes");
    let (session, seq) = match id {
        "use.local" => (
            value["own_at_enqueue"]["session"].as_str(),
            value["outgoing_ordinal"].as_i64(),
        ),
        "shadow.receipt" => {
            let origin: Value = serde_json::from_str(
                value["origin_bytes"]
                    .as_str()
                    .ok_or_else(|| eyre!("missing origin bytes"))?,
            )?;
            let pre = sample(&origin["pre"])?;
            check_source(w, id, &pre.session, pre.watermark.try_into()?)?;
            return Ok(value);
        }
        id if id.starts_with("slot.") => (
            Some(w.scope.branch_id),
            id[5..].parse::<i64>().ok().and_then(|i| i.checked_add(1)),
        ),
        _ => (value["session"].as_str(), value["watermark"].as_i64()),
    };
    check_source(
        w,
        id,
        session.ok_or_else(|| eyre!("missing input session"))?,
        seq.ok_or_else(|| eyre!("missing input ordinal"))?,
    )?;
    Ok(value)
}
fn check_source(w: Writer, id: &str, session: &str, seq: i64) -> Result<()> {
    let mut conn = postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
    let row=conn.query_one("SELECT world_id,world_epoch,world_boot_id,source_id,source_boot_id,source_seq FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3",&[&ACTOR,&w.scope.branch_id,&id])?;
    ensure!(
        row.get::<_, &str>(0) == w.scope.branch_id
            && row.get::<_, i64>(1) == 1
            && row.get::<_, &str>(2) == session
            && row.get::<_, &str>(3) == id
            && row.get::<_, &str>(4) == session
            && row.get::<_, i64>(5) == seq,
        "original input envelope differs from observation"
    );
    Ok(())
}
fn runner_path(root: &Path) -> Result<String> {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(format!(
        "{}-{}-{}",
        boot.trim(),
        std::process::id(),
        hash(root.as_os_str().as_encoded_bytes())
    ))
}
fn origin_valid(w: Writer, pre: &Hud) -> bool {
    Arm::scope(w.scope.branch_id).is_some_and(|arm| {
        arm.origin_failure(pre, w.scope.branch_id, w.epoch)
            .is_none()
    })
}
pub(super) fn origin_failure(w: Writer, arm: Arm, pre: &Hud, world: &str) -> Option<&'static str> {
    arm.origin_failure(pre, w.scope.branch_id, w.epoch)
        .or_else(|| {
            (pre.transfer
                .as_ref()
                .and_then(|v| v["world_incarnation"].as_str())
                != Some(world))
            .then_some("origin_world_mismatch")
        })
}
pub(super) fn rejected_origin(w: Writer, arm: Arm, pre: &Hud, world: &str, reason: &str) -> Value {
    json!({"format":"hud-transfer.rejected-origin.v1","revision":1,"scope":w.scope.branch_id,"case":arm.name(),
        "writer_epoch":w.epoch,"expected_world":world,"origin":pre,"reason":reason,"intent":null,"credit":hud::credits()})
}
pub(super) fn no_use(w: Writer, pre: &Hud) -> Result<Value> {
    Ok(
        json!({"format":"hud-transfer.no-use.v1","scope":w.scope.branch_id,"writer_epoch":w.epoch,
        "session":pre.session,"watermark":pre.watermark,"origin_sha256":hash(&b(&json!(pre))?),"use_packets":0}),
    )
}
/// With no outbox, a local use or post-use observation is a protocol contradiction.
fn verify_no_operation(db: &mut Store, w: Writer) -> Result<()> {
    ensure!(
        db.outbox(w.scope, None)?.is_empty()
            && db.input(w.scope, "use.local")?.is_none()
            && db.input(w.scope, "hud.post")?.is_none(),
        "control or rejected origin has ordinary-use evidence"
    );
    Ok(())
}
fn endpoint_frame(w: Writer, case: &str, rev: i64, end: &Hud, summary: &Value) -> Value {
    json!({"format":"hud-transfer.endpoint.v1","scope":w.scope.branch_id,"revision":rev,"case":case,"endpoint":end,"summary":summary,"credit":hud::credits(),"additional_resident_elapsed_ms":0})
}
fn registration(model: &Model, study: &str, branches: &[String; 3]) -> Result<Value> {
    Ok(
        json!({"format":"hud-transfer.registration.v1","revision":1,"study":study,"cases":CASES,"branches":branches,"registration":PLAN,"sha256":REG,"worker_sha256":digest(&model.exe)?}),
    )
}
pub(crate) fn run(model: &Model, pumpkin: &Path, root: &Path, port: NonZeroU16) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = fs::canonicalize(root)?;
    let pumpkin = fs::canonicalize(pumpkin)?;
    let study = format!(
        "hudmeal-transfer-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    db.init()?;
    let study_writer = db.acquire(scope(&study)?)?;
    let branches = CASES.map(|case| format!("{study}-{case}"));
    let plan = registration(model, &study, &branches)?;
    publish(&mut db, study_writer, &plan, &[], None)?;
    fs::write(root.join("registration.json"), b(&plan)?)?;
    fs::create_dir(root.join("server"))?;
    fs::create_dir(root.join("player"))?;
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let mut server = resource_trial::launch(&pumpkin, &root, "server.log")?;
    wait_log(
        &root.join("server.log"),
        "Server is now running",
        &mut server,
    )?;
    let fixture = Fixture {
        player_binary: std::env::current_exe()?.with_file_name("emo-minecraft-probe"),
        root: root.clone(),
        port,
        incarnation: Some(format!("{}-{}", runner_path(&root)?, server.child.id())),
    };
    let mut console = Console {
        audit: File::create(root.join("setup-commands"))?,
    };
    let mut outcomes = vec![];
    for (i, case) in CASES.iter().enumerate() {
        let branch = &branches[i];
        let w = db.acquire(scope(branch)?)?;
        ensure!(server.child.try_wait()?.is_none(), "owned server exited");
        let attempt = (|| -> Result<Value> {
            let tag = format!("setup-{case}");
            let mut setup = fixture.player(w, "fixture-hold", &tag)?;
            wait_log(
                &root.join(format!("{tag}.log")),
                "gateway spawned",
                &mut setup,
            )?;
            let stdin = server
                .child
                .stdin
                .as_mut()
                .ok_or_else(|| eyre!("setup console unavailable"))?;
            if i == 0 {
                console.send(
                    stdin,
                    "execute in minecraft:overworld run forceload add 0 0",
                )?;
                console.send(stdin, "tp HudResident 8.5 205 5.5")?;
                sleep(Duration::from_secs(4));
                for c in [
                    "execute at HudResident run fill 1 199 1 15 199 15 stone",
                    "tp HudResident 8.5 200 5.5",
                    "give HudResident apple 1",
                    "difficulty normal",
                ] {
                    console.send(stdin, c)?;
                }
            } else {
                if i == 2 {
                    console.send(stdin, "give HudResident apple 1")?;
                }
                console.send(stdin, "effect give HudResident minecraft:hunger 3 255 true")?;
            }
            setup.finish(26)?;
            let worker = model.load()?;
            let post =
                fixture.attempt_with(&mut db, w, case, |h| Ok(Some(worker.prospective(w, h)?)))?;
            let pre = sample(&read_input(&mut db, w, "hud.pre")?)?;
            let receipt = read_input(&mut db, w, "shadow.receipt")?;
            let forecast = serde_json::from_str(receipt["forecast_bytes"].as_str().unwrap())?;
            let lead = if i == 2 { 29940 } else { 28000 };
            let due = pre
                .stamp_ms
                .checked_add(lead)
                .ok_or_else(|| eyre!("clock overflow"))?;
            sleep(Duration::from_millis(
                due.saturating_sub(lifecycle_clock::millis()?),
            ));
            let tag = format!("endpoint-{case}");
            ensure!(
                server.child.try_wait()?.is_none(),
                "owned server incarnation changed"
            );
            let mut endpoint = fixture.player_at(w, "_hud-deadline", &tag, Some(pre.stamp_ms))?;
            let end = sample(&fixture.row(&mut endpoint, &tag, "endpoint")?)?;
            endpoint.finish(10)?;
            let physical = post
                .as_ref()
                .map(|_| read_input(&mut db, w, "use.local"))
                .transpose()?;
            let control = Arm::scope(branch) == Some(Arm::Full);
            if control {
                verify_no_operation(&mut db, w)?;
                ensure!(
                    verified_input(&mut db, w, "use.absent")? == no_use(w, &pre)?,
                    "missing exact local no-use observation"
                );
            }
            let measured = result(
                case,
                &pre,
                post.as_ref(),
                physical.as_ref(),
                &end,
                &forecast,
            )?;
            let state =
                endpoint_frame(w, case, if post.is_some() { 3 } else { 2 }, &end, &measured);
            save(
                &mut db,
                w,
                "hud.endpoint",
                &json!(end),
                &end.session,
                end.watermark.try_into()?,
            )?;
            let inputs: &[&str] = if control {
                &["use.absent", "hud.endpoint"]
            } else {
                &["hud.endpoint"]
            };
            publish(&mut db, w, &state, inputs, None)?;
            Ok(measured)
        })();
        let item = match attempt {
            Ok(v) => json!({"case":case,"scope":branch,"recorded":true,"summary":v}),
            Err(e) => json!({"case":case,"scope":branch,"recorded":false,"failure":e.to_string()}),
        };
        let id = format!("slot.{i}");
        save(&mut db, study_writer, &id, &item, &study, i as i64 + 1)?;
        outcomes.push(item);
        publish(
            &mut db,
            study_writer,
            &json!({"format":"hud-transfer.cohort.v1","revision":i+2,"study":study,"slots":outcomes}),
            &[&id],
            None,
        )?;
    }
    server.stop()?;
    println!("{study}");
    Ok(())
}
fn history(
    model: &Model,
    db: &mut Store,
    branch: &str,
    case: &str,
    completed: bool,
) -> Result<Value> {
    let s = scope(branch)?;
    let Some(first) = db.frame(s, Some(1))? else {
        ensure!(!completed, "missing registered origin");
        return Ok(
            json!({"case":case,"scope":branch,"reason":"origin_unavailable","observational_pairs":0,"same_pairs":0,"target":null,"methods":null}),
        );
    };
    let w = Writer {
        scope: s,
        epoch: first.writer_epoch,
    };
    let pre = sample(&verified_input(db, w, "hud.pre")?)?;
    let arm = Arm::scope(branch)
        .filter(|a| a.name() == case)
        .ok_or_else(|| eyre!("wrong registered arm"))?;
    let retained: Value = serde_json::from_slice(&first.state)?;
    if retained["format"] == "hud-transfer.rejected-origin.v1" {
        ensure!(!completed, "rejected origin marked completed");
        let world = retained["expected_world"]
            .as_str()
            .ok_or_else(|| eyre!("missing expected world"))?;
        let reason = origin_failure(w, arm, &pre, world)
            .ok_or_else(|| eyre!("origin rejection lacks recorded basis"))?;
        verify_frame(
            &first,
            &rejected_origin(w, arm, &pre, world, reason),
            &["hud.pre"],
            &[],
        )?;
        verify_no_operation(db, w)?;
        ensure!(
            db.frame(s, None)?.is_some_and(|f| f.revision == 1)
                && db.input(s, "shadow.receipt")?.is_none()
                && db.input(s, "hud.endpoint")?.is_none(),
            "rejected origin has additional trajectory"
        );
        return Ok(
            json!({"case":case,"scope":branch,"origin":pre,"reason":reason,
            "delivery":"NO_OPERATION","target":null,"methods":null,"observational_pairs":0,"same_pairs":0,"credit":hud::credits()}),
        );
    }
    ensure!(origin_valid(w, &pre), "wrong registered origin");
    let receipt = verified_input(db, w, "shadow.receipt")?;
    let raw = receipt["origin_bytes"]
        .as_str()
        .ok_or_else(|| eyre!("missing forecast request bytes"))?;
    let request = json!({"profile":"hud-transfer-origin.v1","scope":branch,"pre":pre});
    ensure!(
        raw == serde_json::to_string(&request)?
            && receipt["origin_sha256"] == hash(raw.as_bytes())
            && receipt["scope"] == branch
            && receipt["writer_epoch"] == w.epoch
            && receipt["registration_sha256"] == REG
            && receipt["type"] == "shadow.worker.receipt.v1",
        "origin lineage differs"
    );
    let (repeat, forecast, sha) = model.load()?.evaluate(raw, Duration::from_secs(10))?;
    ensure!(
        receipt["forecast_bytes"] == repeat
            && receipt["forecast_sha256"] == hash(repeat.as_bytes())
            && receipt["worker_sha256"] == sha
            && pre.stamp_ms <= clock(&receipt, "started_ms")?
            && clock(&receipt, "started_ms")? <= clock(&receipt, "returned_ms")?,
        "cold shadow result differs"
    );
    let (mut chosen, op) = state1(w, &pre)?;
    let selected_ms = clock(&retained, "selection_ms")?;
    ensure!(
        selected_ms >= clock(&receipt, "returned_ms")?,
        "worker result after selection"
    );
    chosen["shadow_receipt_sha256"] = json!(hash(&b(&receipt)?));
    chosen["selection_ms"] = json!(selected_ms);
    verify_frame(
        &first,
        &chosen,
        &["hud.pre", "shadow.receipt"],
        if op.is_some() { &[OP] } else { &[] },
    )?;
    let out = db.outbox(s, None)?;
    let delivery = if let Some(op) = &op {
        let [m] = out.as_slice() else {
            bail!("expected exactly one ordinary outbox");
        };
        ensure!(
            m.id == OP && m.revision == 1 && m.committed_epoch == w.epoch && m.evidence.is_none(),
            "unexpected delivery lineage"
        );
        let mut sql =
            postgres::Client::connect(&std::env::var("EMO_DATABASE_URL")?, postgres::NoTls)?;
        let row=sql.query_one("SELECT o.payload,c.claimed_epoch FROM emo_store.outbound_messages o LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id) WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",&[&ACTOR,&branch,&OP])?;
        ensure!(row.get::<_, &[u8]>(0) == b(op)?, "wrong action bytes");
        match (m.delivery, row.get::<_, Option<i64>>(1)) {
            (Delivery::Unknown, Some(epoch)) if epoch == w.epoch => "UNKNOWN",
            (Delivery::Pending, None) if !completed => "PENDING",
            _ => bail!("unexpected use state"),
        }
    } else {
        verify_no_operation(db, w)?;
        "PRECONDITION_DENIED"
    };
    let start = json!({"scope":branch,"case":case,"origin":pre,"receipt":receipt,"intent":op,"delivery":delivery,"selection_revision":1,"selection_ms":selected_ms,"original_completion_receipt":null});
    let partial = || json!({"history":start,"case":case,"target":null,"methods":null,"observational_pairs":0,"same_pairs":0,"reason":"registered_trajectory_incomplete","credit":hud::credits()});
    let mut post = None;
    let mut physical = None;
    if op.is_some() {
        let Some(f) = db.frame(s, Some(2))? else {
            ensure!(!completed, "missing actual enqueue");
            return Ok(partial());
        };
        let p = verified_input(db, w, "use.local")?;
        let h = sample(&verified_input(db, w, "hud.post")?)?;
        ensure!(
            clock(&p, "enqueue_ms")? >= selected_ms && delivery == "UNKNOWN",
            "wrong enqueue time or delivery"
        );
        ensure!(f.writer_epoch == w.epoch, "changed measurement writer");
        verify_frame(
            &f,
            &state2(w, &pre, &p, &h)?,
            &["use.local", "hud.post"],
            &[],
        )?;
        post = Some(h);
        physical = Some(p);
    }
    let rev = if op.is_some() { 3 } else { 2 };
    let Some(f) = db.frame(s, Some(rev))? else {
        ensure!(!completed, "missing endpoint frame");
        return Ok(partial());
    };
    let end = sample(&verified_input(db, w, "hud.endpoint")?)?;
    let mut summary = result(
        case,
        &pre,
        post.as_ref(),
        physical.as_ref(),
        &end,
        &forecast,
    )?;
    ensure!(f.writer_epoch == w.epoch, "changed endpoint writer");
    let denial = db.input(s, "use.absent")?;
    let inputs: &[&str] = if denial.is_some() {
        ensure!(
            arm == Arm::Full
                && op.is_none()
                && verified_input(db, w, "use.absent")? == no_use(w, &pre)?,
            "invalid control no-use witness"
        );
        &["use.absent", "hud.endpoint"]
    } else {
        &["hud.endpoint"]
    };
    verify_frame(
        &f,
        &endpoint_frame(w, case, rev, &end, &summary),
        inputs,
        &[],
    )?;
    ensure!(
        db.frame(s, None)?.is_some_and(|head| head.revision == rev),
        "unexpected later revision"
    );
    if let Some(y) = summary["target"].as_f64() {
        let exact = raw_bit_methods(&forecast, y)?;
        if summary["strict_carrier_in_cell_pairs"] == 1 {
            summary["strict_raw_bit_methods"] = exact.clone();
        }
        summary["raw_bit_methods"] = exact;
    }
    summary["history"] = start;
    summary["physical"] = json!(physical);
    summary["intermediate"] = json!(post);
    summary["endpoint"] = json!(end);
    Ok(summary)
}
fn mean(rows: &[Value], key: &str) -> Value {
    let mut out = serde_json::Map::new();
    for name in [
        "bounded",
        "persistence",
        "train_eat_ols",
        "without_current_body",
        "without_recall",
    ] {
        let errors: Vec<_> = rows
            .iter()
            .filter_map(|r| r[key][name]["absolute_error"].as_f64())
            .collect();
        out.insert(name.into(),json!({"n":errors.len(),"mae":if errors.is_empty(){None}else{Some(errors.iter().sum::<f64>()/errors.len() as f64)}}));
    }
    Value::Object(out)
}
pub(crate) fn inspect(model: &Model, study: &str) -> Result<Value> {
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    let s = scope(study)?;
    let f = db
        .frame(s, Some(1))?
        .ok_or_else(|| eyre!("missing prospective registration"))?;
    let branches = CASES.map(|case| format!("{study}-{case}"));
    let plan = registration(model, study, &branches)?;
    verify_frame(&f, &plan, &[], &[])?;
    let mut rows = vec![];
    let mut cumulative = vec![];
    for (i, case) in CASES.iter().enumerate() {
        let id = format!("slot.{i}");
        let w = Writer {
            scope: s,
            epoch: f.writer_epoch,
        };
        if let Some(f) = db.frame(s, Some(i as i64 + 2))? {
            let slot = verified_input(&mut db, w, &id)?;
            ensure!(
                slot["case"] == *case && slot["scope"] == branches[i],
                "wrong registered slot"
            );
            cumulative.push(slot.clone());
            verify_frame(
                &f,
                &json!({"format":"hud-transfer.cohort.v1","revision":i+2,"study":study,"slots":cumulative}),
                &[&id],
                &[],
            )?;
            let row = history(model, &mut db, &branches[i], case, slot["recorded"] == true)?;
            if let Some(summary) = slot["summary"].as_object() {
                ensure!(
                    slot["recorded"] == true && summary.iter().all(|(k, v)| row.get(k) == Some(v)),
                    "prospective and cold summaries differ"
                );
            }
            ensure!(
                slot["recorded"].is_boolean()
                    && (slot["recorded"] == true || row["observational_pairs"] == 0),
                "unfinished slot credited"
            );
            rows.push(json!({"slot":slot,"measurement":row}));
        } else {
            rows.push(json!({"slot":case,"measurement":{"case":case,"reason":"slot_pending","target":null,"methods":null,"observational_pairs":0,"same_pairs":0}}));
        }
    }
    let measured: Vec<_> = rows.iter().map(|r| r["measurement"].clone()).collect();
    let n = measured
        .iter()
        .filter(|r| r["observational_pairs"] == 1)
        .count();
    let strict = measured
        .iter()
        .filter(|r| r["strict_carrier_in_cell_pairs"] == 1)
        .count();
    let withheld:Vec<_>=measured.iter().map(|r|json!({"case":r["case"],"reason":"endpoint_withheld","target":null,"methods":null,"observational_pairs":0})).collect();
    Ok(
        json!({"profile":"prospective-own-hud-observational.v1","study":study,"registration_sha256":REG,"scheduled":CASES.len(),"observational_pairs":n,"methods":mean(&measured,"raw_bit_methods"),"original_display_methods":mean(&measured,"methods"),
        "strict_carrier_in_cell_pairs":strict,"strict_methods":mean(&measured,"strict_raw_bit_methods"),"cohorts":rows,"withheld_endpoint_control":{"rows":withheld,"pairs":0,"methods":mean(&withheld,"methods")},"empty_control":{"pairs":0,"methods":mean(&[],"methods")},
        "historical_same_pairs_added":0,"attributed_target":null,"credit":hud::credits(),"model_selected_actions":0,"weights_updated":false,"qualification":"NOT_QUALIFIED"}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn measured(session: &str, stamp: u64, points: u32) -> Hud {
        let transfer = json!({"scope":"hudmeal-transfer-fixture-hungry-one","writer_epoch":1,"world_incarnation":"one.private.boot","host_boot":"12345678-1234-1234-1234-123456789abc",
            "login_profile_uuid":"f61e8950-45c9-32e1-a950-2d764ca972ad","entity_uuid":"f61e8950-45c9-32e1-a950-2d764ca972ad","login_profile_name":ACTOR,"login_received_ms":stamp-5,"carrier_received_ms":stamp-2});
        serde_json::from_value(json!({"transfer":transfer,"session":session,"actor":ACTOR,"world":"minecraft:overworld","entity":5,"login":1,"generation":1,"normal":true,"known_death":false,"survival":true,
            "stamp_ms":stamp,"watermark":10,"hp":[5,20.],"hud":[6,20.,points,0.],"food_changed":6,"sky":true,"reach":[4.5,3.],"inventory":2,"own_menu":true,"main":{"slot":36,"kind":"minecraft:apple","count":1,"vanilla_patch":true,"packet":2},"offhand":{"slot":45,"kind":null,"count":0,"vanilla_patch":true,"packet":2},"hands_match_ecs":true,"ordinary_use_signals":[]})).unwrap()
    }
    #[test]
    fn registered_window_is_half_open_and_a_recent_return_carrier_has_distinct_support() {
        let p = measured("old", 1000, 6);
        let e = json!({"own_at_enqueue":p});
        let mut post = measured("old", 6000, 10);
        post.hud.as_mut().unwrap().0 = 14;
        post.food_changed = Some(12);
        post.watermark = 16;
        let v = json!({"factual":{"nutrition_30s":0.4},"without_current_body":{"nutrition_30s":0.5},"without_recall":{"nutrition_30s":0.4},"persistence":0.3,"train_eat_ols":0.38});
        let eval = |h: &Hud| result("hungry-one", &p, Some(&post), Some(&e), h, &v).unwrap();
        for (elapsed, n, strict) in [
            (29999, 0, 0),
            (30000, 1, 0),
            (30002, 1, 1),
            (30099, 1, 1),
            (30100, 0, 0),
        ] {
            let h = measured("new", 1000 + elapsed, 10);
            let out = eval(&h);
            assert_eq!(out["observational_pairs"], n);
            assert_eq!(out["strict_carrier_in_cell_pairs"], strict);
            assert_eq!(out["same_pairs"], 0);
        }
        let mut other = measured("new", 31004, 10);
        other.transfer.as_mut().unwrap()["world_incarnation"] = json!("other.world");
        assert_eq!(eval(&other)["observational_pairs"], 0);
        assert!(mean(&[], "methods")["bounded"]["mae"].is_null());
    }
    #[test]
    fn assigned_arm_requires_actual_origin_and_suppresses_control_action_even_when_meal_wins() {
        let full_scope = "hudmeal-transfer-fixture-full";
        let hungry_scope = "hudmeal-transfer-fixture-hungry-one";
        let writer = Writer {
            scope: scope(full_scope).unwrap(),
            epoch: 1,
        };
        let mut h = measured("origin", 1000, 6);
        h.transfer.as_mut().unwrap()["scope"] = json!(full_scope);
        let (choice, op) = state1(writer, &h).unwrap();
        assert_eq!(choice["decision"]["choice"]["selected"], "meal");
        assert!(op.is_none() && !Arm::Full.permits_use());
        assert_eq!(
            Arm::Full.origin_failure(&h, full_scope, 1),
            Some("full_origin_not_full")
        );
        let physical = json!({"own_at_enqueue":h});
        let mut end = h.clone();
        end.session = "return".into();
        let eval = |pre: &Hud, post: Option<&Hud>, use_row: Option<&Value>| {
            result("full", pre, post, use_row, &end, &Value::Null).unwrap()["reason"].clone()
        };
        assert_eq!(eval(&h, Some(&h), Some(&physical)), "full_origin_not_full");
        assert_eq!(eval(&h, None, None), "full_origin_not_full");
        h.hud.as_mut().unwrap().2 = 20;
        assert_eq!(eval(&h, None, None), "no_eat_request");
        assert_eq!(eval(&h, None, Some(&physical)), "unexpected_use_in_control");
        assert_eq!(eval(&h, Some(&h), None), "unexpected_use_in_control");
        h.transfer.as_mut().unwrap()["scope"] = json!(hungry_scope);
        assert_eq!(
            Arm::HungryOne.origin_failure(&h, hungry_scope, 1),
            Some("hungry_origin_not_hungry")
        );
        h.hud.as_mut().unwrap().2 = 6;
        assert_eq!(Arm::HungryOne.origin_failure(&h, hungry_scope, 1), None);
        assert_eq!(
            Arm::HungryOne.origin_failure(&h, hungry_scope, 2),
            Some("origin_identity_mismatch")
        );
        assert_eq!(
            Arm::Full.origin_failure(&h, full_scope, 1),
            Some("origin_identity_mismatch")
        );
        h.transfer.as_mut().unwrap()["carrier_received_ms"] = json!(1001);
        assert_eq!(
            Arm::HungryOne.origin_failure(&h, hungry_scope, 1),
            Some("origin_carrier_unwitnessed")
        );
        h.transfer.as_mut().unwrap()["carrier_received_ms"] = json!(998);
        h.known_death = true;
        assert_eq!(
            Arm::HungryOne.origin_failure(&h, hungry_scope, 1),
            Some("origin_living_hud_unavailable")
        );
    }
}

#[cfg(test)]
#[path = "hud_transfer_fixture_test.rs"]
mod fixture_test;
