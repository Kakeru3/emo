use super::*;

#[test]
fn strict_initial_stop_bound_and_original_hard_limit() {
    for r in [300 * MS - 1, 300 * MS, 300 * MS + 1] {
        let mut s = Data::new().scenario();
        s.submit();
        let o = s.run(r, Event::Apply);
        if r < 300 * MS {
            assert_eq!(o.result, Ok(Decision::Accepted));
            assert_eq!(s.gw.initial().unwrap().expires_ns, 600 * MS - 1);
            assert_eq!(s.gw.initial().unwrap().stop_ns, 600 * MS);
        } else {
            assert_eq!(o.result, Err(Error::Limit));
            assert_eq!(o.phase, Phase::NotStarted);
        }
    }
    for hard in [310 * MS - 1, 310 * MS, 310 * MS + 1] {
        for source in 0..3 {
            let mut d = Data::new();
            match source {
                0 => d.forecast.other_limit_ns = Some(hard),
                1 => {
                    d.forecast.intervals[0].end_ns = hard;
                    d.forecast.horizon_ns = hard;
                }
                _ => {
                    d.forecast.intervals[0].end_ns = hard;
                    d.forecast.intervals.push(Interval {
                        start_ns: hard,
                        end_ns: 5000 * MS,
                        upper_tick: 100,
                    });
                }
            }
            let mut s = d.scenario();
            assert_eq!(s.gw.hard_limit_ns(), hard);
            s.submit();
            let o = s.run(10 * MS, Event::Apply);
            if hard > 310 * MS {
                assert_eq!(o.result, Ok(Decision::Accepted));
                assert_eq!(s.gw.initial().unwrap().stop_ns, hard);
            } else {
                assert_eq!(o.result, Err(Error::Limit));
            }
        }
    }
}

#[test]
fn update_before_at_and_after_previous_expiry_or_rpc_cutoff() {
    for limit in [310 * MS, 220 * MS] {
        let deadline = if limit == 310 * MS { RPC } else { limit };
        for at in [limit - 1, limit, limit + 1] {
            let mut s = running();
            let bytes = s.issue(110 * MS, 0, deadline);
            let p = s.p.clone();
            assert_eq!(
                s.ok(118 * MS, Event::Renew(p.call(&request(&bytes), RPC))),
                Decision::Pending
            );
            let o = s.run(at, Event::Apply);
            if at < limit {
                assert!(matches!(o.result, Ok(Decision::Ack { replay: false, .. })));
                assert_eq!(s.gw.latest().unwrap().expires_ns, at + 300 * MS);
                assert_eq!(s.gw.latest().unwrap().stop_ns, 710 * MS);
            } else {
                let reason = if deadline == RPC {
                    Error::Expired
                } else {
                    Error::Deadline
                };
                assert_eq!(o.result, Err(reason));
                released(&o, reason, at);
                assert_eq!(s.gw.latest().unwrap().expires_ns, 310 * MS);
            }
        }
    }
}

#[test]
fn deadline_from_arrival_uses_shorter_timeout_and_duplicates_cannot_reset_it() {
    for at in [120 * MS - 1, 120 * MS, 120 * MS + 1] {
        let mut s = running();
        let p = s.p.clone();
        let bytes = s.issue(110 * MS, 0, 200 * MS);
        let mut req = request(&bytes);
        req.metadata_mut()
            .insert("grpc-timeout", "2m".parse().unwrap());
        assert_eq!(
            s.ok(118 * MS, Event::Renew(p.call(&req, RPC))),
            Decision::Pending
        );
        assert_eq!(
            s.ok(119 * MS, Event::Renew(p.call(&request(&bytes), RPC))),
            Decision::Pending
        );
        let o = s.run(at, Event::Apply);
        if at < 120 * MS {
            assert!(matches!(
                o.result,
                Ok(Decision::Ack {
                    deadline_ns: 120_000_000,
                    ..
                })
            ));
            assert_eq!(s.gw.latest().unwrap().arrived_ns, 118 * MS);
        } else {
            released(&o, Error::Deadline, at);
        }
    }
}

#[test]
fn accepted_renewal_never_extends_the_last_start_boundary() {
    for at in [310 * MS - 1, 310 * MS, 310 * MS + 1] {
        let mut s = Data::new().scenario();
        s.accept();
        let p = s.p.clone();
        let req = s.pending();
        let ack = s.apply(120 * MS, RPC);
        assert_eq!(s.ok(130 * MS, p.reply(&req, &ack, RPC)), Decision::Matched);
        assert_eq!(s.gw.latest().unwrap().expires_ns, 420 * MS);
        let o = s.run(
            at,
            Event::Start {
                press: &s.receipt.plan.press.clone(),
                ingress: 5,
            },
        );
        if at < 310 * MS {
            assert_eq!(o.result, Ok(Decision::Started));
            s.c.status = Status::Running;
            assert_eq!(s.local(310 * MS).phase, Phase::Running);
        } else {
            assert!(o.release.is_none());
            assert_eq!(o.phase, Phase::NotStarted);
            assert_eq!(o.result, Err(Error::Expired));
            assert!(s.gw.start().is_none());
        }
    }
}

#[test]
fn deterministic_schedule_cannot_burst_or_resume_a_missed_slot() {
    for at in [110 * MS - 1, 110 * MS, 210 * MS - 1, 210 * MS, 210 * MS + 1] {
        let mut s = running();
        s.commit(100 * MS, Kind::Core);
        let issue = || Event::Issue {
            request_id: "a",
            sequence: 0,
            deadline_ns: RPC,
        };
        let o = s.run(at, issue());
        if at < 110 * MS {
            assert_eq!(o.result, Err(Error::Phase));
            assert!(matches!(s.ok(110 * MS, issue()), Decision::Issued(_)));
        } else if at < 210 * MS {
            assert!(matches!(o.result, Ok(Decision::Issued(_))));
            assert_eq!(s.gw.rounds()[0].scheduled_ns, 110 * MS);
            assert_eq!(s.gw.rounds()[0].issued_ns, at);
            assert_eq!(s.run(at, issue()).result, Err(Error::Pending));
        } else {
            released(&o, Error::Schedule, at);
            assert!(s.run(at, issue()).result.is_err());
        }
    }
    let mut s = running();
    for at in [100, 120, 140, 160] {
        s.commit(at * MS, Kind::Core)
    }
    released(
        &s.run(210 * MS, Event::CheckSchedule),
        Error::Schedule,
        210 * MS,
    );
    assert_eq!(s.gw.rounds().len(), 0);
    let mut silent = running();
    assert_eq!(silent.local(310 * MS - 1).phase, Phase::Running);
    released(&silent.local(310 * MS), Error::Expired, 310 * MS);
}

#[test]
fn lag_unknown_and_cycle_limits_are_independent_of_silence() {
    for (cycles, lag, allowed) in [
        (Some(4), Some(2000), true),
        (Some(5), Some(1999), false),
        (Some(1), Some(2001), false),
        (None, Some(0), false),
        (Some(0), None, false),
    ] {
        let mut s = running();
        s.c.catchup_cycles = cycles;
        s.c.lag_ms = lag;
        let o = s.local(25 * MS);
        if allowed {
            assert_eq!(o.phase, Phase::Running)
        } else {
            released(&o, Error::Lag, 25 * MS)
        }
    }
    for (at, clock) in [
        (Some(20 * MS - 1), "mono"),
        (None, "mono"),
        (Some(20 * MS), "other"),
    ] {
        let mut s = running();
        s.c.domain = clock.into();
        s.c.now_ns = at;
        let o = s.gw.process(&s.c, None, Event::Watch);
        assert_eq!(o.phase, Phase::Unproved);
        assert_eq!(o.isolation, Some(Error::Clock));
        assert_eq!(o.stopped.unwrap().at_ns, None);
        assert!(o.release.is_none());
    }
}

#[test]
fn finite_world_table_enforces_all_intervals_not_just_the_last_sample() {
    for (upper, valid) in [
        (49, false),
        (50, true),
        (51, true),
        (99, true),
        (100, false),
        (101, false),
    ] {
        let mut d = Data::new();
        d.forecast.intervals[0].upper_tick = upper;
        assert_eq!(d.register().is_ok(), valid);
    }
    for (second, upper, valid) in [
        (100 * MS - 1, 51, false),
        (100 * MS + 1, 51, false),
        (100 * MS, 51, true),
        (100 * MS, 49, false),
        (100 * MS, MAX + 1, false),
    ] {
        let mut d = Data::new();
        d.forecast.intervals = vec![
            Interval {
                start_ns: 0,
                end_ns: 100 * MS,
                upper_tick: 50,
            },
            Interval {
                start_ns: second,
                end_ns: 5000 * MS,
                upper_tick: upper,
            },
        ];
        assert_eq!(d.register().is_ok(), valid);
    }
    for tick in [49, 50, 51, 99, 100, 101] {
        let mut d = Data::new();
        d.s.own.sync.as_mut().unwrap().tick = tick;
        let mut v = intent();
        v["clock"]["game_tick"] = json!(tick);
        d.s.plan.intent = encode(bytes(v));
        d.s.input = bytes(d.s.input_value());
        d.base.row.input_sha256 = sha256(&d.s.input);
        seal(&mut d.base);
        d.s.base = d.base.head.clone();
        d.markers();
        assert_eq!(d.register().is_ok(), (50..100).contains(&tick));
    }
}

#[test]
fn lower_bound_requires_a_received_monotone_sync_not_elapsed_time() {
    let changes: &[fn(&mut Sync)] = &[
        |g| g.login = "Other".into(),
        |g| g.domain = "Other".into(),
        |g| g.connection = "x".into(),
        |g| g.cursor.world_epoch = Some(1),
        |g| g.cursor.source_boot_id = "x".into(),
        |g| g.cursor.source_id = "x".into(),
        |g| g.cursor.source_seq = Some(15),
        |g| g.ingress = 7,
        |g| g.received_ns = 30 * MS + 1,
        |g| g.received_ns = 20 * MS - 1,
        |g| g.tick = 49,
        |g| g.tick = 50,
        |g| g.tick = 100,
        |g| g.world_ms = 321,
    ];
    for i in 0..=changes.len() {
        let mut s = running();
        s.c.reading.ingress = 6;
        let g = s.c.reading.sync.as_mut().unwrap();
        g.ingress = 6;
        g.cursor.source_seq = Some(16);
        g.tick = 51;
        g.world_ms = 323;
        g.received_ns = 30 * MS;
        if let Some(change) = changes.get(i) {
            change(g)
        }
        let o = s.local(30 * MS);
        if i == changes.len() {
            assert_eq!(o.phase, Phase::Running);
            assert_eq!(s.local(90 * MS).phase, Phase::Running);
        } else {
            assert_eq!(o.phase, Phase::Unproved);
            assert_eq!(o.isolation, Some(Error::Tick));
            assert!(o.release.is_none());
        }
    }
    let mut s = running();
    s.c.reading.sync = None;
    assert_eq!(s.local(30 * MS).isolation, Some(Error::Tick));
}

#[test]
fn shorter_constraint_is_sticky_and_must_leave_a_stop_tail() {
    let mut s = running();
    s.c.limit_ns = Some(310 * MS + 1);
    assert_eq!(s.local(30 * MS).phase, Phase::Running);
    assert_eq!(s.gw.stop_limit_ns(), Some(310 * MS + 1));
    s.c.limit_ns = None;
    assert_eq!(s.local(31 * MS).phase, Phase::Running);
    assert_eq!(s.gw.stop_limit_ns(), Some(310 * MS + 1));
    s.c.limit_ns = Some(310 * MS);
    let o = s.local(32 * MS);
    released(&o, Error::Limit, 32 * MS);
    assert_eq!(o.release.unwrap().until_ns, 310 * MS);
    let mut s = running();
    s.c.limit_ns = Some(32 * MS);
    assert_eq!(s.local(32 * MS).phase, Phase::Unproved);
}

#[test]
fn selection_origin_and_arithmetic_are_checked_at_u64_limits() {
    for offset in [4000 * MS - 1, 4000 * MS, 4000 * MS + 1] {
        let mut d = Data::new();
        let p = u64::MAX - offset;
        d.s.chosen_ns = p;
        d.base.row.selected_ns = p;
        seal(&mut d.base);
        d.s.base = d.base.head.clone();
        d.markers();
        d.forecast.intervals = vec![Interval {
            start_ns: p,
            end_ns: u64::MAX,
            upper_tick: 99,
        }];
        d.forecast.horizon_ns = u64::MAX;
        let result = d.register();
        if offset < 4000 * MS {
            assert_eq!(result.err(), Some(Error::Overflow));
        } else {
            assert_eq!(result.unwrap().hard_limit_ns(), p + 4000 * MS);
        }
    }
    let mut d = Data::new();
    d.s.ttl_ms = 4001;
    assert_eq!(d.register().err(), Some(Error::Limit));
    // The claim starts later than selection. A caller cannot move the TTL.
    let mut s = Data::new().scenario();
    s.commit_outbox();
    let mut claim = s.claim.clone();
    claim.at_ns = 3750 * MS;
    claim.deadline_ns = 4200 * MS;
    let p = s.p.clone();
    assert_eq!(s.ok(claim.at_ns, Event::Claim(&claim)), Decision::Claimed);
    let mut r = s.receipt.clone();
    r.claim = claim;
    r.saved_ns = Some(3760 * MS);
    let req = request(&r.plan.intent);
    assert_eq!(
        s.ok(
            3760 * MS,
            Event::Submit {
                call: p.call(&req, 4200 * MS),
                receipt: Some(&r)
            }
        ),
        Decision::Pending
    );
    s.c.status = Status::Accepted;
    assert_eq!(s.run(3770 * MS, Event::Apply).result, Err(Error::Limit));
}
