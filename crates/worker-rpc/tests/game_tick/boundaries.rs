use super::*;

fn terms(n: u64, x: u64, ttl: u64) -> Value {
    let mut p = payload();
    p["not_before_game_tick"] = json!(n);
    p["expires_game_tick"] = json!(x);
    p["command_ttl_ms"] = json!(ttl);
    p
}

#[test]
fn not_before_cannot_be_repaired_by_a_later_receipt() {
    let mut r = selected(terms(400, 481, 4000));
    let early = r.check(P, Some(END)).unwrap();
    assert_eq!(early.evidence().point, Timing::BelowNotBefore);
    assert_eq!(
        early.evidence().span.unwrap().timing,
        Timing::BelowNotBefore
    );
    r.next();
    let current = r.check(20_950 * MS, None).unwrap();
    assert_eq!(current.evidence().point, Timing::Within);
    let finish = r.finish(20_950 * MS, &early).unwrap();
    assert_eq!(finish.timing, Completion::Unproved(Timing::BelowNotBefore));
    assert_eq!(
        r.finish(20_950 * MS, &current).unwrap().timing,
        Completion::TimeWithin
    );
}

#[test]
fn first_tick_limit_and_safe_integer_extremes() {
    for (x, limit, point) in [
        (1, 0, Timing::TickExpired),
        (401, P, Timing::TickExpired),
        (402, P + 50 * MS, Timing::Within),
        (407, P + 300 * MS, Timing::Within),
        (4800, MAX_DURATION - 50 * MS, Timing::Within),
        (4801, MAX_DURATION, Timing::Within),
        (MAX, MAX_DURATION, Timing::Within),
    ] {
        let mut r = selected(terms(0, x, 4000));
        let now = r.check(P, Some(limit)).unwrap();
        let e = now.evidence();
        assert_eq!(e.point, point);
        assert_eq!(e.deadlines.tick_end_ns, L + limit);
        assert_eq!(e.deadlines.bound_ns, L + limit.min(END));
        if x == 402 || x == 407 {
            assert_eq!(
                e.span,
                Some(Span {
                    end_ns: L + limit,
                    last_upper: Some(x - 1),
                    timing: Timing::Within
                })
            );
            let long = r
                .check(P, Some(limit + 1))
                .unwrap()
                .evidence()
                .span
                .unwrap();
            assert_eq!(
                (long.last_upper, long.timing),
                (Some(x), Timing::EndBeyondBound)
            );
            assert_eq!(
                r.check(limit - 1, None).unwrap().evidence().point,
                Timing::Within
            );
            for offset in [limit, limit + 1] {
                assert_eq!(
                    r.check(offset, None).unwrap().evidence().point,
                    Timing::TickExpired
                );
            }
        }
    }
}

#[test]
fn invalid_ttl_lease_and_tick_range_cannot_be_bound() {
    for (field, value, why) in [
        ("command_ttl_ms", 0, Rejection::Envelope),
        ("command_ttl_ms", 4001, Rejection::Terms),
        ("lease_duration_ms", 299, Rejection::Terms),
        ("lease_duration_ms", 301, Rejection::Terms),
        ("expires_game_tick", 399, Rejection::Terms),
        ("expires_game_tick", 398, Rejection::Terms),
        ("expires_game_tick", MAX + 1, Rejection::Envelope),
    ] {
        let mut p = payload();
        p[field] = json!(value);
        let mut r = fresh();
        r.initial();
        assert_eq!(r.bind(wire(p)), Err(Error::Rejected(why)));
    }
}

#[test]
fn ttl_is_shortest_and_half_open_even_after_reread() {
    for ttl in [1, 4000] {
        let mut r = selected(terms(399, MAX, ttl));
        let end = P + ttl * MS;
        let first = r.check(P, Some(end)).unwrap();
        let e = first.evidence();
        assert_eq!(e.deadlines.bound_ns, L + end);
        assert_eq!(e.deadlines.tick_end_ns, L + MAX_DURATION);
        assert_eq!(e.span.unwrap().timing, Timing::Within);
        assert_eq!(
            r.check(P, Some(end + 1))
                .unwrap()
                .evidence()
                .span
                .unwrap()
                .timing,
            Timing::EndBeyondBound
        );
        assert_eq!(
            r.check(end - 1, None).unwrap().evidence().point,
            Timing::Within
        );
        r.session.bind(&r.host, contracts(), &r.saved).unwrap();
        for offset in [end, end + 1] {
            let after = r.check(offset, None).unwrap();
            assert_eq!(after.evidence().point, Timing::DeadlineReached);
            assert_eq!(after.evidence().deadlines, e.deadlines);
        }
    }
}

#[test]
fn horizon_as_the_only_external_limit_excludes_the_last_instant() {
    let end = P + 17;
    let mut r = start(Precision::Nanosecond, end);
    r.initial();
    r.bind(wire(terms(399, MAX, 4000))).unwrap();
    let first = r.check(P, Some(end)).unwrap();
    let e = first.evidence();
    assert_eq!(
        (
            e.deadlines.horizon_ns,
            e.deadlines.tick_end_ns,
            e.deadlines.bound_ns
        ),
        (L + end, L + end, L + end)
    );
    assert_eq!(
        e.span,
        Some(Span {
            end_ns: L + end,
            last_upper: Some(401),
            timing: Timing::Within
        })
    );
    let crossed = r.check(P, Some(end + 1)).unwrap().evidence().span.unwrap();
    assert_eq!(
        (crossed.last_upper, crossed.timing),
        (None, Timing::EndBeyondBound)
    );
    assert_eq!(
        r.check(end - 1, Some(end)).unwrap().evidence().point,
        Timing::Within
    );
    assert_eq!(
        r.finish(end, &first).unwrap_err(),
        Error::Lost(Loss::Horizon)
    );
    assert_eq!(
        r.check(end + 1, None).unwrap_err(),
        Error::Lost(Loss::Horizon)
    );
}

#[test]
fn external_limits_only_shorten_and_zero_length_never_passes() {
    let mut r = fresh();
    r.session.constrain(&r.host, L + P + 200).unwrap();
    r.initial();
    r.bind(wire(payload())).unwrap();
    let first = r.check(P, Some(P + 200)).unwrap();
    assert_eq!(first.evidence().deadlines.bound_ns, L + P + 200);
    r.session.constrain(&r.host, L + P + 100).unwrap();
    r.session.constrain(&r.host, u64::MAX).unwrap();
    r.session.bind(&r.host, contracts(), &r.saved).unwrap();
    for (end, timing) in [
        (0, Timing::EndNotFuture),
        (P - 1, Timing::EndNotFuture),
        (P, Timing::EndNotFuture),
        (P + 99, Timing::Within),
        (P + 100, Timing::Within),
        (P + 101, Timing::EndBeyondBound),
    ] {
        let result = r.check(P, Some(end)).unwrap();
        let e = result.evidence();
        assert_eq!(
            (e.deadlines.other_ns, e.deadlines.bound_ns),
            (Some(L + P + 100), L + P + 100)
        );
        assert_eq!(e.point, Timing::Within);
        assert_eq!(e.span.unwrap().timing, timing);
    }
    assert_eq!(
        r.finish(P + 99, &first).unwrap().timing,
        Completion::TimeWithin
    );
    for offset in [P + 100, P + 101] {
        assert_eq!(
            r.finish(offset, &first).unwrap().timing,
            Completion::Unproved(Timing::DeadlineReached)
        );
    }
    let mut r = selected(payload());
    r.session.constrain(&r.host, 0).unwrap();
    assert_eq!(
        r.check(P, None).unwrap().evidence().point,
        Timing::DeadlineReached
    );
}

#[test]
fn floor_milliseconds_use_both_edges_and_the_selected_lower_for_ttl() {
    let mut r = start(Precision::FloorMillisecond, MAX_DURATION);
    r.initial();
    r.bind(wire(payload())).unwrap();
    let deadline = 20_020 * MS + 500_000;
    r.session.constrain(&r.host, L + deadline).unwrap();
    let first = r.check(P, Some(P + MS - 1)).unwrap();
    let e = first.evidence();
    assert_eq!(
        e.sample.at,
        InstantRange {
            low_ns: L + P,
            high_ns: L + P + MS - 1
        }
    );
    assert_eq!(e.deadlines.ttl_end_ns, L + END);
    assert_eq!(e.deadlines.bound_ns, L + deadline);
    assert_eq!(e.span.unwrap().timing, Timing::EndNotFuture);
    let before = r.check(20_019 * MS, Some(deadline)).unwrap();
    assert_eq!(before.evidence().point, Timing::Within);
    assert_eq!(before.evidence().span.unwrap().timing, Timing::Within);
    assert_eq!(before.evidence().sample.at.high_ns, L + 20_020 * MS - 1);
    let crossed = r.finish(20_020 * MS, &before).unwrap();
    assert_eq!(crossed.end.sample.at.low_ns, L + 20_020 * MS);
    assert_eq!(crossed.end.sample.at.high_ns, L + 20_021 * MS - 1);
    assert_eq!(
        crossed.timing,
        Completion::Unproved(Timing::DeadlineReached)
    );
    let mut short = start(Precision::FloorMillisecond, deadline);
    short.initial();
    short.bind(wire(payload())).unwrap();
    assert_eq!(
        short.check(20_020 * MS, None).unwrap_err(),
        Error::Lost(Loss::Horizon)
    );
}

#[test]
fn ttl_addition_overflow_is_rejected_even_when_the_horizon_would_be_earlier() {
    let start = u64::MAX - MAX_DURATION;
    let (reg, host, receiver, _) = Registration::prepare(Plan {
        before_spawn: Reading::Ns(start),
        guarantee_ns: u64::MAX,
        ..plan()
    })
    .unwrap();
    let mut session = reg.activate(&host, &launch()).unwrap();
    let fixture = fresh();
    let at = Reading::Ns(u64::MAX - MS);
    for (i, packet) in [
        login(),
        state(),
        Packet::TickingStep(0),
        individual(398),
        period(399),
        Packet::Other,
    ]
    .into_iter()
    .enumerate()
    {
        let n = i as u64 + 1;
        let receipt = Receipt {
            seq: n,
            index: n,
            batch: 1,
            at,
            ..fixture.row(0, packet)
        };
        session.receive(&receiver, &receipt).unwrap();
    }
    let saved = wire(payload());
    let choice = Choice {
        at,
        ..fixture.choice(&saved)
    };
    let boundary = Boundary {
        at,
        cut: choice.cut,
        ..fixture.current(0)
    };
    session.select(&host, &boundary, &choice).unwrap();
    assert_eq!(
        session.bind(&host, contracts(), &saved),
        Err(Error::Rejected(Rejection::Overflow))
    );
}

// R1 の逆行反例。T とその 1 ms 前はどちらも U=27 で、tick 期限の X は 1550 ms。
// TTL だけが最短のときに本人の現在時刻を巻き戻せないことを検査する。
const SELECTED: u64 = 1_051 * MS;
const T: u64 = 1_301 * MS;
const REGRESSION: Error = Error::Lost(Loss::Regression);

fn before_binding(precision: Precision) -> Run {
    let mut r = start(precision, MAX_DURATION);
    r.ready(0);
    r.push(900 * MS, individual(19)).unwrap();
    r.push(950 * MS, period(19)).unwrap();
    r.push(950 * MS, Packet::Other).unwrap();
    let mut p = terms(19, 32, 250);
    p["clock"]["game_tick"] = json!(19);
    p["clock"]["world_sim_time_ms"] = json!(950);
    r.saved = wire(p);
    let choice = Choice {
        at: r.at(SELECTED),
        cut: Cut {
            received: 6,
            processed: 6,
            login_seq: Some(1),
            carrier: Some(Carrier {
                seq: 5,
                game_time: 19,
            }),
        },
        world_sim_time_ms: 950,
        ..r.choice(&r.saved)
    };
    r.session
        .select(&r.host, &r.current(SELECTED), &choice)
        .unwrap();
    r
}

#[test]
fn pending_original_at_ttl_then_binding_does_not_reopen_the_past() {
    let mut r = before_binding(Precision::Nanosecond);
    assert_eq!(
        r.check(T, None).unwrap_err(),
        Error::Pending(Need::Original)
    );
    r.session.bind(&r.host, contracts(), &r.saved).unwrap();
    assert_eq!(r.check(T - MS, None).unwrap_err(), REGRESSION);
    assert_eq!(r.check(T + MS, None).unwrap_err(), REGRESSION);
}

#[test]
fn rejected_presentation_at_ttl_then_earlier_finish_loses_the_stream() {
    let mut r = before_binding(Precision::FloorMillisecond);
    r.session.bind(&r.host, contracts(), &r.saved).unwrap();
    let entry = r.check(SELECTED, None).unwrap();
    let rejected = r.session.check(
        &r.host,
        &r.current(T),
        Request {
            issuer: &r.issuer,
            scope: &r.current_launch.actual,
            bytes: b"other",
        },
        None,
    );
    assert_eq!(rejected.unwrap_err(), Error::Rejected(Rejection::Original));
    assert_eq!(r.finish(T - MS, &entry).unwrap_err(), REGRESSION);
    assert_eq!(r.finish(T + MS, &entry).unwrap_err(), REGRESSION);
}

#[test]
fn repeated_selection_at_ttl_then_earlier_receipt_loses_the_stream() {
    let mut r = before_binding(Precision::Nanosecond);
    r.session.bind(&r.host, contracts(), &r.saved).unwrap();
    let selected = r.session.selection().unwrap().clone();
    let duplicate = r.session.select(&r.host, &r.current(T), &selected.choice);
    assert_eq!(duplicate, Err(Error::Rejected(Rejection::AlreadySelected)));
    assert_eq!(r.push(T - 1, Packet::Other), Err(REGRESSION));
    assert_eq!(r.push(T + 1, Packet::Other), Err(REGRESSION));
    assert_eq!(r.session.selection(), Some(&selected));
}

#[test]
fn observing_the_same_time_is_valid_and_the_ttl_does_not_move() {
    for precision in [Precision::Nanosecond, Precision::FloorMillisecond] {
        let mut r = before_binding(precision);
        let anchor = r.session.selection().unwrap().clone();
        assert_eq!(
            r.check(T - MS, None).unwrap_err(),
            Error::Pending(Need::Original)
        );
        r.session.bind(&r.host, contracts(), &r.saved).unwrap();
        // 保証表の照会、将来の h と追加期限には現在の読取がない。
        assert_eq!(r.session.forecast().unwrap().upper(L + END), Some(481));
        r.session.constrain(&r.host, L + END).unwrap();
        let entry = r.check(T - MS, Some(T)).unwrap();
        let e = entry.evidence();
        assert_eq!(e.point, Timing::Within);
        assert_eq!(e.span.unwrap().timing, Timing::Within);
        assert_eq!(e.sample.upper, 27);
        assert_eq!(e.deadlines.ttl_end_ns, L + T);
        assert_eq!(e.deadlines.tick_end_ns, L + 1550 * MS);
        assert_eq!(e.deadlines.bound_ns, L + T);
        assert_eq!(
            r.finish(T - MS, &entry).unwrap().timing,
            Completion::TimeWithin
        );
        let duplicate = r.session.select(&r.host, &r.current(T), &anchor.choice);
        assert_eq!(duplicate, Err(Error::Rejected(Rejection::AlreadySelected)));
        let expired = r.finish(T, &entry).unwrap();
        assert_eq!(expired.end.sample.upper, 27);
        assert_eq!(
            expired.timing,
            Completion::Unproved(Timing::DeadlineReached)
        );
        assert_eq!(expired.end.deadlines, e.deadlines);
        assert_eq!(expired.end.sample.cut, e.sample.cut);
        assert_eq!(expired.end.sample.periodic, e.sample.periodic);
        assert_eq!(r.session.selection(), Some(&anchor));
    }
}

#[test]
fn pending_initial_traffic_and_a_rejected_first_choice_still_record_local_time() {
    let mut r = fresh();
    assert_eq!(r.sample(P), Err(Error::Pending(Need::Login)));
    assert_eq!(r.push(P - 1, login()), Err(REGRESSION));
    assert_eq!(r.push(P + 1, login()), Err(REGRESSION));

    let mut r = fresh();
    r.initial();
    let invalid = Choice {
        revision: MAX + 1,
        ..r.choice(&wire(payload()))
    };
    assert_eq!(
        r.session.select(&r.host, &r.current(P), &invalid),
        Err(Error::Rejected(Rejection::Choice))
    );
    assert!(r.session.selection().is_none());
    assert_eq!(r.sample(P - 1), Err(REGRESSION));
    assert_eq!(r.sample(P + 1), Err(REGRESSION));
}
