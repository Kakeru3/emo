//! Exercise the live gate and the journal fold on the same recorded observations.
//! Only this test module constructs artificial clock samples.
use super::*;
use clock::INVALID;

const SECOND: u64 = 1_000_000_000;
const END: u64 = 8 * SECOND;

fn sample(ns: u64) -> Value {
    json!({"domain":"boot-a","ns":ns})
}

fn boundaries(previous: u64, regression: u64) -> [(Value, bool); 8] {
    [
        (sample(regression), false),
        (sample(previous), true),
        (sample(previous + 1), true),
        (sample(END - 1), true),
        (sample(END), false),
        (sample(END + 1), false),
        (Value::Null, false),
        (json!({"domain":"boot-b","ns":previous}), false),
    ]
}

fn profile() -> Value {
    json!({"revision":3,"origin_writer":2,"derived_writer":1})
}

fn material() -> Value {
    json!({"task":{"clock":{"sim_time_ms":30},"valid_until_sim_time_ms":8030},
           "intent":{"expires_sim_time_ms":8030}})
}

fn check(at: Value) -> Value {
    json!({"at":at,"generation":0,"files":true,
        "heads":{"profile":profile(),"origin_revision":3,"derived_revision":3,
            "origin_writer":2,"derived_writer":1,"sim_ms":30,"derived_sim_ms":30}})
}

fn policy<'a>(profile: &'a Value, material: &'a Value) -> Policy<'a> {
    Policy {
        profile,
        material,
        consumed: true,
        receipt: None,
        cancellation: None,
        decided: false,
    }
}

// Recompute the body digest, including for tampered but well-formed events.
// They must still pass the semantic checks in History::replay.
fn saved(stage: &str, mut value: Value) -> Result<Value> {
    value["pid"] = json!(1);
    value["report"] = json!("report");
    value["task"] = json!("task");
    value["attempt"] = json!("attempt");
    let raw = body::encode(stage, &value)?;
    let hash = sha256(&raw);
    let decoded = body::decode(stage, &raw)?;
    assert_eq!(hash, sha256(&body::encode(stage, &decoded)?));
    Ok(decoded)
}

fn start(p: &Policy<'_>, issue: u64, consume: Option<u64>) -> Result<History> {
    let mut h = History::default();
    let issuance = saved(
        "issue",
        json!({"window":{"start":sample(0),"end_ns":END},
        "inputs":"/inputs","request":{},"check":check(sample(issue))}),
    )?;
    h.replay(p, "issue", &issuance, None)?;
    if let Some(ns) = consume {
        h.replay(
            p,
            "consume",
            &saved("consume", json!({"check":check(sample(ns))}))?,
            None,
        )?;
    }
    Ok(h)
}

fn dispatch(ack: u64, submission: u64, confirmation: u64, deadline: Value) -> Value {
    json!({"consume_ack":sample(ack),"submission":sample(submission),
        "submission_ack":sample(confirmation),"deadline":{"read":deadline}})
}

fn receipt(at: Value, timing: &Value, reason: &str) -> Result<Value> {
    saved(
        "receive",
        json!({"dispatch":timing,"check":check(at),"observed":{},
        "evidence":{"reason":"eligible"},"reason":reason}),
    )
}

fn received(p: &Policy<'_>, when: u64) -> Result<(History, Value)> {
    let mut history = start(p, 0, Some(SECOND))?;
    let rx = receipt(
        sample(when),
        &dispatch(SECOND, SECOND, SECOND, sample(SECOND)),
        "eligible",
    )?;
    history.replay(p, "receive", &rx, Some("eligible"))?;
    Ok((history, rx))
}

#[test]
fn tentative_offer_uses_the_intermediate_check_and_replays_the_rollback() -> Result<()> {
    let (profile, m) = (profile(), material());
    let mut p = policy(&profile, &m);
    let first = check(sample(7 * SECOND));
    for (when, ok) in boundaries(7 * SECOND, 5 * SECOND) {
        let (mut h, rx) = received(&p, SECOND)?;
        let decision = Policy {
            receipt: Some(&rx),
            ..p
        };
        let last = check(when.clone());
        let before = h.latest()?.clone();
        let rollback = decision.rollback_reason(&mut before.clone(), &first, &last)?;
        assert_eq!(rollback, (!ok).then_some(INVALID));
        let body = if ok {
            json!({"check":first,"reason":"offered"})
        } else {
            json!({"tentative":first,"check":last,"reason":INVALID})
        };
        h.replay(&decision, "decide", &saved("decide", body)?, None)?;
        assert_eq!(h.latest()?.valid(), ok);
        if when == sample(5 * SECOND) {
            // Comparing only 1 s and 5 s would offer the candidate.
            assert_eq!(
                decision
                    .decision_reason(&mut before.clone(), &last)?
                    .as_deref(),
                Some("offered")
            );
        }
    }
    let (mut h, rx) = received(&p, SECOND)?;
    p.receipt = Some(&rx);
    let last = check(sample(5 * SECOND));
    for bad in [
        json!({"check":last,"reason":INVALID}),
        json!({"check":last,"tentative":first,"reason":"offered"}),
        json!({"check":last,"tentative":check(sample(END)),"reason":INVALID}),
        json!({"check":last,"tentative":check(sample(4*SECOND)),"reason":INVALID}),
        json!({"check":last,"tentative":null,"reason":INVALID}),
    ] {
        assert!(
            h.replay(&p, "decide", &saved("decide", bad)?, None)
                .is_err()
        );
    }
    let mut masked = last;
    masked["files"] = json!(false);
    let b = saved(
        "decide",
        json!({"check":masked,"tentative":first,"reason":"inputs_changed"}),
    )?;
    h.replay(&p, "decide", &b, None)?;
    assert!(!h.latest()?.valid());
    Ok(())
}

#[test]
fn response_after_a_regression_preserves_original_bytes_and_cannot_be_promoted() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    let c = Contracts::new()?;
    let (job, material) = crate::tests::fixture(&c)?;
    let reply = crate::tests::proposal(&c, &material, true)?;
    let payload = reply.envelope.payload_utf8_json.clone();
    let blob = reply.candidate.clone().unwrap();
    let received = Observation::from_wire(Ok(reply));
    let proof = dispatch(2 * SECOND, 3 * SECOND, 4 * SECOND, sample(5 * SECOND));
    let operation = clock::saved::<Dispatch>(&proof)?;
    for (when, ok) in boundaries(5 * SECOND, 4 * SECOND) {
        let mut h = start(&p, 0, Some(SECOND))?;
        let mut b = receipt(when, &proof, if ok { "eligible" } else { INVALID })?;
        b["observed"] = received.info.clone();
        let disposition = p.receipt_reason(
            &mut h.latest()?.clone(),
            h.consumed()?,
            &operation,
            "eligible",
            &b["check"],
        )?;
        assert_eq!(b["reason"], disposition);
        let b = saved("receive", b)?;
        let original = Observation {
            info: b["observed"].clone(),
            payload: received.payload.clone(),
            blob: received.blob.clone(),
        };
        let replayed = original.reply()?.unwrap();
        assert_eq!(replayed.envelope.payload_utf8_json, payload);
        assert_eq!(replayed.candidate.as_ref(), Some(&blob));
        let validated = contract::review_received(&c, &job, &material, &replayed)?;
        assert_eq!(validated["worker_result"]["status"], "proposed");
        h.replay(&p, "receive", &b, Some("eligible"))?;
        let verdict = Policy {
            receipt: Some(&b),
            ..p
        };
        let final_check = check(sample(END - 1));
        let expected = if ok {
            "offered"
        } else {
            "at_receive.expired_or_unknown_clock"
        };
        assert_eq!(
            verdict
                .decision_reason(&mut h.latest()?.clone(), &final_check)?
                .as_deref(),
            Some(expected)
        );
        h.replay(
            &verdict,
            "decide",
            &saved("decide", json!({"check":final_check,"reason":expected}))?,
            None,
        )?;
    }
    let mut h = start(&p, 0, Some(SECOND))?;
    let mut changed = receipt(sample(4 * SECOND), &proof, INVALID)?;
    changed["dispatch"]["deadline"]["read"] = sample(4 * SECOND);
    assert!(
        h.replay(&p, "receive", &saved("receive", changed)?, Some("eligible"))
            .is_err()
    );
    Ok(())
}

#[test]
fn dispatch_rejects_bad_ack_preflight_or_deadline_before_execute() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    for (ack, submission, confirmation) in [
        (sample(SECOND - 1), sample(3 * SECOND), sample(4 * SECOND)),
        (sample(5 * SECOND), sample(3 * SECOND), sample(4 * SECOND)),
        (sample(2 * SECOND), sample(5 * SECOND), sample(4 * SECOND)),
        (Value::Null, sample(3 * SECOND), sample(4 * SECOND)),
        (sample(2 * SECOND), Value::Null, sample(4 * SECOND)),
        (sample(2 * SECOND), sample(3 * SECOND), Value::Null),
    ] {
        let mut h = start(&p, 0, Some(SECOND))?;
        let mut operation = Dispatch::new(
            &json!({"commit_ack":{"at":ack}}),
            &check(submission),
            &json!({"commit_ack":{"at":confirmation}}),
        )?;
        let denied = operation.authorize(h.consumed()?).unwrap_err().to_string();
        assert_eq!(denied, INVALID);
        assert_eq!(json!(operation)["deadline"], "not_reached");
        let b = saved(
            "receive",
            json!({"dispatch":operation,"check":check(sample(6*SECOND)),
            "observed":{"transport_error":denied},"evidence":{"reason":"no_response","detail":denied},
            "reason":"no_response"}),
        )?;
        h.replay(&p, "receive", &b, Some("no_response"))?;
        assert!(!h.latest()?.valid());
    }
    let mut h = start(&p, 0, Some(SECOND))?;
    for (last, ok) in boundaries(4 * SECOND, 3 * SECOND) {
        let proof = dispatch(2 * SECOND, 3 * SECOND, 4 * SECOND, last);
        let timing = clock::saved::<Dispatch>(&proof)?;
        assert_eq!(timing.replay(h.consumed()?, true).is_ok(), ok);
        assert_eq!(timing.replay(h.consumed()?, false)?.valid(), ok);
    }
    for key in ["consume_ack", "submission", "submission_ack", "deadline"] {
        let mut proof = dispatch(2 * SECOND, 3 * SECOND, 4 * SECOND, sample(5 * SECOND));
        proof.as_object_mut().unwrap().remove(key);
        assert!(
            h.replay(
                &p,
                "receive",
                &receipt(sample(6 * SECOND), &proof, "eligible")?,
                Some("eligible")
            )
            .is_err()
        );
    }
    let mut proof = dispatch(2 * SECOND, 3 * SECOND, 4 * SECOND, sample(5 * SECOND));
    for invalid in [
        json!("not_reached"),
        json!({"read":null}),
        json!({"read":7}),
        json!({"read":sample(3*SECOND)}),
    ] {
        proof["deadline"] = invalid;
        assert!(
            h.replay(
                &p,
                "receive",
                &receipt(sample(6 * SECOND), &proof, "eligible")?,
                Some("eligible")
            )
            .is_err()
        );
    }
    Ok(())
}

fn cancel(when: Value) -> Result<Value> {
    saved(
        "cancel",
        json!({"check":check(when),"cancel_id":"stop","generation":2}),
    )
}

fn outcome(timing: &Value, ok: bool) -> Result<Value> {
    let body = if ok {
        json!({"acknowledged":true,"notification":timing,
            "ack":{"request_id":"stop","task_id":"task","attempt_id":"attempt",
                "cancellation_generation":2,"disposition":3,"worker_boot_id":"worker"}})
    } else {
        json!({"acknowledged":false,"notification":timing,"reason":INVALID})
    };
    saved("cancel_rpc", body)
}

#[test]
fn cancellation_after_each_saved_stage_keeps_the_fence_but_suppresses_notification() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    for stage in ["issue", "consume", "receive", "decide"] {
        let (mut history, rx) = match stage {
            "issue" => (start(&p, 7 * SECOND, None)?, Value::Null),
            "consume" => (start(&p, 0, Some(7 * SECOND))?, Value::Null),
            "receive" => received(&p, 7 * SECOND)?,
            _ => received(&p, SECOND)?,
        };
        let pending = Policy {
            receipt: rx.is_object().then_some(&rx),
            consumed: stage != "issue",
            ..p
        };
        if stage == "decide" {
            let accepted = saved(
                "decide",
                json!({"check":check(sample(7*SECOND)),"reason":"offered"}),
            )?;
            history.replay(&pending, "decide", &accepted, None)?;
        }
        let fence = cancel(sample(5 * SECOND))?;
        history.replay(&pending, "cancel", &fence, None)?;
        let revoked = Policy {
            cancellation: Some(&fence),
            ..pending
        };
        let mut notice =
            Notification::new(&json!({"commit_ack":{"at":sample(5*SECOND+100_000_000)}}))?;
        let failure = notice
            .authorize(history.cancelled()?)
            .unwrap_err()
            .to_string();
        assert_eq!(failure, INVALID);
        assert_eq!(json!(notice)["deadline"], "not_reached");
        assert!(
            history
                .replay(
                    &revoked,
                    "cancel_rpc",
                    &outcome(&json!(notice), true)?,
                    None
                )
                .is_err()
        );
        history.replay(
            &revoked,
            "cancel_rpc",
            &outcome(&json!(notice), false)?,
            None,
        )?;
        let mut later = check(sample(END - 1));
        later["generation"] = json!(2);
        assert_eq!(
            revoked.gate(&mut history.latest()?.clone(), &later)?,
            Some("cancelled")
        );
    }
    Ok(())
}

#[test]
fn cancellation_validates_ack_and_deadline_in_order() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    let fence = cancel(sample(4 * SECOND))?;
    let revoked = Policy {
        cancellation: Some(&fence),
        ..p
    };
    for (last, ok) in boundaries(5 * SECOND, 4 * SECOND) {
        let mut h = start(&p, 0, Some(SECOND))?;
        h.replay(&p, "cancel", &fence, None)?;
        let proof = json!({"cancel_ack":sample(5*SECOND),"deadline":{"read":last}});
        assert_eq!(
            h.replay(&revoked, "cancel_rpc", &outcome(&proof, true)?, None)
                .is_ok(),
            ok
        );
        if !ok {
            h.replay(&revoked, "cancel_rpc", &outcome(&proof, false)?, None)?;
        }
    }
    for ack in [
        sample(3 * SECOND),
        Value::Null,
        sample(END),
        json!({"domain":"boot-b","ns":5*SECOND}),
    ] {
        let mut h = start(&p, 0, Some(SECOND))?;
        h.replay(&p, "cancel", &fence, None)?;
        let mut op = Notification::new(&json!({"commit_ack":{"at":ack}}))?;
        assert_eq!(
            op.authorize(h.cancelled()?).unwrap_err().to_string(),
            INVALID
        );
        let mut changed = json!(op);
        changed["deadline"] = json!({"read":sample(6*SECOND)});
        assert!(
            h.replay(&revoked, "cancel_rpc", &outcome(&changed, true)?, None)
                .is_err()
        );
        h.replay(&revoked, "cancel_rpc", &outcome(&json!(op), false)?, None)?;
    }
    Ok(())
}

#[test]
fn an_overlapping_cancel_and_delivery_have_independent_send_clocks() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    let mut h = start(&p, 0, Some(SECOND))?;
    let fence = cancel(sample(4 * SECOND))?;
    h.replay(&p, "cancel", &fence, None)?;
    let revoked = Policy {
        cancellation: Some(&fence),
        ..p
    };
    // The dispatcher started before cancellation and returned after it.
    let mut rx = receipt(
        sample(7 * SECOND),
        &dispatch(SECOND, 2 * SECOND, 3 * SECOND, sample(3 * SECOND)),
        "cancelled",
    )?;
    rx["check"]["generation"] = json!(2);
    h.replay(
        &revoked,
        "receive",
        &saved("receive", rx)?,
        Some("eligible"),
    )?;
    // The notification was authorized independently before that receipt.
    let notice = json!({"cancel_ack":sample(5*SECOND),"deadline":{"read":sample(6*SECOND)}});
    h.replay(&revoked, "cancel_rpc", &outcome(&notice, true)?, None)?;
    let mut last = check(sample(6 * SECOND));
    last["generation"] = json!(2);
    let mut latest = h.latest()?.clone();
    assert_eq!(revoked.gate(&mut latest, &last)?, Some("cancelled"));
    assert!(!latest.valid()); // The latest committed check is still 7 s.
    Ok(())
}

#[test]
fn a_later_read_cannot_restore_a_missing_or_reversed_previous_sample() -> Result<()> {
    let (profile, m) = (profile(), material());
    let p = policy(&profile, &m);
    for bad in [
        Value::Null,
        sample(SECOND - 1),
        json!({"domain":"other","ns":2*SECOND}),
    ] {
        let mut history = start(&p, 0, Some(SECOND))?;
        let rx = receipt(
            bad,
            &dispatch(SECOND, SECOND, SECOND, sample(SECOND)),
            INVALID,
        )?;
        history.replay(&p, "receive", &rx, Some("eligible"))?;
        let reviewed = Policy {
            receipt: Some(&rx),
            ..p
        };
        let decision = saved(
            "decide",
            json!({"check":check(sample(3*SECOND)),
            "reason":"at_receive.expired_or_unknown_clock"}),
        )?;
        history.replay(&reviewed, "decide", &decision, None)?;
        let fence = cancel(sample(4 * SECOND))?;
        history.replay(&reviewed, "cancel", &fence, None)?;
        let mut notify = Notification::new(&json!({"commit_ack":{"at":sample(5*SECOND)}}))?;
        assert_eq!(
            notify
                .authorize(history.cancelled()?)
                .unwrap_err()
                .to_string(),
            INVALID
        );
        assert_eq!(json!(notify)["deadline"], "not_reached");
    }
    Ok(())
}
