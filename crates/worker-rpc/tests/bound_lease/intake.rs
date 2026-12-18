use super::*;
use b::Fault;

fn lost(reason: t::Loss) -> Fault {
    Fault::Tick(t::Error::Lost(reason))
}

#[test]
fn clock_mapping_scope_and_launch_are_independent() {
    for change in 0..12 {
        let mut r = registration();
        match change {
            0 => r.binding.scope.branch_id = "branch-B".into(),
            1 => r.binding.run = "run-7".into(),
            2 => r.binding.body = "body-B".into(),
            3 => r.binding.receiver = "other".into(),
            4 => r.binding.login = "old".into(),
            5 => r.binding.connection = "other".into(),
            6 => r.binding.gateway_boot = "next".into(),
            7 => r.binding.world.world_boot_id = "other".into(),
            8 => r.binding.world.world_epoch = None,
            9 => r.binding.fence.writer_epoch = None,
            10 => r.binding.fence.embodiment_epoch = Some(23),
            _ => r.binding.fence.goal_epoch = Some(34),
        }
        assert_eq!(r.prepare(plan()).err(), Some(Fault::Identity));
    }
    let mut r = registration();
    r.clock_id = "monotonic-B".into();
    assert_eq!(r.prepare(plan()).err(), Some(Fault::Clock));
    let mut r = registration();
    r.clock.time_namespace = "different".into();
    assert_eq!(r.prepare(plan()).err(), Some(Fault::Clock));
    let mut r = registration();
    let mut p = plan();
    r.clock.precision = t::Precision::FloorMillisecond;
    p.expected.domain = r.clock.clone();
    p.before_spawn = t::Reading::FloorMs(L / MS);
    assert_eq!(r.prepare(p).err(), Some(Fault::Clock));
    let mut l = launch();
    l.actual.process_start += 1;
    assert_eq!(
        registration().prepare(plan()).unwrap().activate(&l).err(),
        Some(lost(t::Loss::Scope))
    );
    let mut p = plan();
    p.profile.initial_age = 1;
    assert_eq!(
        registration().prepare(p).err(),
        Some(lost(t::Loss::Profile))
    );
    let mut p = plan();
    p.before_spawn = t::Reading::Ns(u64::MAX);
    assert_eq!(
        registration().prepare(p).err(),
        Some(lost(t::Loss::Overflow))
    );
}

#[test]
fn individual_is_never_the_periodic_carrier() {
    let mut receiver = registration()
        .prepare(plan())
        .unwrap()
        .activate(&launch())
        .unwrap();
    let rows = initial();
    for row in &rows[..4] {
        receiver.receive(row).unwrap();
    }
    let mut at = boundary(I, &reading(4));
    at.cut.carrier = Some(t::Carrier {
        seq: 4,
        game_time: 398,
    });
    assert_eq!(
        receiver.sample(&at).err(),
        Some(Fault::Tick(t::Error::Pending(t::Need::Periodic)))
    );
    for row in &rows[4..] {
        receiver.receive(row).unwrap();
    }
    assert_eq!(
        receiver
            .sample(&boundary(J, &reading(6)))
            .unwrap()
            .periodic
            .seq,
        5
    );
    for bad in 0..4 {
        let mut receiver = registration()
            .prepare(plan())
            .unwrap()
            .activate(&launch())
            .unwrap();
        let mut rows = initial();
        match bad {
            0 => rows[4].cursor = None,
            1 => rows[4].cursor.as_mut().unwrap().source_boot_id = "foreign".into(),
            2 => rows[4].cursor.as_mut().unwrap().world_epoch = Some(7),
            _ => rows[3].cursor = Some(cursor(true, 50)),
        }
        assert_eq!(
            rows.iter().try_for_each(|row| receiver.receive(row)),
            Err(Fault::Cursor)
        );
        assert_eq!(
            receiver.sample(&boundary(J, &reading(6))).err(),
            Some(Fault::Cursor)
        );
    }
}

#[test]
fn loss_of_trusted_boundary_is_irreversible_and_never_releases() {
    let at = P + 33 * MS;
    for kind in 0..18 {
        let mut d = running(true);
        let mut cut = boundary(at, &d.reading);
        let mut current = d.current(at);
        let mut loss = None;
        match kind {
            0 => cut.current.controls.commands = t::Proof::Changed,
            1 => cut.current.controls.ticker = t::Proof::Missing,
            2 => cut.current.actual.ecs_generation += 1,
            3 => cut.current.actual.pid += 1,
            4 => cut.current.actual.domain.time_namespace = "other".into(),
            5 => cut.exclusive = false,
            6 => cut.cut.processed -= 1,
            7 => cut.cut.received += 1,
            8 => cut.cut.carrier.as_mut().unwrap().seq = 10,
            9 => cut.cut.login_seq = Some(2),
            10 => cut.at = t::Reading::FloorMs(at / MS),
            11 => current.now_ns = None,
            12 => current.domain = "monotonic-B".into(),
            13 => current.now_ns = Some(at + 1),
            14 => loss = Some(t::Loss::Disconnected),
            15 => loss = Some(t::Loss::Reconnected),
            16 => loss = Some(t::Loss::Died),
            _ => current.reading.signal = Signal::OtherSample,
        }
        let mut f = frame(&cut, current);
        f.loss = loss;
        let r = d.owner.process(f, None, Event::Watch);
        let fault = r.time.unwrap_err();
        assert_eq!(r.outcome.phase, Phase::Unproved);
        assert!(r.outcome.release.is_none());
        if matches!(kind, 4 | 10..=13) {
            assert_eq!(r.outcome.stopped.unwrap().at_ns, None);
        }
        assert_eq!(d.owner.fault(), Some(fault));
        let next = d.watch(at + 1, true);
        assert_eq!(next.time.err(), Some(fault));
        assert!(next.outcome.release.is_none());
        assert_eq!(next.outcome.phase, Phase::Unproved);
    }
}

#[test]
fn periodic_earliest_time_is_checked_at_the_receipt_even_when_followed_by_other() {
    let mut d = nine();
    let latest = d.owner.gateway().latest().unwrap().clone();
    let r = d.ingest(NEXT, &ticks(NEXT - 1), Event::Watch);
    assert_eq!(r.time.err(), Some(lost(t::Loss::EarlyPeriodic)));
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert!(r.outcome.release.is_none());
    assert_eq!(d.owner.reading().ingress, 10);
    assert_eq!(d.owner.gateway().latest(), Some(&latest));
    assert_eq!(d.replay(1, NEXT).outcome.result, Err(Error::Authority));
    assert!(d.send(NEXT + MS, Event::Apply).outcome.result.is_err());
    assert_eq!(d.owner.gateway().latest(), Some(&latest));
    println!(
        "early periodic received_ns={} decision_ns={} reason={:?} phase={:?} releases=0",
        NEXT - 1,
        NEXT,
        d.owner.fault(),
        r.outcome.phase
    );
}

#[test]
fn all_periodic_and_other_fields_are_checked_before_any_decision() {
    for kind in 0..16 {
        let mut d = nine();
        let mut rows = ticks(NEXT);
        match kind {
            0 => rows[0].arrival.receipt.seq = 12,
            1 => rows[1].arrival.receipt.index = 3,
            2 => rows[0].arrival.cursor.as_mut().unwrap().source_seq = Some(51),
            3 => rows[0].reading.sync.as_mut().unwrap().cursor.source_seq = Some(59),
            4 => rows[1].reading.sync.as_mut().unwrap().ingress = 12,
            5 => rows[0].reading.sync.as_mut().unwrap().received_ns -= 1,
            6 => rows[0].reading.sync.as_mut().unwrap().tick -= 1,
            7 => rows[0].reading.sync.as_mut().unwrap().world_ms += 1,
            8 => rows[0].reading.signal = Signal::MainOn,
            9 => rows[1].arrival.cursor = Some(cursor(true, 61)),
            10 => rows[0].arrival.receipt.scope.receiver = "foreign".into(),
            11 => rows[1].reading.sync.as_mut().unwrap().connection = "other".into(),
            12 => rows[1].reading.sync.as_mut().unwrap().login = "other".into(),
            13 => rows[0].reading.facts.as_mut().unwrap().main_hand = false,
            14 => rows[0].reading.ingress = 10,
            _ => rows[1].arrival.receipt.at = t::Reading::FloorMs(NEXT / MS),
        }
        let r = d.ingest(NEXT, &rows, Event::Apply);
        assert!(r.time.is_err(), "{kind}");
        assert!(r.outcome.result.is_err());
        assert!(r.outcome.release.is_none());
        assert_eq!(r.outcome.phase, Phase::Unproved);
        assert_eq!(d.owner.gateway().rounds().len(), 9);
    }
    let mut d = nine();
    let r = d.ingest(NEXT, &ticks(NEXT)[1..], Event::Watch);
    assert_eq!(r.time.err(), Some(lost(t::Loss::Sequence)));
}

#[test]
fn receiver_clock_and_cut_survive_unrelated_rpc_rejection() {
    let mut d = running(true);
    let host = d.host.clone();
    let stranger = Registry::default().peer(Role::Coordinator, "writer");
    let request = rpc(b"foreign", 100);
    let mut call = host.call(&request, P + 201 * MS);
    call.from = &stranger;
    let at = P + 40 * MS;
    let r = d.ingest(
        at,
        &[other(&d.reading, at, Signal::OtherSample)],
        Event::Renew(call),
    );
    assert_eq!(r.outcome.result, Err(Error::Principal));
    assert_eq!(r.outcome.phase, Phase::Running);
    assert_eq!(r.time.unwrap().evidence().sample.checked_seq, 11);
    assert_eq!(d.watch(at, true).outcome.phase, Phase::Running);
    let r = d.watch(at - 1, true);
    assert_eq!(r.time.err(), Some(lost(t::Loss::Regression)));
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert_eq!(r.outcome.stopped.unwrap().at_ns, None);
    assert!(d.watch(at + 1, true).outcome.release.is_none());
}

#[test]
fn trusted_complete_batch_preserves_first_loss_and_on_off_order() {
    let t = P + 35 * MS;
    for kind in 0..4 {
        let mut d = running(false);
        let mut rows = [
            other(&reading(9), t, Signal::MainOn),
            other(&reading(10), t + 1, Signal::MainOff),
            other(&reading(11), t + 2, Signal::OtherSample),
        ];
        batch(&mut rows);
        match kind {
            1 => rows[0].reading.signal = Signal::CompetingUse,
            2 => rows[0].reading.binding.body = "elsewhere".into(),
            3 => rows[0].reading.facts.as_mut().unwrap().owner = "other".into(),
            _ => (),
        }
        let r = d.ingest(t + 3, &rows, Event::Watch);
        assert!(r.outcome.release.is_none());
        if kind == 0 {
            assert_eq!(r.outcome.phase, Phase::Ended);
            assert_eq!(r.outcome.stopped.unwrap().at_ns, Some(t + 1));
            let start = d.owner.gateway().start().unwrap();
            assert_eq!(
                (start.ingress, start.on, start.off),
                (9, Some(10), Some(11))
            );
        } else {
            assert_eq!(r.outcome.phase, Phase::Unproved);
            assert_ne!(r.outcome.stopped.unwrap().reason, Error::EndObserved);
        }
    }
}

#[test]
fn an_intake_cannot_conceal_an_opportunity_or_backdate_an_arrival() {
    let at = P + 48 * MS;
    for kind in 0..5 {
        let mut d = running(true);
        let mut rows = [
            other(&reading(10), at, Signal::OtherSample),
            other(&reading(11), at + 1, Signal::OtherSample),
        ];
        batch(&mut rows);
        let mut prior = earlier(&d.host, &rows[0], Status::Running);
        let mut current = d.host.current(at + 1, Status::Running, &rows[1].reading);
        match kind {
            0 => prior.current.opportunity = true,
            1 => prior.arrival.receipt.at = t::Reading::Ns(P + 29 * MS),
            2 => prior.current.now_ns = Some(at + 1),
            3 => current.reading.signal = Signal::MainOff,
            _ => prior.current.database = false,
        }
        let at_end = boundary(at + 1, &rows[1].reading);
        let mut f = frame(&at_end, current);
        f.earlier = vec![prior];
        f.last = Some(&rows[1]);
        let r = d.owner.process(f, None, Event::Watch);
        if kind == 4 {
            assert_eq!(r.outcome.release.unwrap().at_ns, at + 1);
            assert_eq!(
                r.outcome.stopped,
                Some(Stop {
                    reason: Error::Database,
                    at_ns: Some(at)
                })
            );
        } else {
            assert!(r.time.is_err());
            assert!(r.outcome.release.is_none());
        }
    }
}

#[test]
fn an_earlier_constraint_reaches_both_clocks_before_pending_application() {
    let mut d = running(true);
    d.arrive(1, 180);
    let at = P + 122 * MS;
    let mut rows = [
        other(&d.reading, at - 1, Signal::OtherSample),
        other(&reading(11), at, Signal::OtherSample),
    ];
    batch(&mut rows);
    let mut prior = earlier(&d.host, &rows[0], Status::Running);
    prior.current.limit_ns = Some(P + 422 * MS);
    let cut = boundary(at, &rows[1].reading);
    let mut f = frame(&cut, d.host.current(at, Status::Running, &rows[1].reading));
    f.earlier.push(prior);
    f.last = Some(&rows[1]);
    let r = d.owner.process(f, Some(&d.head()), Event::Apply);
    let limit = r.time.unwrap().evidence().deadlines.bound_ns;
    assert_eq!(limit, P + 422 * MS);
    assert_eq!(d.owner.gateway().hard_limit_ns(), limit);
    assert_eq!(r.outcome.result, Err(Error::Limit));
    let release = r.outcome.release.unwrap();
    assert_eq!((release.at_ns, release.until_ns), (at, limit));
    assert!(d.owner.gateway().rounds()[0].application.is_none());
}
