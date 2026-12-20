use super::*;
use journal::body::{decode, encode};

const DETAIL: &str = "理由\0日本語\\u0000🙂";
const PACKED: &str = "rpc_metadata_json";

fn event() -> Value {
    json!({"report":"r","task":"t","attempt":"a","pid":17,
        "check":{},"dispatch":{},"reason":"no_response",
        "observed":{"transport_error":DETAIL},
        "evidence":{"reason":"no_response","detail":DETAIL}})
}

#[test]
fn only_nul_requires_an_extra_json_layer() -> Result<()> {
    for diagnostic in ["", "offered", "\\u0000", "日本語", DETAIL, "\0"] {
        let mut receipt = event();
        receipt["observed"]["transport_error"] = json!(diagnostic);
        receipt["evidence"]["detail"] = json!(diagnostic);
        let cancel = json!({"report":"r","task":"t","attempt":"a","pid":17,
            "acknowledged":false,"notification":{},"reason":diagnostic});
        let mut ack = cancel.clone();
        ack.as_object_mut().unwrap().remove("reason");
        ack["acknowledged"] = json!(true);
        ack["ack"] = json!({"worker_boot_id":diagnostic});
        for (stage, body) in [
            ("receive", receipt),
            ("cancel_rpc", cancel),
            ("cancel_rpc", ack),
        ] {
            let raw = encode(stage, &body)?;
            let outer: Value = serde_json::from_slice(&raw)?;
            assert_eq!(outer.get(PACKED).is_some(), diagnostic.contains('\0'));
            if diagnostic.contains('\0') {
                assert!(outer[PACKED].as_str().unwrap().contains("\\u0000"));
                assert!(!outer[PACKED].as_str().unwrap().contains('\0'));
                assert_eq!(outer["report"], "r");
                if stage == "receive" {
                    assert_eq!(outer["reason"], "no_response");
                    assert_eq!(outer["check"], json!({}));
                }
            } else {
                assert_eq!(raw, serde_json::to_vec(&body)?);
            }
            assert_eq!(decode(stage, &raw)?, body);
        }
    }
    Ok(())
}

#[test]
fn reject_ambiguous_incomplete_or_noncanonical_metadata() -> Result<()> {
    let body = event();
    let raw = encode("receive", &body)?;
    let outer: Value = serde_json::from_slice(&raw)?;
    let inner = outer[PACKED].as_str().unwrap();
    let mut tampered = vec![body.clone()];
    for key in ["observed", "evidence", "extra"] {
        let mut mixed = outer.clone();
        mixed[key] = body[key].clone();
        tampered.push(mixed);
        let mut incomplete = body.clone();
        incomplete.as_object_mut().unwrap().remove(key);
        if key == "extra" {
            incomplete[key] = json!(0);
        }
        tampered.push(incomplete);
    }
    let mut noncanonical = raw.clone();
    noncanonical.push(b' ');
    assert!(decode("receive", &noncanonical).is_err());
    for v in [
        Value::Null,
        json!(0),
        json!("[]"),
        json!("not JSON"),
        json!(format!(" {inner}")),
        json!(inner.replacen('{', "{\"observed\":null,", 1)),
        json!(inner.replace("\\u0000", "safe")),
        json!(json!({"observed":body["observed"]}).to_string()),
        json!(json!({"observed":body["observed"],"evidence":42}).to_string()),
        json!(json!({"evidence":body["evidence"],"extra":true}).to_string()),
        json!(
            json!({"observed":body["observed"],"evidence":body["evidence"],"extra":true})
                .to_string()
        ),
    ] {
        let mut modified = outer.clone();
        modified[PACKED] = v;
        tampered.push(modified);
    }
    for value in tampered {
        assert!(
            decode("receive", &serde_json::to_vec(&value)?).is_err(),
            "{value}"
        );
    }
    assert!(decode("decide", &raw).is_err());
    let mut cancel = json!({"report":"r","task":"t","attempt":"a","pid":17,
        "acknowledged":false,"notification":{},"reason":DETAIL});
    let mut wrong: Value = serde_json::from_slice(&encode("cancel_rpc", &cancel)?)?;
    wrong["acknowledged"] = json!(true);
    assert!(decode("cancel_rpc", &serde_json::to_vec(&wrong)?).is_err());
    cancel["ack"] = json!({});
    assert!(encode("cancel_rpc", &cancel).is_err());
    Ok(())
}

#[test]
fn require_exactly_one_wire_observation_and_explicit_rejection() -> Result<()> {
    let c = Contracts::new()?;
    let (_, m) = fixture(&c)?;
    let original = Observation::from_wire(Ok(proposal(&c, &m, true)?));
    assert!(original.reply()?.unwrap().rejection.is_none());
    let mut rejected = original.clone();
    rejected.info["rejection"] = json!(DETAIL);
    assert_eq!(
        rejected.reply()?.unwrap().rejection.as_deref(),
        Some(DETAIL)
    );
    for key in ["candidate", "envelope", "rejection"] {
        let mut altered = rejected.clone();
        altered.info.as_object_mut().unwrap().remove(key);
        assert!(altered.reply().is_err());
    }
    for bad in [json!(false), json!(42), json!([]), json!({})] {
        let mut altered = rejected.clone();
        altered.info["rejection"] = bad;
        assert!(altered.reply().is_err());
    }
    for key in ["transport_error", "unknown"] {
        let mut mixed = original.clone();
        mixed.info[key] = json!(DETAIL);
        assert!(mixed.reply().is_err());
    }
    let transport = Observation::from_wire(Err(DETAIL.into()));
    assert!(transport.reply()?.is_none());
    for key in ["rejection", "envelope", "candidate"] {
        let mut mixed = transport.clone();
        mixed.info[key] = Value::Null;
        assert!(mixed.reply().is_err());
    }
    let mut malformed = transport.clone();
    malformed.blob = original.blob;
    assert!(malformed.reply().is_err());
    let mut malformed = transport;
    malformed.payload = original.payload;
    assert!(malformed.reply().is_err());
    Ok(())
}

#[test]
fn cancellation_ack_is_exactly_bound_to_the_issued_attempt_and_fence() -> Result<()> {
    let issue = json!({"task":"t","attempt":"a"});
    let fence = json!({"cancel_id":"stop","generation":7});
    let ack = json!({"task_id":"t","attempt_id":"a","cancellation_generation":7,
        "request_id":"stop","disposition":3,"worker_boot_id":DETAIL});
    journal::check_ack(&issue, &fence, &ack)?;
    for (key, value) in [
        ("task_id", json!("different")),
        ("attempt_id", json!("b")),
        ("cancellation_generation", json!(6)),
        ("request_id", json!("elsewhere")),
        ("disposition", json!(0)),
        ("disposition", json!(4)),
        ("worker_boot_id", json!("")),
        ("worker_boot_id", Value::Null),
        ("extra", json!(true)),
    ] {
        let mut bad = ack.clone();
        bad[key] = value;
        assert!(journal::check_ack(&issue, &fence, &bad).is_err(), "{key}");
    }
    Ok(())
}

#[test]
fn cancel_checks_same_id_raw_inputs_under_control_lock() -> Result<()> {
    let c = Contracts::new()?;
    let (_, m) = fixture(&c)?;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("inputs");
    contract::prepare(&dir, &m)?;
    let target = CancelTarget {
        task: serde_json::to_vec(&m["task"])?,
        view: serde_json::to_vec(&m["view"])?,
        intent: serde_json::to_vec(&m["intent"])?,
        control: serde_json::to_vec(&m["control"])?,
        id: "stop".into(),
        generation: 2,
    };
    let rt = runtime()?;
    let check = |end| {
        rt.block_on(cancel_until(
            "127.0.0.1:1".parse().unwrap(),
            tmp.path(),
            &dir,
            &target,
            end,
        ))
        .unwrap_err()
        .to_string()
    };
    let deadline = || std::time::Instant::now() + std::time::Duration::from_secs(8);
    assert_eq!(check(std::time::Instant::now()), "cancel deadline");
    for part in contract::PARTS {
        let file = dir.join(format!("{part}.json"));
        let original = fs::read(&file)?;
        let mut raw = original.clone();
        raw.push(b' ');
        fs::write(&file, &raw)?;
        assert_eq!(
            check(deadline()),
            format!("cancellation {part} differs from committed publication")
        );
        assert_eq!(fs::read(&file)?, raw);
        fs::write(&file, &original)?;
        assert!(!dir.join("cancel-stop.json").try_exists()?);
        assert_eq!(fs::read(dir.join("control.json"))?, target.control);
    }
    let lock = fs::File::create(dir.join("control.lock"))?;
    lock.lock()?;
    assert!(check(deadline()).starts_with("cancellation control lock:"));
    assert!(!dir.join("cancel-stop.json").try_exists()?);
    assert_eq!(fs::read(dir.join("control.json"))?, target.control);
    Ok(())
}
