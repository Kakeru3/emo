//! Synthetic controls only. No model construction and no world.
use super::*;
use emo_training_data::{Kind, Split};
use std::{fs, os::unix::fs::PermissionsExt};

pub(super) fn session() -> (tempfile::TempDir, plan::Session) {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let root = dir.path().canonicalize().unwrap();
    storage::mkdir(&root.join("originals")).unwrap();
    storage::mkdir(&root.join("receipts")).unwrap();
    let session = plan::Session {
        root,
        run: "a".repeat(32),
        supervisor: std::process::id(),
        began: now().unwrap(),
        executable: Pin::of(b"synthetic"),
    };
    (dir, session)
}

#[test]
fn only_designated_long_five_can_supply_branch_teachers() {
    let before = usage();
    let (registry, plan) = plan::roster().unwrap();
    assert_eq!(plan["teacher_denials"], 208);
    assert_eq!(plan["existing_denials"], 1040);
    let original = registry.entry(Kind::Long, 5).unwrap();
    plan::branch(&registry, original).unwrap();
    for id in registry.entries().iter().filter(|id| *id != original) {
        assert_eq!(
            plan::branch(&registry, id).unwrap_err(),
            "branch teacher requires designated Train Long 5"
        );
    }
    for i in 0..8 {
        let mut wrong = original.clone();
        match i {
            0 => wrong.kind = Kind::Short,
            1 => wrong.generation = "emo.c040.synthetic.v1".into(),
            2 => wrong.seed = 713,
            3 => wrong.split = Split::Test,
            4 => wrong.family = 0,
            5 => wrong.rule.as_mut().unwrap().pair.reverse(),
            6 => wrong.rule.as_mut().unwrap().condition = 0,
            _ => wrong.ticks -= 1,
        }
        assert!(plan::branch(&registry, &wrong).is_err());
    }
    assert_eq!(usage(), before);
}

#[test]
fn sources_match_all_original_cohort_keys_and_every_action_module() {
    let profile = plan::profile().unwrap();
    assert_eq!(profile["head"]["denominator"], 46);
    assert_eq!(
        profile["usage"]["direct"],
        json!([10, 83621, 39821, 200, 2624, 5, 2])
    );
    let mut table = plan::sources().unwrap();
    let base = include_str!("../../evidence.rs");
    let names: Vec<_> = base
        .split_once("embedded!(")
        .unwrap()
        .1
        .split_once(");")
        .unwrap()
        .0
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\","))
        .collect();
    assert_eq!(names.len(), 38);
    assert!(names.iter().all(|k| table.contains_key(*k)));
    let key = "crates/training-model/src/resident/cohort/forecast/action/tests.rs";
    let pin = table.remove(key).unwrap();
    assert_eq!(
        plan::check_table(&table).unwrap_err(),
        "unregistered action file or directory"
    );
    table.insert(key.into(), sha(pin.as_bytes()));
    assert_eq!(
        plan::check_table(&table).unwrap_err(),
        format!("implementation bytes {key}")
    );
}

#[test]
fn registry_body_receipt_and_all_extras_are_checked_against_creation_time() {
    let (_dir, s) = session();
    let root = s.root.clone();
    let mut j = Journal::start(s);
    assert!(j.check().is_err());
    assert!(j.record("permit", &json!({})).is_err());
    let original = json!({"test":1});
    j.record("registration", &original).unwrap();
    j.check().unwrap();
    assert_eq!(j.value("registration").unwrap(), original);
    assert!(j.record("registration", &original).is_err());
    let body = root.join("originals/registration");
    let outside = root.join("receipts/registration.json");
    let receipt = fs::read(&outside).unwrap();
    fs::write(&body, br#"{"test":0}"#).unwrap();
    assert!(j.check().unwrap_err().contains("changed bytes"));
    let mut forged = decode::<Value>(&receipt).unwrap();
    forged["body"] = json!(Pin::of(br#"{"test":0}"#));
    fs::write(&outside, encode(&forged).unwrap()).unwrap();
    assert!(j.check().unwrap_err().contains("changed bytes"));
    fs::write(body, encode(&original).unwrap()).unwrap();
    fs::write(&outside, &receipt).unwrap();
    j.check().unwrap();
    let extra = root.join("originals/extra");
    storage::store(&extra, b"{}").unwrap();
    assert!(j.check().unwrap_err().starts_with("unexpected entry"));
    fs::remove_file(extra).unwrap();
    fs::remove_file(outside).unwrap();
    assert!(j.check().is_err());
}

#[test]
fn failed_external_write_preserves_unreceipted_body_and_blocks_retry() {
    let (_dir, s) = session();
    let outside = s.root.join("receipts/registration.json");
    let body = s.root.join("originals/registration");
    let mut j = Journal::start(s);
    storage::store(&outside, b"old").unwrap();
    assert!(j.record("registration", &json!({})).is_err());
    assert_eq!(fs::read(&body).unwrap(), b"{}");
    assert_eq!(fs::read(&outside).unwrap(), b"old");
    assert!(j.entries().is_empty());
    assert!(j.receipt("registration").is_err());
    fs::remove_file(outside).unwrap();
    assert!(j.record("registration", &json!({"new":true})).is_err());
    assert!(j.record("direct-intent", &json!({})).is_err());
    assert_eq!(fs::read(body).unwrap(), b"{}");
}

#[test]
fn reject_links_aliases_existing_targets_truncation_oversize_and_noncanonical_json() {
    let (_dir, s) = session();
    let path = s.root.join("originals/body");
    let alias = s.root.join("alias");
    let pin = storage::store(&path, b"123").unwrap();
    pin.load(&path, 3).unwrap();
    assert!(storage::store(&path, b"456").is_err());
    assert!(storage::mkdir(&s.root.join("originals")).is_err());
    assert_eq!(storage::read(&path, 2).unwrap_err(), "file size limit");
    fs::hard_link(&path, &alias).unwrap();
    assert!(storage::read(&path, 3).is_err());
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    assert!(storage::read(&alias, 3).is_err());
    assert!(storage::private(&s.root.join("originals/../originals")).is_err());
    for bytes in ["12", "124", "1234"] {
        fs::write(&path, bytes).unwrap();
        assert!(pin.load(&path, 100).is_err());
    }
    for raw in [r#"{"a":1,"a":1}"#, r#"{"b":1,"a":0}"#, "{} ", "{}{}", ""] {
        assert!(decode::<Value>(raw.as_bytes()).is_err());
    }
    assert_eq!(
        decode::<Value>(&vec![b' '; cohort::CAP + 1]).unwrap_err(),
        "invalid record length"
    );
}

#[test]
fn full_series_required_including_last_normal_last_pair_and_both_generations() {
    let control = json!({"normal":vec![sha(b"trace");1212],"pairs":vec![sha(b"pair");12],
        "counts":{"normal":1212,"groups":[1212,121,2],"pending":[2,12],"pairs":12,
        "transition":49152,"raw":720,"parent":720,"features":49536,"h0":720,"h1":720,
        "retained":[672,672],"changed":1,"clocks":[[0,0,0,0],[1,1,1,1]]}});
    verify::compare(&control, &control).unwrap();
    for i in 0..8 {
        let mut wrong = control.clone();
        match i {
            0 => wrong["normal"][1211] = json!(sha(b"tracE")),
            1 => wrong["pairs"][11] = json!(sha(b"paiR")),
            2 => wrong["counts"]["clocks"][1][3] = json!(0),
            3 => wrong["counts"]["retained"][0] = json!(671),
            4 => wrong["counts"]["changed"] = json!(0),
            5 => wrong["extra"] = json!(true),
            6 => wrong["pairs"][0] = json!(sha(b"pair").to_uppercase()),
            _ => {
                wrong["normal"].as_array_mut().unwrap().pop();
            }
        }
        assert!(verify::compare(&control, &wrong).is_err());
    }
}
