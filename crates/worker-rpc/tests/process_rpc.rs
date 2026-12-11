#[path = "support/pki.rs"]
mod pki;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;
const BIN: &str = env!("CARGO_BIN_EXE_worker-rpc");
struct Lab {
    tmp: TempDir,
    server: Child,
    addr: String,
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}
impl Lab {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        pki::create(&dir.join("keys")).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../language-worker/fixtures");
        for name in ["task", "intent", "view", "control"] {
            fs::copy(
                fixtures.join(format!("{name}.json")),
                dir.join(format!("{name}.json")),
            )
            .unwrap();
        }
        let mut server = Command::new(BIN)
            .args(["serve", "--listen", "127.0.0.1:0", "--keys"])
            .arg(dir.join("keys/worker"))
            .arg("--inputs")
            .arg(dir)
            .arg("--blobs")
            .arg(dir.join("blobs"))
            .arg("--llama-completion")
            .arg(std::env::var_os("EMO_LLAMA_COMPLETION").unwrap_or_else(|| "unconfigured".into()))
            .arg("--model")
            .arg(std::env::var_os("EMO_VERBAL_MODEL").unwrap_or_else(|| "unconfigured".into()))
            .stdout(Stdio::piped())
            .stderr(fs::File::create(dir.join("server.log")).unwrap())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let addr = line.trim().strip_prefix("listening ").unwrap().to_string();
        Self { tmp, server, addr }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }
    fn cli(&self, verb: &str, role: &str) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg(verb)
            .arg("--address")
            .arg(&self.addr)
            .arg("--keys")
            .arg(self.path(&format!("keys/{role}")))
            .arg("--inputs")
            .arg(self.tmp.path());
        if verb == "submit" {
            cmd.arg("--blobs")
                .arg(self.path("blobs"))
                .arg("--identity")
                .arg(role);
        }
        cmd
    }
    fn submit(&self) -> Command {
        self.cli("submit", "coordinator")
    }
    fn cancel(&self, id: &str, g: &str) -> Output {
        self.cli("cancel", "coordinator")
            .args(["--request-id", id, "--generation", g])
            .output()
            .unwrap()
    }
    fn log(&self) -> String {
        fs::read_to_string(self.path("server.log")).unwrap()
    }
    fn wait_log(&self, needle: &str) {
        let until = Instant::now() + Duration::from_secs(10);
        while !self.log().contains(needle) {
            assert!(Instant::now() < until, "{}", self.log());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn edit(&self, f: impl FnOnce(&mut Value)) {
        let p = self.path("control.json");
        let mut v: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        f(&mut v);
        worker_rpc::atomic_write(&p, &serde_json::to_vec(&v).unwrap()).unwrap();
    }
}
fn good(o: Output) -> Value {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}
fn rejected(o: Output) -> String {
    assert!(
        !o.status.success(),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    String::from_utf8(o.stderr).unwrap()
}
fn background(mut c: Command) -> Child {
    c.stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn same_ca_guest_role_is_denied_and_preexecute_cancel_is_idempotent() {
    let l = Lab::new();
    assert!(rejected(l.cli("submit", "guest").output().unwrap()).contains("coordinator role"));
    let before = good(l.cancel("cancel.1", "1"));
    assert_eq!(before["disposition"], 3);
    assert_eq!(before, good(l.cancel("cancel.1", "1")));
    assert!(rejected(l.cancel("cancel.1", "2")).contains("conflict"));
    assert!(rejected(l.submit().output().unwrap()).contains("cancelled"));
    assert!(!l.log().contains("execute_started"));
}
#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn real_inference_retries_reuse_result_and_coordinator_keeps_ticking() {
    let l = Lab::new();
    l.edit(|v| v["sim_ms"] = json!(120100));
    let a = background(l.submit());
    l.wait_log("llama.cpp inference started");
    let b = background(l.submit());
    l.edit(|v| v["state"]["state_revision"] = json!(1201));
    let first = good(a.wait_with_output().unwrap());
    let second = good(b.wait_with_output().unwrap());
    assert_eq!(first["disposition"], "received_for_review");
    assert!(first["scheduler_ticks"].as_u64().unwrap() > 0);
    assert_eq!(first["result_sha256"], second["result_sha256"]);
    assert_eq!(first["utterance"]["based_on"]["state_revision"], 1200);
    assert_eq!(first["utterance"]["direct_dispatch_allowed"], false);
    assert!(!first["utterance"]["text"].as_str().unwrap().is_empty());
    let replay = good(l.submit().output().unwrap());
    assert_eq!(first["result_sha256"], replay["result_sha256"]);
    l.edit(|v| v["sim_ms"] = json!(120050));
    let rolled_back = rejected(l.submit().output().unwrap());
    assert!(
        rolled_back.contains("logical_clock_regression"),
        "{rolled_back}"
    );
    assert_eq!(l.log().matches("execute_started").count(), 1);
    assert_eq!(good(l.cancel("terminal.1", "1"))["disposition"], 2);
    println!("real outcome {}", first);
}
#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn real_inflight_cancel_stops_generation() {
    let l = Lab::new();
    let waiter = background(l.submit());
    l.wait_log("llama.cpp inference started");
    let ack = good(l.cancel("stop.1", "1"));
    assert!([1, 2].contains(&ack["disposition"].as_u64().unwrap()));
    assert_eq!(ack, good(l.cancel("stop.1", "1")));
    let terminal = good(waiter.wait_with_output().unwrap());
    assert_eq!(terminal["disposition"], "cancelled");
    assert!(terminal.get("utterance").is_none());
    assert_eq!(fs::read_dir(l.path("blobs")).unwrap().count(), 0);
}
#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn changed_dependency_and_expired_deadline_never_yield_candidate() {
    let l = Lab::new();
    let waiter = background(l.submit());
    l.wait_log("llama.cpp inference started");
    l.edit(|v| v["read_set"][0]["revision"] = json!(9));
    let terminal = good(waiter.wait_with_output().unwrap());
    assert_eq!(terminal["disposition"], "cancelled");
    assert_eq!(terminal["error_code"], "stale_attempt_or_dependencies");
    assert!(l.log().contains("stale_attempt_or_dependencies"));
    let l = Lab::new();
    let rejected_first = rejected(l.submit().args(["--timeout-ms", "400"]).output().unwrap());
    assert!(
        rejected_first.to_lowercase().contains("deadline")
            || rejected_first.to_lowercase().contains("timeout"),
        "{rejected_first}"
    );
    l.wait_log("execute_started");
    let replay = rejected(l.submit().output().unwrap());
    assert!(
        replay.to_lowercase().contains("elapsed") || replay.to_lowercase().contains("deadline"),
        "{replay}"
    );
    assert_eq!(l.log().matches("execute_started").count(), 1);
    assert_eq!(fs::read_dir(l.path("blobs")).unwrap().count(), 0);
}

#[tokio::test]
async fn server_checks_envelope_and_requires_explicit_deadline() {
    use tonic::{
        Code, Request,
        transport::{ClientTlsConfig, Endpoint},
    };
    use worker_rpc::{envelope, tls_files, wire::worker_client::WorkerClient};
    let l = Lab::new();
    let (ca, identity) = tls_files(&l.path("keys/coordinator"), "coordinator").unwrap();
    let channel = Endpoint::from_shared(format!("https://{}", l.addr))
        .unwrap()
        .tls_config(
            ClientTlsConfig::new()
                .domain_name("localhost")
                .identity(identity)
                .ca_certificate(ca),
        )
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut client = WorkerClient::new(channel);
    let c = emo_contracts::Contracts::new().unwrap();
    let mut complete = envelope(
        &c,
        language_worker::TASK,
        fs::read(l.path("task.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        client.execute(complete.clone()).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    complete.payload_utf8_json.push(b' ');
    let mut req = Request::new(complete);
    req.set_timeout(Duration::from_secs(2));
    assert_eq!(
        client.execute(req).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert!(!l.log().contains("execute_started"));
}

#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn supported_decimal_task_clock_survives_rpc_and_publication() {
    let l = Lab::new();
    let path = l.path("task.json");
    let mut task: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    task["clock"]["sim_time_ms"] = serde_json::from_str("1.20000e5").unwrap();
    let bytes = serde_json::to_vec(&task).unwrap();
    worker_rpc::atomic_write(&path, &bytes).unwrap();
    l.edit(|v| {
        v["task_sha256"] = json!(emo_contracts::sha256(&bytes));
        v["state"]["state_revision"] = serde_json::from_str("1200.0").unwrap();
        v["state"]["writer_epoch"] = serde_json::from_str("1.0").unwrap();
        v["read_set"][0]["revision"] = serde_json::from_str("8e0").unwrap();
    });
    let result = good(l.submit().output().unwrap());
    assert_eq!(result["disposition"], "received_for_review");
    assert!(result["scheduler_ticks"].as_u64().unwrap() > 0);
    assert_eq!(good(l.cancel("verified.1", "1"))["disposition"], 2);
    println!("equivalent-integer result {}", result);
}

#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn admitted_job_retains_validated_time_on_invalid_or_expired_control() {
    for (clock, status, code) in [
        (9_007_199_254_740_992u64, "failed", "invalid_live_control"),
        (128001, "cancelled", "logical_deadline_or_clock"),
        (120000, "cancelled", "logical_clock_regression"),
    ] {
        let l = Lab::new();
        l.edit(|v| v["sim_ms"] = json!(120100));
        let pending = background(l.submit());
        l.wait_log("llama.cpp inference started");
        l.edit(|v| v["sim_ms"] = json!(clock));
        let result = good(pending.wait_with_output().unwrap());
        assert_eq!(result["disposition"], status);
        assert_eq!(result["error_code"], code);
        assert_eq!(result["outputs"], json!([]));
        assert_eq!(result["validated_result_sim_ms"], 120100);
        assert!(result["scheduler_ticks"].as_u64().unwrap() > 0);
        assert_eq!(fs::read_dir(l.path("blobs")).unwrap().count(), 0);
        println!("changed clock {clock} returned {result}");
    }
}

#[test]
fn correctly_bound_future_view_is_rejected_at_admission() {
    let l = Lab::new();
    let path = l.path("view.json");
    let mut view: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    view["created_sim_time_ms"] = json!(120001);
    let view = serde_json::to_vec(&view).unwrap();
    worker_rpc::atomic_write(&path, &view).unwrap();
    let path = l.path("task.json");
    let mut task: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    task["inputs"][0]["digest"] = json!(emo_contracts::sha256(&view));
    task["inputs"][0]["byte_length"] = json!(view.len());
    let task = serde_json::to_vec(&task).unwrap();
    worker_rpc::atomic_write(&path, &task).unwrap();
    l.edit(|v| {
        v["view_sha256"] = json!(emo_contracts::sha256(&view));
        v["task_sha256"] = json!(emo_contracts::sha256(&task));
    });
    let reason = rejected(l.submit().output().unwrap());
    assert!(reason.contains("view is from the future"), "{reason}");
    assert!(!l.log().contains("execute_started"));
}

#[test]
fn coordinator_validates_the_control_schema_before_writing_a_cancel() {
    let l = Lab::new();
    l.edit(|v| v["state"]["state_revision"] = json!(1200.5));
    let original = fs::read(l.path("control.json")).unwrap();
    let reason = rejected(l.cancel("ordinary.cancel", "1"));
    assert_eq!(fs::read(l.path("control.json")).unwrap(), original);
    assert!(!l.path("cancel-ordinary.cancel.json").exists());
    assert!(!reason.is_empty());
}

#[test]
#[ignore = "requires pinned GGUF and installed llama.cpp"]
fn cached_real_proposal_expires_without_reexecution() {
    let l = Lab::new();
    let original = good(l.submit().output().unwrap());
    assert_eq!(original["disposition"], "received_for_review");
    // The attempt started before the successful receipt, so its eight-second
    // budget must certainly have expired after this interval.
    std::thread::sleep(Duration::from_millis(8050));
    let late = rejected(l.submit().output().unwrap());
    assert!(
        late.to_lowercase().contains("deadline") || late.to_lowercase().contains("elapsed"),
        "{late}"
    );
    assert_eq!(l.log().matches("execute_started").count(), 1);
    assert_eq!(fs::read_dir(l.path("blobs")).unwrap().count(), 1);
    println!(
        "late cached proposal {} rejected {late}",
        original["result_sha256"]
    );
}
