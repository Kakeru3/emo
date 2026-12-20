//! 通常は事前拒否だけを実行する。PG は登録済みの 1 件を明示指定する。
use serde_json::Value;
use std::process::{Command, Output};
const EXE: &str = env!("CARGO_BIN_EXE_inventory-loss");
fn command() -> Command {
    let mut c = Command::new(EXE);
    c.env_clear();
    c
}
fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("canonical report")
}
#[test]
fn private_loss_cli_rejects_unregistered_before_connect() {
    let plan = success(command().arg("plan").output().unwrap());
    assert_eq!(plan["profile"], "private.transfer_loss.v1");
    assert_eq!(plan["protocol"], 777);
    assert_eq!(plan["worlds"], 2);
    for args in [
        vec!["_participant"],
        vec!["acquire-physical", "/", "missing"],
        vec!["acquire-physical", "127.0.0.1", "wrong", "extra"],
        vec!["verify-physical", "/", "missing", "invalid"],
        vec!["plan", "--connect"],
        vec!["register-physical", "x", "not-a-file", "1", "2"],
    ] {
        let out = command().args(&args).output().unwrap();
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "accepted {args:?}"
        );
    }
    for k in [
        "DATABASE_URL",
        "PGHOST",
        "PGSERVICE",
        "EMO_BODY_DATABASE_URL",
    ] {
        let out = command()
            .env(k, "unregistered")
            .arg("plan")
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
    }
}

#[test]
fn private_loss_physical_cli_rejects_specific_invalid_fields() {
    let reject = |cmd: &mut Command, reason: &str| {
        let output = cmd.output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            !output.status.success() && output.stdout.is_empty() && error.contains(reason),
            "{error}"
        );
    };
    let commit = "b".repeat(40);
    let old = "10426a13a8834e232dcc2242175bffb8fca4c536";
    for (sha, first, last, reason) in [
        ("invalid", "25579", "25580", "physical commit"),
        (old, "25579", "25580", "physical commit"),
        (commit.as_str(), "25579", "25579", "physical ports"),
        (commit.as_str(), "1023", "25579", "physical ports"),
    ] {
        reject(
            command().args(["register-physical", sha, "not-a-file", first, last]),
            reason,
        );
    }
    // 同じ承認値だけでは登録を代替できない。親のないパスで必ず実行前に止める。
    let key = "a".repeat(64);
    let args = ["acquire-physical", "/", &key];
    reject(command().args(args), "physical approval required");
    reject(
        command()
            .env("EMO_TRANSFER_PHYSICAL_APPROVAL", &key)
            .args(args),
        "registration target",
    );
}

#[test]
#[ignore = "T07p の登録試行でのみ実行する使い捨ての PG17.12"]
fn private_pg17_transfer_pair() {
    let base = std::env::var("EMO_INVENTORY_LOSS_ROOT").expect("registered storage");
    let pg = std::env::var("EMO_PG17_BIN").expect("registered PostgreSQL 17.12");
    let run = |args: &[&str]| {
        let out = command()
            .env("EMO_INVENTORY_LOSS_ROOT", &base)
            .env("EMO_PG17_BIN", &pg)
            .args(args)
            .output()
            .unwrap();
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        success(out)
    };
    let gathered = run(&["synthetic-pair"]);
    println!("{gathered}");
    let root = gathered["root"].as_str().unwrap();
    let registration = gathered["registration"].as_str().unwrap();
    let terminal = gathered["terminal"].as_str().unwrap();
    let cold = run(&["verify-synthetic", root, registration, terminal]);
    println!("{cold}");
    assert_eq!(cold["acquisition"], "Synthetic");
    assert_eq!(cold["observations"], gathered["observations"]);
    assert_eq!(cold["pg_cold"]["read_only"], true);
    assert_eq!(cold["pg_cold"]["version"], 170012);
    let reports = cold["observations"].as_array().unwrap();
    assert_eq!(reports.len(), 2);
    let mut received = vec![];
    for report in reports {
        for key in ["q", "emissions", "ingress", "records"] {
            assert_eq!(report[key], 1)
        }
        let n = report["received"].as_u64().unwrap();
        received.push(n);
        assert_eq!(report["egress"], n);
        assert_eq!(report["discard"], 1 - n);
        assert_eq!(report["credit"], 0);
        assert_eq!(report["updates"], 0);
        assert_eq!(report["applied_axes"], serde_json::json!(vec![0; 8]));
        assert_eq!(report["status"], "UNKNOWN");
        assert_eq!(report["resources_reconciled"], false);
        assert_eq!(report["sender"], serde_json::json!([2, 2, 1]));
        assert_eq!(report["recipient"], serde_json::json!([0, 1, 1]));
    }
    received.sort();
    assert_eq!(received, [0, 1]);
}
