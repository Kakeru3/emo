//! Private two-process player/coordinator lifecycle with PostgreSQL outbox.
use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    os::fd::AsFd,
    time::{SystemTime, UNIX_EPOCH},
};
const ACTOR: &str = "RespawnPlayer";
fn call(bin: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let o = Command::new(bin).args(args).output()?;
    ensure!(
        o.status.success(),
        "{} {:?}: {}",
        bin.display(),
        args.first(),
        String::from_utf8_lossy(&o.stderr)
    );
    Ok(o.stdout)
}
fn string(v: &Value, key: &str) -> Result<String> {
    Ok(v[key]
        .as_str()
        .ok_or_else(|| eyre!("missing {key}"))?
        .to_string())
}
fn num(v: &Value, key: &str) -> Result<u64> {
    v[key].as_u64().ok_or_else(|| eyre!("missing {key}"))
}
fn put(path: &Path, v: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec(v)?)?;
    Ok(())
}
struct Player {
    child: OwnedChild,
    lines: BufReader<std::process::ChildStdout>,
    audit: File,
}
impl Player {
    fn read(&mut self) -> Result<Value> {
        let mut line = String::new();
        ensure!(
            self.lines.read_line(&mut line)? > 0,
            "ordinary client disconnected"
        );
        self.audit.write_all(line.as_bytes())?;
        Ok(serde_json::from_str(&line)?)
    }
    fn send(&mut self, cmd: &Value) -> Result<Value> {
        let i = self
            .child
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("player input closed"))?;
        writeln!(i, "{cmd}")?;
        i.flush()?;
        self.read()
    }
    fn observe(&mut self) -> Result<Value> {
        Ok(self.send(&json!({"op":"observe"}))?["ok"].clone())
    }
    fn until(&mut self, p: impl Fn(&Value) -> bool, seconds: u64) -> Result<Value> {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            let v = self.observe()?;
            if p(&v) {
                return Ok(v);
            }
            ensure!(
                Instant::now() < end,
                "timed out waiting for client; last snapshot {v}"
            );
            sleep(Duration::from_millis(150));
        }
    }
}
struct Journal {
    bin: PathBuf,
    contracts: PathBuf,
    scope: String,
    writer: String,
    dir: PathBuf,
    revision: u64,
    memory: Value,
}
impl Journal {
    fn db(&self, args: &[&str]) -> Result<Vec<u8>> {
        call(&self.bin, args)
    }
    fn save(
        &mut self,
        phase: &str,
        snap: &Value,
        why: &str,
        intent: Option<&Value>,
    ) -> Result<Value> {
        let rev = self.revision + 1;
        let id = format!("frame.{rev}");
        let ev = format!("obs.{rev}");
        let raw = self.dir.join(format!("{ev}.json"));
        put(&raw, snap)?;
        self.db(&[
            "ingest",
            ACTOR,
            &self.scope,
            &self.writer,
            &ev,
            "private.fixture",
            "1",
            &self.scope,
            "local.client",
            &self.scope,
            &rev.to_string(),
            raw.to_str().unwrap(),
        ])?;
        let frame = json!({"version":1,"agent":ACTOR,"branch":self.scope,"revision":rev,"phase":phase,"reason":why,"embodiment_epoch":snap["epoch"],"death_event_id":snap["death_event_id"],"source_session":snap["source_session"],"observation_id":ev,"retained_memory":self.memory,"scheduled_action":intent});
        let path = self.dir.join(format!("{id}.json"));
        put(&path, &frame)?;
        let hash = digest(&path)?;
        let predicted = self.revision.to_string();
        let mut args = vec![
            "commit",
            ACTOR,
            &self.scope,
            &self.writer,
            &predicted,
            &id,
            path.to_str().unwrap(),
            &hash,
            "--input",
            &ev,
        ];
        let binding;
        if let Some(intent) = intent {
            let action = string(intent, "action_id")?;
            let payload = self.dir.join(format!("{action}.json"));
            put(&payload, intent)?;
            call(
                &self.contracts,
                &[
                    "record",
                    "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent",
                    payload.to_str().unwrap(),
                ],
            )?;
            binding = format!("{action}={}", payload.display());
            args.extend(["--message", &binding]);
        }
        ensure!(
            String::from_utf8(self.db(&args)?)?.trim() == rev.to_string(),
            "commit mismatch"
        );
        self.revision = rev;
        Ok(frame)
    }
    fn outbox(&self, id: &str) -> Result<String> {
        Ok(
            String::from_utf8(self.db(&["outbox", ACTOR, &self.scope, id])?)?
                .trim()
                .to_string(),
        )
    }
    fn intent(&self, s: &Value) -> Result<Value> {
        let e = num(s, "epoch")?;
        let tick = num(s, "game_time")?;
        let w: u64 = self.writer.parse()?;
        let stamp = String::from_utf8(call(Path::new("date"), &["-u", "+%Y-%m-%dT%H:%M:%SZ"])?)?;
        Ok(
            json!({"schema_version":2,"kind":"action_intent","record_id":format!("intent.respawn.{e}"),"identity":{"agent_id":ACTOR,"branch_id":self.scope,"run_id":self.scope},"source":{"source_id":"ordinary.lifecycle","source_boot_id":self.scope,"source_seq":self.revision+1},"action_id":format!("respawn.{e}"),"state":{"agent_id":ACTOR,"branch_id":self.scope,"state_revision":self.revision,"writer_epoch":w,"model_bundle_id":"reference.lifecycle","config_digest":format!("sha256:{}",Sha256::digest(CONFIG.as_bytes()).iter().map(|x|format!("{x:02x}")).collect::<String>())},"clock":{"world_id":"private.fixture","world_epoch":1,"world_boot_id":self.scope,"game_tick":tick,"world_sim_time_ms":tick*50,"core_step":self.revision,"sim_time_ms":tick*50,"received_at":stamp.trim()},"parent_intent_id":format!("lifecycle.{e}"),"step_id":format!("step.respawn.{e}"),"embodiment_epoch":e,"goal_epoch":1,"lease_duration_ms":10000,"not_before_game_tick":tick,"expires_game_tick":tick+200,"command":{"type":"respawn","death_event_id":s["death_event_id"],"dead_embodiment_epoch":e},"preconditions":[],"command_ttl_ms":10000,"goal_ref":null,"retry_policy":"reconcile_before_retry"}),
        )
    }
}
pub(super) fn read(store: &Path, scope: &str) -> Result<Value> {
    let latest: Value = serde_json::from_slice(&call(store, &["replay", ACTOR, scope])?)?;
    let n = num(&latest, "revision")?;
    let first: Value = serde_json::from_slice(&call(store, &["replay", ACTOR, scope, "1"])?)?;
    let input: Value = serde_json::from_slice(&call(store, &["input", ACTOR, scope, "obs.1"])?)?;
    let memory = &first["retained_memory"];
    ensure!(
        memory["own_inventory_before_first_death"] == input["slots"]
            && memory["position"] == input["absolute_pos"]
            && memory["source_session"] == input["source_session"]
            && memory["packet_seq"] == input["packet_seq"],
        "initial memory does not resolve to source observation"
    );
    let mut history = Vec::new();
    let mut last_epoch = 0;
    for i in 1..=n {
        let f: Value =
            serde_json::from_slice(&call(store, &["replay", ACTOR, scope, &i.to_string()])?)?;
        let o: Value = serde_json::from_slice(&call(
            store,
            &["input", ACTOR, scope, &string(&f, "observation_id")?],
        )?)?;
        let e = num(&f, "embodiment_epoch")?;
        ensure!(
            f["revision"] == i
                && f["branch"] == scope
                && f["agent"] == ACTOR
                && f["retained_memory"] == first["retained_memory"]
                && f["source_session"] == o["source_session"]
                && e >= last_epoch
                && e <= last_epoch + 1
                && o["epoch"] == e,
            "invalid durable lifecycle chain"
        );
        last_epoch = e;
        history.push(json!({"revision":i,"phase":f["phase"],"epoch":e,"input":f["observation_id"],"death_event_id":f["death_event_id"]}));
    }
    let outbound = String::from_utf8(call(store, &["outbox", ACTOR, scope])?)?;
    Ok(
        json!({"agent":ACTOR,"scope":scope,"latest":latest,"history":history,"outbox":outbound.lines().collect::<Vec<_>>(),"retained_memory_verified":true,"automatically_redispatched":false}),
    )
}
pub(super) fn claim_and_crash(
    store: &Path,
    scope: &str,
    writer: &str,
    id: &str,
    session: &str,
    deadline: &str,
) -> Result<()> {
    let raw = call(store, &["claim", ACTOR, scope, writer, id])?;
    let intent: Value = serde_json::from_slice(&raw)?;
    println!(
        "{}",
        json!({"op":"dispatch","intent":intent,"session":session,"deadline_monotonic_ms":deadline.parse::<u64>()?})
    );
    std::io::stdout().flush()?;
    // Crash this separate coordinator process after durable claim and IPC send.
    std::process::exit(75)
}
fn oracle(
    c: &mut Console,
    s: &mut OwnedChild,
    serverlog: &Path,
    root: &Path,
    id: &str,
    field: &str,
) -> Result<String> {
    let start = fs::metadata(serverlog)?.len() as usize;
    c.send(
        s.child.stdin.as_mut().unwrap(),
        &format!("data get entity {ACTOR} {field}"),
    )?;
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        let log = fs::read_to_string(serverlog)?;
        let suffix = log.get(start..).unwrap_or("");
        if let Some(line) = suffix.lines().find(|line| {
            line.contains("entity data")
                || line.contains("No entity")
                || line.contains("found no elements")
        }) {
            fs::write(root.join(format!("oracle-{id}.txt")), line)?;
            return Ok(line.into());
        }
        ensure!(Instant::now() < end, "no server health oracle: {suffix}");
        sleep(Duration::from_millis(40));
    }
}
pub(super) fn run(
    pumpkin: &Path,
    store: &Path,
    contracts: &Path,
    root: &Path,
    port: NonZeroU16,
) -> Result<()> {
    let pumpkin = pumpkin.canonicalize()?;
    let store = store.canonicalize()?;
    let contracts = contracts.canonicalize()?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let root = root.canonicalize()?;
    let work = root.join("server");
    fs::create_dir(&work)?;
    fs::write(
        work.join("pumpkin.toml"),
        CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}")),
    )?;
    let scope = format!(
        "respawn-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    call(&store, &["init"])?;
    let writer = String::from_utf8(call(&store, &["acquire", ACTOR, &scope])?)?
        .trim()
        .to_string();
    let exe = std::env::current_exe()?;
    let player = exe.with_file_name("emo-minecraft-probe");
    let mut pins = File::create(root.join("binaries.sha256"))?;
    for bin in [&exe, &player, &store, &contracts, &pumpkin] {
        writeln!(pins, "{}  {}", digest(bin)?, bin.display())?;
    }
    let mut j = Journal {
        bin: store,
        contracts,
        scope: scope.clone(),
        writer,
        dir: root.clone(),
        revision: 0,
        memory: Value::Null,
    };
    fs::write(root.join("scope.txt"), &scope)?;
    let serverlog = root.join("server.log");
    let log = File::create(&serverlog)?;
    let mut server = OwnedChild::spawn(
        Command::new(pumpkin)
            .current_dir(&work)
            .env_remove("EMO_DATABASE_URL")
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log),
        true,
    )?;
    wait_log(&serverlog, "Server is now running", &mut server)?;
    let mut c = Console {
        audit: File::create(root.join("commands"))?,
    };
    let mut child = respawn_admission::spawn(
        Command::new(player)
            .args(["_respawn-live", &port.to_string(), ACTOR])
            .current_dir(&root)
            .env_remove("EMO_DATABASE_URL")
            .env("EMO_ACTION_BRANCH", &scope)
            .env("EMO_ACTION_WRITER_EPOCH", &j.writer)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create(root.join("player.log"))?),
        ACTOR,
        scope.clone(),
        j.writer.parse()?,
        "action_id",
    )?;
    let lines = BufReader::new(child.child.stdout.take().unwrap());
    let mut p = Player {
        child,
        lines,
        audit: File::create(root.join("player.jsonl"))?,
    };
    let session = string(&p.read()?, "session")?;
    let command = |c: &mut Console, s: &mut OwnedChild, cmd: &str| {
        c.send(s.child.stdin.as_mut().unwrap(), cmd)
    };
    command(&mut c, &mut server, &format!("give {ACTOR} apple 1"))?;
    let initial = p.until(
        |v| {
            v["absolute_pos"].is_array()
                && v["slots"].is_array()
                && v["game_time"].is_u64()
                && v["slots"].as_array().is_some_and(|s| {
                    s.iter().any(|x| {
                        x["item_ref"]
                            .as_str()
                            .is_some_and(|id| id.ends_with("apple"))
                    })
                })
        },
        10,
    )?;
    j.memory = json!({"kind":"observed_episode","source_session":session,"own_inventory_before_first_death":initial["slots"],"position":initial["absolute_pos"],"packet_seq":initial["packet_seq"]});
    j.save("alive", &initial, "actual predeath observation", None)?;
    let denied=p.send(&json!({"op":"dispatch","intent":j.intent(&initial)?,"session":session,"deadline_monotonic_ms":num(&initial,"monotonic_ms")?+10000}))?;
    ensure!(
        denied["rejected"].is_string(),
        "respawn admitted while live"
    );
    let mut summary = vec![];
    for (round, lost) in [(1, false), (2, true)] {
        let old = (round - 1) * 2 + 1;
        if round == 2 {
            // Pumpkin protects the newly loaded body during its loading window.
            sleep(Duration::from_secs(6));
        }
        command(&mut c, &mut server, &format!("kill {ACTOR}"))?;
        let d = p.until(
            |v| v["epoch"] == old + 1 && v["death_seq"].is_number() && v["respawn_seq"].is_null(),
            10,
        )?;
        j.save(
            "dead",
            &d,
            "own death invalidated all former actions and leases",
            None,
        )?;
        let no = p.send(&json!({"op":"normal","epoch":old}))?;
        ensure!(
            no["rejected"].is_string(),
            "stale action admitted after death"
        );
        sleep(Duration::from_secs(2));
        let stayed = p.observe()?;
        ensure!(
            stayed["epoch"] == old + 1
                && stayed["outbound_respawn_packets"] == round - 1
                && stayed["enqueued"] == false
                && stayed["respawn_seq"].is_null()
                && stayed["normal_admitted"] == false,
            "automatic respawn or old grant survived"
        );
        let dead_oracle = oracle(
            &mut c,
            &mut server,
            &serverlog,
            &root,
            &format!("dead-{round}"),
            "Health",
        )?;
        ensure!(
            matches!(dead_oracle.split_whitespace().last(), Some("0.0f" | "0f")),
            "unexpected dead oracle: {dead_oracle}"
        );
        let current = p.send(&json!({"op":"prepare"}))?["ok"].clone();
        let intent = j.intent(&current)?;
        let id = string(&intent, "action_id")?;
        let mut wrong = intent.clone();
        wrong["command"]["death_event_id"] = json!("other.death");
        ensure!(p.send(&json!({"op":"dispatch","intent":wrong,"session":session,"deadline_monotonic_ms":num(&current,"grant_deadline")?}))?["rejected"].is_string(),"wrong death admitted");

        let ttl = num(&current, "grant_deadline")?;
        j.save(
            "respawn_committed",
            &current,
            "outbox selected by lifecycle",
            Some(&intent),
        )?;
        ensure!(
            j.outbox(&id)?.ends_with("PENDING"),
            "intent missing before dispatch"
        );
        let sent = if lost {
            let pipe = p
                .child
                .child
                .stdin
                .as_ref()
                .unwrap()
                .as_fd()
                .try_clone_to_owned()?;
            let exit = Command::new(&exe)
                .arg("_respawn-claim-crash")
                .arg(&j.bin)
                .args([&scope, &j.writer, &id, &session, &ttl.to_string()])
                .stdout(pipe)
                .status()?;
            ensure!(
                exit.code() == Some(75),
                "coordinator crash case did not reach IPC"
            );
            let queued = p.read()?; // local diagnostic before takeover, no world receipt
            let recovered: Value = serde_json::from_slice(&call(
                &exe,
                &["respawn-read", j.bin.to_str().unwrap(), &scope],
            )?)?;
            let prior = j.writer.clone();
            let takeover = j.db(&["acquire", ACTOR, &scope]);
            if let Err(error) = &takeover {
                let observed = p.observe()?;
                put(
                    &root.join("unresolved-enqueue.json"),
                    &json!({"action":id,"local_result":queued,"observed":observed,"outbox":j.outbox(&id).ok(),"takeover_error":error.to_string()}),
                )?;
            }
            j.writer = String::from_utf8(takeover?)?.trim().into();
            ensure!(
                j.writer.parse::<u64>()? > prior.parse::<u64>()?,
                "recovery failed to fence original coordinator"
            );
            let attempted = Command::new(&j.bin)
                .args(["claim", ACTOR, &scope, &j.writer, &id])
                .output()?;
            ensure!(
                !attempted.status.success(),
                "recovery reissued a claimed action"
            );
            fs::write(
                root.join("recovery-fence.txt"),
                format!(
                    "prior writer={prior}; current writer={}
{}",
                    j.writer,
                    String::from_utf8_lossy(&attempted.stderr)
                ),
            )?;

            put(&root.join("restart-before-reconcile.json"), &recovered)?;
            ensure!(
                j.outbox(&id)?.ends_with("UNKNOWN"),
                "lost result not kept UNKNOWN"
            );
            queued
        } else {
            let raw = j.db(&["claim", ACTOR, &scope, &j.writer, &id])?;
            let selected: Value = serde_json::from_slice(&raw)?;
            ensure!(
                selected == intent && j.outbox(&id)?.ends_with("UNKNOWN"),
                "claim did not bind original intent"
            );
            p.send(&json!({"op":"dispatch","intent":selected,"session":session,"deadline_monotonic_ms":ttl}))?
        };
        if sent["rejected"].is_string() {
            let observed = p.observe()?;
            put(
                &root.join("denied-enqueue.json"),
                &json!({"action":id,"denial":sent,"before":current,"after":observed,"outbox":j.outbox(&id)?}),
            )?;
        }
        ensure!(
            sent["ok"]["enqueued_once"] == id,
            "normal client did not enqueue: {sent}"
        );
        let fresh = p.until(
            |v| v["epoch"] == old + 2 && v["respawn_seq"].is_number(),
            12,
        )?;
        ensure!(
            fresh["outbound_respawn_packets"] == round,
            "unexpected outgoing respawn count"
        );
        j.save(
            "recovering",
            &fresh,
            "own client saw respawn; ordinary actions fenced pending absolute state",
            None,
        )?;
        let wait = p.send(&json!({"op":"normal","epoch":old+2}))?;
        ensure!(wait["rejected"].is_string(), "early readmission");
        let end = Instant::now() + Duration::from_secs(5);
        let mut resync = p.observe()?;
        while resync["resynced"] != true && Instant::now() < end {
            sleep(Duration::from_millis(100));
            resync = p.observe()?;
        }
        let alive_oracle = oracle(
            &mut c,
            &mut server,
            &serverlog,
            &root,
            &format!("alive-{round}"),
            "Health",
        )?;
        ensure!(
            matches!(
                alive_oracle.split_whitespace().last(),
                Some("20.0f" | "20f")
            ),
            "unexpected live oracle: {alive_oracle}"
        );
        if !lost {
            let evidence = root.join(format!("confirmed-{round}.json"));
            put(&evidence, &fresh)?;
            j.db(&[
                "confirm",
                ACTOR,
                &scope,
                &j.writer,
                &id,
                evidence.to_str().unwrap(),
            ])?;
        }
        let status = j.outbox(&id)?;
        ensure!(
            status.ends_with(if lost { "UNKNOWN" } else { "CONFIRMED" }),
            "incorrect terminal delivery"
        );
        let admitted = if resync["resynced"] == true {
            j.save(
                "resynchronized",
                &resync,
                "absolute body facts verified before release",
                None,
            )?;
            let released=p.send(&json!({"op":"release","epoch":old+2,"death_event_id":resync["death_event_id"],"session":session}))?;
            ensure!(
                released["ok"]["normal_admitted"] == true,
                "unable to readmit"
            );
            let accepted = p.send(&json!({"op":"normal","epoch":old+2}))?;
            ensure!(
                accepted["ok"]["normal_admitted"] == true,
                "new epoch rejected"
            );
            j.save(
                "alive",
                &accepted["ok"],
                "coordinator readmitted the freshly observed body",
                None,
            )?;
            if !lost {
                // Pumpkin's independently bounded post-load input window is 60 server ticks.
                // Wait before selecting an ordinary action; never repeat an uncertain action.
                sleep(Duration::from_secs(5));
                p.until(|v| v["game_time"].is_u64(), 4)?;
                let prepared = p.send(&json!({"op":"prepare_look"}))?["ok"].clone();
                let epoch = num(&prepared, "epoch")?;
                let look_id = format!("look.{epoch}");
                let pos = prepared["absolute_pos"][1]
                    .as_array()
                    .ok_or_else(|| eyre!("no absolute position"))?;
                let mut look = j.intent(&prepared)?;
                look["record_id"] = json!(format!("intent.{look_id}"));
                look["action_id"] = json!(look_id);
                look["step_id"] = json!(format!("step.{look_id}"));
                look["command"] = json!({"type":"look_at","position":{"dimension":"minecraft:overworld","x":pos[0].as_f64().unwrap()+2.,"y":pos[1].as_f64().unwrap()+1.62,"z":pos[2]}});
                j.save(
                    "alive",
                    &prepared,
                    "first ordinary post-resync look selected",
                    Some(&look),
                )?;
                let payload = j.db(&["claim", ACTOR, &scope, &j.writer, &look_id])?;
                let look: Value = serde_json::from_slice(&payload)?;
                let accepted=p.send(&json!({"op":"dispatch","intent":look,"session":session,"deadline_monotonic_ms":num(&prepared,"look_deadline")?}))?;
                ensure!(
                    accepted["ok"]["enqueued_once"] == look_id,
                    "normal look not submitted: {accepted}"
                );
                sleep(Duration::from_millis(400));
                let actual = oracle(
                    &mut c,
                    &mut server,
                    &serverlog,
                    &root,
                    "normal-look",
                    "Rotation",
                )?;
                let pair = actual
                    .split_once("entity data: ")
                    .and_then(|(_, v)| v.strip_prefix('[')?.strip_suffix(']'))
                    .ok_or_else(|| eyre!("bad rotation oracle: {actual}"))?;
                let angles: Vec<f64> = pair
                    .split(',')
                    .map(|n| n.trim().trim_end_matches('f').parse())
                    .collect::<Result<_, _>>()?;
                ensure!(angles.len() == 2, "wrong rotation oracle: {actual}");
                let expected = &accepted["ok"];
                let yaw = expected["expected_yaw"]
                    .as_f64()
                    .ok_or_else(|| eyre!("no heading"))?;
                let error = (angles[0] - yaw + 180.).rem_euclid(360.) - 180.;
                ensure!(
                    error.abs() < 0.1
                        && (angles[1] - expected["expected_pitch"].as_f64().unwrap()).abs() < 0.1
                        && yaw.abs() > 1.,
                    "ordinary look not observed by server: {actual} expected {expected}"
                );
                let evidence = root.join("normal-look.json");
                put(
                    &evidence,
                    &json!({"accepted":accepted,"server_rotation":actual}),
                )?;
                j.db(&[
                    "confirm",
                    ACTOR,
                    &scope,
                    &j.writer,
                    &look_id,
                    evidence.to_str().unwrap(),
                ])?;
            }
            true
        } else {
            j.save(
                "paused",
                &resync,
                "absolute postrespawn inventory, position or health unavailable",
                None,
            )?;
            false
        };
        ensure!(
            p.send(&json!({"op":"normal","epoch":old}))?["rejected"].is_string(),
            "stale lease revived"
        );
        summary.push(json!({"round":round,"old_epoch":old,"dead":d,"two_seconds_later":stayed,"actual_respawn":fresh,"absolute":resync,"readmitted":admitted,"delivery":status,"oracle_dead":dead_oracle,"oracle_alive":alive_oracle}));
    }
    let readback = read(&j.bin, &scope)?;
    put(&root.join("state-reader.json"), &readback)?;
    put(
        &root.join("summary.json"),
        &json!({"scope":scope,"rounds":summary,"old_memory_verified":readback["retained_memory_verified"],"observed_respawn_packet_count":summary.last().and_then(|r|r["absolute"]["outbound_respawn_packets"].as_u64()),"official_G05":"NOT_RUN"}),
    )?;
    let i = p.child.child.stdin.as_mut().unwrap();
    writeln!(i, "{{\"op\":\"quit\"}}")?;
    i.flush()?;
    p.child.finish(8)?;
    server.stop()?;
    Ok(())
}
