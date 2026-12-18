use super::*;

#[test]
fn silent_expiry_releases_once_before_the_last_stop_limit() {
    let expiry = P + 1322 * MS;
    let stop = P + 1612 * MS;
    for first in [expiry, stop - 1, stop, stop + 1] {
        let mut d = ten();
        let lease = d.owner.gateway().latest().unwrap().clone();
        assert_eq!((lease.expires_ns, lease.stop_ns), (expiry, stop));
        assert_eq!(d.watch(expiry - 1, true).outcome.phase, Phase::Running);
        let mut out = d.watch(expiry, first == expiry).outcome;
        assert_eq!(
            out.stopped,
            Some(Stop {
                reason: Error::Expired,
                at_ns: Some(expiry)
            })
        );
        if first > expiry {
            assert_eq!(out.phase, Phase::Waiting);
            assert!(out.release.is_none());
            out = d.watch(first, true).outcome;
        }
        println!(
            "expiry_ns={expiry} first_ns={first} stop_ns={stop} phase={:?} releases={} effect=UNKNOWN",
            out.phase,
            usize::from(out.release.is_some())
        );
        if first < stop {
            let release = out.release.unwrap();
            assert_eq!(out.phase, Phase::Released);
            assert_eq!((release.at_ns, release.until_ns), (first, stop));
            assert_eq!(release.binding, binding());
            assert_eq!(release.operation, operation());
            assert_eq!(
                release.original,
                d.history[1].row.outbox.as_ref().unwrap().release
            );
        } else {
            assert_eq!(out.phase, Phase::Unproved);
            assert_eq!(out.isolation, Some(Error::Limit));
            assert!(out.release.is_none());
        }
        assert!(d.watch(first, true).outcome.release.is_none());
        let retry = d.replay(1, first);
        assert_eq!(
            retry.outcome.result,
            Ok(Decision::Ack {
                bytes: ack(1),
                deadline_ns: first + 180 * MS,
                replay: true
            })
        );
        assert!(retry.outcome.release.is_none());
        let host = d.host.clone();
        let reply = d.decide(
            first,
            d.current(first),
            None,
            host.reply(&renewal(1), &ack(1), first + 180 * MS),
        );
        assert_eq!(reply.outcome.result, Ok(Decision::Historical));
        assert!(reply.outcome.release.is_none());
        assert_eq!(d.owner.gateway().latest(), Some(&lease));
        assert!(
            d.decide(first, d.current(first), None, Event::Restart)
                .outcome
                .release
                .is_none()
        );
        assert_eq!(d.replay(1, first).outcome.result, Err(Error::Authority));
        assert!(d.watch(first + 1, true).outcome.release.is_none());
    }
}

#[test]
fn trusted_db_loss_precedes_rejection_of_the_rpc_at_the_same_instant() {
    let mut d = ten();
    let now = P + 1050 * MS;
    let mut c = d.current(now);
    c.database = false;
    let host = d.host.clone();
    let invalid = rpc(&[], 100);
    let r = d.decide(
        now,
        c,
        None,
        Event::Renew(host.call(&invalid, now + 100 * MS)),
    );
    assert_eq!(r.outcome.result, Err(Error::Wire));
    assert_eq!(
        r.outcome.stopped,
        Some(Stop {
            reason: Error::Database,
            at_ns: Some(now)
        })
    );
    let release = r.outcome.release.unwrap();
    assert_eq!(
        release.original,
        d.history[1].row.outbox.as_ref().unwrap().release
    );
    assert_eq!((release.at_ns, release.until_ns), (now, P + 1612 * MS));
    assert!(d.watch(now, true).outcome.release.is_none());
    println!(
        "db_loss_ns={now} result={:?} release_ns={} stop_ns={} effect=UNKNOWN",
        r.outcome.result, release.at_ns, release.until_ns
    );
}

#[test]
fn invalid_submission_does_not_replace_the_saved_intent_or_extend_the_claim() {
    let mut d = committed(Case::normal());
    let host = d.host.clone();
    let receipt = d.claim();
    let mut wrong = receipt.plan.intent.clone();
    wrong.push(0);
    let r = d.send(
        P + 9 * MS,
        Event::Submit {
            call: host.call(&rpc(&wrong, 179), P + 188 * MS),
            receipt: Some(&receipt),
        },
    );
    assert_eq!(r.outcome.result, Err(Error::Conflict));
    assert_eq!(r.outcome.phase, Phase::Claimed);
    assert_eq!(success(d.submit(&receipt)), Decision::Pending);
    let duplicate = d.send(
        P + 11 * MS,
        Event::Submit {
            call: host.call(&rpc(&receipt.plan.intent, 180), P + 191 * MS),
            receipt: None,
        },
    );
    assert_eq!(success(duplicate), Decision::Known);
    d.accept();
    assert_eq!(
        d.owner.gateway().initial().unwrap().deadline_ns,
        P + 188 * MS
    );
    d.start();
    let twice = d.send(
        P + 20 * MS,
        Event::Start {
            press: &receipt.plan.press,
            ingress: 9,
        },
    );
    assert_eq!(twice.outcome.result, Err(Error::Phase));
    assert_eq!(twice.outcome.phase, Phase::Running);
    assert_eq!(d.owner.gateway().start().unwrap().ingress, 9);
}

#[test]
fn current_hold_original_latest_read_and_start_ingress_are_mandatory() {
    let mut d = committed(Case::normal());
    let mut receipt = d.claim();
    receipt.plan.intent.push(0);
    let r = d.submit(&receipt);
    assert_eq!(r.outcome.result, Err(Error::Ledger));
    assert_eq!(r.outcome.phase, Phase::NotStarted);
    for ingress in [6, 7, 8, 10] {
        let mut d = committed(Case::normal());
        d.pending();
        d.accept();
        let row = other(&d.reading, P + 18 * MS, Signal::OtherSample);
        let press = d.head().row.outbox.unwrap().press;
        let r = d.ingest(
            P + 20 * MS,
            &[row],
            Event::Start {
                press: &press,
                ingress,
            },
        );
        assert_eq!(r.outcome.result, Err(Error::Plan));
        assert!(d.owner.gateway().start().is_none());
    }
    let mut d = committed(Case::normal());
    d.pending();
    let at = P + 12 * MS;
    let r = d.decide(at, d.current(at), None, Event::Apply);
    assert_eq!(r.outcome.result, Err(Error::Head));
    assert!(d.owner.gateway().initial().is_none());
    let mut d = committed(Case::normal());
    let receipt = d.claim();
    let second = d.send(P + 8 * MS, Event::Claim(&receipt.claim));
    assert_eq!(second.outcome.result, Err(Error::Claim));
    assert_eq!(second.outcome.phase, Phase::NotStarted);
}

#[test]
fn pending_renewal_does_not_survive_a_shortening_new_head_or_loss() {
    let at = P + 122 * MS;
    for kind in 0..7 {
        let mut d = running(true);
        d.arrive(1, 180);
        let lease = d.owner.gateway().latest().unwrap().clone();
        let mut c = d.current(at);
        match kind {
            0 => c.limit_ns = Some(P + 422 * MS),
            1 => {
                d.history
                    .push(next(&d.head(), at, Kind::Core, Status::Running));
                assert_eq!(success(d.send(at, Event::Commit)), Decision::Committed);
            }
            2 => c.database = false,
            3 => c.exclusive = false,
            4 => c.coordinator = false,
            5 => c.authority.fence.goal_epoch = Some(34),
            _ => c.authority.fence.writer_epoch = Some(12),
        }
        let r = d.decide(at, c, Some(&d.head()), Event::Apply);
        assert!(r.outcome.result.is_err());
        assert_eq!(r.outcome.release.is_some(), !matches!(kind, 3 | 6));
        assert_eq!(d.owner.gateway().latest(), Some(&lease));
        assert!(d.owner.gateway().rounds()[0].application.is_none());
        let retry = d.send(at, Event::Apply);
        assert!(retry.outcome.result.is_err());
        assert!(retry.outcome.release.is_none());
        assert_eq!(d.owner.gateway().latest(), Some(&lease));
    }
}

#[test]
fn application_then_loss_does_not_turn_history_into_a_new_acknowledgement() {
    let mut d = running(true);
    let issued = d.arrive(1, 180);
    let now = P + 122 * MS;
    let host = d.host.clone();
    let request = rpc(&issued, 180);
    assert_eq!(
        success(d.send(now, Event::Renew(host.call(&request, P + 302 * MS)))),
        Decision::Pending
    );
    let apply = success(d.send(now, Event::Apply));
    assert_eq!(
        apply,
        Decision::Ack {
            bytes: ack(1),
            deadline_ns: P + 292 * MS,
            replay: false
        }
    );
    let mut fake = LeaseAck::decode(ack(1).as_slice()).unwrap();
    fake.gateway_boot_id = "other".into();
    let bad = d.send(
        now,
        host.reply(&issued, &fake.encode_to_vec(), P + 292 * MS),
    );
    assert_eq!(bad.outcome.result, Err(Error::Response));
    assert_eq!(bad.outcome.phase, Phase::Running);
    let mut c = d.current(now);
    c.database = false;
    let r = d.decide(now, c, None, host.reply(&issued, &ack(1), P + 292 * MS));
    assert_eq!(r.outcome.result, Ok(Decision::Historical));
    assert_eq!(r.outcome.release.unwrap().until_ns, P + 712 * MS);
    assert_eq!(
        d.owner.gateway().rounds()[0]
            .application
            .as_ref()
            .unwrap()
            .matched_ns,
        None
    );
}

#[test]
fn waiting_cannot_transfer_to_another_target_and_lost_authority_closes_history() {
    for change in 0..6 {
        let mut d = running(true);
        d.extend(1);
        let now = P + 170 * MS;
        let mut c = d.current(now);
        c.cancel = true;
        c.opportunity = false;
        let w = d.decide(now, c, None, Event::Watch);
        assert_eq!(w.outcome.phase, Phase::Waiting);
        let mut c = d.current(now);
        match change {
            0 => c.writer = Registry::default().peer(Role::Coordinator, "writer"),
            1 => c.authority.body = "another".into(),
            2 => c.authority.reservation = "other".into(),
            3 => c.exclusive = false,
            4 => c.operation.action_id = "other".into(),
            _ => c.authorized = false,
        }
        let r = d.decide(now, c, None, Event::Watch);
        if change == 5 {
            assert_eq!(r.outcome.phase, Phase::Released);
            assert_eq!(r.outcome.release.unwrap().at_ns, now);
        } else {
            assert_eq!(r.outcome.phase, Phase::Unproved);
            assert!(r.outcome.release.is_none());
        }
        assert_eq!(d.replay(1, now).outcome.result, Err(Error::Authority));
        assert!(d.watch(now, true).outcome.release.is_none());
    }
}

#[test]
fn old_head_cannot_renew_and_an_expired_bound_can_only_return_history() {
    let mut d = running(true);
    d.extend(1);
    let mut c = d.current(P + 165 * MS);
    c.limit_ns = Some(P + 165 * MS);
    let r = d.decide(P + 165 * MS, c, None, Event::Watch);
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert!(r.outcome.release.is_none());
    let replay = d.replay(1, P + 166 * MS);
    assert_eq!(
        replay.time.unwrap().evidence().point,
        t::Timing::DeadlineReached
    );
    assert_eq!(
        replay.outcome.result,
        Ok(Decision::Ack {
            bytes: ack(1),
            deadline_ns: P + 346 * MS,
            replay: true
        })
    );
    assert!(replay.outcome.release.is_none());
    let mut d = running(true);
    d.arrive(1, 180);
    let at = P + 122 * MS;
    let r = d.decide(at, d.current(at), Some(&d.history[1].clone()), Event::Apply);
    assert_eq!(r.outcome.result, Err(Error::Head));
    assert!(d.owner.gateway().rounds()[0].application.is_none());
}

#[test]
fn unknown_positive_nonexecution_and_conflicting_originals_remain_distinct() {
    let at = P + 20 * MS;
    let mut d = running(false);
    let mut c = d.current(at);
    c.status = Status::Unknown;
    let r = d.decide(at, c, None, Event::Watch);
    assert_eq!(r.outcome.phase, Phase::Released);
    assert_eq!(r.outcome.release.unwrap().at_ns, at);

    let mut d = running(false);
    let saved = next(&d.head(), at, Kind::Control, Status::NotExecuted);
    let r = d.decide(at, d.current(at), Some(&saved), Event::Watch);
    assert_eq!(r.outcome.phase, Phase::NotStarted);
    assert!(r.outcome.release.is_none());
    assert_eq!(d.owner.stop_history(), std::slice::from_ref(&saved));
    let contradicted = next(&saved, at, Kind::Core, Status::Succeeded);
    let r = d.decide(at, d.current(at), Some(&contradicted), Event::Watch);
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert_eq!(r.outcome.isolation, Some(Error::Target));
    assert!(r.outcome.release.is_none());
    assert_eq!(d.owner.stop_history(), &[saved, contradicted]);
    assert_eq!(d.owner.gateway().head().head.revision, 41);

    let mut d = running(true);
    let now = P + 30 * MS;
    let saved = next(&d.head(), now, Kind::Control, Status::NotExecuted);
    let r = d.decide(now, d.current(now), Some(&saved), Event::Watch);
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert!(r.outcome.release.is_none());
}
