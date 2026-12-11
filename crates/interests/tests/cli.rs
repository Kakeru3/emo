use std::{path::Path, process::Command};

#[test]
fn decimal_one_ulp_below_one_stays_below_incumbent_across_cli_json_boundary() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/zero-allowance-decimal.json");
    let run = Command::new(env!("CARGO_BIN_EXE_emo-interests"))
        .arg("compare")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    let tr = &report["reviews"][0];
    let comparison = &tr["fixed_with_interest"];
    assert_eq!(comparison["selected"]["topic"], "plot");
    assert_eq!(comparison["reason_episode"], serde_json::Value::Null);
    assert_eq!(
        tr["decision_inputs"]["forecasts"][1]["q"][0]
            .as_f64()
            .unwrap()
            .to_bits(),
        1.0_f64.to_bits() - 1
    );
}
