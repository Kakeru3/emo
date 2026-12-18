use super::*;

#[test]
fn not_before_and_short_tick_window_prevent_initial_use() {
    let mut c = Case::normal();
    let mut p = payload();
    p["not_before_game_tick"] = json!(400);
    c.selection.not_before = 400;
    c.replace_intent(envelope(p.to_string().into_bytes()));
    assert_eq!(c.choose().err(), Some(b::Fault::Gateway(Error::Tick)));
    let mut d = committed(Case::new(P, 407));
    d.pending();
    let r = d.send(P + 12 * MS, Event::Apply);
    assert_eq!(
        r.time.unwrap().evidence().deadlines.tick_end_ns,
        L + 20_300 * MS
    );
    assert_eq!(r.outcome.result, Err(Error::Limit));
    assert!(d.owner.gateway().initial().is_none());
    assert_eq!(r.outcome.phase, Phase::NotStarted);
}

#[test]
fn initial_and_renewal_expiry_must_be_strictly_before_tick_cutoff() {
    for (x, limit) in [(408, L + 20_350 * MS), (410, L + 20_450 * MS)] {
        let edge = limit - 300 * MS;
        for applied in [edge - 1, edge, edge + 1] {
            let mut d = committed(Case::new(P, x));
            d.pending();
            if x == 410 {
                d.accept();
                d.start();
                d.arrive(1, 180);
            }
            let old = d.owner.gateway().latest().cloned();
            let r = d.send(applied, Event::Apply);
            let a = r.time.unwrap();
            assert_eq!(a.evidence().deadlines.tick_end_ns, limit);
            assert_eq!(a.evidence().span.unwrap().timing, t::Timing::Within);
            if applied < edge {
                let new = d.owner.gateway().latest().unwrap();
                assert_eq!(
                    (new.applied_ns, new.expires_ns, new.stop_ns),
                    (applied, limit - 1, limit)
                );
                let expected = if x == 408 {
                    Decision::Accepted
                } else {
                    Decision::Ack {
                        bytes: ack(1),
                        deadline_ns: P + 292 * MS,
                        replay: false,
                    }
                };
                assert_eq!(r.outcome.result, Ok(expected));
            } else {
                assert_eq!(r.outcome.result, Err(Error::Limit));
                assert_eq!(d.owner.gateway().latest(), old.as_ref());
                assert!(
                    d.owner
                        .gateway()
                        .rounds()
                        .iter()
                        .all(|r| r.application.is_none())
                );
                assert_eq!(r.outcome.release.is_some(), x == 410);
            }
            println!(
                "x={x} tick_end_ns={limit} application_ns={applied} result={:?}",
                r.outcome.result
            );
        }
    }
}

#[test]
fn previous_expiry_and_original_rpc_are_separate_open_bounds() {
    for (timeout, edge, reason) in [
        (250, P + 312 * MS, Error::Expired),
        (180, P + 292 * MS, Error::Deadline),
    ] {
        for at in [edge - 1, edge, edge + 1] {
            let mut d = running(true);
            d.arrive(1, timeout);
            let g = d.owner.gateway();
            let round = &g.rounds()[0];
            assert_eq!(round.deadline_ns, P + (112 + timeout) * MS);
            assert_eq!(
                round.arrival.as_ref().unwrap().deadline_ns,
                round.deadline_ns
            );
            let r = d.send(at, Event::Apply);
            if at < edge {
                assert!(matches!(success(r), Decision::Ack { replay: false, .. }));
                assert_eq!(
                    d.owner.gateway().latest().unwrap().expires_ns,
                    at + 300 * MS
                );
            } else {
                assert_eq!(r.outcome.result, Err(reason));
                assert_eq!(r.outcome.release.unwrap().at_ns, at);
                assert_eq!(d.owner.gateway().latest().unwrap().expires_ns, P + 312 * MS);
                assert!(d.owner.gateway().rounds()[0].application.is_none());
            }
        }
    }
}

#[test]
fn last_included_nanosecond_and_actual_finish_at_each_shortest_bound() {
    for kind in ["tick", "ttl", "horizon", "additional"] {
        let mut c = Case::new(P, if kind == "tick" { 481 } else { 999 });
        let limit = match kind {
            "tick" => B,
            "ttl" => P + 4000 * MS,
            "horizon" => {
                c.boot.guarantee_ns = P + 731 * MS + 321;
                c.boot.guarantee_ns
            }
            _ => {
                c.limit = Some(P + 800 * MS);
                P + 800 * MS
            }
        };
        let mut d = committed(c);
        assert_eq!(d.owner.gateway().hard_limit_ns(), limit);
        let before = d.watch(limit - 1, true);
        let entry = before.time.unwrap();
        let evidence = entry.evidence();
        assert_eq!(evidence.point, t::Timing::Within);
        assert_eq!(evidence.span.unwrap().timing, t::Timing::Within);
        assert_eq!(evidence.span.unwrap().end_ns, limit);
        assert_eq!(evidence.deadlines.bound_ns, limit);
        for z in [limit - 1, limit, limit + 1] {
            let cut = boundary(z, &d.reading);
            let (watch, finished) = d.owner.finish(frame(&cut, d.current(z)), None, &entry);
            assert!(watch.outcome.release.is_none());
            if z < limit {
                assert_eq!(finished.unwrap().timing, t::Completion::TimeWithin);
            } else if kind == "horizon" {
                assert_eq!(
                    finished.unwrap_err(),
                    b::Fault::Tick(t::Error::Lost(t::Loss::Horizon))
                );
            } else {
                let why = if kind == "tick" {
                    t::Timing::TickExpired
                } else {
                    t::Timing::DeadlineReached
                };
                assert_eq!(finished.unwrap().timing, t::Completion::Unproved(why));
                assert_eq!(watch.outcome.phase, Phase::NotStarted);
            }
        }
    }
}

#[test]
fn shortening_to_the_current_expiry_stops_now_and_cannot_be_retracted() {
    let end = P + 312 * MS;
    for first in [end - 1, end, end + 1] {
        let mut d = running(true);
        let now = P + 42 * MS;
        let mut current = d.current(now);
        current.limit_ns = Some(end);
        current.opportunity = false;
        let r = d.decide(now, current, None, Event::Watch);
        assert_eq!(r.outcome.phase, Phase::Waiting);
        assert_eq!(
            r.outcome.stopped,
            Some(Stop {
                reason: Error::Limit,
                at_ns: Some(now)
            })
        );
        assert_eq!(r.time.unwrap().evidence().deadlines.other_ns, Some(end));
        assert_eq!(d.owner.gateway().initial().unwrap().stop_ns, P + 608 * MS);
        assert_eq!(d.owner.gateway().stop_limit_ns(), Some(end));
        let r = d.watch(first, true);
        assert_eq!(r.time.unwrap().evidence().deadlines.bound_ns, end);
        assert_eq!(r.outcome.release.is_some(), first < end);
        assert!(d.watch(first, true).outcome.release.is_none());
        assert!(d.send(first, Event::Apply).outcome.result.is_err());
    }
}

#[test]
fn scheduler_lag_and_catch_up_checks_are_not_silent_expiry() {
    for late in [false, true] {
        let mut d = running(true);
        let now = P + 212 * MS - u64::from(!late);
        let r = d.send(now, Event::CheckSchedule);
        if late {
            assert_eq!(r.outcome.result, Err(Error::Schedule));
            assert_eq!(r.outcome.release.unwrap().at_ns, now);
        } else {
            assert_eq!(success(r), Decision::Observed);
        }
    }
    for (cycles, lag) in [(4, 2000), (5, 2000), (4, 2001)] {
        let mut d = running(true);
        let at = P + 50 * MS;
        let mut c = d.current(at);
        c.catchup_cycles = Some(cycles);
        c.lag_ms = Some(lag);
        let r = d.decide(at, c, None, Event::Watch);
        assert_eq!(r.outcome.release.is_some(), cycles > 4 || lag > 2000);
    }
}

#[test]
fn start_cannot_spend_the_first_expiry_instant() {
    let expiry = P + 312 * MS;
    for now in [expiry - 1, expiry, expiry + 1] {
        let mut d = committed(Case::normal());
        d.pending();
        d.accept();
        let press = d.head().row.outbox.unwrap().press;
        let r = d.send(
            now,
            Event::Start {
                press: &press,
                ingress: 8,
            },
        );
        if now < expiry {
            assert_eq!(success(r), Decision::Started);
        } else {
            assert_eq!(r.outcome.result, Err(Error::Expired));
            assert_eq!(r.outcome.phase, Phase::NotStarted);
            assert!(r.outcome.release.is_none());
            assert!(d.owner.gateway().start().is_none());
        }
    }
}
