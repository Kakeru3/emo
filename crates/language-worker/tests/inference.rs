use emo_contracts::{Contracts, sha256};
use language_worker::{MODEL_SHA256, OUTPUT, RESULT};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}
fn runner(control: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_language-worker"));
    cmd.arg("--task")
        .arg(fixture("task.json"))
        .arg("--view")
        .arg(fixture("view.json"))
        .arg("--intent")
        .arg(fixture("intent.json"))
        .arg("--control")
        .arg(control)
        .arg("--llama-completion")
        .arg(env::var_os("EMO_LLAMA_COMPLETION").expect("set EMO_LLAMA_COMPLETION"))
        .arg("--model")
        .arg(env::var_os("EMO_VERBAL_MODEL").expect("set EMO_VERBAL_MODEL"));
    cmd
}
#[test]
#[ignore = "requires local llama.cpp and the pinned Qwen GGUF"]
fn pinned_real_inference_emits_one_hash_bound_proposal() {
    let res = runner(&fixture("control.json")).output().unwrap();
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let out: Value = serde_json::from_slice(&res.stdout).unwrap();
    let c = Contracts::new().unwrap();
    let r = c
        .validate_record(RESULT, &serde_json::to_vec(&out["worker_result"]).unwrap())
        .unwrap();
    assert_eq!(r["status"], "proposed", "{r}");
    assert!(r["elapsed_ms"].as_u64().unwrap() <= 8000);
    let bytes = out["candidate_utf8_json"].as_str().unwrap().as_bytes();
    let v = c.validate_record(OUTPUT, bytes).unwrap();
    assert_eq!(v, out["candidate"]);
    assert_eq!(v["model_digest"], MODEL_SHA256);
    assert_eq!(v["attempt_id"], r["attempt_id"]);
    assert_eq!(v["direct_dispatch_allowed"], false);
    assert_eq!(v["new_external_evidence_credit"], false);
    assert_eq!(r["outputs"][0]["digest"], sha256(bytes));
    assert_eq!(r["outputs"][0]["byte_length"], bytes.len());
}
#[test]
#[ignore = "requires local llama.cpp and the pinned Qwen GGUF"]
fn cancelling_live_inference_kills_the_child_and_suppresses_proposal() {
    let temp = tempfile::tempdir().unwrap();
    let control = temp.path().join("live.json");
    fs::copy(fixture("control.json"), &control).unwrap();
    let mut child = runner(&control)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    assert!(err.read_line(&mut line).unwrap() > 0);
    assert!(line.contains("inference started"), "{line}");
    let id = child.id();
    let proc = fs::read_to_string(format!("/proc/{id}/task/{id}/children")).unwrap();
    let model_pid = proc.split_whitespace().next().expect("inference child PID");
    let mut live: Value = serde_json::from_slice(&fs::read(&control).unwrap()).unwrap();
    live["cancellation_generation"] = json!(1);
    let next = temp.path().join("next");
    fs::write(&next, serde_json::to_vec(&live).unwrap()).unwrap();
    fs::rename(next, &control).unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success());
    let response: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(response["worker_result"]["status"], "cancelled");
    assert_eq!(response["worker_result"]["outputs"], json!([]));
    assert!(response["candidate"].is_null());
    assert!(!Path::new(&format!("/proc/{model_pid}")).exists());
}

#[test]
fn pre_cancel_and_unregistered_model_cannot_produce_an_output_blob() {
    let temp = tempfile::tempdir().unwrap();
    let control = temp.path().join("control.json");
    let mut live: Value =
        serde_json::from_slice(&fs::read(fixture("control.json")).unwrap()).unwrap();
    for cancelled in [true, false] {
        live["cancelled"] = json!(cancelled);
        fs::write(&control, serde_json::to_vec(&live).unwrap()).unwrap();
        let done = Command::new(env!("CARGO_BIN_EXE_language-worker"))
            .arg("--task")
            .arg(fixture("task.json"))
            .arg("--view")
            .arg(fixture("view.json"))
            .arg("--intent")
            .arg(fixture("intent.json"))
            .arg("--control")
            .arg(&control)
            .arg("--llama-completion")
            .arg(temp.path().join("no-executable"))
            .arg("--model")
            .arg(fixture("view.json"))
            .output()
            .unwrap();
        assert!(done.status.success());
        let r: Value = serde_json::from_slice(&done.stdout).unwrap();
        assert_eq!(
            r["worker_result"]["status"],
            if cancelled { "cancelled" } else { "failed" }
        );
        assert!(r["candidate"].is_null());
        assert_eq!(r["worker_result"]["outputs"], json!([]));
    }
}

#[test]
#[ignore = "requires the local pinned Qwen GGUF for wall deadline test"]
fn short_worker_budget_stops_model_verification_before_inference() {
    let temp = tempfile::tempdir().unwrap();
    let control = temp.path().join("control.json");
    let task = temp.path().join("task.json");
    let mut t: Value = serde_json::from_slice(&fs::read(fixture("task.json")).unwrap()).unwrap();
    t["budget_ms"] = json!(1);
    let bytes = serde_json::to_vec(&t).unwrap();
    fs::write(&task, &bytes).unwrap();
    let mut live: Value =
        serde_json::from_slice(&fs::read(fixture("control.json")).unwrap()).unwrap();
    live["task_sha256"] = json!(sha256(&bytes));
    fs::write(&control, serde_json::to_vec(&live).unwrap()).unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_language-worker"))
        .arg("--task")
        .arg(task)
        .arg("--view")
        .arg(fixture("view.json"))
        .arg("--intent")
        .arg(fixture("intent.json"))
        .arg("--control")
        .arg(control)
        .arg("--llama-completion")
        .arg(env::var_os("EMO_LLAMA_COMPLETION").unwrap())
        .arg("--model")
        .arg(env::var_os("EMO_VERBAL_MODEL").unwrap())
        .output()
        .unwrap();
    assert!(done.status.success());
    let r: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(r["worker_result"]["error_code"], "wall_budget_exceeded");
    assert!(r["candidate"].is_null());
}

#[test]
fn unattended_fifo_is_rejected_at_every_input_boundary() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let pipe = tmp.path().join("unopened");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    for boundary in ["model", "control", "task", "view", "intent"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_language-worker"));
        for name in ["task", "view", "intent", "control", "model"] {
            let path = if name == boundary {
                pipe.clone()
            } else {
                fixture(&format!("{name}.json"))
            };
            command.arg(format!("--{name}")).arg(path);
        }
        let mut child = command
            .arg("--llama-completion")
            .arg(tmp.path().join("unused"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= end {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{boundary} blocked on FIFO");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let out = child.wait_with_output().unwrap();
        if matches!(boundary, "task" | "view" | "intent") {
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains("regular file"));
        } else {
            assert!(out.status.success());
            let v: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(v["worker_result"]["status"], "failed");
            assert!(
                v["worker_result"]["error_code"]
                    .as_str()
                    .unwrap()
                    .contains("regular file")
            );
            assert_eq!(v["worker_result"]["outputs"], json!([]));
            assert!(v["candidate"].is_null());
        }
    }
}

#[test]
fn malformed_live_control_preserves_an_admitted_result_and_validated_clock() {
    let temp = tempfile::tempdir().unwrap();
    let control = temp.path().join("control.json");
    let raw = fs::read_to_string(fixture("control.json")).unwrap();
    for (before, after) in [
        (
            "\"state_revision\": 1200",
            "\"state_revision\": 9007199254740992",
        ),
        (
            "\"state_revision\": 1200",
            "\"state_revision\": 1200.000000000000000000001",
        ),
        ("\"revision\": 8", "\"revision\": 8.00000000000000000001"),
        ("\"sim_ms\": 120000", "\"sim_ms\": 9007199254740992"),
        (
            "\"goal_epoch\": 1",
            "\"goal_epoch\": 1.00000000000000000001",
        ),
        ("\"sim_ms\": 120000", "\"sim_ms\": 1e-400"),
        (
            "\"state_revision\": 1200",
            "\"extra\": 1, \"state_revision\": 1200",
        ),
        ("\"revision\": 8", "\"extra\": 1, \"revision\": 8"),
        ("\"sim_ms\": 120000", "\"unknown\": 2,\"sim_ms\": 120000"),
        ("\"revision\": 8", "\"revision\": 0, \"revision\": 8"),
        ("\"sim_ms\": 120000", "\"sim_ms\":0, \"sim_ms\": 120000"),
    ] {
        let changed = raw.replace(before, after);
        assert_ne!(changed, raw);
        fs::write(&control, changed).unwrap();
        let done = Command::new(env!("CARGO_BIN_EXE_language-worker"))
            .arg("--task")
            .arg(fixture("task.json"))
            .arg("--view")
            .arg(fixture("view.json"))
            .arg("--intent")
            .arg(fixture("intent.json"))
            .arg("--control")
            .arg(&control)
            .arg("--model")
            .arg(temp.path().join("absent"))
            .arg("--llama-completion")
            .arg("unused")
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{after}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        let v: Value = serde_json::from_slice(&done.stdout).unwrap();
        assert_eq!(v["worker_result"]["status"], "failed", "{after}");
        assert_eq!(v["worker_result"]["outputs"], json!([]));
        assert_eq!(
            v["worker_result"]["provenance"]["created_sim_time_ms"],
            120000
        );
        assert_eq!(
            v["worker_result"]["error_code"], "invalid_live_control",
            "{after}"
        );
        assert!(v["candidate_utf8_json"].is_null());
    }
}
