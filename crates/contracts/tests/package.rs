//! Artifact-level regressions through the public CLI in a standalone directory.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs");
const MANIFEST: &str = include_str!("../../../docs/SHA256SUMS.txt");

fn copy_package() -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    for relative in files() {
        let destination = directory.path().join(relative);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::copy(Path::new(ROOT).join(relative), destination).unwrap();
    }
    directory
}

fn files() -> impl Iterator<Item = &'static str> {
    MANIFEST
        .lines()
        .map(|line| line.split_once("  ").unwrap().1)
        .chain(["SHA256SUMS.txt"])
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, entries: &mut BTreeMap<PathBuf, String>) {
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, entries);
            } else {
                entries.insert(
                    path.clone(),
                    emo_contracts::sha256(&fs::read(path).unwrap()),
                );
            }
        }
    }
    let mut entries = BTreeMap::new();
    walk(root, &mut entries);
    entries
}

fn execute(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_emo-contracts"))
        .args(["validate-package"])
        .arg(root)
        .output()
        .unwrap()
}

#[test]
fn named_legacy_checks_match_canonical_report_and_leave_package_intact() {
    let package = copy_package();
    let before = snapshot(package.path());
    let output = execute(package.path());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(snapshot(package.path()), before);
    let text = String::from_utf8(output.stdout).unwrap();
    let summary: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(
        summary["checks"],
        json!({"schema":4,"config":25,"positive":26,"coverage":1,"reference_math":8,
        "negative":52,"fixture":3,"acceptance":1,"package":5})
    );
    assert_eq!(
        summary["acceptance_tests"],
        json!({"total":42,"status":"NOT_RUN"})
    );
    assert_eq!(summary["historical_checks"], 120);
    assert_eq!(summary["top_level_types"], 23);
    assert_eq!(summary["subjective_experience_verdict"], "not_determined");
    assert!(text.contains("参照解決 510件"));
}

#[test]
fn rejects_corruption_at_the_check_that_reads_each_artifact() {
    let package = copy_package();
    for (file, before, after, diagnostic) in [
        (
            "06_reference_config.json",
            "\"evidence_cap\": 96",
            "\"evidence_cap\": 97",
            "Beta",
        ),
        (
            "07_example_records.jsonl",
            "\"task_id\":\"task_001\"",
            "\"task_id\":\"changed\"",
            "fixture",
        ),
        (
            "05_contracts.schema.json",
            "感情AI v2",
            "changed",
            "schema digest mismatch",
        ),
        ("11_acceptance_matrix.csv", "NOT_RUN", "PASS", "CSV"),
        (
            "04_observability_and_validation.md",
            "| C01 観測の遮蔽",
            "| C19 観測の遮蔽",
            "acceptance",
        ),
        (
            "14_rpc_contract.proto",
            "syntax = \"proto3\"",
            "syntax = \"invalid\"",
            "IDL",
        ),
        (
            "12_design_validation.md",
            "| negative | 疲労が1を超える状態",
            "| negative | changed",
            "report",
        ),
        (
            "SHA256SUMS.txt",
            "00_README.md",
            "../untrusted-file",
            "manifest",
        ),
        ("00_README.md", "設計", "誤植", "SHA-256 mismatch"),
    ] {
        let path = package.path().join(file);
        let original = fs::read_to_string(&path).unwrap();
        assert!(original.contains(before), "bad test setup {file} {before}");
        fs::write(&path, original.replacen(before, after, 1)).unwrap();
        let snapshot_before = snapshot(package.path());
        let output = execute(package.path());
        assert!(!output.status.success(), "{file}");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.contains(diagnostic), "{file}: {errors}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("FAIL\t"));
        assert_eq!(snapshot(package.path()), snapshot_before, "{file}");
        fs::write(path, original).unwrap();
    }
}
