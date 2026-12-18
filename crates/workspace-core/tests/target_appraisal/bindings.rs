//! INT-002 record owners and INT-006 action/result ordering.
use super::*;

fn pending() -> Appraiser {
    let mut a = engine();
    a.advance(issuing(1)).unwrap();
    for t in 2..=11 {
        a.advance(blank(t)).unwrap();
    }
    a
}

fn delayed(id: u64) -> Observation {
    let mut o = result(11, 1, id);
    o.occurred = time(5);
    o.received = time(12);
    let b = o.feedback.as_mut().unwrap();
    b.accepted = Some(time(3));
    b.executed = Some(time(5));
    o
}

fn agreement(t: u64) -> Commitment {
    let mut x = promise(t, terms("delivery", Basis::WorldSim, 5000), 1., None);
    x.read_revision = 3;
    x.standing = Standing::Fulfilled(receipt("done", 3));
    x
}

fn bundle() -> Cycle {
    let mut c = issuing(12);
    c.commitments.push(agreement(12));
    let mut earlier = body(12, 2);
    earlier.response = Some(response(&earlier, Answer::Positive));
    c.observations = vec![earlier, delayed(1)];
    c
}

#[test]
fn ac1_ac5_occurrence_follows_execution_on_each_clock_even_when_measured_later() {
    let mut a = reopen(&pending());
    // Issued at (100,200), accepted (300,600), executed (500,1000).
    // Measurement (1100,2200) and delayed receipt (1200,2400) stay fixed.
    for (ai_ms, world_ms) in [(200, 400), (499, 1000), (500, 999), (499, 1200), (600, 999)] {
        let mut bad = bundle();
        bad.observations[1].occurred = Time { ai_ms, world_ms };
        reject(&mut a, bad, Error::Clock);
        let s = a.state();
        assert!(s.applied.is_empty() && s.beliefs.is_empty() && s.commitments.is_empty());
        assert_eq!(s.issued.len(), 1);
        assert!(s.issued["act.1"].outcome_id.is_none());
    }
    for (ai_ms, world_ms) in [(500, 1000), (501, 1000), (500, 1001), (1100, 2200)] {
        let mut ok = bundle();
        ok.observations[1].occurred = Time { ai_ms, world_ms };
        let mut branch = a.clone();
        let s = branch.advance(ok).unwrap();
        let issue = &s.issued["act.1"];
        assert_eq!(issue.comparison_time, Some(time(11)));
        assert_eq!(issue.value_event.as_deref(), Some("e1"));
        assert_eq!(issue.self_event.as_deref(), Some("e1"));
        assert_eq!(s.beliefs[0].count, 1);
        close(s.projection.current.values.self_discrepancy, 0.3375);
    }
}

#[test]
fn ac1_ac5_ac6_record_collisions_within_one_bundle_and_real_redelivery() {
    let mut a = pending();
    for id in ["e1", "e2", "offer.delivery", "yes.delivery", "done"] {
        for reverse in [false, true] {
            let mut c = bundle();
            c.observations[1].feedback.as_mut().unwrap().record_id = id.into();
            if reverse {
                c.observations.reverse();
            }
            reject(&mut a, c, Error::Collision);
        }
    }
    for id in ["offer.delivery", "yes.delivery", "done"] {
        let mut c = bundle();
        let mut other = event(12, 3);
        other.event_id = id.into();
        c.observations.push(other);
        reject(&mut a, c, Error::Collision);
    }
    let mut good = bundle();
    good.observations.push(delayed(1));
    let s = a.advance(good).unwrap();
    assert!(s.audit.deliveries[2].duplicate);
    assert_eq!(s.applied.len(), 2);
    assert_eq!(
        s.audit.impulse[7],
        s.projection.current.values.self_discrepancy
    );
    assert_eq!(
        s.audit.impulse[11],
        s.projection.current.values.recent_prediction_error
    );
    let mut a = reopen(&a);
    let mut next = blank(13);
    next.observations = bundle().observations;
    next.commitments.push(agreement(13));
    let s = a.advance(next).unwrap();
    assert_eq!(s.audit.impulse, [0.; 12]);
    assert!(s.audit.deliveries.iter().all(|d| d.duplicate));
    assert_eq!(s.beliefs[0].count, 1);
    assert_eq!(
        s.audit.obligations[0].evidence,
        ["offer.delivery", "yes.delivery", "done"]
    );
}

#[test]
fn ac1_ac5_ac6_record_ownership_survives_later_cycles_and_restore() {
    let mut old = pending();
    old.advance(bundle()).unwrap();
    for mut a in [old.clone(), reopen(&old)] {
        // The old projection can be omitted on subsequent reads. Its record
        // IDs still cannot identify another result or another event.
        let mut shifted = blank(13);
        shifted.observations.push(event(13, 3));
        a.advance(shifted).unwrap();
        for id in ["e1", "record.1", "offer.delivery", "yes.delivery", "done"] {
            let mut bad = blank(14);
            let mut new = delayed(4);
            new.feedback.as_mut().unwrap().record_id = id.into();
            bad.observations.push(new);
            reject(&mut a, bad, Error::Collision);
            let mut bad = blank(14);
            let mut new = event(14, 4);
            new.event_id = id.into();
            bad.observations.push(new);
            reject(&mut a, bad, Error::Collision);
        }
        for id in ["e1", "record.1"] {
            for slot in 0..3 {
                let mut x = promise(14, terms("other", Basis::AiLogical, 5000), 1., None);
                x.read_revision = 3;
                let ag = x.agreement.as_mut().unwrap();
                match slot {
                    0 => ag.proposal.event_id = id.into(),
                    1 => ag.assents[0].receipt.event_id = id.into(),
                    _ => x.standing = Standing::Fulfilled(receipt(id, 3)),
                }
                let mut bad = blank(14);
                bad.commitments.push(x);
                reject(&mut a, bad, Error::Collision);
            }
        }
        let mut next = blank(14);
        next.observations = vec![delayed(1), delayed(4)];
        let s = a.advance(next).unwrap();
        assert!(s.audit.deliveries[0].duplicate);
        assert!(!s.audit.deliveries[1].duplicate);
        let supplement = s.audit.deliveries[1].feedback.as_ref().unwrap();
        assert_eq!(supplement.value_status, Comparison::AlreadyCompared);
        assert_eq!(supplement.self_status, Comparison::AlreadyCompared);
        assert_eq!(s.audit.impulse, [0.; 12]);
    }
}

#[test]
fn ac5_ac7_pending_result_reserves_its_record_but_not_the_comparison() {
    let mut a = pending();
    let mut c = blank(12);
    let mut pending = delayed(1);
    pending.feedback.as_mut().unwrap().attribution = Attribution::Unknown;
    c.observations.push(pending);
    a.advance(c).unwrap();
    let mut a = reopen(&a);
    let mut bad = blank(13);
    let mut x = agreement(13);
    x.standing = Standing::Fulfilled(receipt("record.1", 3));
    bad.commitments.push(x);
    reject(&mut a, bad, Error::Collision);
    assert!(a.state().issued["act.1"].comparison_time.is_none());
    let mut c = blank(13);
    c.observations.push(delayed(2));
    let s = a.advance(c).unwrap();
    assert_eq!(s.issued["act.1"].value_event.as_deref(), Some("e2"));
    assert_eq!(s.issued["act.1"].self_event.as_deref(), Some("e2"));

    // Preserve JSON order, update the outer digest and reach semantic replay.
    let (anchor, bytes) = a.save().unwrap();
    let text = String::from_utf8(bytes).unwrap();
    for (old, new, error) in [
        (
            r#""record_id":"record.2""#,
            r#""record_id":"e1""#,
            Error::Collision,
        ),
        (
            r#""occurred":{"ai_ms":500,"world_ms":1000}"#,
            r#""occurred":{"ai_ms":500,"world_ms":999}"#,
            Error::Clock,
        ),
    ] {
        let altered = text.replace(old, new);
        assert_ne!(text, altered);
        let mut expected = anchor.clone();
        expected.sha256 = persistence::digest(altered.as_bytes());
        assert_eq!(
            Appraiser::restore(&expected, altered.as_bytes()).unwrap_err(),
            error
        );
    }
}
