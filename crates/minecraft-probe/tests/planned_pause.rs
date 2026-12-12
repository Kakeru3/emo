use std::process::Command;

#[test]
#[ignore = "one new private world and PostgreSQL 17, explicitly registered invocation only"]
fn planned_pause_private_world() {
    let status = Command::new(env!("CARGO_BIN_EXE_planned-pause"))
        .args(["acquire", "integration"])
        .status()
        .expect("launch the registered acquisition once");
    assert!(status.success(), "private planned pause failed: {status}");
}
