//! End-to-end checks use the shipped CLI and the sibling emo-observer binary.
use persistence::{Delivery, Scope, Store, digest};
use postgres::{Client, NoTls};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_emo-local-runner"))
        .args(args)
        .output()
        .unwrap()
}
fn ok(args: &[&str]) -> Value {
    let o = run(args);
    assert!(
        o.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap()
}
struct Owner(Child, Option<String>);
impl Owner {
    fn spawn(args: &[&str], root: &Path) -> Self {
        let prior = match fs::read(root.join("state/runtime.json")) {
            Ok(bytes) => Some(
                serde_json::from_slice::<Value>(&bytes).unwrap()["generation"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => panic!("cannot inspect prior runtime: {e}"),
        };
        Self(
            Command::new(env!("CARGO_BIN_EXE_emo-local-runner"))
                .args(args)
                .stdout(File::create(root.join("owner.stdout")).unwrap())
                .stderr(File::create(root.join("owner.stderr")).unwrap())
                .spawn()
                .unwrap(),
            prior,
        )
    }
    fn exited(&mut self) {
        assert!(self.0.wait().unwrap().success())
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn root(name: &str) -> PathBuf {
    let parent = env::var_os("EMO_RUNNER_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let path = parent.join(format!(
        "runner-{name}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&path).unwrap();
    path
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Selection,
    Claim,
    Effect,
    Complete,
}
use Boundary::*;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    run_id: String,
    revision: u64,
    sha256: String,
}

impl Boundary {
    fn revision(self) -> u64 {
        if self == Complete { 5 } else { 2 }
    }

    // "unresolved" also covers the scene before a selection is committed.
    // The owner publishes accepted.json only after the step has returned.
    fn acknowledged(
        self,
        marker: &Marker,
        status: &Value,
        agent: &str,
        pid: u32,
        previous: Option<&str>,
    ) -> bool {
        let life = &status["life"];
        let state = &status["state"];
        let runtime = &status["runtime"];
        let request = format!("local.{}.0001", marker.run_id);
        let action = &state["outstanding_intent"];
        let message = format!("action.{request}");
        if marker.revision != self.revision()
            || life["run_id"] != marker.run_id
            || life["spec"]["agent"] != agent
            || life["spec"]["branch"] != "main"
            || state["accepted_revision"] != marker.revision
            || state["accepted_frames"] != marker.revision
            || state["frame_sha256"] != marker.sha256
            || state["pending_inputs"] != json!([])
            || status["active"] != true
            || status["owner"] != "serving"
            || runtime["phase"] != "serving"
            || runtime["owner_pid"] != pid
            || runtime["generation"]
                .as_str()
                .is_none_or(|g| g.is_empty() || Some(g) == previous)
            || status["observer_url"] != runtime["observer_url"]
            || status["observer_url"]
                .as_str()
                .is_none_or(|url| !url.starts_with("http://127.0.0.1:"))
        {
            return false;
        }
        if self == Complete {
            return state["phase"] == "completed"
                && state["reference_phase"] == "settled"
                && state["completed_steps"] == 2
                && state["outstanding_request"].is_null()
                && action.is_null()
                && state["dispatch"].is_null();
        }
        state["phase"] == "unresolved"
            && state["reference_phase"] == "selected"
            && state["completed_steps"] == 0
            && state["outstanding_request"] == request
            && action["agent"] == agent
            && action["branch"] == "main"
            && action["request"] == request
            && action["revision"] == 2
            && action["message_id"] == message
            && state["dispatch"]["id"] == message
            && state["dispatch"]["status"]
                == if self == Selection {
                    "PENDING"
                } else {
                    "UNKNOWN"
                }
    }
}

fn poll(path: &str, boundary: Boundary, owner: &mut Owner) -> Value {
    let until = Instant::now() + Duration::from_secs(30);
    let root = Path::new(path).parent().unwrap();
    let agent = root.file_name().unwrap().to_str().unwrap();
    let accepted = Path::new(path).join("accepted.json");
    let mut last = String::from("no marker");
    loop {
        let log = root.join("owner.stderr");
        assert!(
            owner.0.try_wait().unwrap().is_none(),
            "owner exited awaiting {boundary:?}, last {last}, see {}",
            log.display()
        );
        assert!(
            Instant::now() < until,
            "timeout awaiting {boundary:?}, last {last}, see {}",
            log.display()
        );
        match fs::read(&accepted) {
            Ok(raw) => {
                let marker: Marker = serde_json::from_slice(&raw).unwrap();
                assert!(
                    !marker.run_id.is_empty() && hex::decode(&marker.sha256).unwrap().len() == 32
                );
                assert!(
                    (1..=boundary.revision()).contains(&marker.revision),
                    "unexpected {marker:?}"
                );
                last = format!("{marker:?}");
                if marker.revision == boundary.revision() {
                    let status = ok(&["status", path]);
                    last.push_str(&format!(" runtime {}", status["runtime"]));
                    // A cold resume can initially expose the previous owner's
                    // marker and runtime until the new owner is serving.
                    if status["active"] == true
                        && status["owner"] == "serving"
                        && status["runtime"]["owner_pid"] == owner.0.id()
                    {
                        assert!(
                            boundary.acknowledged(
                                &marker,
                                &status,
                                agent,
                                owner.0.id(),
                                owner.1.as_deref()
                            ),
                            "contradiction at {boundary:?} with {marker:?}: {status}"
                        );
                        assert!(
                            owner.0.try_wait().unwrap().is_none(),
                            "owner exited at {boundary:?}, see {}",
                            log.display()
                        );
                        return status;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("cannot read {}: {e}", accepted.display()),
        }
        thread::sleep(Duration::from_millis(70));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
struct Counts {
    commands: i64,
    claims: i64,
    effects: i64,
    sequence: i64,
    confirmed: i64,
    results: i64,
    settled: i64,
}

impl Boundary {
    fn counts(self) -> Counts {
        if self == Complete {
            return Counts {
                commands: 2,
                claims: 2,
                effects: 2,
                sequence: 2,
                confirmed: 2,
                results: 2,
                settled: 2,
            };
        }
        Counts {
            commands: 1,
            claims: i64::from(self != Selection),
            effects: i64::from(self == Effect),
            sequence: i64::from(self == Effect),
            confirmed: 0,
            results: 0,
            settled: 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Evidence {
    frame: Vec<u8>,
    command: Vec<u8>,
    effect: Option<Vec<u8>>,
    counts: Counts,
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(digest(bytes))
}

// One read-only statement samples the register and every delivery stage.
// Selection and claim are deliberately distinguished from fixture effects,
// even though claim and effect are both UNKNOWN in the public CLI.
fn observe(root: &Path, stage: &str, boundary: Boundary, status: &Value) -> Evidence {
    let agent = root.file_name().unwrap().to_str().unwrap();
    let run = status["life"]["run_id"].as_str().unwrap();
    let request = format!("local.{run}.0001");
    let message = format!("action.{request}");
    let mut db = Client::connect(&env::var("EMO_DATABASE_URL").unwrap(), NoTls).unwrap();
    let row=db.query_one(
        "SELECT f.state_bytes, m.payload, w.evidence, r.sequence,
           (SELECT count(*) FROM emo_store.outbound_messages WHERE agent_id=$1 AND branch_id='main'),
           (SELECT count(*) FROM emo_store.dispatch_claims WHERE agent_id=$1 AND branch_id='main'),
           (SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch='main'),
           (SELECT count(*) FROM emo_store.dispatch_receipts WHERE agent_id=$1 AND branch_id='main'),
           (SELECT count(*) FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id='main' AND record_id LIKE 'result.%'),
           (SELECT count(*) FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id='main' AND commit_id LIKE 'settle.%'),
           c.message_id IS NOT NULL, d.evidence, i.payload
         FROM emo_store.outbound_messages m
         JOIN emo_store.core_frames f USING(agent_id,branch_id,revision)
         JOIN emo_reference_world.registers r ON (r.agent,r.branch)=(m.agent_id,m.branch_id)
         LEFT JOIN emo_reference_world.receipts w ON (w.agent,w.branch,w.action_id,w.sequence)=(r.agent,r.branch,m.message_id,1)
         LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
         LEFT JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
         LEFT JOIN emo_store.input_journal i ON (i.agent_id,i.branch_id,i.record_id)=(m.agent_id,m.branch_id,$3)
         WHERE m.agent_id=$1 AND m.branch_id='main' AND m.message_id=$2 AND m.revision=2",
        &[&agent,&message,&format!("result.{request}")]).unwrap();
    let evidence = Evidence {
        frame: row.get(0),
        command: row.get(1),
        effect: row.get(2),
        counts: Counts {
            sequence: row.get(3),
            commands: row.get(4),
            claims: row.get(5),
            effects: row.get(6),
            confirmed: row.get(7),
            results: row.get(8),
            settled: row.get(9),
        },
    };
    assert_eq!(evidence.counts, boundary.counts());
    assert_eq!(row.get::<_, bool>(10), boundary != Selection);
    let confirmed = if boundary == Complete {
        evidence.effect.as_deref()
    } else {
        None
    };
    for col in [11, 12] {
        assert_eq!(row.get::<_, Option<&[u8]>>(col), confirmed);
    }
    let frame: Value = serde_json::from_slice(&evidence.frame).unwrap();
    let action: Value = serde_json::from_slice(&evidence.command).unwrap();
    assert_eq!(frame["open"], action);
    assert_eq!(action["request"], request);
    assert_eq!(action["message_id"], message);
    assert_eq!(action["agent"], agent);
    assert_eq!(action["branch"], "main");
    if boundary != Complete {
        assert_eq!(status["state"]["outstanding_intent"], action);
        assert_eq!(status["state"]["frame_sha256"], hash(&evidence.frame));
    }
    let addr = status["observer_url"].as_str().unwrap();
    assert_eq!(export(addr, "state", "2"), evidence.frame);
    assert_eq!(export(addr, "command", &message), evidence.command);
    assert_eq!(
        evidence.effect.is_some(),
        matches!(boundary, Effect | Complete)
    );
    if let Some(raw) = &evidence.effect {
        let receipt: Value = serde_json::from_slice(raw).unwrap();
        assert_eq!(receipt["intent"], action);
        assert_eq!(receipt["intent_sha256"], hash(&evidence.command));
        assert_eq!(receipt["after"]["sequence"], 1);
        fs::write(root.join(format!("{stage}.world.json")), raw).unwrap();
    }
    let marker: Marker =
        serde_json::from_slice(&fs::read(root.join("state/accepted.json")).unwrap()).unwrap();
    assert_eq!(marker.sha256, status["state"]["frame_sha256"]);
    let saved = json!({"boundary":format!("{boundary:?}"),"generation":status["runtime"]["generation"],
        "accepted":marker,"state":status["state"],"counts":evidence.counts,"message":message,
        "selection_sha256":hash(&evidence.frame),"command_sha256":hash(&evidence.command),
        "world_sha256":evidence.effect.as_deref().map(hash)});
    fs::write(
        root.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&saved).unwrap(),
    )
    .unwrap();
    evidence
}

fn export(address: &str, kind: &str, id: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(address.trim_start_matches("http://")).unwrap();
    write!(
        stream,
        "GET /export/{kind}/{id} HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    assert!(
        bytes.starts_with(b"HTTP/1.0 200") || bytes.starts_with(b"HTTP/1.1 200"),
        "failed export {id}"
    );
    let offset = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    bytes[offset..].to_vec()
}
#[test]
#[ignore = "requires private PostgreSQL, provisioned SELECT-only observer login and built emo-observer"]
fn interrupted_effect_resumes_one_original_request_and_exports_immutable_bytes() {
    let root = root("effect");
    let path = root.join("state");
    let p = path.to_str().unwrap();
    let agent = root.file_name().unwrap().to_str().unwrap();
    let mut first = Owner::spawn(
        &[
            "start",
            p,
            agent,
            "main",
            "--steps",
            "2",
            "--interval-ms",
            "60",
            "--pause-after",
            "effect",
        ],
        &root,
    );
    let waiting = poll(p, Effect, &mut first);
    let paused = observe(&root, "paused", Effect, &waiting);
    let state = &waiting["state"];
    assert_eq!(state["accepted_revision"], 2);
    assert_eq!(state["dispatch"]["status"], "UNKNOWN");
    let request = state["outstanding_request"].as_str().unwrap();
    assert!(!run(&["resume", p]).status.success());
    let other = root.join("other");
    assert!(
        !run(&["start", other.to_str().unwrap(), agent, "main"])
            .status
            .success()
    );
    let url = waiting["observer_url"].as_str().unwrap();
    let selected = export(url, "state", "2");
    let selected_hash = hex::encode(digest(&selected));
    assert_eq!(state["frame_sha256"], selected_hash);
    let message = state["dispatch"]["id"].as_str().unwrap();
    let command = export(url, "command", message);
    let action: Value = serde_json::from_slice(&command).unwrap();
    assert_eq!(action["request"], request);
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    assert_eq!(ok(&["status", p])["owner"], "interrupted");
    let endpoint = url.trim_start_matches("http://").parse().unwrap();
    let limit = Instant::now() + Duration::from_secs(2);
    while TcpStream::connect_timeout(&endpoint, Duration::from_millis(70)).is_ok() {
        assert!(Instant::now() < limit, "observer survived its killed owner");
        thread::sleep(Duration::from_millis(20));
    }
    let mut second = Owner::spawn(&["resume", p], &root);
    let complete = poll(p, Complete, &mut second);
    let resumed = observe(&root, "resumed", Complete, &complete);
    assert_eq!(paused.command, resumed.command);
    assert_eq!(paused.frame, resumed.frame);
    assert_eq!(paused.effect, resumed.effect);
    let addr = complete["observer_url"].as_str().unwrap();
    assert_eq!(complete["state"]["accepted_revision"], 5);
    assert_eq!(export(addr, "state", "2"), selected);
    assert_eq!(export(addr, "command", message), command);
    let receipt = export(addr, "receipt", message);
    assert_eq!(paused.effect.as_ref().unwrap(), &receipt);
    let physical: Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(physical["intent"], action);
    assert_eq!(export(addr, "input", &format!("result.{request}")), receipt);
    let sc = Scope {
        agent_id: agent,
        branch_id: "main",
    };
    let mut db = Store::connect(&env::var("EMO_DATABASE_URL").unwrap()).unwrap();
    let outbox = db.outbox(sc, None).unwrap();
    assert_eq!(outbox.len(), 2);
    assert!(outbox.iter().all(|r| r.delivery == Delivery::Confirmed));
    for rev in 1..=5 {
        let frame = db.frame(sc, Some(rev)).unwrap().unwrap();
        assert_eq!(export(addr, "state", &rev.to_string()), frame.state);
        if rev == 1 {
            assert_eq!(frame.commit_id, "reference.init");
            continue;
        }
        let id = format!(
            "local.{}.{:04}",
            waiting["life"]["run_id"].as_str().unwrap(),
            rev / 2
        );
        if rev % 2 == 0 {
            assert_eq!(frame.commit_id, format!("select.{id}"));
            assert_eq!(frame.inputs, [format!("scene.{id}")]);
            assert_eq!(frame.message_ids, [format!("action.{id}")]);
        } else {
            assert_eq!(frame.commit_id, format!("settle.{id}"));
            assert_eq!(frame.inputs, [format!("result.{id}")]);
            assert!(frame.message_ids.is_empty());
        }
    }
    fs::write(root.join("selected.json"), selected).unwrap();
    fs::write(root.join("receipt.json"), receipt).unwrap();
    fs::write(
        root.join("complete.json"),
        serde_json::to_vec(&complete).unwrap(),
    )
    .unwrap();
    assert_eq!(ok(&["stop", p])["result"], "stopped");
    second.exited();
    let marker_path = path.join("accepted.json");
    let saved = fs::read(&marker_path).unwrap();
    let mut bad: Value = serde_json::from_slice(&saved).unwrap();
    bad["sha256"] = Value::String("0".repeat(64));
    fs::write(&marker_path, serde_json::to_vec(&bad).unwrap()).unwrap();
    let invalid = run(&["resume", p]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("last locally accepted"));
    assert_eq!(db.outbox(sc, None).unwrap().len(), 2);
    fs::write(marker_path, saved).unwrap();
    let mut terminal = Owner::spawn(&["resume", p], &root);
    assert_eq!(poll(p, Complete, &mut terminal)["state"], complete["state"]);
    ok(&["stop", p]);
    terminal.exited();
    assert_eq!(ok(&["stop", p])["result"], "already_stopped");
}
#[test]
#[ignore = "requires private PostgreSQL, provisioned SELECT-only observer login and built emo-observer"]
fn missing_receipt_stays_open_across_stop_and_cold_resume() {
    for (boundary, delivery, pause) in [
        ("selection", "PENDING", Selection),
        ("claim", "UNKNOWN", Claim),
    ] {
        let root = root(boundary);
        let path = root.join("state");
        let p = path.to_str().unwrap();
        let agent = root.file_name().unwrap().to_str().unwrap();
        let mut one = Owner::spawn(
            &[
                "start",
                p,
                agent,
                "main",
                "--steps",
                "3",
                "--interval-ms",
                "50",
                "--pause-after",
                boundary,
            ],
            &root,
        );
        let first = poll(p, pause, &mut one);
        let paused = observe(&root, "paused", pause, &first);
        assert_eq!(first["state"]["dispatch"]["status"], delivery);
        ok(&["stop", p]);
        one.exited();
        let mut two = Owner::spawn(&["resume", p], &root);
        let second = poll(p, pause, &mut two);
        assert_eq!(observe(&root, "resumed", pause, &second), paused);
        assert_eq!(second["state"], first["state"]);
        thread::sleep(Duration::from_millis(150));
        let later = poll(p, pause, &mut two);
        assert_eq!(observe(&root, "still-open", pause, &later), paused);
        assert_eq!(ok(&["status", p])["state"], first["state"]);
        fs::write(
            root.join("unresolved.json"),
            serde_json::to_vec(&second).unwrap(),
        )
        .unwrap();
        ok(&["stop", p]);
        two.exited();
    }
}

fn fixture() -> (Marker, Value) {
    let marker = Marker {
        run_id: "run".into(),
        revision: 2,
        sha256: "a".repeat(64),
    };
    let url = "http://127.0.0.1:8080";
    let status = json!({"life":{"run_id":"run","spec":{"agent":"a","branch":"main"}},
        "active":true,"owner":"serving","observer_url":url,
        "runtime":{"phase":"serving","owner_pid":17,"generation":"current","observer_url":url},
        "state":{"phase":"unresolved","reference_phase":"selected","accepted_revision":2,
            "accepted_frames":2,"completed_steps":0,"frame_sha256":marker.sha256,
            "pending_inputs":[],"outstanding_request":"local.run.0001",
            "outstanding_intent":{"agent":"a","branch":"main","revision":2,
                "request":"local.run.0001","message_id":"action.local.run.0001"},
            "dispatch":{"id":"action.local.run.0001","status":"UNKNOWN"}}});
    (marker, status)
}
#[test]
fn unapplied_scene_is_unresolved_before_owner_acknowledges_selection() {
    let (mut marker, mut status) = fixture();
    marker.revision = 1;
    assert!(!Effect.acknowledged(&marker, &status, "a", 17, None));
    let s = &mut status["state"];
    s["reference_phase"] = json!("initial");
    s["accepted_revision"] = json!(1);
    s["accepted_frames"] = json!(1);
    s["pending_inputs"] = json!(["scene.local.run.0001"]);
    s["dispatch"] = Value::Null;
    s["outstanding_intent"] = Value::Null;
    assert_eq!(status["state"]["phase"], "unresolved");
    assert!(status["observer_url"].is_string());
    for boundary in [Selection, Claim, Effect] {
        assert!(!boundary.acknowledged(&marker, &status, "a", 17, None));
    }
}

#[test]
fn stale_marker_or_foreign_run_frame_owner_and_request_are_rejected() {
    let (mut marker, status) = fixture();
    let check = |m: &Marker, v: &Value| Effect.acknowledged(m, v, "a", 17, Some("previous"));
    assert!(check(&marker, &status));
    for (field, bad) in [
        ("/life/run_id", json!("elsewhere")),
        ("/state/frame_sha256", json!("b".repeat(64))),
        ("/runtime/owner_pid", json!(16)),
        ("/runtime/generation", json!("previous")),
        ("/runtime/observer_url", json!("http://127.0.0.1:8081")),
        ("/active", json!(false)),
        ("/owner", json!("starting")),
        ("/state/outstanding_intent/agent", json!("other")),
        ("/state/outstanding_intent/request", json!("local.run.0002")),
        ("/state/dispatch/id", json!("unrelated")),
        ("/state/pending_inputs", json!(["result.local.run.0001"])),
    ] {
        let mut changed = status.clone();
        *changed.pointer_mut(field).unwrap() = bad;
        assert!(!check(&marker, &changed), "accepted {field}");
    }
    marker.run_id = "unrelated".into();
    assert!(!check(&marker, &status));
}

#[test]
fn distinguish_pending_claim_and_effect_by_durable_counts() {
    let (marker, mut status) = fixture();
    let pending = Counts {
        commands: 1,
        claims: 0,
        effects: 0,
        sequence: 0,
        confirmed: 0,
        results: 0,
        settled: 0,
    };
    let claimed = Counts {
        claims: 1,
        ..pending
    };
    let applied = Counts {
        effects: 1,
        sequence: 1,
        ..claimed
    };
    for (delivery, saved, expected) in [
        ("PENDING", pending, Selection),
        ("UNKNOWN", claimed, Claim),
        ("UNKNOWN", applied, Effect),
    ] {
        status["state"]["dispatch"]["status"] = json!(delivery);
        for boundary in [Selection, Claim, Effect] {
            let matches = |observed| {
                boundary.acknowledged(&marker, &status, "a", 17, None)
                    && observed == boundary.counts()
            };
            assert_eq!(matches(saved), boundary == expected);
            assert!(!matches(Counts {
                confirmed: 1,
                ..saved
            }));
            assert!(!matches(Counts {
                sequence: 2,
                ..saved
            }));
            assert!(!matches(Counts {
                results: 1,
                ..saved
            }));
        }
    }
    status["state"]["dispatch"]["status"] = json!("PENDING");
    assert!(!Claim.acknowledged(&marker, &status, "a", 17, None));
    assert!(!Effect.acknowledged(&marker, &status, "a", 17, None));
}
