//! Only the exact ignored registration has a private PG budget.
use std::{
    env,
    process::{Command, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_own-preflight");

#[test]
fn unregistered_invocations_cannot_create_or_reopen_a_database() {
    for args in [
        vec![],
        vec!["--registered"],
        vec!["--capture"],
        vec!["--recover"],
        vec!["--recover", "/tmp"],
        vec!["--registered", "--retry"],
    ] {
        let result = Command::new(CLI)
            .env_clear()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run restricted launcher");
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
    println!("AC1 AC6 refused six unregistered launch forms before PG");
}

#[test]
#[ignore = "one fresh private PG17.12 and one immediate restart, registered runs only"]
fn private_pg17_own_preflight() {
    let mut cmd = Command::new(CLI);
    cmd.env_clear().arg("--registered").stdin(Stdio::null());
    for name in [
        "CARGO_TARGET_DIR",
        "EMO_OWN_DEADLINE",
        "EMO_OWN_PREFLIGHT_ROOT",
        "EMO_PG17_BIN",
    ] {
        cmd.env(
            name,
            env::var_os(name).expect("missing explicit registration"),
        );
    }
    let status = cmd.status().expect("launch private preflight");
    assert!(status.success(), "private preflight failed: {status}");
    println!(
        "AC1–AC8 registered PG17.12, two reference choices, four frames, one pending original, one WAL recovery"
    );
}
