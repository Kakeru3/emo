use super::*;
use emo_training_data::{Kind, Spec, Split};
use std::os::unix::fs::symlink;

#[test]
fn fixed_roles_before_any_lookahead() {
    // Workspace tests need not globally change Rayon or mutate process env.
    if std::env::var("RAYON_NUM_THREADS").as_deref() != Ok("1") {
        let name = "resident::parent_delta::tests::fixed_roles_before_any_lookahead";
        let output = Command::new(std::env::current_exe().unwrap())
            .env("RAYON_NUM_THREADS", "1")
            .args(["--exact", name, "--nocapture"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("T09k roles checked"), "{stdout}");
        print!("{stdout}");
        return;
    }
    let valid = Plan::prospective(std::process::id(), now().unwrap()).unwrap();
    let mut opened = 0;
    let mut rejected = 0;
    let mut reject = |p: &Plan, reason: &str| {
        let outcome = p.admit(&valid, |_| {
            opened += 1;
            Ok(())
        });
        assert_eq!(outcome.unwrap_err(), reason);
        rejected += 1;
    };
    for is_parent in [true, false] {
        let expected = if is_parent {
            valid.parent.spec
        } else {
            valid.spec
        };
        let mut p = valid.clone();
        let mut unauthorized = |s: Spec| {
            for split in [s.split(), Split::Train] {
                if is_parent {
                    p.parent.spec = s;
                    p.parent.family = s.family();
                    p.parent.split = split;
                } else {
                    p.spec = s;
                    p.family = s.family();
                    p.split = split;
                }
                reject(&p, "wrong input or role");
            }
        };
        for (kind, limit) in [(Kind::Short, 1000), (Kind::Long, 40)] {
            for history in (0..=limit).chain([u32::MAX]) {
                let spec = Spec::standard(kind, history, 713);
                if spec != expected {
                    unauthorized(spec);
                }
            }
        }
        for ticks in [0, 1, 1199, 1201, u64::MAX] {
            unauthorized(Spec { ticks, ..expected });
        }
        unauthorized(Spec {
            dataset_seed: 714,
            ..expected
        });
    }
    let mut swapped = valid.clone();
    std::mem::swap(&mut swapped.parent.spec, &mut swapped.spec);
    std::mem::swap(&mut swapped.parent.family, &mut swapped.family);
    reject(&swapped, "wrong input or role");

    let raw = serde_json::to_value(&valid).unwrap();
    for (path, value, reason) in [
        ("/parent/series", json!("B"), "designated A required"),
        ("/parent/run_id", json!("B-42"), "run ID"),
        ("/parent/split", json!("validation"), "wrong input or role"),
        ("/split", json!("test"), "wrong input or role"),
        ("/family", json!(1), "wrong input or role"),
    ] {
        let mut altered = raw.clone();
        *altered.pointer_mut(path).unwrap() = value;
        reject(&serde_json::from_value(altered).unwrap(), reason);
    }
    for (path, value) in [
        ("/format", json!("v0")),
        ("/parent/format", json!("v0")),
        ("/parent/live", json!(true)),
        ("/parent/evaluation", json!(true)),
        ("/parent/research", json!(true)),
        ("/parent/experience_credit", json!(1)),
        ("/parent/qualification", json!("QUALIFIED")),
        ("/parent/purpose", json!("research")),
        ("/parent/start_tick", json!(1)),
        ("/parent/window_rows", json!(199)),
        ("/parent/windows", json!(3)),
        ("/parent/binding/source_table", json!(sha(b"changed"))),
        (
            "/parent/binding/executable",
            json!(sha(b"other executable")),
        ),
        ("/parent/binding/profile", json!(sha(b"other profile"))),
        ("/sources/Cargo.lock", json!(sha(b"other source"))),
        ("/sources_sha256", json!(sha(b"other table"))),
        ("/profile_text", json!("{}")),
        ("/profile_sha256", json!(sha(b"{}"))),
        ("/supervisor", json!(0)),
        ("/started_ns", json!(0)),
        ("/origins", json!([0, 19])),
        ("/update_tick", json!(29)),
        ("/final_tick", json!(32)),
    ] {
        let mut altered = raw.clone();
        *altered.pointer_mut(path).unwrap() = value;
        reject(
            &serde_json::from_value(altered).unwrap(),
            "plan differs from operator",
        );
    }
    assert_eq!(opened, 0);
    valid
        .admit(&valid, |s| {
            assert_eq!(s, Spec::standard(Kind::Short, 61, 713));
            opened += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(opened, 1);
    assert_eq!(valid.parent.spec, Spec::standard(Kind::Short, 81, 713));
    assert_eq!(valid.sources.len(), 54);
    assert_eq!(decode::<Plan>(&encode(&valid).unwrap()).unwrap(), valid);
    println!("T09k roles checked, {rejected} rejected, zero unauthorized generator callbacks");
}

#[test]
fn one_prefix_and_exact_lowercase_sha() {
    let digest = sha(b"one");
    let raw = bare(&digest).unwrap();
    assert_eq!(prefix(raw).unwrap(), digest);
    assert!(prefix(&digest).is_err());
    assert!(bare(raw).is_err());
    for bad in [
        raw[1..].to_owned(),
        format!("{raw}1"),
        raw.to_uppercase(),
        "g".repeat(64),
    ] {
        assert!(prefix(&bad).is_err());
        assert!(bare(&format!("sha256:{bad}")).is_err());
    }
}

#[test]
fn strict_small_records_and_external_pin() {
    let good = br#"{"body":"b","manifest":"m"}"#;
    let pin: records::Pin = decode(good).unwrap();
    assert_eq!(encode(&pin).unwrap(), good);
    for bad in [
        r#"{"body":"b"}"#,
        r#"{"body":"b","body":"c","manifest":"m"}"#,
        r#"{"body":"b","manifest":"m","unknown":0}"#,
        r#"{"body":"b","manifest":null}"#,
        r#"{"manifest":"m","body":"b"}"#,
        r#"{"body":"b", "manifest":"m"}"#,
    ] {
        assert!(decode::<records::Pin>(bad.as_bytes()).is_err());
    }
    assert!(decode::<u64>(b"18446744073709551616").is_err());
    assert!(decode::<String>(&[0xff]).is_err());
    assert!(decode::<String>(&vec![0; storage::LIMIT + 1]).is_err());
    let dir = tempfile::tempdir().unwrap();
    let caller = dir.path();
    let digest = save(&caller.join("plan.json"), &pin).unwrap();
    store(&caller.join("plan.sha256"), sha(b"other").as_bytes()).unwrap();
    assert_eq!(pinned(caller, &digest).unwrap_err(), "operator plan pin");
}

#[test]
fn private_records_refuse_links_extra_files_oversize_and_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("fixed");
    store(&file, b"first").unwrap();
    let before = inventory(root).unwrap();
    entries(root, &["fixed"]).unwrap();
    assert_eq!(store(&file, b"later").unwrap_err(), "record exists");
    assert_eq!(inventory(root).unwrap(), before);
    assert_eq!(read(&file).unwrap(), b"first");
    let link = root.join("link");
    symlink(&file, &link).unwrap();
    assert!(
        entries(root, &["fixed"])
            .unwrap_err()
            .starts_with("unexpected or missing entry")
    );
    assert_eq!(
        read(&link).unwrap_err(),
        "regular file without links required"
    );
    let nested = root.join("nested");
    create(&nested).unwrap();
    symlink(&nested, root.join("alias")).unwrap();
    assert_eq!(
        entries(&root.join("alias"), &[]).unwrap_err(),
        "directory required"
    );
    fs::hard_link(&file, root.join("hard")).unwrap();
    assert_eq!(
        read(&file).unwrap_err(),
        "regular file without links required"
    );
    let big = nested.join("big");
    let excess = vec![0; storage::LIMIT + 1];
    assert_eq!(store(&big, &excess).unwrap_err(), "record size");
    entries(&nested, &[]).unwrap();
    fs::write(&big, &excess).unwrap();
    assert_eq!(read(&big).unwrap_err(), "record size");

    let occupied = root.join("occupied");
    create(&occupied).unwrap();
    let attempted =
        crate::checkpoint::publish(&occupied, |stage| store(&stage.join("new"), b"blocked"));
    assert!(attempted.unwrap_err().contains("File exists"));
    entries(&occupied, &[]).unwrap();
}

#[test]
fn batch_waits_for_the_twentieth_endpoint() {
    for (tick, n) in [
        (0, 20),
        (29, 20),
        (30, 19),
        (30, 21),
        (31, 20),
        (u64::MAX, 20),
    ] {
        assert_eq!(
            run::require_complete(tick, n).unwrap_err(),
            "teacher unavailable"
        );
    }
    run::require_complete(30, 20).unwrap();
}
