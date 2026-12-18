use super::*;

#[test]
fn individual_nineteen_and_period_nineteen_have_distinct_earliest_receipts() {
    let mut valid = fresh();
    valid.ready(0);
    valid.push(900 * MS, individual(19)).unwrap();
    assert_eq!(valid.sample(900 * MS), Err(Error::Pending(Need::Periodic)));
    valid.push(950 * MS, period(19)).unwrap();
    let sampled = valid.sample(950 * MS).unwrap();
    assert_eq!(
        sampled.periodic,
        Carrier {
            seq: 5,
            game_time: 19
        }
    );
    assert_eq!(sampled.upper, 20);

    let mut early = fresh();
    early.ready(0);
    assert_eq!(
        early.push(900 * MS - 1, individual(19)),
        Err(Error::Lost(Loss::EarlyIndividual))
    );
    let mut early = fresh();
    early.ready(0);
    early.push(900 * MS, individual(19)).unwrap();
    assert_eq!(
        early.push(950 * MS - 1, period(19)),
        Err(Error::Lost(Loss::EarlyPeriodic))
    );
    assert_eq!(
        early.sample(1000 * MS),
        Err(Error::Lost(Loss::EarlyPeriodic))
    );
    assert_eq!(
        early.push(1000 * MS, period(19)),
        Err(Error::Lost(Loss::EarlyPeriodic))
    );
}

#[test]
fn pending_notifications_and_period_interleaving_are_distinct() {
    let mut r = fresh();
    r.push(0, Packet::Other).unwrap();
    assert_eq!(r.sample(0), Err(Error::Pending(Need::Login)));
    r.push(0, login()).unwrap();
    r.push(950 * MS, period(19)).unwrap();
    assert_eq!(r.sample(950 * MS), Err(Error::Pending(Need::TickingState)));
    r.push(950 * MS, state()).unwrap();
    assert_eq!(r.sample(950 * MS), Err(Error::Pending(Need::TickingStep)));
    r.push(950 * MS, Packet::TickingStep(0)).unwrap();
    assert_eq!(r.sample(950 * MS), Err(Error::Pending(Need::Individual)));
    r.push(950 * MS, individual(19)).unwrap();
    assert_eq!(r.sample(950 * MS), Err(Error::Pending(Need::Periodic)));
    r.push(1950 * MS, period(39)).unwrap();
    assert_eq!(
        r.sample(1950 * MS).unwrap().periodic,
        Carrier {
            seq: 7,
            game_time: 39
        }
    );

    for at in 0..=2 {
        let mut r = start(Precision::FloorMillisecond, MAX_DURATION);
        r.push(0, login()).unwrap();
        let mut rows = vec![state(), Packet::TickingStep(0)];
        rows.insert(at, period(19));
        rows.push(individual(39));
        rows.push(period(39));
        for packet in rows {
            r.push(1950 * MS, packet).unwrap();
        }
        let s = r.sample(1950 * MS).unwrap();
        assert_eq!(
            s.periodic,
            Carrier {
                seq: 6,
                game_time: 39
            }
        );
        assert_eq!(s.received.high_ns, L + 1951 * MS - 1);
    }
}

#[test]
fn initial_zero_and_both_individual_period_offsets() {
    for (individual_g, period_g) in [(0, 19), (19, 39), (39, 39)] {
        let mut r = fresh();
        r.ready(0);
        r.push(
            if individual_g == 0 { 0 } else { 1950 * MS },
            individual(individual_g),
        )
        .unwrap();
        r.push(1950 * MS, period(period_g)).unwrap();
        assert_eq!(r.sample(1950 * MS).unwrap().periodic.game_time, period_g);
    }
    for (a, b, why) in [
        (individual(18), period(39), Loss::Gap),
        (individual(20), period(19), Loss::BackwardTime),
        (period(19), individual(40), Loss::Gap),
        (period(19), individual(18), Loss::BackwardTime),
    ] {
        let mut r = fresh();
        r.ready(0);
        r.push(2_000 * MS, a).unwrap();
        assert_eq!(r.push(2_000 * MS, b), Err(Error::Lost(why)));
    }
}

#[test]
fn adjacent_periods_are_exactly_twenty_even_across_the_individual() {
    for (g, why) in [
        (39, Loss::Gap),
        (58, Loss::Phase),
        (60, Loss::Gap),
        (79, Loss::Gap),
        (19, Loss::BackwardTime),
        (u64::MAX, Loss::GameTime),
    ] {
        let mut run = fresh();
        run.ready(0);
        run.push(1950 * MS, individual(39)).unwrap();
        run.push(1950 * MS, period(39)).unwrap();
        assert_eq!(run.push(5000 * MS, period(g)), Err(Error::Lost(why)));
        assert_eq!(run.push(5000 * MS, period(59)), Err(Error::Lost(why)));
    }
    let mut r = fresh();
    r.ready(0);
    r.push(950 * MS, period(19)).unwrap();
    r.push(1950 * MS, individual(39)).unwrap();
    assert_eq!(r.push(2950 * MS, period(59)), Err(Error::Lost(Loss::Gap)));
    let mut ok = fresh();
    ok.ready(0);
    ok.push(1950 * MS, individual(39)).unwrap();
    ok.push(1950 * MS, period(39)).unwrap();
    ok.push(2950 * MS, period(59)).unwrap();
    assert_eq!(ok.sample(2950 * MS).unwrap().periodic.game_time, 59);
}

#[test]
fn login_ticking_and_step_must_be_single_ordered_and_normal() {
    for packet in [
        state(),
        individual(0),
        period(19),
        Packet::TickingStep(0),
        Packet::UnknownTime,
    ] {
        assert_eq!(
            fresh().push(950 * MS, packet),
            Err(Error::Lost(Loss::BeforeLogin))
        );
    }
    for (entity, dim, survival) in [
        (56, "minecraft:overworld", true),
        (55, "minecraft:the_end", true),
        (55, "minecraft:overworld", false),
    ] {
        assert_eq!(
            fresh().push(
                0,
                Packet::Login {
                    entity,
                    dimension: dim.into(),
                    survival
                }
            ),
            Err(Error::Lost(Loss::Login))
        );
    }
    for (packet, reason) in [
        (login(), Loss::Login),
        (
            Packet::TickingState {
                rate_bits: 20_f32.to_bits() + 1,
                frozen: false,
            },
            Loss::TickingState,
        ),
        (
            Packet::TickingState {
                rate_bits: 20_f32.to_bits(),
                frozen: true,
            },
            Loss::TickingState,
        ),
        (Packet::TickingStep(0), Loss::TickingStep),
        (individual(0), Loss::Individual),
    ] {
        let mut run = fresh();
        run.push(0, login()).unwrap();
        assert_eq!(run.push(0, packet), Err(Error::Lost(reason)));
        assert_eq!(run.push(0, state()), Err(Error::Lost(reason)));
    }
    for step in [-1, 1] {
        let mut r = fresh();
        r.push(0, login()).unwrap();
        r.push(0, state()).unwrap();
        assert_eq!(
            r.push(0, Packet::TickingStep(step)),
            Err(Error::Lost(Loss::TickingStep))
        );
    }
    for (packet, reason) in [
        (state(), Loss::TickingState),
        (Packet::TickingStep(0), Loss::TickingStep),
        (individual(399), Loss::Individual),
        (Packet::UnknownTime, Loss::UnknownTime),
    ] {
        let mut r = fresh();
        r.initial();
        assert_eq!(r.push(P, packet), Err(Error::Lost(reason)));
        assert_eq!(r.sample(P), Err(Error::Lost(reason)));
    }
}

#[test]
fn individual_checks_registry_count_day_partial_and_rate_bits() {
    for update in [
        Update {
            dimension: None,
            ..update()
        },
        Update {
            dimension: Some("minecraft:unknown".into()),
            ..update()
        },
        Update {
            total_ticks: MAX + 1,
            ..update()
        },
        Update {
            partial_bits: (-0_f32).to_bits(),
            ..update()
        },
        Update {
            partial_bits: 1,
            ..update()
        },
        Update {
            rate_bits: 1_f32.to_bits() + 1,
            ..update()
        },
        Update {
            rate_bits: f32::NAN.to_bits(),
            ..update()
        },
    ] {
        let mut r = fresh();
        r.ready(0);
        assert_eq!(
            r.push(
                0,
                Packet::SetTime {
                    game_time: 0,
                    updates: vec![update]
                }
            ),
            Err(Error::Lost(Loss::Individual))
        );
    }
    let mut r = fresh();
    r.ready(0);
    assert_eq!(
        r.push(
            0,
            Packet::SetTime {
                game_time: 0,
                updates: vec![update(), update()]
            }
        ),
        Err(Error::Lost(Loss::UnknownTime))
    );
    let mut r = fresh();
    r.ready(0);
    assert_eq!(
        r.push(0, individual(u64::MAX)),
        Err(Error::Lost(Loss::GameTime))
    );
}

#[test]
fn empty_batches_never_hide_missing_or_duplicate_receipts() {
    for (seq, batch, index, error) in [
        (2, 3, 2, None),
        (2, 8, 1, None),
        (1, 8, 1, Some(Loss::Sequence)),
        (3, 8, 1, Some(Loss::Sequence)),
        (2, 2, 1, Some(Loss::Batch)),
        (2, 3, 1, Some(Loss::Batch)),
        (2, 3, 3, Some(Loss::Batch)),
        (2, 8, 2, Some(Loss::Batch)),
        (2, MAX + 1, 1, Some(Loss::Batch)),
    ] {
        let mut r = fresh();
        let mut first = r.row(0, Packet::Other);
        first.batch = 3;
        r.session.receive(&r.receiver, &first).unwrap();
        let second = Receipt {
            seq,
            batch,
            index,
            ..r.row(0, login())
        };
        assert_eq!(
            r.session.receive(&r.receiver, &second).err(),
            error.map(Error::Lost)
        );
    }
    for (seq, batch, index, reason) in [
        (0, 1, 1, Loss::Sequence),
        (2, 1, 1, Loss::Sequence),
        (1, 0, 1, Loss::Batch),
        (1, 1, 2, Loss::Batch),
    ] {
        let mut r = fresh();
        let first = Receipt {
            seq,
            batch,
            index,
            ..r.row(0, login())
        };
        assert_eq!(
            r.session.receive(&r.receiver, &first),
            Err(Error::Lost(reason))
        );
    }
}

#[test]
fn each_boundary_needs_the_actual_full_exclusive_cut() {
    for (received, processed) in [(5, 6), (7, 6), (6, 5), (6, 7), (5, 5), (7, 7)] {
        let mut r = selected(payload());
        r.cut.received = received;
        r.cut.processed = processed;
        assert_eq!(r.check(P, None).unwrap_err(), Error::Lost(Loss::Watermark));
    }
    for carrier in [
        None,
        Some(Carrier {
            seq: 7,
            game_time: 399,
        }),
        Some(Carrier {
            seq: 5,
            game_time: 419,
        }),
        Some(Carrier {
            seq: 5,
            game_time: 399,
        }),
    ] {
        let mut r = selected(payload());
        r.next();
        r.cut.carrier = carrier;
        assert_eq!(
            r.check(20_950 * MS, None).unwrap_err(),
            Error::Lost(Loss::Carrier)
        );
    }
    let mut run = fresh();
    run.initial();
    let mut b = run.current(P);
    b.exclusive = false;
    assert_eq!(
        run.session.sample(&run.host, &b),
        Err(Error::Lost(Loss::Exclusion))
    );
    let mut run = fresh();
    run.initial();
    run.cut.login_seq = Some(2);
    assert_eq!(run.sample(P), Err(Error::Lost(Loss::Carrier)));
}

#[test]
fn reversal_failed_reads_unit_mismatch_and_forecast_end_are_terminal() {
    for (bad, why) in [
        (Reading::Ns(L - 1), Loss::Regression),
        (Reading::FloorMs(L / MS), Loss::Unit),
        (Reading::Failed, Loss::Clock),
        (Reading::Ns(L + MAX_DURATION), Loss::Horizon),
    ] {
        let mut r = fresh();
        let row = Receipt {
            at: bad,
            ..r.row(0, login())
        };
        assert_eq!(r.session.receive(&r.receiver, &row), Err(Error::Lost(why)));
        assert_eq!(r.push(P, login()), Err(Error::Lost(why)));
    }
    for (bad, why) in [
        (Reading::Ns(L + P - 1), Loss::Regression),
        (Reading::FloorMs((L + P) / MS), Loss::Unit),
        (Reading::Failed, Loss::Clock),
    ] {
        let mut r = selected(payload());
        let mut current = r.current(P);
        current.at = bad;
        assert_eq!(r.session.sample(&r.host, &current), Err(Error::Lost(why)));
        assert_eq!(r.sample(P), Err(Error::Lost(why)));
    }
    let mut r = selected(payload());
    assert_eq!(
        r.push(P - 1, Packet::Other),
        Err(Error::Lost(Loss::Regression))
    );
    let mut r = fresh();
    r.initial();
    assert_eq!(
        r.sample(19_955 * MS - 1),
        Err(Error::Lost(Loss::Regression))
    );
}
