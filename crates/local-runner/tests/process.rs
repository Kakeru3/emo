//! End-to-end checks use the shipped CLI and the sibling emo-observer binary.
use persistence::{Delivery, Scope, Store, digest};
use serde_json::Value;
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
struct Owner(Child);
impl Owner {
    fn spawn(args: &[&str], root: &Path) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_emo-local-runner"))
                .args(args)
                .stdout(File::create(root.join("owner.stdout")).unwrap())
                .stderr(File::create(root.join("owner.stderr")).unwrap())
                .spawn()
                .unwrap(),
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
fn poll(path: &str, phase: &str, owner: &mut Owner) -> Value {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            owner.0.try_wait().unwrap().is_none(),
            "owner exited; see {}",
            Path::new(path)
                .parent()
                .unwrap()
                .join("owner.stderr")
                .display()
        );
        let output = run(&["status", path]);
        if output.status.success() {
            let v: Value = serde_json::from_slice(&output.stdout).unwrap();
            if v["state"]["phase"] == phase && v["observer_url"].is_string() {
                return v;
            }
        }
        assert!(Instant::now() < until, "timeout awaiting {phase} at {path}");
        thread::sleep(Duration::from_millis(70));
    }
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
    let waiting = poll(p, "unresolved", &mut first);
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
    let complete = poll(p, "completed", &mut second);
    let addr = complete["observer_url"].as_str().unwrap();
    assert_eq!(complete["state"]["accepted_revision"], 5);
    assert_eq!(export(addr, "state", "2"), selected);
    assert_eq!(export(addr, "command", message), command);
    let receipt = export(addr, "receipt", message);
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
        assert_eq!(
            export(addr, "state", &rev.to_string()),
            db.frame(sc, Some(rev)).unwrap().unwrap().state
        );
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
    assert_eq!(
        poll(p, "completed", &mut terminal)["state"],
        complete["state"]
    );
    ok(&["stop", p]);
    terminal.exited();
    assert_eq!(ok(&["stop", p])["result"], "already_stopped");
}
#[test]
#[ignore = "requires private PostgreSQL, provisioned SELECT-only observer login and built emo-observer"]
fn missing_receipt_stays_open_across_stop_and_cold_resume() {
    for (boundary, delivery) in [("selection", "PENDING"), ("claim", "UNKNOWN")] {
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
        let first = poll(p, "unresolved", &mut one);
        assert_eq!(first["state"]["dispatch"]["status"], delivery);
        ok(&["stop", p]);
        one.exited();
        let mut two = Owner::spawn(&["resume", p], &root);
        let second = poll(p, "unresolved", &mut two);
        assert_eq!(second["state"], first["state"]);
        thread::sleep(Duration::from_millis(150));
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
