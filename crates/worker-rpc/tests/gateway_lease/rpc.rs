use super::*;

#[test]
fn only_bound_principals_can_deliver_or_read() {
    let mut d = Data::new();
    d.p.c = Registry::default().peer(Role::Coordinator, "C");
    assert_eq!(d.register().err(), Some(Error::Principal));
    let mut d = Data::new();
    d.p.g = d.registry.peer(Role::Observer, "G");
    assert_eq!(d.register().err(), Some(Error::Principal));
    let d = Data::new();
    let impostors = [
        d.registry.peer(Role::Coordinator, "C"),
        d.registry.peer(Role::Coordinator, "other"),
        d.registry.peer(Role::Worker, "C"),
        d.registry.peer(Role::WorldBridge, "C"),
        d.registry.peer(Role::Observer, "C"),
        Registry::default().peer(Role::Coordinator, "C"),
    ];
    let other_gateway = d.registry.peer(Role::Gateway, "G");
    let mut s = d.scenario();
    s.start();
    let raw = s.issue(110 * MS, 0, RPC);
    let req = request(&raw);
    let p = s.p.clone();
    for imp in impostors {
        let mut bad = p.clone();
        bad.c = imp;
        let o = s.run(118 * MS, Event::Renew(bad.call(&req, RPC)));
        assert_eq!(o.result, Err(Error::Principal));
        assert!(o.release.is_none() && o.stopped.is_none());
    }
    let mut fake = p.clone();
    fake.g = other_gateway;
    assert_eq!(
        s.run(118 * MS, Event::Renew(fake.call(&req, RPC))).result,
        Err(Error::Principal)
    );
    let changes: &[fn(&mut Binding)] = &[
        |b| b.scope.agent_id = "two".into(),
        |b| b.scope.branch_id = "south".into(),
        |b| b.run = "B".into(),
        |b| b.gateway_boot = "H".into(),
        |b| b.connection = "stream2".into(),
        |b| b.receiver = "other".into(),
        |b| b.world.world_epoch = Some(1),
        |b| b.fence.goal_epoch = Some(1),
        |b| b.login = "test".into(),
    ];
    for change in changes {
        let mut bad = p.clone();
        change(&mut bad.binding);
        assert_eq!(
            s.run(118 * MS, Event::Renew(bad.call(&req, RPC))).result,
            Err(Error::Binding)
        );
    }
    assert_eq!(
        s.ok(118 * MS, Event::Renew(p.call(&req, RPC))),
        Decision::Pending
    );
    let ack = s.apply(120 * MS, RPC);
    assert_eq!(
        s.run(121 * MS, fake.reply(&raw, &ack, RPC)).result,
        Err(Error::Principal)
    );
    assert_eq!(s.ok(121 * MS, p.reply(&raw, &ack, RPC)), Decision::Matched);
    s.c.readable = false;
    let o = s.run(121 * MS, Event::Renew(p.call(&req, RPC)));
    assert_eq!(o.result, Err(Error::Authority));
    released(&o, Error::Authority, 121 * MS);
    s.c.readable = true;
    assert_eq!(
        s.run(121 * MS, Event::Renew(p.call(&req, RPC))).result,
        Err(Error::Authority)
    );
}

#[test]
fn renewal_requires_every_field_and_exact_wire_including_explicit_zero() {
    let mut s = running();
    let p = s.p.clone();
    let raw = s.pending();
    let expected = LeaseRenewal::decode(raw.as_slice()).unwrap();
    assert_eq!(expected.lease_sequence, Some(0));
    let changes: &[fn(&mut LeaseRenewal)] = &[
        |r| r.request_id = "other".into(),
        |r| r.request_id = ".bad".into(),
        |r| r.request_id = "a".repeat(129),
        |r| r.scope = None,
        |r| r.scope.as_mut().unwrap().agent_id = "other".into(),
        |r| r.scope.as_mut().unwrap().branch_id = "other".into(),
        |r| r.action_id = "other".into(),
        |r| r.step_id = "other".into(),
        |r| r.caller_fence = None,
        |r| r.caller_fence.as_mut().unwrap().writer_epoch = None,
        |r| r.caller_fence.as_mut().unwrap().embodiment_epoch = None,
        |r| r.caller_fence.as_mut().unwrap().goal_epoch = None,
        |r| r.caller_fence.as_mut().unwrap().writer_epoch = Some(MAX + 1),
        |r| r.caller_fence.as_mut().unwrap().embodiment_epoch = Some(1),
        |r| r.caller_fence.as_mut().unwrap().goal_epoch = Some(1),
        |r| r.world = None,
        |r| r.world.as_mut().unwrap().world_id = "other".into(),
        |r| r.world.as_mut().unwrap().world_epoch = None,
        |r| r.world.as_mut().unwrap().world_epoch = Some(1),
        |r| r.world.as_mut().unwrap().world_boot_id = "other".into(),
        |r| r.lease_sequence = None,
        |r| r.lease_sequence = Some(1),
        |r| r.lease_sequence = Some(MAX + 1),
        |r| r.committed_state_revision = None,
        |r| r.committed_state_revision = Some(41),
        |r| r.committed_state_revision = Some(43),
        |r| r.committed_state_revision = Some(MAX + 1),
        |r| r.requested_duration_ms = 0,
        |r| r.requested_duration_ms = 299,
        |r| r.requested_duration_ms = 301,
    ];
    for change in changes {
        let mut r = expected.clone();
        change(&mut r);
        let o = s.run(
            118 * MS,
            Event::Renew(p.call(&request(&r.encode_to_vec()), RPC)),
        );
        assert!(o.result.is_err() && o.release.is_none() && o.stopped.is_none());
    }
    for suffix in [
        vec![56, 0],
        vec![42, 0],
        vec![80, 1],
        vec![56, 128, 0],
        vec![0xff],
    ] {
        let malformed = [raw.clone(), suffix].concat();
        assert_eq!(
            s.run(118 * MS, Event::Renew(p.call(&request(&malformed), RPC)))
                .result,
            Err(Error::Wire)
        );
    }
    let mut reordered = raw.clone();
    reordered.rotate_left(4);
    assert_eq!(
        LeaseRenewal::decode(reordered.as_slice()).unwrap(),
        expected
    );
    assert_eq!(
        s.run(118 * MS, Event::Renew(p.call(&request(&reordered), RPC)))
            .result,
        Err(Error::Wire)
    );
    assert_eq!(
        s.run(
            118 * MS,
            Event::Renew(p.call(&request(&vec![0; 4097]), RPC))
        )
        .result,
        Err(Error::Size)
    );
    assert_eq!(s.gw.latest().unwrap().head.revision, 41);
    assert_eq!(
        s.ok(119 * MS, Event::Renew(p.call(&request(&raw), RPC))),
        Decision::Pending
    );
    s.apply(120 * MS, RPC);
    assert_eq!(s.gw.rounds().len(), 1);
    assert_eq!(s.run(120 * MS, Event::Apply).result, Err(Error::Phase));
}

#[test]
fn response_cannot_be_fabricated_rebound_or_applied_twice() {
    let mut s = running();
    let p = s.p.clone();
    let raw = s.pending();
    let ack = s.apply(120 * MS, RPC);
    let changes: &[fn(&mut LeaseAck)] = &[
        |a| a.request_id = "else".into(),
        |a| a.action_id = "else".into(),
        |a| a.step_id = "else".into(),
        |a| a.acknowledged_fence = None,
        |a| a.acknowledged_fence.as_mut().unwrap().writer_epoch = None,
        |a| a.acknowledged_fence.as_mut().unwrap().embodiment_epoch = Some(2),
        |a| a.acknowledged_fence.as_mut().unwrap().goal_epoch = Some(2),
        |a| a.lease_sequence = None,
        |a| a.lease_sequence = Some(MAX + 1),
        |a| a.committed_state_revision = None,
        |a| a.committed_state_revision = Some(43),
        |a| a.granted_duration_ms = 299,
        |a| a.gateway_boot_id = "H".into(),
    ];
    for change in changes {
        let mut a = LeaseAck::decode(ack.as_slice()).unwrap();
        change(&mut a);
        let o = s.run(130 * MS, p.reply(&raw, &a.encode_to_vec(), RPC));
        assert_eq!(o.result, Err(Error::Response));
        assert!(o.release.is_none() && o.stopped.is_none());
    }
    let mut bad = p.clone();
    bad.binding.world.world_id = "other".into();
    assert_eq!(
        s.run(130 * MS, bad.reply(&raw, &ack, RPC)).result,
        Err(Error::Binding)
    );
    let doubled = [ack.clone(), ack.clone()].concat();
    assert_eq!(
        s.run(130 * MS, p.reply(&raw, &doubled, RPC)).result,
        Err(Error::Wire)
    );
    assert_eq!(
        s.run(130 * MS, p.reply(&raw, &vec![0; 4097], RPC)).result,
        Err(Error::Size)
    );
    assert!(s.run(130 * MS, p.reply(&ack, &ack, RPC)).result.is_err());
    assert_eq!(
        s.run(130 * MS, p.reply(&raw, &ack, RPC + 1)).result,
        Err(Error::Response)
    );
    assert_eq!(
        s.run(
            210 * MS,
            Event::Issue {
                request_id: "next",
                sequence: 1,
                deadline_ns: RPC
            }
        )
        .result,
        Err(Error::Pending)
    );
    assert_eq!(s.ok(211 * MS, p.reply(&raw, &ack, RPC)), Decision::Matched);
    assert_eq!(
        s.ok(212 * MS, p.reply(&raw, &ack, RPC)),
        Decision::Historical
    );
    assert_eq!(
        s.gw.rounds()[0].application.as_ref().unwrap().matched_ns,
        Some(211 * MS)
    );
    assert_eq!(s.gw.latest().unwrap().expires_ns, 420 * MS);
}

#[test]
fn issue_history_rejects_id_alias_reversal_and_wraparound() {
    for sequence in [MAX - 1, MAX, MAX + 1] {
        let mut s = running();
        let p = s.p.clone();
        if sequence == MAX + 1 {
            s.commit(110 * MS, Kind::Core);
            let o = s.run(
                110 * MS,
                Event::Issue {
                    request_id: "new",
                    sequence,
                    deadline_ns: RPC,
                },
            );
            assert_eq!(o.result, Err(Error::Conflict));
            continue;
        }
        let raw = s.issue(110 * MS, sequence, RPC);
        assert_eq!(
            s.ok(118 * MS, Event::Renew(p.call(&request(&raw), RPC))),
            Decision::Pending
        );
        let ack = s.apply(120 * MS, RPC);
        assert_eq!(s.ok(121 * MS, p.reply(&raw, &ack, RPC)), Decision::Matched);
        s.commit(210 * MS, Kind::Core);
        let id = format!("R{sequence}");
        for (request_id, seq) in [
            ("different", sequence),
            ("different", 0),
            (id.as_str(), sequence + 1),
        ] {
            let o = s.run(
                210 * MS,
                Event::Issue {
                    request_id,
                    sequence: seq,
                    deadline_ns: RPC,
                },
            );
            assert_eq!(o.result, Err(Error::Conflict));
        }
        assert_eq!(s.gw.rounds().len(), 1);
        assert_eq!(
            s.ok(211 * MS, Event::Renew(p.call(&request(&raw), RPC))),
            Decision::Ack {
                bytes: ack,
                replay: true,
                deadline_ns: RPC
            }
        );
    }
}

#[test]
fn exactly_one_positive_grpc_timeout_is_required_even_for_replay() {
    let mut s = running();
    let p = s.p.clone();
    let raw = s.issue(110 * MS, 0, RPC);
    for replay in [false, true] {
        let at = if replay { 130 * MS } else { 118 * MS };
        for values in [
            vec![],
            vec!["0n"],
            vec!["1s"],
            vec!["-5m"],
            vec!["0"],
            vec!["100000000m"],
            vec!["2m", "2m"],
        ] {
            let mut req = Request::new(raw.clone());
            for v in values {
                req.metadata_mut()
                    .append("grpc-timeout", v.parse().unwrap());
            }
            let o = s.run(at, Event::Renew(p.call(&req, RPC)));
            assert_eq!(o.result, Err(Error::Timeout));
            assert!(o.release.is_none() && o.stopped.is_none());
        }
        let mut bad = request(&raw);
        bad.metadata_mut()
            .insert("grpc-timeout", "99999999H".parse().unwrap());
        assert_eq!(
            s.run(at, Event::Renew(p.call(&bad, RPC))).result,
            Err(Error::Overflow)
        );
        assert_eq!(
            s.run(at, Event::Renew(p.call(&request(&raw), at))).result,
            Err(Error::Deadline)
        );
        if !replay {
            assert_eq!(
                s.ok(at, Event::Renew(p.call(&request(&raw), RPC))),
                Decision::Pending
            );
            s.apply(120 * MS, RPC);
        }
    }
}

#[test]
fn original_cutoff_for_late_arrival_and_late_ack_is_not_a_new_expiry() {
    for at in [180 * MS - 1, 180 * MS, 180 * MS + 1] {
        let mut s = running();
        let p = s.p.clone();
        let raw = s.issue(110 * MS, 0, 180 * MS);
        let o = s.run(at, Event::Renew(p.call(&request(&raw), RPC)));
        if at < 180 * MS {
            assert_eq!(o.result, Ok(Decision::Pending));
            s.apply(at, 180 * MS);
        } else {
            released(&o, Error::Deadline, at);
            assert_eq!(s.gw.latest().unwrap().head.revision, 41);
        }
        let mut s = running();
        let p = s.p.clone();
        let raw = s.issue(110 * MS, 0, 180 * MS);
        assert_eq!(
            s.ok(118 * MS, Event::Renew(p.call(&request(&raw), RPC))),
            Decision::Pending
        );
        let ack = s.apply(120 * MS, 180 * MS);
        let o = s.run(at, p.reply(&raw, &ack, 180 * MS));
        if at < 180 * MS {
            assert_eq!(o.result, Ok(Decision::Matched));
        } else {
            assert_eq!(o.result, Ok(Decision::Historical));
            released(&o, Error::Deadline, at);
            assert!(
                s.gw.rounds()[0]
                    .application
                    .as_ref()
                    .unwrap()
                    .matched_ns
                    .is_none()
            );
        }
        assert_eq!(s.gw.latest().unwrap().head.revision, 42);
        assert_eq!(s.gw.latest().unwrap().expires_ns, 420 * MS);
    }
}

#[test]
fn unanswered_applied_renewal_blocks_start_and_a_later_match_is_only_historical() {
    let mut s = Data::new().scenario();
    s.accept();
    let p = s.p.clone();
    let raw = s.issue(110 * MS, 0, 200 * MS);
    assert_eq!(
        s.ok(118 * MS, Event::Renew(p.call(&request(&raw), 200 * MS))),
        Decision::Pending
    );
    let ack = s.apply(120 * MS, 200 * MS);
    let press = s.receipt.plan.press.clone();
    assert_eq!(
        s.run(
            130 * MS,
            Event::Start {
                press: &press,
                ingress: 5
            }
        )
        .result,
        Err(Error::Pending)
    );
    assert_eq!(s.ok(200 * MS - 1, Event::CheckSchedule), Decision::Observed);
    let out = s.run(200 * MS, Event::CheckSchedule);
    assert_eq!(out.result, Err(Error::Deadline));
    assert!(out.release.is_none() && out.phase == Phase::NotStarted);
    let out = s.run(205 * MS, Event::Renew(p.call(&request(&raw), 385 * MS)));
    assert_eq!(
        out.result,
        Ok(Decision::Ack {
            bytes: ack.clone(),
            deadline_ns: 385 * MS,
            replay: true
        })
    );
    let out = s.run(206 * MS, p.reply(&raw, &ack, 385 * MS));
    assert_eq!(out.result, Ok(Decision::Historical));
    let app = s.gw.rounds()[0].application.as_ref().unwrap();
    assert!(app.matched_ns.is_none());
    assert_eq!(app.intakes.len(), 1);
    assert!(app.intakes[0].historical);
    assert_eq!(app.intakes[0].at_ns, 206 * MS);
    assert_eq!(app.lease.expires_ns, 420 * MS);
    assert!(
        s.run(
            207 * MS,
            Event::Start {
                press: &press,
                ingress: 5
            }
        )
        .result
        .is_err()
    );
}

#[test]
fn initial_submission_checks_timeout_identity_and_exact_original_before_receipt() {
    let mut s = Data::new().scenario();
    s.claim();
    let p = s.p.clone();
    let receipt = s.receipt.clone();
    let original = &receipt.plan.intent;
    let req = request(original);
    let mut alternate = Envelope::decode(original.as_slice()).unwrap();
    alternate.payload_utf8_json.push(b' ');
    alternate.payload_sha256 = sha256(&alternate.payload_utf8_json);
    let other = request(&alternate.encode_to_vec());
    let mut bad = p.clone();
    bad.c = Registry::default().peer(Role::Coordinator, "C");
    let no_timeout = Request::new(original.clone());
    for (call, reason) in [
        (bad.call(&req, RPC), Error::Principal),
        (p.call(&no_timeout, RPC), Error::Timeout),
        (p.call(&other, RPC), Error::Conflict),
        (p.call(&req, 5 * MS), Error::Deadline),
    ] {
        let out = s.run(
            5 * MS,
            Event::Submit {
                call,
                receipt: None,
            },
        );
        assert_eq!(out.result, Err(reason));
        assert!(out.release.is_none() && out.stopped.is_none());
        assert_eq!(out.phase, Phase::Claimed);
    }
    let mut short = request(original);
    short
        .metadata_mut()
        .insert("grpc-timeout", "5m".parse().unwrap());
    assert_eq!(
        s.ok(
            5 * MS,
            Event::Submit {
                call: p.call(&short, RPC),
                receipt: Some(&receipt)
            }
        ),
        Decision::Pending
    );
    s.c.status = Status::Accepted;
    let out = s.run(10 * MS, Event::Apply);
    assert_eq!(out.result, Err(Error::Deadline));
    assert!(out.release.is_none() && out.phase == Phase::NotStarted);
}
