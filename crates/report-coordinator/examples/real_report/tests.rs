//! Static controls only. No child executable, database, model, provider,
//! clock substitution or generated trial is used by these cases.
use super::*;
use runner::Stat;
use sampling::{Invocation, Point};
use std::os::unix::fs::symlink;
fn stamp(ns: u64) -> Stamp {
    Stamp {
        ns,
        utc_ns: 100 + ns,
    }
}

#[test]
fn external_plan_and_terminal_digests_are_independent() -> Result<()> {
    let p = br#"{"commit":"static"}"#;
    let e = br#"{"complete":true}"#;
    let _: Value = ledger::receipt(p, &sha256(p))?;
    let _: Value = ledger::receipt(e, &sha256(e))?;
    assert!(ledger::receipt::<Value>(p, &sha256(e)).is_err());
    assert!(ledger::receipt::<Value>(e, &sha256(p)).is_err());
    assert!(ledger::receipt::<Value>(br#"{"commit":"other"}"#, &sha256(p)).is_err());
    Ok(())
}
#[test]
fn identity_change_under_same_name_and_link_aliases() -> Result<()> {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    system::save(&a, b"fixed bytes")?;
    let first = inventory::Object::read(&a)?;
    first.recheck()?;
    fs::rename(&a, &b)?;
    system::save(&a, b"fixed bytes")?;
    assert!(first.recheck().is_err());
    fs::remove_file(&a)?;
    symlink(&b, &a)?;
    assert!(inventory::Object::read(&a).is_err());
    Ok(())
}
#[test]
fn socket_paths_never_accept_sibling_or_overlong_names() {
    let root = Path::new(system::ROOT);
    assert!(inventory::valid_dir(&root.join("rr-01")).is_ok());
    for p in [
        root.join("oversize01234567"),
        root.join("../other"),
        root.join("a/b"),
        root.join("dir name"),
        PathBuf::from("relative"),
    ] {
        assert!(inventory::valid_dir(&p).is_err());
    }
}
#[test]
fn duplicate_unknown_and_missing_fields_rejected_even_with_outer_hash() {
    for bytes in [
        r#"{"ns":1,"ns":1,"utc_ns":2}"#,
        r#"{"ns":1,"utc_ns":2,"why":3}"#,
        r#"{"ns":1}"#,
    ] {
        assert!(ledger::receipt::<Stamp>(bytes.as_bytes(), &sha256(bytes.as_bytes())).is_err());
    }
    assert!(strict::<Value>(br#"{"a":{"b":1,"b":2}}"#).is_err());
}
#[test]
fn recomputed_outer_receipt_cannot_hide_original_body_corruption() -> Result<()> {
    let mut row = json!({"body":"\\x7b7d","body_sha":format!("\\x{}",rawhash(b"{}"))});
    assert_eq!(db::authenticated(&row, "body", "body_sha")?, b"{}");
    row["body"] = json!("\\x5b5d");
    let raw = serde_json::to_vec(&row)?;
    let accepted: Value = ledger::receipt(&raw, &sha256(&raw))?;
    assert!(db::authenticated(&accepted, "body", "body_sha").is_err());
    Ok(())
}
#[test]
fn fixed_inputs_reject_other_person_revision_attempt_and_rehashed_changes() -> Result<()> {
    let c = Contracts::new()?;
    let task = include_bytes!("../../../language-worker/fixtures/task.json");
    let view = include_bytes!("../../../language-worker/fixtures/view.json");
    let intent = include_bytes!("../../../language-worker/fixtures/intent.json");
    let control = include_bytes!("../../../language-worker/fixtures/control.json");
    let job = language_worker::Job::validate(&c, task, view, intent)?;
    let original = c.validate_language_control(control)?;
    job.check(&serde_json::from_value(original.clone())?)?;
    for (path, val) in [
        ("/identity/agent_id", json!("foreign")),
        ("/state/state_revision", json!(5)),
        ("/attempt_id", json!("attempt.2")),
        ("/cancellation_generation", json!(1)),
        ("/recipient_refs/0", json!("receiver2")),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(path).unwrap() = val;
        let raw = serde_json::to_vec(&changed)?;
        let parsed: language_worker::Control =
            serde_json::from_value(ledger::receipt::<Value>(&raw, &sha256(&raw))?)?;
        assert!(job.check(&parsed).is_err(), "{path}");
    }
    Ok(())
}
#[test]
fn rpc_response_requires_explicit_nulls_and_proposal() -> Result<()> {
    let observed = json!({"rejection":null});
    let worker = json!({"worker_result":{"record_id":"static","status":"proposed","elapsed_ms":5,"error_code":null}});
    let evidence = json!({"status":"proposed","record":"static","error":null,"worker_elapsed_ms":5,"reason":"eligible","rpc_rejection":null,
        "reconstructed_wrapper_sha256":sha256(&serde_json::to_vec(&worker)?)});
    assert_eq!(audit::proposed(&observed, &evidence, &worker)?, 5);
    for changed in [json!({}), json!({"rejection":"policy"})] {
        assert!(audit::proposed(&changed, &evidence, &worker).is_err());
    }
    for key in ["rpc_rejection", "error", "record"] {
        let mut changed = evidence.clone();
        changed.as_object_mut().unwrap().remove(key);
        assert!(audit::proposed(&observed, &changed, &worker).is_err());
    }
    for status in ["failed", "cancelled", "no_span"] {
        let mut changed = worker.clone();
        changed["worker_result"]["status"] = json!(status);
        let mut matched = evidence.clone();
        matched["status"] = json!(status);
        matched["reconstructed_wrapper_sha256"] = json!(sha256(&serde_json::to_vec(&changed)?));
        assert!(audit::proposed(&observed, &matched, &changed).is_err());
    }
    Ok(())
}
#[test]
fn evidence_bound_half_open_unicode_span() -> Result<()> {
    let claim =
        json!({"claim_id":"claim.energy","evidence_event_ids":["result.visit.2"],"content":CLAIM});
    let text = format!("空😀{CLAIM} tail");
    let end = 2 + CLAIM.chars().count();
    let output = json!({"text":text,"claim_spans":[{"claim_kind":"self_estimate","communication_claim_id":"claim.energy",
        "grounded_evidence_event_ids":["result.visit.2"],"start":2,"end":end}]});
    assert_eq!(audit::span(&output, &claim)?, CLAIM);
    for (k, v) in [
        ("grounded_evidence_event_ids", json!(["result.visit.3"])),
        ("start", json!(7)),
        ("end", json!(end + 1)),
        ("end", json!(1)),
        ("claim_kind", json!("fact")),
        ("communication_claim_id", json!("other")),
    ] {
        let mut changed = output.clone();
        changed["claim_spans"][0][k] = v;
        assert!(audit::span(&changed, &claim).is_err(), "{k}");
    }
    Ok(())
}
#[test]
fn accepted_response_never_has_tentative_or_escaped_metadata() -> Result<()> {
    let b = json!({"report":"R","task":"T","attempt":"A","pid":41,"check":{},"reason":"advanced","observed":{},"evidence":{},"dispatch":{}});
    let row = json!({"report":"R","task":"T","attempt":"A"});
    audit::fields("receive", &b)?;
    audit::identity(&row, &b, &row, 41)?;
    let mut changed = b.clone();
    changed["attempt"] = json!("substitute");
    assert!(audit::identity(&row, &changed, &row, 41).is_err());
    assert!(audit::identity(&row, &b, &row, 40).is_err());
    for key in ["tentative", "rpc_metadata_json", "cancel_id"] {
        let mut changed = b.clone();
        changed[key] = Value::Null;
        assert!(audit::fields("receive", &changed).is_err());
    }
    let mut decision = json!({"report":"R","task":"T","attempt":"A","pid":41,"check":{},"reason":"at_receive.advanced"});
    audit::fields("decide", &decision)?;
    decision["tentative"] = json!({});
    assert!(audit::fields("decide", &decision).is_err());
    Ok(())
}

fn sample(ns: u64) -> Value {
    json!({"ns":ns,"domain":"clock"})
}
fn clocks() -> Value {
    json!({"consume_ack":sample(2),"submission":sample(3),"submission_ack":sample(4),"deadline":{"read":sample(5)}})
}
fn timing() -> audit::ReceiptTiming<'static> {
    audit::ReceiptTiming {
        domain: "clock",
        window: (1, 1 + WINDOW),
        issue: [1, 2],
        consumption: [2, 2],
        execute_read: 5,
        receive_ack: 7,
    }
}
fn flight(v: &Value, at: &Value) -> Result<()> {
    let receipt = json!({"reason":"advanced","dispatch":v,"check":{"at":sample(6)}});
    timing().check(2, &receipt, &json!({"at":at}))?;
    Ok(())
}
#[test]
fn dispatch_order_all_four_samples_including_equal_times() -> Result<()> {
    flight(&clocks(), &sample(2))?;
    let equal = json!({"consume_ack":sample(2),"submission":sample(2),"submission_ack":sample(2),"deadline":{"read":sample(2)}});
    flight(&equal, &sample(2))?;
    for (p, n) in [
        ("/consume_ack", 1),
        ("/submission", 1),
        ("/submission_ack", 2),
        ("/deadline/read", 3),
        ("/deadline/read", 7),
    ] {
        let mut v = clocks();
        *v.pointer_mut(p).unwrap() = sample(n);
        assert!(flight(&v, &v["consume_ack"]).is_err(), "{p}");
    }
    Ok(())
}
#[test]
fn dispatch_domain_null_missing_ack_and_not_reached_rejected() {
    for p in [
        "/consume_ack",
        "/submission",
        "/submission_ack",
        "/deadline/read",
    ] {
        for invalid in [
            Value::Null,
            json!({"ns":3,"domain":"boot-2"}),
            json!({"ns":4.0,"domain":"clock"}),
            json!({"ns":4,"domain":"clock","extra":false}),
        ] {
            let mut v = clocks();
            *v.pointer_mut(p).unwrap() = invalid;
            assert!(flight(&v, &v["consume_ack"]).is_err());
        }
    }
    let mut v = clocks();
    v.as_object_mut().unwrap().remove("submission_ack");
    assert!(flight(&v, &sample(2)).is_err());
    v = clocks();
    v["deadline"] = json!("not_reached");
    assert!(flight(&v, &sample(2)).is_err());
    assert!(flight(&clocks(), &sample(1)).is_err());
}
#[test]
fn advanced_does_not_authorize_clock_regression_or_eight_seconds() -> Result<()> {
    let s = 42;
    let w = json!({"start":sample(s),"end_ns":s+WINDOW});
    let (before, end) = audit::window("clock", &w)?;
    audit::order(&[before, end - 1], end)?;
    assert!(audit::order(&[before, end], end).is_err());
    assert!(audit::order(&[before, end + 1], end).is_err());
    assert!(audit::window("clock", &json!({"start":sample(u64::MAX),"end_ns":0})).is_err());
    let mut receipt = json!({"reason":"advanced","dispatch":clocks()});
    receipt["dispatch"]["submission_ack"] = sample(2);
    let raw = serde_json::to_vec(&receipt)?;
    let accepted: Value = ledger::receipt(&raw, &sha256(&raw))?;
    assert_eq!(accepted["reason"], "advanced");
    assert!(flight(&accepted["dispatch"], &sample(2)).is_err());
    Ok(())
}
#[test]
fn advanced_does_not_excuse_a_receive_check_regression() -> Result<()> {
    let ack = json!({"at":sample(2)});
    let mut receipt = json!({"reason":"advanced","dispatch":clocks(),"check":{"at":sample(6)}});
    assert_eq!(timing().check(2, &receipt, &ack)?, 5);
    // Change only receive.check.at, leaving all four dispatch samples and
    // both ACKs intact. Even a matching outer digest cannot validate it.
    receipt["check"]["at"] = sample(4);
    let raw = serde_json::to_vec(&receipt)?;
    let saved: Value = ledger::receipt(&raw, &sha256(&raw))?;
    assert_eq!(saved["reason"], "advanced");
    assert!(timing().check(2, &saved, &ack).is_err());
    Ok(())
}
#[test]
fn exact_deadline_rejects_a_decision_and_b_receipt_but_allows_b_recovery() -> Result<()> {
    let mut t = timing();
    let end = t.window.1;
    let receipt = json!({"reason":"advanced","dispatch":clocks(),"check":{"at":sample(6)}});
    let ack = json!({"at":sample(2)});
    t.receive_ack = end;
    assert!(t.check(2, &receipt, &ack).is_err());
    t.receive_ack = end - 1;
    t.check(2, &receipt, &ack)?;
    let mut a = receipt;
    a["reason"] = json!("eligible");
    t.check(1, &a, &ack)?;
    let decide = |life: u64, reason: &str, at: u64| {
        audit::decision_timing(life, &json!(reason), t.window, t.receive_ack, end - 1, at)
    };
    assert_eq!(decide(1, "offered", end - 1)?["remaining_ns"], 1);
    assert!(decide(1, "offered", end).is_err());
    let recovered = decide(2, "at_receive.advanced", end)?;
    assert_eq!(recovered["expired"], true);
    assert_eq!(recovered["remaining_ns"], 0);
    assert_eq!(recovered["elapsed_ns"], WINDOW);
    assert_eq!(
        decide(2, "at_receive.advanced", end + 1)?["elapsed_ns"],
        WINDOW + 1
    );
    assert!(decide(2, "at_receive.advanced", end - 2).is_err());
    assert!(decide(2, "offered", end).is_err());
    Ok(())
}
#[test]
fn inner_outer_elapsed_and_floor_width() -> Result<()> {
    let ms = 1_000_000;
    let outside = [1, ms, 6 * ms];
    audit::elapsed(5, ms, 6 * ms, outside)?;
    audit::elapsed(4, ms, 6 * ms - 1, outside)?;
    for (m, a, b) in [
        (0, ms, 2 * ms),
        (8000, ms, 2 * ms),
        (6, ms, 2 * ms),
        (5, ms - 1, 4 * ms),
        (5, ms, 6 * ms + 1),
        (4, ms, 6 * ms),
        (5, ms, ms),
    ] {
        assert!(audit::elapsed(m, a, b, outside).is_err());
    }
    assert!(audit::elapsed(5, ms, 6 * ms, [0, ms + 1, 6 * ms]).is_err());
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
fn trace() -> Vec<Point> {
    vec![
        point(1, 0),
        point(11, 1),
        point(21, 2),
        point(31, 3),
        point(41, 4),
    ]
}
fn covered(p: &[Point]) -> Result<()> {
    sampling::coverage(p, &stat(20, 19, 2), &stat(21, 19, 3), Some((15, 37)))
}
#[test]
fn child_identity_all_threads_and_parent_liveness() -> Result<()> {
    covered(&trace())?;
    for kind in [
        "PID reuse",
        "wrong PPID",
        "wrong TID",
        "two decoders",
        "worker exited",
        "dispatch exited",
        "different exe",
        "stopped",
        "zombie",
        "prompt",
    ] {
        let mut p = trace();
        let v = &mut p[2];
        match kind {
            "PID reuse" => v.child.tick += 1,
            "wrong PPID" => v.child.parent += 1,
            "wrong TID" => v.tids.clear(),
            "two decoders" => v.tids.get_mut(&20).unwrap().push(31),
            "worker exited" => v.worker.state = "Z".into(),
            "dispatch exited" => v.dispatch.state = "Z".into(),
            "different exe" => v.invocation.executable.1 += 1,
            "stopped" => v.child.state = "T".into(),
            "zombie" => v.child.state = "Z".into(),
            _ => v.invocation.prompt.push('!'),
        }
        assert!(covered(&p).is_err(), "{kind}");
    }
    Ok(())
}
#[test]
fn decoder_rejects_missing_or_reused_start_ticks_in_both_reads() -> Result<()> {
    let mut points = trace();
    covered(&points)?;
    // A pair of matching reads still cannot change identity between samples.
    points[2].begin.tick += 1;
    points[2].child.tick += 1;
    assert!(covered(&points).is_err());
    for p in &mut points {
        p.begin.tick = 0;
        p.child.tick = 0;
    }
    let raw = serde_json::to_vec(&points)?;
    let saved: Vec<Point> = ledger::receipt(&raw, &sha256(&raw))?;
    assert!(covered(&saved).is_err());
    Ok(())
}
#[test]
fn matching_pid_fields_cannot_alias_supervisor_worker_dispatch_or_tid() -> Result<()> {
    covered(&trace())?;
    for pid in [0, 1, 19, 20, 21, 24, u32::MAX] {
        let mut points = trace();
        for p in &mut points {
            p.child.pid = pid;
            p.begin.pid = pid;
            p.tids.insert(24, vec![pid]);
        }
        assert!(covered(&points).is_err(), "PID {pid}");
    }
    assert!(!stat(20, 20, 0).valid());
    assert!(!stat(20, 0, 0).valid());
    Ok(())
}
#[test]
fn overlap_requires_cpu_increases_before_and_after_real_step() {
    let mut t = trace();
    t.pop();
    assert!(covered(&t).is_err());
    let mut t = trace();
    t[1] = point(11, 0);
    assert!(covered(&t).is_err());
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        *s = point(1 + 10 * i as u64, 0);
    }
    assert!(covered(&t).is_err());
    let mut t = trace();
    t[2] = point(21, 1);
    t[3] = point(31, 1);
    t[4] = point(41, 1);
    assert!(covered(&t).is_err());
    let mut t = trace();
    t[3] = point(10, 3);
    assert!(covered(&t).is_err());
    t = trace();
    t[4] = point(100_000_031, 4);
    assert!(covered(&t).is_err());
    t[4] = point(100_000_030, 4);
    assert!(covered(&t).is_ok());
    assert!(covered(&[]).is_err());
}
#[test]
fn terminal_wait_status_excludes_stop_and_continue() {
    assert!(runner::terminal(0));
    assert!(runner::terminal(libc::SIGTERM));
    assert!(!runner::terminal((libc::SIGSTOP << 8) | 0x7f));
    assert!(!runner::terminal(0xffff));
}
#[test]
fn decoder_registration_constrains_arg_order_anon_model_and_prompt() -> Result<()> {
    let work = Path::new("/work");
    let model = "/proc/41/fd/5";
    let prompt = "/work/.tmp1234/prompt";
    let args = sampling::decoder_args("/decoder", model, prompt);
    sampling::paths(&args, 41, work)?;
    assert!(sampling::paths(&args, 42, work).is_err());
    for path in [
        "/proc/41/fd/-1",
        "/proc/41/fd/01",
        "/proc/41/fd/4/../3",
        "/arbitrary",
    ] {
        assert!(
            sampling::paths(&sampling::decoder_args("/decoder", path, prompt), 41, work).is_err()
        );
    }
    for path in [
        "/work/../prompt",
        "/work/.tmp1/../../prompt",
        "/tmp/.tmp1/prompt",
    ] {
        assert!(
            sampling::paths(&sampling::decoder_args("/decoder", model, path), 41, work).is_err()
        );
    }
    Ok(())
}

fn records(n: u64) -> Result<Snapshot> {
    let events=(1..=n).map(|i|json!({"seq":i,"stage":(["issue","consume","receive","decide"][(i as usize-1)%4]),"life":if i<=4{1}else{2},
        "committed_by":i.to_string(),"login":if i<=4{"publisher1"}else{"publisher2"},"logged_at":"2026-01-01T00:00:00+00:00",
        "body":{"dispatch":clocks()},"cancel_id":null})).collect::<Vec<_>>();
    Ok(serde_json::from_value(
        json!({"roles":[],"sql":[],"rows":{"emo_delivery.events":events,
        "emo_delivery.events_seq_seq":[{"last_value":n,"log_cnt":32,"is_called":true}],
        "emo_episode.candidates":[{"life":1}],"emo_episode.receptions":[{"life":1}]}}),
    )?)
}
#[test]
fn restart_requires_seven_events_and_identical_received_bytes() -> Result<()> {
    let before = records(7)?;
    source::restart(&before, &before, false)?;
    let decided = records(8)?;
    assert!(source::restart(&decided, &decided, false).is_err());
    let mut changed = before.clone();
    changed.rows.get_mut(source::EVENTS).unwrap()[6]["body"]["dispatch"]["submission_ack"] =
        sample(999);
    assert!(source::restart(&before, &changed, false).is_err());
    let mut duplicate = before.clone();
    duplicate
        .rows
        .get_mut(source::HEARD)
        .unwrap()
        .push(json!({"life":1}));
    assert!(source::restart(&duplicate, &duplicate, false).is_err());
    let mut replayed = before.clone();
    replayed.rows.get_mut(source::EVENTS).unwrap()[6]["committed_by"] = json!("2");
    assert!(source::restart(&replayed, &replayed, false).is_err());
    Ok(())
}
#[test]
fn different_pgdata_or_same_postmaster_not_recovery() -> Result<()> {
    let g = |pid: &str, data: &str, inode: u64, system: u64| {
        serde_json::from_value::<db::Generation>(json!({
        "sql":"static","value":{"system":system,"settings":{"data":data},"started":pid},"inode":inode,"pidfile":pid}))
    };
    let first = g("20", "A", 1, 101)?;
    first.restarted(&g("30", "A", 1, 101)?)?;
    for changed in [
        g("20", "A", 1, 101)?,
        g("30", "B", 1, 101)?,
        g("30", "A", 2, 101)?,
        g("30", "A", 1, 102)?,
    ] {
        assert!(first.restarted(&changed).is_err());
    }
    Ok(())
}
#[test]
fn reserve_and_hard_deadlines_are_exclusive() -> Result<()> {
    let sample = |ns: u64, used: u64| system::Space {
        at: stamp(ns),
        used,
        free: 4096 * MIB,
    };
    sample(480 * SECOND - 1, 1536 * MIB - 1).check(0, true, false)?;
    for (ns, size) in [(480 * SECOND, 0), (0, 1536 * MIB), (1, 2048 * MIB)] {
        assert!(sample(ns, size).check(0, true, false).is_err());
    }
    sample(600 * SECOND - 1, 1024 * MIB).check(0, false, true)?;
    assert!(sample(600 * SECOND, 0).check(0, false, true).is_err());
    let mut missing = sample(5, 20);
    missing.free -= 1;
    assert!(missing.check(0, false, false).is_err());
    Ok(())
}

/// The repository's tiny Japanese fixture is a static wire-format control.
/// It is not the English sentence and cannot be presented by this trial.
#[test]
fn ordinary_schema_and_fixed_rpc_outcome_preserve_candidate_bytes() -> Result<()> {
    let c = Contracts::new()?;
    let mut task = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/task.json"
    ))?;
    let mut view = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/view.json"
    ))?;
    let mut intent = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/intent.json"
    ))?;
    let mut control = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/control.json"
    ))?;
    let expected = parse_bounded_json(include_bytes!(
        "../../../episode-memory/src/verbal/proposal.json"
    ))?;
    for part in [
        &mut view["selected_memory_evidence_ids"],
        &mut intent["selected_memory_ids"],
    ] {
        *part = json!(["event.1"]);
    }
    view["items"][0]["memory_evidence_ids"] = json!(["event.1"]);
    intent["selected_claims"][0]["evidence_event_ids"] = json!(["event.1"]);
    intent["selected_claims"][0]["content"] = json!("休みたい");
    let claim = serde_json::to_vec(&intent)?;
    let reading = serde_json::to_vec(&view)?;
    for (idx, bytes) in [&reading, &claim].iter().enumerate() {
        task["inputs"][idx]["digest"] = json!(sha256(bytes));
        task["inputs"][idx]["byte_length"] = json!(bytes.len());
    }
    let request = serde_json::to_vec(&task)?;
    control["task_sha256"] = json!(sha256(&request));
    control["view_sha256"] = json!(sha256(&reading));
    control["intent_sha256"] = json!(sha256(&claim));
    let fixed = serde_json::from_value(control)?;
    let job = language_worker::Job::validate(&c, &request, &reading, &claim)?;
    job.check(&fixed)?;
    let validate = |result: &Value, candidate: &[u8]| -> Result<Value> {
        let raw = worker_rpc::envelope(&c, language_worker::RESULT, serde_json::to_vec(result)?)
            .map_err(worker_rpc::err)?;
        let reply = worker_rpc::coordinator::response::Reply {
            envelope: raw,
            candidate: Some(candidate.into()),
            rejection: None,
        };
        worker_rpc::coordinator::response::verify(&c, &task, &job, &fixed, &reply)
            .map_err(worker_rpc::err)?;
        job.fixed_rpc_outcome(&c, &fixed, &reply.envelope, reply.candidate.as_deref())
    };
    let result = &expected["worker_result"];
    let bytes = string(&expected["candidate_utf8_json"])?.as_bytes();
    assert_eq!(validate(result, bytes)?, expected);
    assert!(audit::span(&expected["candidate"], &intent["selected_claims"][0]).is_err());
    let mut changed = result.clone();
    let altered = serde_json::to_vec_pretty(&expected["candidate"])?;
    changed["outputs"][0]["digest"] = json!(sha256(&altered));
    changed["outputs"][0]["byte_length"] = json!(altered.len());
    assert!(validate(&changed, &altered).is_err());
    for (key, value) in [
        ("attempt_id", json!("attempt.2")),
        ("elapsed_ms", json!(8000)),
    ] {
        let mut changed = result.clone();
        changed[key] = value;
        assert!(validate(&changed, bytes).is_err());
    }
    Ok(())
}
#[test]
fn proc_stat_start_and_aggregate_ticks_ignore_spaces_and_parens_in_name() -> Result<()> {
    let parsed =
        Stat::parse("30 (cmd (foo) bar) S 20 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23")?;
    assert_eq!(
        parsed,
        Stat {
            pid: 30,
            parent: 20,
            tick: 22,
            cpu: 29,
            state: "S".into()
        }
    );
    assert!(Stat::parse("30 (a) R 20").is_err());
    Ok(())
}

#[test]
fn seven_delivery_artifacts_match_the_accepted_r3_contract() -> Result<()> {
    inventory::delivery_pins()
}
