//! No server or database in the default suite.
use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};

const BIN: &str = env!("CARGO_BIN_EXE_world-clock");
fn call(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().expect("world-clock")
}
#[test]
fn chronology_and_rehashed_copies_are_synthetic_only() {
    let out = call(&["controls"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["scope"], "synthetic_only");
    assert_eq!(v["boundary"]["tail_ms"], 200);
    assert_eq!(v["boundary"]["head_ms"], 950);
    assert_eq!(v["boundary"]["world_delta_ms"], 1150);
    assert!(v.get("run").is_none());
}
#[test]
fn no_unregistered_commands_or_standalone_connection() {
    for cmd in ["", "resume", "diagnostic", "retry", "read"] {
        let out = call(&[cmd]);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_emo-minecraft-probe"))
        .env_clear()
        .args(["_world-clock", "25579", "HudResident"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("launch credentials"));
}

#[test]
#[ignore = "one registered A / B / C acquisition on the private SSD"]
fn private_world_clock() {
    let out = call(&["run"]);
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).expect("registered run or durable failure");
    let path = v["run"].as_str().unwrap();
    let saved = v["saved"].as_str().unwrap();
    let digest = fs::read_to_string(saved).unwrap();
    let digest = digest.trim();
    eprintln!("world-clock run={path} saved={saved} digest={digest}");
    assert_eq!(v["digest"], digest);
    let second = call(&["read", path, digest]);
    eprintln!("{}", String::from_utf8_lossy(&second.stderr));
    let read: Value = serde_json::from_slice(&second.stdout).expect("separate replay");
    assert_eq!(read["result"], v["result"]);
    assert!(
        out.status.success() && second.status.success() && read["ok"] == true,
        "{}",
        read["result"]
    );
    let result = &read["result"]["outcome"];
    let worlds = result["evidence"]["worlds"].as_array().unwrap();
    assert_eq!(worlds.len(), 3);
    for (i, w) in worlds.iter().enumerate() {
        assert_eq!(w["plan"]["case"], ["A", "B", "C"][i]);
        assert_eq!(w["samples"].as_array().unwrap().len(), 2);
        assert_eq!(w["native"].is_null(), i == 2);
        assert_eq!(w["native_datagrams"] == 0, i == 2);
    }
    let records = result["records"].as_array().unwrap();
    assert_eq!(records.len(), 5);
    assert_eq!(records[2]["reason"], "planned_pause");
    assert_eq!(records[2]["last_observed_clock"], records[1]["clock"]);
    assert_eq!(records[2]["first_available_source"], records[3]["source"]);
    let controls = result["controls"]["rejected"].as_object().unwrap();
    assert!(controls.len() >= 45);
    eprintln!(
        "observed={} rejected={} modes={}",
        result["evidence"]["boundary"],
        controls.len(),
        result["evidence"]["mode"]
    );
    let wrong = call(&["read", path, &"0".repeat(64)]);
    assert!(
        !wrong.status.success()
            && String::from_utf8_lossy(&wrong.stderr).contains("independent archive digest")
    );
    assert_eq!(fs::read_to_string(saved).unwrap().trim(), digest);
}
