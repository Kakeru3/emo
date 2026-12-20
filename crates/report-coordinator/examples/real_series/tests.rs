//! Static controls. Only test-owned, non-secret bytes in temporary files.
//! No executable, database, worker, model or real-trial replay is invoked.
use super::*;
use runner::Stat;
use sampling::{Invocation, Point};
use std::os::unix::fs::symlink;

const R3: &str = "report.9643bc5600cc68984add1910d2de881f";
const R5: &str = "report.65a05a0d5c740831e1857c26db46a64f";
const E3: &str = "ep.6d9e73ef36c6a6fce20d289015e2d5fb76164d04e17f893cde9d3501ec787043";
const E5: &str = "ep.fd0d65df09b3361e19c6c876962c5e8849668a2caaf904ec444e55969b4daa2c";

fn private() -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?)
}
fn stamp(ns: u64) -> Stamp {
    Stamp {
        ns,
        utc_ns: ns + 42,
    }
}

#[test]
fn series_profile_keeps_all_fixed_assets_and_rejects_cross_mode_or_old_rules() -> Result<()> {
    inventory::delivery_pins()?;
    assert_eq!(inventory::BASE, "8134341757cbe100506f4840e72fb55a4992db6a");
    let setup = inventory::policy(true);
    assert_eq!(setup["sources"].as_object().unwrap().len(), 87);
    assert_eq!(
        setup["sources"]["crates/report-coordinator/sql/series/slot.sql"],
        "sha256:d94a6d41293db6739ae9c84d2df15e5d5ddc4f64cc081a6d3219901f6c0572d7"
    );
    assert!(inventory::valid_policy(true, &setup));
    assert!(!inventory::valid_policy(false, &setup));
    for (k, v) in [
        ("contract", json!("reference-report-trial/1")),
        ("profile", json!("real-report")),
        ("number", json!(2)),
        ("order", json!([])),
        ("counts", json!({"acks":32})),
        ("sources", json!({})),
    ] {
        let mut wrong = setup.clone();
        wrong[k] = v;
        assert!(!inventory::valid_policy(true, &wrong));
    }
    Ok(())
}

#[test]
fn two_distinct_sequences_have_fixed_process_and_transaction_counts() {
    for (mode, points, pids, acks, xids, split) in [
        (true, 14, 52, 32, 6, [[10, 17], [9, 15]]),
        (false, 17, 77, 48, 10, [[16, 26], [14, 22]]),
    ] {
        let p = inventory::policy(mode);
        assert_eq!(p["order"].as_array().unwrap().len(), points);
        let c = &p["counts"];
        assert_eq!(c["verified_pids"], pids);
        assert_eq!(c["acks"], acks);
        assert_eq!(c["by_revision"], json!(split));
        assert_eq!(c["transactions"], xids);
        assert_eq!(c["operations"]["inspect"], if mode { 8 } else { 10 });
        assert_eq!(
            c["histories"],
            if mode {
                json!([4, 6, 6])
            } else {
                json!([6, 4, 8, 8])
            }
        );
    }
}

#[test]
fn former_receipts_and_noncanonical_replacements_are_rejected() -> Result<()> {
    let old = br#"{"trial":"real-report"}"#;
    let p = br#"{"trial":"real-series"}"#;
    let terminal = br#"{"trial":"series-end"}"#;
    let _: Value = ledger::receipt(p, &sha256(p))?;
    for (bytes, other) in [
        (old.as_slice(), p.as_slice()),
        (p.as_slice(), terminal.as_slice()),
        (old.as_slice(), terminal.as_slice()),
    ] {
        assert!(ledger::receipt::<Value>(bytes, &sha256(other)).is_err());
    }
    for changed in [br#"{"k":1,"k":1}"#.as_slice(), br#"{"k": 1}"#.as_slice()] {
        assert!(ledger::receipt::<Value>(changed, &sha256(changed)).is_err());
    }
    Ok(())
}

#[test]
fn detached_copy_rejects_work_runtime_alias_extra_evidence_or_wrong_mode() -> Result<()> {
    let dir = private()?;
    let root = dir.path();
    for name in ["plan.json", "start.json", "end.json"] {
        system::save(&root.join(name), b"{}")?;
    }
    mkdir(&root.join("proof"))?;
    let item = root.join("proof/0001-spawn.json");
    let record = br#"{"from":{"ns":3,"utc_ns":11},"value":null,"to":{"ns":3,"utc_ns":12}}"#;
    for name in ["0001-spawn.json", "0002-checked.json", "0003-cleanup.json"] {
        system::save(&root.join("proof").join(name), record)?;
    }
    let expected = system::entries(root)?;
    let metadata = root.symlink_metadata()?;
    let original = root.with_file_name("unavailable-source");
    let id = (metadata.dev(), metadata.ino());
    assert!(inventory::detached(root, root, (1, 2)).is_err());
    assert!(inventory::detached(root, &original, id).is_err());
    assert!(inventory::detached(root, &root.join("renamed"), (1, 2)).is_err());
    inventory::detached(root, &original, (id.0, id.1 + 1))?;
    let original_proof = system::entries(&root.join("proof"))?;
    root_entries(root)?;
    check_copy(root)?;
    assert_eq!(system::entries(root)?, expected);
    assert_eq!(system::entries(&root.join("proof"))?, original_proof);
    for file in original_proof {
        assert_eq!(
            system::read_file(&root.join("proof").join(file), 512)?,
            record
        );
    }
    let middle = root.join("proof/0002-checked.json");
    fs::remove_file(&middle)?;
    assert!(check_copy(root).is_err());
    system::save(&middle, record)?;
    let extra = root.join("proof/0004-cleanup.json");
    system::save(&extra, record)?;
    assert!(check_copy(root).is_err());
    fs::remove_file(extra)?;
    for sub in ["tmp", "commands", "s", "data", "work"] {
        mkdir(&root.join(sub))?;
        assert!(root_entries(root).is_err());
        fs::remove_dir(root.join(sub))?;
    }
    let alias = root.join("proof/0000-link.json");
    fs::hard_link(&item, &alias)?;
    assert!(check_copy(root).is_err());
    fs::remove_file(&alias)?;
    symlink(&item, &alias)?;
    assert!(check_copy(root).is_err());
    fs::remove_file(alias)?;
    fs::set_permissions(&item, fs::Permissions::from_mode(0o400))?;
    assert!(check_copy(root).is_err());
    fs::remove_file(root.join("start.json"))?;
    assert!(root_entries(root).is_err());
    Ok(())
}

#[test]
fn detached_copy_enforces_supervisor_stamp_type_and_stream_size() -> Result<()> {
    limits(&json!({"ns":0,"utc_ns":1,"stdout":"ok"}))?;
    for stamp in [json!(0), json!("1"), json!(null), json!(-1)] {
        assert!(limits(&json!({"ns":42,"utc_ns":stamp})).is_err());
    }
    let bytes = "a".repeat(8 * 1024 * 1024);
    limits(&json!({"stdout":bytes}))?;
    assert!(limits(&json!({"nested":[{"stderr":format!("{bytes}a")}]})).is_err());
    Ok(())
}

#[test]
fn registered_directories_and_exec_identity_are_not_interchangeable() -> Result<()> {
    let root = Path::new(system::ROOT);
    inventory::valid_dir(&root.join("dec20w"))?;
    for name in ["1234567890123", "two//names", "../prior", "name with space"] {
        assert!(inventory::valid_dir(&root.join(name)).is_err());
    }
    let dir = private()?;
    let a = dir.path().join("program");
    let b = dir.path().join("moved");
    system::save(&a, b"a")?;
    let registered = inventory::Object::read(&a)?;
    fs::rename(&a, &b)?;
    system::save(&a, b"a")?;
    assert!(registered.recheck().is_err());
    Ok(())
}
#[test]
fn retained_directory_cannot_be_replaced_even_by_a_link() -> Result<()> {
    let dir = private()?;
    let old = dir.path().join("initial");
    let kept = dir.path().join("retained");
    mkdir(&old)?;
    let inode = old.metadata()?.ino();
    symlink("absent", &kept)?;
    assert!(life::rename_unused(&old, &kept).is_err());
    fs::remove_file(&kept)?;
    life::rename_unused(&old, &kept)?;
    assert_eq!(kept.metadata()?.ino(), inode);
    assert!(!old.try_exists()?);
    mkdir(&old)?;
    assert!(life::rename_unused(&old, &kept).is_err());
    Ok(())
}

#[test]
fn fixed_visits_are_separate_despite_the_same_approved_text() -> Result<()> {
    let branch = "ws.15db70c4073a5240aea956965899192796abdf9e342c9711cbdafee6b1d7a807";
    assert_eq!(
        format!(
            "ws.{}",
            hash(&json!([REFERENCE, "seriesreal1", "life", "OnePass", null]))?
        ),
        branch
    );
    let identity = json!({"agent_id":"seriesreal1","branch_id":branch,"run_id":"delivery"});
    for (rev, k, id, ep) in [(3, 1, R3, E3), (5, 2, R5, E5)] {
        let state = json!({"agent_id":"seriesreal1","branch_id":branch,"state_revision":rev,"writer_epoch":k,
            "config_digest":"sha256:3d2182536a819d07e3133778007a4da3b6c21eced2652458439b59249538c7d2","model_bundle_id":"reference.workspace.numeric.v1"});
        let event = format!("result.visit.{k}");
        let suffix = life::report_suffix(&identity, &state, "receiver1", &event)?;
        assert_eq!(format!("report.{suffix}"), id);
        assert_eq!(records::episode_id("seriesreal1", id)?, ep);
        assert_ne!(
            life::report_suffix(&identity, &state, "receiver2", &event)?,
            suffix
        );
        for key in [
            "state_revision",
            "writer_epoch",
            "branch_id",
            "config_digest",
        ] {
            let mut other = state.clone();
            other[key] = json!("foreign");
            assert_ne!(
                life::report_suffix(&identity, &other, "receiver1", &event)?,
                suffix
            );
        }
    }
    assert!(R5 < R3);
    Ok(())
}

#[test]
fn coordinates_allow_only_the_origin_to_advance_for_setup() -> Result<()> {
    let p = json!({"revision":3});
    assert_eq!(
        audit::coordinates(3, true, p.clone())?,
        json!({"profile":p,"origin_revision":5,"origin_writer":3,"sim_ms":60000,
        "derived_revision":3,"derived_writer":1,"derived_sim_ms":30000})
    );
    assert_eq!(
        audit::coordinates(5, false, json!({"revision":5}))?["sim_ms"],
        60000
    );
    assert!(audit::coordinates(5, true, p).is_err());
    assert!(audit::coordinates(7, false, json!({"revision":7})).is_err());
    Ok(())
}

#[test]
fn witness_binds_nonvisible_core_bytes_and_the_three_credits() -> Result<()> {
    let digest = json!("0d45f5fd462b8c70bffb10021ac1bcff3f58f29b1faf7568595095427d42812c");
    assert!(source::hidden_state(&json!("636f7265"), &digest)?);
    assert!(!source::hidden_state(&json!("636f7264"), &digest)?);
    let weights = json!([1, 2, 3, 4, 5, 6, 7, 8]);
    let record = json!({"learned_weights":weights,"weight_update_count":0,"total_unique_credited_outcomes":3,
        "confirmed_outcome_count_since_update":3,"axis_evidence_counts":[3,0,0,0,0,0,0,0],"last_commit_sim_ms":90000});
    source::credit(&record, &weights, 3, 3)?;
    for (key, v) in [
        ("weight_update_count", json!(1)),
        ("total_unique_credited_outcomes", json!(4)),
        ("axis_evidence_counts", json!([3, 0, 0, 0, 1, 0, 0, 0])),
        ("last_commit_sim_ms", json!(60000)),
        ("learned_weights", json!([])),
    ] {
        let mut other = record.clone();
        other[key] = v;
        assert!(source::credit(&other, &weights, 3, 3).is_err());
    }
    Ok(())
}
#[test]
fn owner_evidence_detects_acl_or_oid_replacement() -> Result<()> {
    let mut rows = db::roles(2);
    for (i, row) in rows.iter_mut().enumerate() {
        row["oid"] = json!((901 + i).to_string());
    }
    assert_eq!(
        rows[2]["functions"],
        json!(["emo_episode.accept(text)", "emo_episode.inbox()"])
    );
    assert_eq!(rows[4]["role"], "worker3");
    assert_eq!(rows[5]["role"], "worker5");
    assert_eq!(rows[1]["functions"].as_array().unwrap().len(), 7);
    db::grants(&rows, 2)?;
    db::grants(&rows[..5], 1)?;
    assert!(db::grants(&rows, 1).is_err());
    for (i, key, val) in [
        (1, "safe", json!(false)),
        (2, "functions", json!(["emo_episode.accept_record(text)"])),
        (
            1,
            "functions",
            json!(["emo_episode.offer(text,bigint,bytea,text)"]),
        ),
        (5, "oid", json!("905")),
        (4, "schemas", json!(["emo_episode"])),
        (4, "role", json!("worker5")),
    ] {
        let mut wrong = rows.clone();
        wrong[i][key] = val;
        assert!(db::grants(&wrong, 2).is_err());
    }
    Ok(())
}
#[test]
fn migration_or_sequence_replacement_is_not_an_append() -> Result<()> {
    let db = Snapshot {
        sql: vec!["raw".into()],
        roles: vec![json!({"oid":7})],
        rows: BTreeMap::from([
            ("journal".into(), vec![json!({"body":"old"})]),
            (
                "item_seq".into(),
                vec![json!({"is_called":true,"last_value":3,"log_cnt":30})],
            ),
        ]),
    };
    source::sequence(&db, "item_seq", 3)?;
    assert!(source::sequence(&db, "item_seq", 2).is_err());
    source::transition(&db, &db)?;
    for k in 0..4 {
        let mut other = db.clone();
        match k {
            0 => other.roles[0]["oid"] = json!(8),
            1 => other.rows.get_mut("journal").unwrap()[0]["body"] = json!("replacement"),
            2 => other.rows.get_mut("item_seq").unwrap()[0]["log_cnt"] = json!(31),
            _ => other.sql.clear(),
        }
        assert!(source::transition(&db, &other).is_err());
    }
    Ok(())
}

#[test]
fn ordinary_and_slot_acks_share_pid_domain_unsigned_utc_and_interval() -> Result<()> {
    let v = json!({"pid":50,"at":{"domain":"d","ns":14},"utc_ns":"423"});
    let check = |v: &Value| audit::ack_at("d", 50, [10, 15, 20], v);
    assert_eq!(check(&v)?, 14);
    for raw in [
        json!(null),
        json!(0),
        json!("+1"),
        json!("0"),
        json!("01"),
        json!("18446744073709551616"),
        json!(" 2"),
    ] {
        let mut bad = v.clone();
        bad["utc_ns"] = raw;
        assert!(check(&bad).is_err());
    }
    for (key, val) in [
        ("pid", json!(52)),
        ("at", json!({"domain":"other","ns":14})),
        ("at", json!({"domain":"d","ns":9})),
        ("at", json!({"domain":"d","ns":16})),
    ] {
        let mut bad = v.clone();
        bad[key] = val;
        assert!(check(&bad).is_err());
    }
    slot::slot_ack(14, 14)?;
    assert!(slot::slot_ack(15, 14).is_err());
    Ok(())
}
#[test]
fn both_versions_expire_at_the_original_eight_seconds() -> Result<()> {
    let end = 8_000_000_041;
    for rev in [3, 5] {
        let test = |ack| audit::decision_timing(rev, &json!("offered"), (41, end), 51, 55, ack);
        test(end - 1)?;
        assert!(test(end).is_err());
        assert!(test(54).is_err());
        for why in [
            "advanced",
            "expired_or_unknown_clock",
            "at_receive.advanced",
            "cancelled",
        ] {
            assert!(audit::decision_timing(rev, &json!(why), (41, end), 51, 55, 56).is_err());
        }
    }
    Ok(())
}
#[test]
fn actual_execution_read_must_follow_submission_and_precede_receipt() -> Result<()> {
    let sample = |ns| json!({"domain":"d","ns":ns});
    let d = json!({"consume_ack":sample(5),"submission":sample(6),"submission_ack":sample(7),"deadline":{"read":sample(8)}});
    let ack = json!({"at":sample(5)});
    let body = json!({"dispatch":d,"check":{"at":sample(10)},"reason":"eligible"});
    let mut timing = audit::ReceiptTiming {
        domain: "d",
        window: (1, 8000000001),
        issue: [2, 3],
        consumption: [4, 5],
        execute_read: 9,
        receive_ack: 11,
    };
    for rev in [3, 5] {
        assert_eq!(timing.check(rev, &body, &ack)?, 8);
        for at in [7, 11] {
            timing.execute_read = at;
            assert!(timing.check(rev, &body, &ack).is_err());
        }
        timing.execute_read = 9;
        let mut mixed = body.clone();
        mixed["reason"] = json!("advanced");
        assert!(timing.check(rev, &mixed, &ack).is_err());
        for key in ["consume_ack", "submission", "submission_ack", "deadline"] {
            let mut late = body.clone();
            late["dispatch"][key] = sample(14);
            assert!(timing.check(rev, &late, &ack).is_err());
        }
    }
    Ok(())
}
#[test]
fn worker_floor_width_has_an_open_lower_and_closed_upper_bound() -> Result<()> {
    let range = [1, 1_000_000, 6_000_000];
    assert_eq!(
        audit::elapsed(5, 1_000_000, 6_000_000, range)?["lower_ns"],
        5_000_000
    );
    audit::elapsed(4, 1_000_000, 5_999_999, range)?;
    for ms in [0, 4, 6, 8000] {
        assert!(audit::elapsed(ms, 1_000_000, 6_000_000, range).is_err());
    }
    assert!(audit::elapsed(5, 999_999, 6_000_000, range).is_err());
    Ok(())
}
fn stat(pid: u32, parent: u32, cpu: u64) -> Stat {
    Stat {
        pid,
        parent,
        tick: 100 + pid as u64,
        cpu,
        state: "R".into(),
    }
}
fn point(n: u64, cpu: u64) -> Point {
    let child = stat(30, 20, cpu);
    Point {
        before: stamp(n),
        after: stamp(n + 1),
        tids: BTreeMap::from([(20, vec![]), (24, vec![30])]),
        begin: child.clone(),
        child,
        worker: stat(20, 19, 2),
        dispatch: stat(21, 19, 3),
        invocation: Invocation {
            executable: (1, 2),
            argv: vec![],
            model_path: "/tmp/anonymous (deleted)".into(),
            model_file: (2, 3),
            links: 0,
            bytes: MODEL_BYTES,
            prompt: "fixed".into(),
            cwd: "/tmp/private".into(),
            domain: "clock".into(),
        },
    }
}
#[test]
fn no_advance_and_cpu_coverage_even_at_exact_gap() -> Result<()> {
    slot::no_step(1, false)?;
    assert!(slot::no_step(2, false).is_err());
    assert!(slot::no_step(1, true).is_err());
    let control = [point(1, 0), point(100_000_000, 1)];
    let run = |rows: &[Point]| sampling::coverage(rows, &stat(20, 19, 2), &stat(21, 19, 3), None);
    run(&control)?;
    assert!(run(&control[..1]).is_err());
    for failure in 0..8 {
        let mut changed = control.clone();
        let second = &mut changed[1];
        match failure {
            0 => second.after.ns += 1,
            1 => second.child.cpu = 0,
            2 => second.tids.get_mut(&20).unwrap().push(99),
            3 => second.invocation.domain = "elsewhere".into(),
            4 => second.child.parent = 21,
            5 => second.worker.state = "Z".into(),
            6 => second.invocation.links = 1,
            _ => second.begin.tick += 1,
        }
        assert!(run(&changed).is_err());
    }
    Ok(())
}
#[test]
fn old_anonymous_model_fd_or_other_version_prompt_fails() -> Result<()> {
    let work = Path::new("/d/work/5/worker");
    let args = sampling::decoder_args("L", "/proc/37/fd/6", "/d/work/5/worker/.tmpABC/prompt");
    sampling::paths(&args, 37, work)?;
    assert!(sampling::paths(&args, 38, work).is_err());
    assert!(sampling::paths(&args, 37, Path::new("/d/work/3/worker")).is_err());
    let mut other = args;
    other[19] = "/proc/37/fd/06".into();
    assert!(sampling::paths(&other, 37, work).is_err());
    Ok(())
}
#[test]
fn second_worker_cannot_overlap_or_reuse_a_pid() -> Result<()> {
    let old = json!({"revision":3,"pid":91,"from":1,"gone_by":19});
    let new = json!({"revision":5,"pid":92,"from":20,"gone_by":42});
    measure::worker_intervals(&[old.clone(), new.clone()])?;
    for (key, val) in [("pid", 91), ("revision", 3), ("from", 18), ("gone_by", 0)] {
        let mut bad = new.clone();
        bad[key] = json!(val);
        assert!(measure::worker_intervals(&[old.clone(), bad]).is_err());
    }
    Ok(())
}
#[test]
fn a_held_slot_follows_edition_five_even_when_reading_retirement_three() -> Result<()> {
    let held = json!({"revision":5,"report":R5,"reason":"offered"});
    let old = json!({"revision":3,"report":R3,"basis":"completed_proposal"});
    let v = json!({"slot":{"retirement":old,"held_by":held},"release_basis":"completed_proposal"});
    slot::slot_status(&v, &held, &old, Some("completed_proposal"))?;
    assert!(slot::slot_status(&v, &Value::Null, &old, Some("completed_proposal")).is_err());
    assert!(slot::slot_status(&v, &held, &Value::Null, Some("completed_proposal")).is_err());
    assert!(slot::slot_status(&v, &held, &old, Some("never_consumed")).is_err());
    Ok(())
}
#[test]
fn incomplete_or_mixed_disposition_stops_before_release() {
    for setup in [true, false] {
        assert!(slot::release_allowed(true, true, true, true, !setup, setup));
        for (closed, verified, issued, decided, delivered) in [
            (false, true, true, true, !setup),
            (true, false, true, true, !setup),
            (true, true, false, true, !setup),
            (true, true, true, false, !setup),
            (true, true, true, true, setup),
        ] {
            assert!(!slot::release_allowed(
                closed, verified, issued, decided, delivered, setup
            ));
        }
    }
}
#[test]
fn cancelling_before_or_after_offer_and_later_ack_substitutions_are_refused() -> Result<()> {
    let expected = json!({"id":R3,"decision":"offered","cancel_rpc":null,"cancellation":null,"heard":false,"commit_ack":{"pid":1}});
    slot::status(&expected, &expected)?;
    for (key, value) in [
        ("cancellation", json!(1)),
        ("cancel_rpc", json!(false)),
        ("cancel_rpc", json!(true)),
        ("heard", json!(true)),
        ("decision", json!(null)),
        ("commit_ack", json!({"pid":2})),
        ("consume_ack", json!({})),
    ] {
        let mut changed = expected.clone();
        changed[key] = value;
        assert!(slot::status(&changed, &expected).is_err());
    }
    Ok(())
}
#[test]
fn facts_fingerprint_is_of_the_original_pg_text_and_structure() -> Result<()> {
    let facts = json!({"k":1,"items":[1,2]});
    let v = json!({"facts":facts,"facts_text":"{\"k\": 1, \"items\": [1, 2]}","fingerprint":"sha256:d97be8dbd9765575bb090a758189abfc854e9946e4034c5c1a44f203e4158c82"});
    slot::fingerprint(&v, &facts)?;
    let mut bad = v.clone();
    bad["facts_text"] = json!(serde_json::to_string(&facts)?);
    assert!(slot::fingerprint(&bad, &facts).is_err());
    let mut other = v;
    other["facts_text"] = json!("{\"k\": 1, \"items\": [2, 1]}");
    other["fingerprint"] =
        json!("sha256:c872be114d42a66da57f65b9438d4682e000c8c45d6d7ff4d58c548b96a8461c");
    assert!(slot::fingerprint(&other, &facts).is_err());
    Ok(())
}

#[test]
fn unicode_range_is_bound_to_this_editions_evidence() -> Result<()> {
    assert_eq!(
        rawhash(CLAIM.as_bytes()),
        "62160031f1f5ece3ad3fad599b53084943e984fdf99ed72a446d61d8c0db34da"
    );
    for (event, other) in [
        ("result.visit.1", "result.visit.2"),
        ("result.visit.2", "result.visit.1"),
    ] {
        let claim = json!({"claim_id":"claim.energy","content":CLAIM,"evidence_event_ids":[event]});
        let c = json!({"text":format!("話🙂{CLAIM}!") ,"claim_spans":[{"start":2,"end":60,"claim_kind":"self_estimate",
            "grounded_evidence_event_ids":[event],"communication_claim_id":"claim.energy"}]});
        assert_eq!(audit::span(&c, &claim)?, CLAIM);
        for (k, val) in [
            ("grounded_evidence_event_ids", json!([other])),
            ("claim_kind", json!("fact")),
            ("end", json!(61)),
            ("start", json!(7)),
        ] {
            let mut bad = c.clone();
            bad["claim_spans"][0][k] = val;
            assert!(audit::span(&bad, &claim).is_err());
        }
    }
    Ok(())
}

#[test]
fn no_span_failed_tentative_or_incomplete_response_never_authorizes_release() -> Result<()> {
    let observed = json!({"rejection":null});
    let worker = json!({"worker_result":{"record_id":"static","status":"proposed","elapsed_ms":30,"error_code":null}});
    let proof = json!({"status":"proposed","record":"static","error":null,"worker_elapsed_ms":30,
        "reason":"eligible","rpc_rejection":null,"reconstructed_wrapper_sha256":sha256(&serde_json::to_vec(&worker)?)});
    assert_eq!(audit::proposed(&observed, &proof, &worker)?, 30);
    assert!(audit::proposed(&json!({}), &proof, &worker).is_err());
    for (key, val) in [
        ("status", "no_span"),
        ("status", "failed"),
        ("reason", "expired"),
        ("rpc_rejection", "cancelled"),
        ("error", "stale"),
    ] {
        let mut bad = proof.clone();
        bad[key] = json!(val);
        assert!(audit::proposed(&observed, &bad, &worker).is_err());
    }
    let mut d = json!({"report":R3,"task":"task.1","attempt":"attempt.1","pid":2,"check":{},"reason":"advanced"});
    audit::fields("decide", &d)?;
    d["tentative"] = json!({});
    assert!(audit::fields("decide", &d).is_err());
    Ok(())
}

#[test]
fn body_and_blob_are_separately_bound_to_process_identity_and_bytes() -> Result<()> {
    let keys = json!({"report":R3,"task":"t3","attempt":"a3"});
    let body = json!({"report":R3,"task":"t3","attempt":"a3","pid":55});
    let row = json!({"report":R3,"task":"t3","attempt":"a3","blob":"\\x636f7265","blob_sha":"\\x0d45f5fd462b8c70bffb10021ac1bcff3f58f29b1faf7568595095427d42812c"});
    audit::identity(&row, &body, &keys, 55)?;
    assert_eq!(db::authenticated(&row, "blob", "blob_sha")?, b"core");
    assert!(audit::identity(&row, &body, &keys, 56).is_err());
    let mut bad = row.clone();
    bad["report"] = json!(R5);
    assert!(audit::identity(&bad, &body, &keys, 55).is_err());
    bad["blob"] = json!("\\x636f7264");
    assert!(db::authenticated(&bad, "blob", "blob_sha").is_err());
    Ok(())
}

fn private_row(entry: &Value, ordinal: u64) -> Result<Value> {
    use std::fmt::Write;
    let raw = serde_json::to_vec(entry)?;
    let mut hex = String::from("\\x");
    for b in &raw {
        write!(hex, "{b:02x}")?;
    }
    Ok(
        json!({"life":1,"kind":"observed","id":entry["id"],"cue":entry["cue"],"ord":ordinal,"origin":5,
        "available":7,"recorded_at":"2026-12-20T02:03:04.3+00:00","entry":hex,"digest":format!("\\x{}",rawhash(&raw))}),
    )
}
fn pair() -> Result<[Value; 2]> {
    let worker = json!({"lineage":{"view_sha256":"view.3"}});
    let a = records::private_entry(
        "seriesreal1",
        R3,
        &json!("origin.3"),
        &worker,
        "five",
        "seven",
    )?;
    let b = records::private_entry(
        "seriesreal1",
        R5,
        &json!("origin.5"),
        &json!({"lineage":{"view_sha256":"view.5"}}),
        "five",
        "seven",
    )?;
    Ok([a, b])
}
#[test]
fn same_words_different_sender_evidence_cannot_be_substituted_or_backdated() -> Result<()> {
    let [a, b] = pair()?;
    assert_eq!(a["id"], E3);
    assert_eq!(b["id"], E5);
    assert_eq!(a["source"]["producer"], "receiver1");
    assert_eq!(a["facts"]["epistemic_status"], "self_estimate");
    assert_eq!(a["source"]["payload"]["input_source"], "origin.3");
    assert_eq!(a["source"]["payload"]["receipt_revision"], 5);
    assert_eq!(a["source_ms"], 60000);
    assert_eq!(a["available_ms"], 90000);
    let row = private_row(&a, 8)?;
    let check = |row: &Value| records::verify_private(row, &a, &mut BTreeSet::new());
    check(&row)?;
    assert!(check(&private_row(&b, 8)?).is_err());
    for (path, val) in [
        ("/source/id", json!(R5)),
        ("/earlier_episode", json!("origin.5")),
        ("/available_revision", json!(6)),
        ("/source/payload/recipient", json!("actor1")),
        ("/source/payload/input_source", json!("origin.5")),
        ("/source/payload/worker_result_digest", json!("other")),
        ("/source/payload/receipt_revision", json!(3)),
        ("/source_ms", json!(30000)),
        ("/available_frame", json!("five")),
        ("/facts/epistemic_status", json!("observed")),
    ] {
        let mut changed = a.clone();
        *changed.pointer_mut(path).unwrap() = val;
        assert!(check(&private_row(&changed, 8)?).is_err());
    }
    for (k, v) in [
        ("digest", json!("\\x00")),
        ("ord", json!(9)),
        ("origin", json!(3)),
        ("cue", json!(R5)),
        ("available", json!(6)),
    ] {
        let mut changed = row.clone();
        changed[k] = v;
        assert!(check(&changed).is_err());
    }
    Ok(())
}
#[test]
fn capture_ids_are_an_unordered_set_but_history_is_ordered_and_cut_off() -> Result<()> {
    let [a, b] = pair()?;
    let ids = [
        String::from("observed"),
        String::from("inferred"),
        E3.into(),
        E5.into(),
    ];
    records::ids(
        &json!({"at":7,"source":5,"ids":[E5,"observed","inferred",E3]}),
        &ids,
    )?;
    for bad in [
        json!([E5, "observed", "inferred", E5]),
        json!([E5, "observed", E3]),
        json!([E5, "observed", "inferred", E3, E3]),
    ] {
        assert!(records::ids(&json!({"at":7,"source":5,"ids":bad}), &ids).is_err());
    }
    for (left, right) in [(7, 8), (8, 7)] {
        let rows = [private_row(&a, left)?, private_row(&b, right)?];
        let mut seen = BTreeSet::new();
        records::verify_private(&rows[0], &a, &mut seen)?;
        records::verify_private(&rows[1], &b, &mut seen)?;
        assert!(records::verify_private(&rows[0], &a, &mut seen).is_err());
        assert_eq!(records::projection(&rows, 6)?, json!([]));
        let got = records::projection(&rows, 7)?;
        assert_eq!(got[0]["ordinal"], 7);
        assert_eq!(got[1]["ordinal"], 8);
        assert_eq!(got[0]["id"], if left == 7 { E3 } else { E5 });
    }
    Ok(())
}
#[test]
fn recovery_needs_new_process_and_same_storage_clock_and_system() -> Result<()> {
    let pg = |pid, at, ino, id| {
        serde_json::from_value::<db::Generation>(json!({
        "sql":"observation","value":{"started":at,"system":id,"settings":{"timezone":"UTC"}},"inode":ino,"pidfile":format!("{pid}\n")}))
    };
    let original = pg(21, 100, 3, 1)?;
    original.restarted(&pg(22, 101, 3, 1)?)?;
    for invalid in [
        pg(21, 101, 3, 1)?,
        pg(22, 100, 3, 1)?,
        pg(22, 101, 4, 1)?,
        pg(22, 101, 3, 2)?,
    ] {
        assert!(original.restarted(&invalid).is_err());
    }
    Ok(())
}

#[test]
fn total_reserve_space_and_deadlines_apply_to_both_modes() -> Result<()> {
    for (setup, reserve) in [(true, 2048 * MIB), (false, 4096 * MIB)] {
        for (finishing, seconds, limit) in [(false, 480, 1536 * MIB), (true, 600, 1984 * MIB)] {
            let start = 10;
            let mut space = system::Space {
                at: stamp(start + seconds * SECOND - 1),
                used: limit - 1,
                free: reserve,
            };
            space.check(start, setup, finishing)?;
            space.free -= 1;
            assert!(space.check(start, setup, finishing).is_err());
            space.free = reserve;
            space.used += 1;
            assert!(space.check(start, setup, finishing).is_err());
            space.used = 0;
            space.at.ns += 1;
            assert!(space.check(start, setup, finishing).is_err());
        }
    }
    Ok(())
}

#[test]
fn input_bytes_physical_identity_and_distribution_path_cannot_cross_versions() -> Result<()> {
    let value = json!({"revision":3});
    let expected = Path::new("/trial/work/3/inputs/task.json");
    let raw = serde_json::to_vec(&value)?;
    let proof = json!({"path":expected,"bytes_utf8":"{\"revision\":3}","device":4,"inode":55,"changed":[1,2],"length":14,"sha256":sha256(&raw)});
    let file: life::Input = serde_json::from_value(proof.clone())?;
    file.check(expected, 4, &value)?;
    assert!(file.check(expected, 4, &json!({"revision":5})).is_err());
    assert!(
        file.check(Path::new("/trial/work/5/inputs/task.json"), 4, &value)
            .is_err()
    );
    assert!(file.check(expected, 5, &value).is_err());
    for (key, val) in [
        ("inode", json!(0)),
        ("bytes_utf8", json!("{\"revision\":5}")),
        ("sha256", json!("different")),
        ("length", json!(15)),
    ] {
        let mut bad = proof.clone();
        bad[key] = val;
        assert!(
            serde_json::from_value::<life::Input>(bad)?
                .check(expected, 4, &value)
                .is_err()
        );
    }
    let mut second = proof;
    second["path"] = json!("/trial/work/5/inputs/task.json");
    let same: life::Input = serde_json::from_value(second.clone())?;
    assert!(life::distinct_inputs([&file, &same]).is_err());
    second["inode"] = json!(56);
    let other: life::Input = serde_json::from_value(second)?;
    life::distinct_inputs([&file, &other])
}

#[test]
fn public_der_identities_must_be_distinct_even_across_roles_or_line_endings() -> Result<()> {
    // Arbitrary bytes in public PEM framing test only identity comparison.
    // No keys, trust anchor, TLS handshake or certificate validity are implied.
    let pem = |c: &str| {
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            c.repeat(144)
        )
    };
    let a = json!({"ca":pem("A"),"coordinator":pem("B"),"guest":pem("C"),"worker":pem("D")});
    let b = json!({"ca":pem("E"),"coordinator":pem("F"),"guest":pem("G"),"worker":pem("H")});
    life::certificate_set([&a, &b])?;
    for name in ["ca", "coordinator", "guest", "worker"] {
        let mut bad = b.clone();
        bad[name] = json!(pem("D").replace('\n', "\r\n"));
        assert!(life::certificate_set([&a, &bad]).is_err());
    }
    Ok(())
}

#[test]
fn listener_must_be_gone_before_closure_and_next_worker() -> Result<()> {
    let local = "0100007F:2345";
    let old = json!({"address":local,"inode":53,"remaining":0});
    measure::closed_listener(&old, local, 53)?;
    for (key, value) in [
        ("remaining", json!(1)),
        ("address", json!("0100007F:2346")),
        ("inode", json!(54)),
    ] {
        let mut bad = old.clone();
        bad[key] = value;
        assert!(measure::closed_listener(&bad, local, 53).is_err());
    }
    Ok(())
}

#[test]
fn proof_uses_contiguous_sequence_intervals_and_mandatory_terminal_observations() -> Result<()> {
    let v = json!({"from":{"ns":9,"utc_ns":8},"value":null,"to":{"ns":10,"utc_ns":8}});
    assert_eq!(proof_order("0002-data.json", &v, 2, 4, 9)?, 10);
    for (name, position, length, last) in [
        ("0003-data.json", 2, 4, 9),
        ("0002-data.json", 2, 4, 10),
        ("0001-exit.json", 1, 4, 9),
        ("0003-cleanup.json", 3, 4, 9),
        ("0004-checked.json", 4, 4, 9),
        ("0002-data.json", 2, 513, 9),
    ] {
        assert!(proof_order(name, &v, position, length, last).is_err());
    }
    let mut reversed = v;
    reversed["to"]["ns"] = json!(8);
    assert!(proof_order("0002-data.json", &reversed, 2, 4, 8).is_err());
    Ok(())
}

#[test]
fn unused_sequence_starts_at_one_with_no_call_or_reserved_wal() -> Result<()> {
    let mut db = Snapshot {
        sql: vec![],
        roles: vec![],
        rows: BTreeMap::from([(
            "event_seq".into(),
            vec![json!({"last_value":1,"is_called":false,"log_cnt":0})],
        )]),
    };
    source::sequence(&db, "event_seq", 0)?;
    db.rows.get_mut("event_seq").unwrap()[0]["log_cnt"] = json!(1);
    assert!(source::sequence(&db, "event_seq", 0).is_err());
    Ok(())
}

#[test]
fn pg_utc_text_requires_real_calendar_and_subsecond_digits() -> Result<()> {
    assert_eq!(
        source::utc("2024-02-29T23:59:59.3+00:00")?,
        "2024-02-29T23:59:59.300000Z"
    );
    for raw in [
        "XXXXXXXXXXXXXXXXXXX+00:00",
        "2026-03-01T00:00:00.+00:00",
        "2026-02-29T00:00:00+00:00",
        "2026-12-20T24:00:00+00:00",
        "2026-12-20T00:00:00+09:00",
        "2026-12-20T00:00:00.1111111+00:00",
    ] {
        assert!(source::utc(raw).is_err());
    }
    Ok(())
}
