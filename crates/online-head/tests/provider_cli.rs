use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn journal_bytes(dir: &Path) -> BTreeMap<OsString, Vec<u8>> {
    dir.read_dir()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), std::fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn first_train_requires_an_observed_replay_result(provider: &str, names: &[String; 3]) {
    let dir = tempfile::tempdir().unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_emo-online-head"))
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| -> Value {
        let out = invoke(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    ok(&[
        "init", provider, &names[0], "life", &names[1], "life", &names[2], "life",
    ]);
    ok(&["import", provider, "fresh", "2", "30000"]);
    ok(&["import", provider, "fresh", "3", "60000"]);
    let before = ok(&["inspect"]);
    assert_eq!(before["revision"], 2);
    assert_eq!(before["sim_ms"], 60_000);
    assert_eq!(before["count_or_time_due"], true);
    assert_eq!(before["ready"], false);
    assert_eq!(before["training_blocker"], "no_replay_results");
    let saved = journal_bytes(dir.path());
    let refused = invoke(&["train", "60000", "2"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("1:1 replay"));
    assert_eq!(ok(&["inspect"]), before);
    assert_eq!(journal_bytes(dir.path()), saved);
    let pending = ok(&["import", provider, "replay", "2", "60000"]);
    assert_eq!(pending["ready"], false);
    let observed = ok(&["import", provider, "replay", "3", "60000"]);
    assert_eq!(observed["new_results"], before["new_results"]);
    assert_eq!(observed["replay_results"], 1);
    assert_eq!(observed["ready"], true);
    assert!(observed["training_blocker"].is_null());
    let candidate = ok(&["train", "60000", "4"]);
    assert_eq!(candidate["revision"], 5);
    assert_eq!(candidate["ready"], false);
    assert_eq!(candidate["training_blocker"], "pending_candidate");
    assert_eq!(candidate["active"], before["active"]);
}

#[test]
#[ignore = "requires EMO_REFERENCE_BIN and a disposable reference-run EMO_DATABASE_URL"]
fn distinct_processes_learn_from_verified_receipts_and_apply_only_after_evaluation() {
    let source = std::env::var("EMO_REFERENCE_BIN").unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let names = ["fresh", "archive", "hold"].map(|r| format!("online-{r}-{stamp}"));
    let command = |mut cmd: Command, ok: bool| -> Value {
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{cmd:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        if ok {
            serde_json::from_slice(&out.stdout).unwrap()
        } else {
            Value::Null
        }
    };
    for (agent, steps) in names.iter().zip([6, 21, 21]) {
        let mut init = Command::new(&source);
        init.args(["init", agent, "life"]);
        command(init, true);
        for i in 1..=steps {
            let mut cmd = Command::new(&source);
            cmd.args(["step", agent, "life", &format!("r{i}")]);
            command(cmd, true);
        }
    }
    first_train_requires_an_observed_replay_result(&source, &names);
    let dir = tempfile::tempdir().unwrap();
    let cli = |args: &[&str], ok| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_emo-online-head"));
        c.arg(dir.path()).args(args);
        command(c, ok)
    };
    let init = cli(
        &[
            "init", &source, &names[0], "life", &names[1], "life", &names[2], "life",
        ],
        true,
    );
    let original = init["active"].as_str().unwrap();
    let input = |role: &str, rev: u64, t: u64| {
        cli(
            &["import", &source, role, &rev.to_string(), &t.to_string()],
            true,
        )
    };
    for rev in [2, 3, 42, 43] {
        input("replay", rev, 0);
    }
    for rev in [2, 3, 4, 5] {
        input("fresh", rev, 30000 * (rev / 2));
    }
    let current = cli(&["inspect"], true);
    let trial = cli(&["train", "60000", &current["revision"].to_string()], true);
    assert_eq!(trial["active"], original);
    assert_eq!(trial["evaluation"]["acceptable"], false);
    let rejected = cli(
        &[
            "decide",
            trial["candidate"].as_str().unwrap(),
            original,
            "60000",
            &trial["revision"].to_string(),
            "--allow-research",
        ],
        true,
    );
    assert_eq!(rejected["active"], original);
    assert_eq!(rejected["last_decision"]["applied_in_research"], false);
    for rev in [2, 3, 42, 43] {
        input("heldout", rev, 60000);
    }
    for rev in [6, 7, 8, 9] {
        input("fresh", rev, 30000 * (rev / 2));
    }
    let current = cli(&["inspect"], true);
    let trial = cli(&["train", "120000", &current["revision"].to_string()], true);
    assert_eq!(trial["evaluation"]["acceptable"], true);
    assert_eq!(trial["active"], original);
    let issued = input("fresh", 10, 150000);
    cli(
        &[
            "decide",
            trial["candidate"].as_str().unwrap(),
            "arbitrary",
            "150000",
            &issued["revision"].to_string(),
            "--allow-research",
        ],
        false,
    );
    cli(
        &[
            "decide",
            trial["candidate"].as_str().unwrap(),
            original,
            "150000",
            &trial["revision"].to_string(),
            "--allow-research",
        ],
        false,
    );
    let adopted = cli(
        &[
            "decide",
            trial["candidate"].as_str().unwrap(),
            original,
            "150000",
            &issued["revision"].to_string(),
            "--allow-research",
        ],
        true,
    );
    assert_ne!(adopted["active"], original);
    let after = input("fresh", 11, 160000);
    let retry = input("fresh", 11, 170000);
    assert_eq!(after["revision"], retry["revision"]);
    assert_eq!(retry["recorded"], false);
    let next = input("fresh", 12, 180000);
    assert_eq!(next["active"], adopted["active"]);
    let artifact = cli(&["artifact", next["active"].as_str().unwrap()], true);
    assert_eq!(artifact["optimizer"]["step"], 1);
    let parent = cli(&["artifact", original], true);
    assert_eq!(parent["optimizer"]["step"], 0);
    assert_eq!(parent["feature_sha256"], artifact["feature_sha256"]);
    assert_ne!(parent["weights"], artifact["weights"]);
    let verified = cli(&["verify", "--provider", &source], true);
    assert_eq!(verified["source_rechecked"], true);
    let snap = std::fs::read(dir.path().join(format!(
        "commit-{:020}.json",
        next["revision"].as_u64().unwrap()
    )))
    .unwrap();
    let state: Value = serde_json::from_slice(&snap).unwrap();
    let current = state["state"]["forecasts"].as_object().unwrap();
    let lookup = |rev: u64| {
        current
            .values()
            .find(|p| p["role"] == "fresh" && p["selection"]["revision"] == rev)
            .unwrap()
    };
    assert_eq!(lookup(10)["read_model"], original);
    assert_eq!(lookup(12)["read_model"], next["active"]);
    for k in state["state"]["candidates"].as_object().unwrap().values() {
        for i in ["fresh", "replay"] {
            assert_eq!(k[i].as_array().unwrap().len(), 32);
        }
    }
    println!(
        "provider={} original={} after={} weights={} heldout={} last={} verification={}",
        Path::new(&source).display(),
        original,
        next["active"],
        artifact["weights"],
        trial["evaluation"],
        next["revision"],
        verified
    );
}
