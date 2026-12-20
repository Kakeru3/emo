use super::*;
use retirement::release;

#[test]
fn canonical_explicit_revision_only() {
    for bad in [
        "",
        "-1",
        "0",
        "00",
        "01",
        "+1",
        " 1",
        "1.",
        "1e5",
        "9007199254740992",
        "18446744073709551616",
        "current",
    ] {
        assert!(Args::try_parse_from(["series", bad, "inspect", "r"]).is_err());
    }
    for arg in ["1", "3", "9007199254740991"] {
        let cmd = Args::try_parse_from(["series", arg, "retire", "r"]).unwrap();
        assert_eq!(cmd.rev.to_string(), arg)
    }
    for bad in ["record", "inject", "set-clock", "expire", "retry", "force"] {
        assert!(Args::try_parse_from(["series", "3", bad, "r"]).is_err())
    }
}

#[test]
fn decision_and_disposition_are_separate() {
    let mut s = json!({"issued":true,"consumed":false,"observation":null,"cancellation":null,"cancel_rpc":null,"decision":null});
    assert_eq!(release(&s, None), None);
    for d in [
        "writer_changed",
        "advanced",
        "inputs_changed",
        "expired_or_unknown_clock",
        "logical_time",
    ] {
        s["decision"] = json!(d);
        assert_eq!(release(&s, None), Some("never_consumed"));
    }
    s["decision"] = json!("cancelled");
    s["cancellation"] = json!(1);
    assert_eq!(release(&s, None), None);
    for ack in [true, false] {
        s["cancel_rpc"] = json!(ack);
        assert_eq!(release(&s, None), Some("never_consumed"));
        s["consumed"] = json!(true);
        assert_eq!(release(&s, None), None);
        s["consumed"] = json!(false);
    }
}

#[test]
fn consumed_requires_an_accepted_original_proposal() {
    let ok = json!({"issued":true,"consumed":true,"observation":"eligible","cancellation":null,"cancel_rpc":null,"decision":"offered"});
    let rx = json!({"reason":"eligible","evidence":{"reason":"eligible","status":"proposed","rpc_rejection":null}});
    assert_eq!(release(&ok, Some(&rx)), Some("completed_proposal"));
    assert_eq!(release(&ok, None), None);
    for d in [
        "at_receive.failed",
        "at_receive.invalid_response",
        "expired_or_unknown_clock",
        "advanced",
        "writer_changed",
        "inputs_changed",
        "cancelled",
        "unresolved_delivery",
    ] {
        let mut s = ok.clone();
        s["decision"] = json!(d);
        assert_eq!(release(&s, Some(&rx)), None);
        assert_eq!(release(&s, None), None);
    }
    for ack in [Value::Null, json!(true), json!(false)] {
        let mut s = ok.clone();
        s["cancellation"] = json!(1);
        s["cancel_rpc"] = ack;
        assert_eq!(release(&s, Some(&rx)), None)
    }
    for field in [
        "/reason",
        "/evidence/reason",
        "/evidence/status",
        "/evidence/rpc_rejection",
    ] {
        let mut r = rx.clone();
        *r.pointer_mut(field).unwrap() = json!("after_closure");
        assert_eq!(release(&ok, Some(&r)), None)
    }
}

#[test]
fn notification_and_execute_reject_reversed_unknown_and_deadline_samples() -> Result<()> {
    let origin = |ns: u64| json!({"domain":"A","ns":ns});
    let window: Window = clock::saved(&json!({"start":origin(0),"end_ns":8_000_000_000u64}))?;
    let mut prior = window.timeline();
    prior.advance(Some(clock::saved(&origin(20))?));
    for (ack, ok) in [
        (origin(19), false),
        (Value::Null, false),
        (json!({"domain":"B","ns":21}), false),
        (origin(20), true),
        (origin(7_999_999_999), true),
        (origin(8_000_000_000), false),
    ] {
        let t = origin(7_999_999_999);
        let n: Notification = clock::saved(&json!({"cancel_ack":ack,"deadline":{"read":t}}))?;
        assert_eq!(n.replay(&prior, true).is_ok(), ok);
        let d: Dispatch = clock::saved(
            &json!({"consume_ack":ack,"submission":t,"submission_ack":t,"deadline":{"read":t}}),
        )?;
        assert_eq!(d.replay(&prior, true).is_ok(), ok);
    }
    Ok(())
}

#[test]
fn cancellation_needs_the_exact_target_and_generation() -> Result<()> {
    let request = json!({"task":"verbal.3","attempt":"attempt.3"});
    let cancel = json!({"cancel_id":"stop.3","generation":2});
    let mut s = json!({"issued":true,"consumed":false,"observation":null,"cancellation":2,"decision":"cancelled","cancel_rpc":true});
    for disposition in 1..=3 {
        let ack = json!({"task_id":"verbal.3","attempt_id":"attempt.3","cancellation_generation":2,
           "request_id":"stop.3","disposition":disposition,"worker_boot_id":"worker.3"});
        journal::check_ack(&request, &cancel, &ack)?;
        for next in [
            json!({"task":"verbal.5","attempt":"attempt.3"}),
            json!({"task":"verbal.3","attempt":"attempt.5"}),
        ] {
            assert!(journal::check_ack(&next, &cancel, &ack).is_err());
        }
        for newer in [
            json!({"cancel_id":"stop.3","generation":3}),
            json!({"cancel_id":"stop.5","generation":2}),
        ] {
            assert!(journal::check_ack(&request, &newer, &ack).is_err());
        }
    }
    for g in [
        Value::Null,
        json!(0),
        json!(-1),
        json!(9_007_199_254_740_992u64),
    ] {
        s["cancellation"] = g;
        assert!(release(&s, None).is_none());
    }
    s["cancellation"] = json!(2);
    s["decision"] = json!("advanced");
    assert_eq!(release(&s, None), Some("never_consumed"));
    s["cancel_rpc"] = json!(false);
    assert_eq!(release(&s, None), Some("never_consumed"));
    s["cancel_rpc"] = Value::Null;
    assert!(release(&s, None).is_none());
    Ok(())
}

#[test]
fn route_checks_every_path_and_public_digest_before_submission() -> Result<()> {
    let t = tempfile::tempdir()?;
    let path = t.path().canonicalize()?;
    let keys = path.join("keys/coordinator");
    let blobs = path.join("blobs");
    let inputs = path.join("inputs");
    fs::create_dir_all(&keys)?;
    for f in ["ca.pem", "coordinator.pem", "coordinator.key"] {
        fs::write(keys.join(f), f)?;
    }
    let route = Route {
        directory: path.clone(),
        ca: sha256(b"ca.pem"),
        coordinator: sha256(b"coordinator.pem"),
    };
    let good = "127.0.0.1:4000".parse()?;
    route.inputs(&inputs)?;
    route.destination(good, &keys, Some(&blobs))?;
    for bad in ["127.0.0.1:0", "192.0.2.3:4000", "[::]:4000"] {
        assert!(
            route
                .destination(bad.parse()?, &keys, Some(&blobs))
                .is_err()
        );
    }
    assert!(route.destination(good, &keys, Some(&inputs)).is_err());
    assert!(route.destination(good, &path, None).is_err());
    for dst in [&blobs, &inputs] {
        std::os::unix::fs::symlink(&keys, dst)?;
    }
    assert!(route.inputs(&inputs).is_err());
    assert!(route.destination(good, &keys, Some(&blobs)).is_err());
    for file in ["ca.pem", "coordinator.pem"] {
        fs::write(keys.join(file), "other revision")?;
        assert!(route.destination(good, &keys, None).is_err());
        fs::write(keys.join(file), file)?;
        route.destination(good, &keys, None)?;
    }
    Ok(())
}
