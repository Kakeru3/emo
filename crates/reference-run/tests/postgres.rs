//! Each CLI call is a new process. Use a disposable local socket database.
use postgres::{Client, NoTls};
use serde_json::Value;
use std::{
    env,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn url() -> String {
    env::var("EMO_TEST_DATABASE_URL")
        .expect("set EMO_TEST_DATABASE_URL to a disposable Unix socket database")
}
fn scope(label: &str) -> String {
    format!(
        "reference-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}
fn invoke(url: &str, verb: &str, agent: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_reference-run"))
        .env("EMO_DATABASE_URL", url)
        .arg(verb)
        .args([agent, "test"])
        .args(args)
        .output()
        .unwrap()
}
fn call(url: &str, verb: &str, agent: &str, args: &[&str]) -> Value {
    let result = invoke(url, verb, agent, args);
    assert!(
        result.status.success(),
        "{verb}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}
fn effects(url: &str, agent: &str) -> i64 {
    Client::connect(url, NoTls)
        .unwrap()
        .query_one(
            "SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch='test'",
            &[&agent],
        )
        .unwrap()
        .get(0)
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
fn each_restart_boundary_preserves_lineage_and_never_resends_uncertain_effects() {
    let url = url();
    for stage in ["selection", "claim", "effect"] {
        let agent = scope(stage);
        call(&url, "init", &agent, &[]);
        let selected = call(&url, "step", &agent, &["request1", "--stop-after", stage]);
        assert_eq!(selected["snapshot"]["revision"], 2);
        assert_eq!(
            selected["snapshot"]["trace"]["choice"]["selected"],
            "avoid-loss"
        );
        let status = if stage == "selection" {
            "PENDING"
        } else {
            "UNKNOWN"
        };
        assert_eq!(selected["dispatch_at_read_time"]["status"], status);
        let restored = call(&url, "resume", &agent, &[]);
        let historical = call(&url, "inspect", &agent, &["2"]);
        assert_eq!(selected["frame_sha256"], historical["frame_sha256"]);
        let repeat = call(&url, "step", &agent, &["request1"]);
        assert_eq!(repeat["frame_sha256"], restored["frame_sha256"]);
        assert_eq!(effects(&url, &agent), i64::from(stage == "effect"));
        if stage == "effect" {
            assert_eq!(historical["dispatch_at_read_time"]["status"], "CONFIRMED");
            assert_eq!(
                restored["snapshot"]["state_summary"]["value_state"]["total_unique_credited_outcomes"],
                1
            );
            assert_eq!(
                restored["snapshot"]["state_summary"]["shelter_recovery_v1"]["predicted_outcome"]
                    [0],
                -0.05
            );
            assert_eq!(
                restored["inputs"][0]["value"]["intent"]["message_id"],
                "action.request1"
            );
            assert_eq!(
                restored["snapshot"]["previous_frame_sha256"],
                selected["frame_sha256"]
            );
            let replay = call(&url, "recompute", &agent, &["3"]);
            assert_eq!(replay["recomputed_sha256"], restored["frame_sha256"]);
        } else {
            assert_eq!(selected["frame_sha256"], restored["frame_sha256"]);
            assert_eq!(restored["dispatch_at_read_time"]["status"], status);
            assert!(
                !invoke(&url, "step", &agent, &["different"])
                    .status
                    .success()
            );
        }
        assert_eq!(
            call(&url, "recompute", &agent, &["2"])["recomputed_sha256"],
            selected["frame_sha256"]
        );
        assert_eq!(effects(&url, &agent), i64::from(stage == "effect"));
    }
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
fn real_gated_history_survives_new_processes_and_same_id_concurrency() {
    let url = url();
    let agent = scope("history");
    call(&url, "init", &agent, &[]);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| call(&url, "step", &agent, &["r1"]));
        let b = scope.spawn(|| call(&url, "step", &agent, &["r1"]));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(a["frame_sha256"], b["frame_sha256"]);
    for i in 2..=20 {
        call(&url, "step", &agent, &[&format!("r{i}")]);
    }
    let settled = call(&url, "inspect", &agent, &["41"]);
    assert_eq!(
        settled["snapshot"]["state_summary"]["value_state"]["weight_update_count"],
        1
    );
    assert_eq!(
        settled["snapshot"]["state_summary"]["value_state"]["confirmed_outcome_count_since_update"],
        0
    );
    let last = call(&url, "step", &agent, &["r21"]);
    assert_eq!(last["inputs"][0]["value"]["intent"]["selected"], "recover");
    assert_eq!(
        last["snapshot"]["state_summary"]["value_state"]["total_unique_credited_outcomes"],
        21
    );
    assert_eq!(call(&url, "recompute", &agent, &["42"])["matches"], true);
    assert_eq!(
        call(&url, "recompute", &agent, &["43"])["recomputed_sha256"],
        last["frame_sha256"]
    );
    assert_eq!(
        call(&url, "step", &agent, &["r1"])["frame_sha256"],
        a["frame_sha256"]
    );
    assert_eq!(effects(&url, &agent), 21);
}

#[test]
#[ignore = "requires a disposable PostgreSQL 17 Unix socket database"]
fn conflicting_receipt_cannot_close_an_unknown_action() {
    let url = url();
    let agent = scope("mismatch");
    call(&url, "init", &agent, &[]);
    call(&url, "step", &agent, &["r1", "--stop-after", "claim"]);
    let mut db = Client::connect(&url, NoTls).unwrap();
    db.execute("INSERT INTO emo_reference_world.receipts(agent,branch,action_id,sequence,evidence) VALUES($1,'test','action.r1',1,$2)",&[&agent,&b"unrelated receipt".as_slice()]).unwrap();
    assert!(!invoke(&url, "resume", &agent, &[]).status.success());
    let view = call(&url, "inspect", &agent, &[]);
    assert_eq!(view["snapshot"]["revision"], 2);
    assert_eq!(view["dispatch_at_read_time"]["status"], "UNKNOWN");
    assert_eq!(
        view["snapshot"]["state_summary"]["value_state"]["total_unique_credited_outcomes"],
        0
    );
}
