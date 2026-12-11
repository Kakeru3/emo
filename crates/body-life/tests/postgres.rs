use body_life::storage::Session;
use persistence::{Scope, Source, Store};
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};
fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(format!("{name}.json"))
}
fn cli(url: &str, branch: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_body-life"))
        .env("EMO_BODY_DATABASE_URL", url)
        .args(["body-test", branch])
        .args(args)
        .output()
        .unwrap()
}
fn ok(o: Output) -> Vec<u8> {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}
#[test]
#[ignore = "requires dedicated local EMO_BODY_DATABASE_URL"]
fn process_restart_dedup_historical_read_and_pending_recovery() {
    let url = std::env::var("EMO_BODY_DATABASE_URL").unwrap();
    let stem = format!(
        "trial.{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let apply = |b: &str, name: &str| ok(cli(&url, b, &["apply", file(name).to_str().unwrap()]));
    let initial = apply(&stem, "01-spawn");
    let fed = apply(&stem, "02-meal");
    assert_eq!(fed, apply(&stem, "02-meal"));
    assert_eq!(initial, ok(cli(&url, &stem, &["inspect", "1"])));
    let s = Scope {
        agent_id: "body-test",
        branch_id: &stem,
    };
    let mut store = Store::connect(&url).unwrap();
    let w = store.acquire(s).unwrap();
    let raw = std::fs::read(file("03-work")).unwrap();
    store
        .ingest(
            w,
            "event.2",
            Source {
                world_id: "body-lab",
                world_epoch: 1,
                world_boot_id: "fixture-v1",
                source_id: "body-events",
                source_boot_id: "input-v1",
                source_seq: 3,
            },
            &raw,
        )
        .unwrap();
    let third = ok(cli(&url, &stem, &["recover"]));
    assert_eq!(third, apply(&stem, "03-work"));
    apply(&stem, "04-rest");
    assert_eq!(fed, ok(cli(&url, &stem, &["inspect", "2"])));
    let mut app = Session::connect(&url).unwrap();
    let mut conflict = std::fs::read(file("02-meal")).unwrap();
    conflict.push(b' ');
    assert!(app.apply(s, &conflict).is_err());
    assert_eq!(app.inspect(s, None).unwrap().state.revision, 4);
    for (case, expected) in [("helped", "ask_help"), ("declined", "continue_work")] {
        let branch = format!("{stem}.{case}");
        apply(&branch, "partner-spawn");
        let actual = apply(&branch, &format!("partner-{case}"));
        let parsed: serde_json::Value = serde_json::from_slice(&actual).unwrap();
        assert_eq!(parsed["state"]["decision"]["selected"], expected);
    }
}
