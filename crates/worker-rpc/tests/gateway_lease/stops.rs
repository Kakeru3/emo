use super::*;

#[test]
fn changed_head_or_reread_between_issue_arrival_and_application_is_fatal() {
    for pending in [false, true] {
        for advance in [false, true] {
            let mut s = running();
            let p = s.p.clone();
            let raw = if pending {
                s.pending()
            } else {
                s.issue(110 * MS, 0, RPC)
            };
            if advance {
                s.commit(119 * MS, Kind::Core);
            } else {
                // Semantically identical JSON still has different original bytes.
                s.row.original.push(b' ');
                s.row.head.digest = sha256(&s.row.original);
            }
            let req = request(&raw);
            let event = if pending {
                Event::Apply
            } else {
                Event::Renew(p.call(&req, RPC))
            };
            let o = s.run(120 * MS, event);
            released(&o, Error::Head, 120 * MS);
            assert_eq!(o.result, Err(Error::Head));
            assert_eq!(s.gw.latest().unwrap().head.revision, 41);
            assert!(
                s.run(120 * MS, Event::Renew(p.call(&req, RPC)))
                    .result
                    .is_err()
            );
            assert!(s.run(120 * MS, Event::Apply).release.is_none());
        }
    }
    let mut s = running();
    s.pending();
    s.c.now_ns = Some(120 * MS);
    let o = s.gw.process(&s.c, None, Event::Apply);
    released(&o, Error::Head, 120 * MS);
}

#[test]
fn equal_time_stop_before_and_after_apply_preserves_order() {
    type StopCase = (fn(&mut Current), Error);
    let changes: &[StopCase] = &[
        (|c| c.cancel = true, Error::Cancelled),
        (|c| c.database = false, Error::Database),
        (|c| c.coordinator = false, Error::Coordinator),
        (|c| c.authorized = false, Error::Authority),
        (|c| c.authority.fence.goal_epoch = Some(1), Error::Authority),
        (|c| c.paused = true, Error::Safety),
        (|c| c.status = Status::Unknown, Error::Terminal),
    ];
    for (change, reason) in changes {
        for apply_first in [false, true] {
            let mut s = running();
            let raw = s.pending();
            let p = s.p.clone();
            if apply_first {
                s.apply(120 * MS, RPC);
            }
            change(&mut s.c);
            let o = s.run(120 * MS, Event::Apply);
            assert_eq!(o.result, Err(*reason));
            released(&o, *reason, 120 * MS);
            assert_eq!(
                o.release.unwrap().until_ns,
                if apply_first { 710 * MS } else { 600 * MS }
            );
            assert_eq!(
                s.gw.latest().unwrap().head.revision,
                if apply_first { 42 } else { 41 }
            );
            s.c.database = true;
            s.c.coordinator = true;
            s.c.cancel = false;
            s.c.authorized = true;
            s.c.authority = p.binding.clone();
            s.c.paused = false;
            s.c.status = Status::Running;
            let o = s.run(120 * MS, Event::Renew(p.call(&request(&raw), RPC)));
            assert!(o.release.is_none());
            assert_eq!(o.phase, Phase::Released);
            if !apply_first || *reason == Error::Authority {
                assert!(o.result.is_err());
            }
            assert!(s.run(120 * MS, Event::Apply).result.is_err());
        }
    }
}

#[test]
fn terminal_or_unknown_execution_without_nonexecution_proof_closes_once() {
    for status in [
        Status::Unknown,
        Status::Succeeded,
        Status::Failed,
        Status::Cancelled,
    ] {
        let mut s = running();
        s.c.status = status;
        released(&s.local(50 * MS), Error::Terminal, 50 * MS);
        s.c.status = Status::Running;
        assert_eq!(s.local(50 * MS).phase, Phase::Released);
        assert!(s.local(51 * MS).release.is_none());
    }
}

#[test]
fn verified_nonexecution_discards_even_a_waiting_stop_but_must_agree_with_the_body() {
    for waiting in [false, true] {
        let mut s = running();
        if waiting {
            s.c.cancel = true;
            s.c.opportunity = false;
            assert_eq!(s.local(40 * MS).phase, Phase::Waiting);
        }
        s.c.opportunity = true;
        s.c.status = Status::NotExecuted;
        let out = s.local(50 * MS);
        assert_eq!(out.phase, Phase::NotStarted);
        assert!(out.release.is_none());
        s.c.cancel = false;
        s.c.status = Status::Running;
        let later = s.local(51 * MS);
        assert_eq!(later.phase, Phase::NotStarted);
        assert!(later.release.is_none());
    }
    let mut s = running();
    assert_eq!(s.signal(30 * MS, Signal::MainOn).phase, Phase::Running);
    s.c.status = Status::NotExecuted;
    let conflict = s.local(50 * MS);
    assert_eq!(conflict.phase, Phase::Unproved);
    assert!(conflict.release.is_none());
}

#[test]
fn loss_of_body_receiver_or_exclusivity_precludes_release_even_after_recovery() {
    let changes: &[fn(&mut Current)] = &[
        |c| c.exclusive = false,
        |c| c.operation.action_id = "other".into(),
        |c| c.operation.step_id = "other".into(),
        |c| c.writer = Registry::default().peer(Role::Coordinator, "C"),
        |c| c.authority.fence.writer_epoch = Some(1),
        |c| c.reading.binding.fence.embodiment_epoch = Some(1),
        |c| c.reading.binding.world.world_boot_id = "B".into(),
        |c| c.reading.binding.world.world_id = "new".into(),
        |c| c.reading.binding.world.world_epoch = Some(1),
        |c| c.reading.binding.gateway_boot = "other".into(),
        |c| c.reading.binding.receiver = "other".into(),
        |c| c.reading.binding.login = "other".into(),
        |c| c.reading.binding.connection = "other".into(),
        |c| c.reading.binding.reservation = "other".into(),
        |c| c.reading.binding.body = "other".into(),
        |c| c.reading.binding.scope.agent_id = "other".into(),
        |c| c.reading.facts.as_mut().unwrap().alive = false,
        |c| c.reading.facts.as_mut().unwrap().main_hand = false,
        |c| c.reading.facts = None,
        |c| c.reading.signal = Signal::CompetingUse,
    ];
    for change in changes {
        for waiting in [false, true] {
            let mut s = running();
            let raw = s.pending();
            let p = s.p.clone();
            let old = s.c.reading.clone();
            if waiting {
                s.c.opportunity = false;
                s.c.database = false;
                assert_eq!(s.local(119 * MS).phase, Phase::Waiting);
                s.c.database = true;
                s.c.opportunity = true;
            }
            s.c.reading.ingress += 1;
            change(&mut s.c);
            let o = s.run(120 * MS, Event::Apply);
            assert_eq!(o.phase, Phase::Unproved);
            assert_eq!(o.isolation, Some(Error::Target));
            assert!(o.result.is_err() && o.release.is_none());
            s.c.reading = old;
            s.c.writer = p.c.clone();
            s.c.authority = p.binding.clone();
            s.c.exclusive = true;
            let o = s.run(120 * MS, Event::Renew(p.call(&request(&raw), RPC)));
            assert!(o.result.is_err() && o.release.is_none());
            assert_eq!(o.phase, Phase::Unproved);
        }
    }
}

#[test]
fn expiry_is_not_hidden_by_replay_malformed_request_or_forged_reply() {
    for choice in 0..4 {
        let mut s = running();
        let p = s.p.clone();
        let bytes = s.pending();
        let ack = s.apply(120 * MS, RPC);
        assert_eq!(
            s.ok(130 * MS, p.reply(&bytes, &ack, RPC)),
            Decision::Matched
        );
        let req = request(&bytes);
        let bad = request(&[0xff]);
        let mut other = p.clone();
        other.c = Registry::default().peer(Role::Coordinator, "C");
        let event = match choice {
            0 => Event::Renew(p.call(&req, RPC)),
            1 => Event::Renew(other.call(&req, RPC)),
            2 => Event::Renew(p.call(&bad, RPC)),
            _ => p.reply(&bytes, &[0xff], RPC),
        };
        let o = s.run(420 * MS, event);
        released(&o, Error::Expired, 420 * MS);
        if choice == 0 {
            assert_eq!(
                o.result,
                Ok(Decision::Ack {
                    bytes: ack.clone(),
                    replay: true,
                    deadline_ns: RPC
                })
            );
        } else {
            assert!(o.result.is_err());
        }
        let again = s.run(421 * MS, Event::Renew(p.call(&req, RPC)));
        assert_eq!(
            again.result,
            Ok(Decision::Ack {
                bytes: ack,
                replay: true,
                deadline_ns: RPC
            })
        );
        assert!(again.release.is_none());
        assert_eq!(again.phase, Phase::Released);
        assert_eq!(s.gw.latest().unwrap().expires_ns, 420 * MS);
        assert!(s.run(422 * MS, Event::Restart).release.is_none());
        assert!(
            s.run(422 * MS, Event::Renew(p.call(&req, RPC)))
                .result
                .is_err()
        );
    }
}

#[test]
fn same_use_on_then_off_only_after_e_and_no_gaps() {
    let mut s = running();
    assert_eq!(s.signal(21 * MS, Signal::MainOn).phase, Phase::Running);
    assert_eq!(s.signal(22 * MS, Signal::OtherSample).phase, Phase::Running);
    let off = s.signal(23 * MS, Signal::MainOff);
    assert_eq!(off.phase, Phase::Ended);
    assert_eq!(off.stopped.unwrap().reason, Error::EndObserved);
    assert!(off.release.is_none());
    let start = s.gw.start().unwrap();
    assert_eq!((start.ingress, start.on, start.off), (5, Some(6), Some(8)));
    assert!(s.local(310 * MS).release.is_none());

    for kind in 0..6 {
        let mut s = running();
        if kind != 0 {
            assert_eq!(s.signal(22 * MS, Signal::MainOn).phase, Phase::Running);
        }
        match kind {
            0 => (), // no on
            1 => s.c.reading.ingress += 1,
            2 => s.c.reading.ingress = 4,
            3 => s.c.reading.binding.body = "other".into(),
            4 => s.c.reading.facts.as_mut().unwrap().main_hand = false,
            _ => s.c.reading.binding.connection = "new".into(),
        }
        let o = s.signal(24 * MS, Signal::MainOff);
        assert_eq!(o.phase, Phase::Unproved);
        assert!(o.release.is_none() && s.gw.start().unwrap().off.is_none());
    }
}

#[test]
fn local_disconnect_does_not_wait_for_database_on_signal_or_unchanged_hunger() {
    let mut s = running();
    s.c.reading.ingress += 1;
    let f = s.c.reading.facts.as_mut().unwrap();
    f.food = 20;
    f.count = 0;
    f.body_revision += 1;
    f.inventory_revision += 1;
    assert_eq!(s.local(25 * MS).phase, Phase::Running);
    s.c.database = false;
    released(&s.local(26 * MS), Error::Database, 26 * MS);
    assert!(s.local(26 * MS).release.is_none());
    assert!(s.gw.start().unwrap().on.is_none());

    let mut s = running();
    s.c.database = false;
    s.c.opportunity = false;
    assert_eq!(s.local(25 * MS).phase, Phase::Waiting);
    assert_eq!(s.signal(26 * MS, Signal::MainOn).phase, Phase::Waiting);
    s.c.opportunity = true;
    let off = s.signal(27 * MS, Signal::MainOff);
    assert_eq!(off.phase, Phase::Ended);
    assert!(off.release.is_none());
}

#[test]
fn normal_sixteen_renewals_and_read_only_history_after_end() {
    let mut s = running();
    let p = s.p.clone();
    assert_eq!(s.signal(30 * MS, Signal::MainOn).phase, Phase::Running);
    let mut pair = None;
    for i in 1..=16 {
        let at = (10 + 100 * i) * MS;
        let deadline = at + 180 * MS;
        let raw = s.issue(at, i, deadline);
        assert_eq!(
            s.ok(at + MS, Event::Renew(p.call(&request(&raw), deadline))),
            Decision::Pending
        );
        let ack = s.apply(at + 2 * MS, deadline);
        assert_eq!(
            s.ok(at + 3 * MS, p.reply(&raw, &ack, deadline)),
            Decision::Matched
        );
        let l = s.gw.latest().unwrap();
        assert_eq!(
            (l.head.revision, l.expires_ns, l.stop_ns),
            (41 + i, at + 302 * MS, at + 600 * MS)
        );
        if i == 1 {
            pair = Some((raw, ack));
        }
    }
    let end = s.signal(1650 * MS, Signal::MainOff);
    assert_eq!(end.phase, Phase::Ended);
    assert!(end.release.is_none());
    let (raw, ack) = pair.unwrap();
    let o = s.run(1660 * MS, Event::Renew(p.call(&request(&raw), 1800 * MS)));
    assert_eq!(
        o.result,
        Ok(Decision::Ack {
            bytes: ack,
            deadline_ns: 1800 * MS,
            replay: true
        })
    );
    assert!(o.release.is_none());
    assert_eq!(s.gw.latest().unwrap().head.revision, 57);
    assert!(
        s.run(1660 * MS, Event::Claim(&s.claim.clone()))
            .result
            .is_err()
    );
    assert!(s.local(2200 * MS).release.is_none());
}

#[test]
fn stored_replacement_cannot_inherit_the_original_stop() {
    let changes: &[fn(&mut Binding)] = &[
        |b| b.run = "B".into(),
        |b| b.fence.writer_epoch = Some(1),
        |b| b.receiver = "other".into(),
        |b| b.fence.embodiment_epoch = Some(1),
    ];
    for change in changes {
        let mut s = running();
        let raw = s.pending();
        s.row = next(&s.row, Kind::Core, Status::Running, 119 * MS);
        change(&mut s.row.row.binding);
        seal(&mut s.row);
        let o = s.run(119 * MS, Event::Commit);
        assert_eq!(o.result, Err(Error::Target));
        assert_eq!(o.phase, Phase::Unproved);
        assert!(o.release.is_none());
        let p = s.p.clone();
        let o = s.run(120 * MS, Event::Renew(p.call(&request(&raw), RPC)));
        assert_eq!(o.result, Err(Error::Authority));
        assert!(o.release.is_none());
    }
    let mut s = running();
    s.c.authority.fence.goal_epoch = Some(1);
    s.c.reading.binding.fence.goal_epoch = Some(1);
    let out = s.local(30 * MS);
    released(&out, Error::Authority, 30 * MS);
    assert_eq!(out.release.unwrap().binding.fence.goal_epoch, Some(0));
}

#[test]
fn restart_ends_pending_delivery_and_unknown_execution_does_not_restart() {
    let mut s = running();
    let req = s.pending();
    let p = s.p.clone();
    let o = s.run(119 * MS, Event::Restart);
    assert_eq!(o.phase, Phase::Unproved);
    assert_eq!(o.isolation, Some(Error::Restart));
    assert!(o.release.is_none());
    assert_eq!(s.run(120 * MS, Event::Apply).result, Err(Error::Restart));
    let o = s.run(121 * MS, Event::Renew(p.call(&request(&req), RPC)));
    assert_eq!(o.result, Err(Error::Authority));
    assert!(o.release.is_none() && s.gw.rounds()[0].application.is_none());
    let mut s = Data::new().scenario();
    s.accept();
    s.c.status = Status::Unknown;
    let o = s.local(20 * MS);
    assert_eq!(o.phase, Phase::NotStarted);
    assert!(o.release.is_none());
    s.c.status = Status::Accepted;
    let press = s.receipt.plan.press.clone();
    let o = s.run(
        20 * MS,
        Event::Start {
            press: &press,
            ingress: 5,
        },
    );
    assert_eq!(o.result, Err(Error::Terminal));
    assert!(o.release.is_none());
}

#[test]
fn late_samples_cannot_repair_a_gap_or_certify_a_release() {
    for released_before in [false, true] {
        let mut s = running();
        if released_before {
            s.c.cancel = true;
            released(&s.local(25 * MS), Error::Cancelled, 25 * MS);
        } else {
            s.c.reading.ingress = 7;
            assert_eq!(s.local(25 * MS).phase, Phase::Unproved);
            s.c.reading.ingress = 5;
        }
        let phase = s.gw.phase();
        assert_eq!(s.signal(26 * MS, Signal::MainOn).phase, phase);
        let off = s.signal(27 * MS, Signal::MainOff);
        assert_eq!(off.phase, phase);
        assert!(off.release.is_none());
        let start = s.gw.start().unwrap();
        assert!(start.on.is_none() && start.off.is_none());
    }
}
