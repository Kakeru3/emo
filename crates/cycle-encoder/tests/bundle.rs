use serde_json::Value;
use std::{fs, path::Path, process::Command};
fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cycle-encoder"))
        .args(args)
        .output()
        .unwrap()
}
fn success(args: &[&str]) -> Value {
    let output = run(args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn manifest(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap()
}
#[test]
fn trained_bundle_replays_in_new_process_rejects_modified_artifacts() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("trained");
    let path = dir.to_str().unwrap();
    let study = success(&["train", path]);
    let m = manifest(&dir);
    assert_ne!(study["initial_projection_sha256"], m["projection_sha256"]);
    assert_eq!(study["final_projection_sha256"], m["projection_sha256"]);
    assert!(
        study["projection_gradient_l2"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v.as_f64().unwrap() > 0.)
    );
    assert!(study["validation"]["complete_pairs"].as_u64().unwrap() > 0);
    assert!(
        study["validation"]["changed_from_full"][0]
            .as_u64()
            .unwrap()
            > 0
    );
    for key in ["workspace", "synthetic"] {
        let replay = success(&["replay", path, key]);
        assert_eq!(replay["matched"], true);
        assert_eq!(replay["weights_sha256"], m["weights_sha256"]);
        let source = &replay["replay"]["source"];
        if key == "synthetic" {
            assert_eq!(
                source,
                &serde_json::json!({"source_kind":"c040","history":8,"tick":120})
            );
            assert_eq!(replay["replay"]["sim_ms"], 12000);
        } else {
            assert_eq!(
                source,
                &serde_json::json!({"source_kind":"workspace_reference_r4"})
            );
            assert_eq!(
                replay["replay"]["source_sha256"],
                cycle_encoder::source::ARCHIVE_SHA
            );
            assert_eq!(replay["replay"]["sim_ms"], 60000);
        }
    }
    assert!(!run(&["train", path]).status.success());
    assert!(!run(&["replay", path, "../other"]).status.success());
    // Keep both source documents and predictions genuine and every byte hash
    // correct. Only their assignment to the registered entry names changes.
    let mut swapped = m.clone();
    for suffix in [".json", "-replay.json"] {
        let a = format!("workspace{suffix}");
        let b = format!("synthetic{suffix}");
        let original = fs::read(dir.join(&a)).unwrap();
        fs::write(dir.join(&a), fs::read(dir.join(&b)).unwrap()).unwrap();
        fs::write(dir.join(&b), original).unwrap();
        swapped["files"][&a] = m["files"][&b].clone();
        swapped["files"][&b] = m["files"][&a].clone();
    }
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec(&swapped).unwrap(),
    )
    .unwrap();
    for key in ["synthetic", "workspace"] {
        let crossed = run(&["replay", path, key]);
        assert!(!crossed.status.success() && crossed.stdout.is_empty());
        assert!(String::from_utf8_lossy(&crossed.stderr).contains("replay source mismatch"));
    }
    fs::write(dir.join("synthetic.json"), b"{}").unwrap();
    assert!(!run(&["replay", path, "synthetic"]).status.success());
}
