//! REFERENCE_ONLY。例とは別の主体・起動・選択・原文を公開 API に渡す。
use emo_contracts::{Contracts, Envelope, sha256};
use prost::Message;
use serde_json::{Value, json};
use worker_rpc::game_tick::*;

#[path = "game_tick/fixture.rs"]
mod fixture;
use fixture::*;
#[path = "game_tick/boundaries.rs"]
mod boundaries;
#[path = "game_tick/forecast.rs"]
mod forecast;
#[path = "game_tick/intent.rs"]
mod intent;
#[path = "game_tick/reception.rs"]
mod reception;
#[path = "game_tick/registration.rs"]
mod registration;

#[test]
fn one_choice_across_receipts_expiry_and_suspension() {
    let mut run = selected(payload());
    let expected = Deadlines {
        not_before: 399,
        expires: 481,
        ttl_ms: 4000,
        lease_ms: 300,
        ttl_end_ns: L + END,
        tick_end_ns: L + END,
        horizon_ns: L + MAX_DURATION,
        other_ns: None,
        bound_ns: L + END,
    };
    let first = run.check(P, Some(END)).unwrap();
    let e = first.evidence();
    assert_eq!(e.deadlines, expected);
    assert_eq!(e.point, Timing::Within);
    assert_eq!(
        e.span,
        Some(Span {
            end_ns: L + END,
            last_upper: Some(480),
            timing: Timing::Within
        })
    );
    assert_eq!(
        e.sample.at,
        InstantRange {
            low_ns: L + P,
            high_ns: L + P
        }
    );
    assert_eq!(
        e.sample.received,
        InstantRange {
            low_ns: L + 19_950 * MS,
            high_ns: L + 19_950 * MS
        }
    );
    assert_eq!(
        e.sample.cut,
        Cut {
            received: 6,
            processed: 6,
            login_seq: Some(1),
            carrier: Some(Carrier {
                seq: 5,
                game_time: 399
            })
        }
    );
    assert_eq!(e.sample.checked_seq, 6);
    assert_eq!(e.sample.upper, 401);
    assert_eq!(e.sample.scope, scope());
    let span = run
        .check(P, Some(END + 1))
        .unwrap()
        .evidence()
        .span
        .unwrap();
    assert_eq!(
        (span.last_upper, span.timing),
        (Some(481), Timing::EndBeyondBound)
    );
    let repeat = run.check(20_100 * MS, None).unwrap();
    let repeated = &repeat.evidence().sample;
    assert_eq!(repeated.upper, 403);
    assert_eq!(repeated.periodic, e.sample.periodic);
    assert_eq!(repeated.received, e.sample.received);
    assert_eq!(repeated.checked_seq, 6);

    // 先の判断を確定した後に受信 7 と 8 を渡す。
    run.next();
    let later = run.check(20_950 * MS, None).unwrap();
    let observed = &later.evidence().sample;
    assert_eq!(
        observed.periodic,
        Carrier {
            seq: 7,
            game_time: 419
        }
    );
    assert_eq!(observed.checked_seq, 8);
    assert_eq!(observed.upper, 420);
    assert_eq!(later.evidence().deadlines, expected);
    assert_eq!(&run.session.selection().unwrap().sample, &e.sample);
    assert_eq!(
        run.session.selection().unwrap().choice.world_sim_time_ms,
        19_950
    );

    let before = run.check(END - 1, Some(END)).unwrap();
    assert_eq!(before.evidence().sample.upper, 480);
    assert_eq!(before.evidence().span.unwrap().timing, Timing::Within);
    assert_eq!(
        run.finish(END - 1, &before).unwrap().timing,
        Completion::TimeWithin
    );
    let after = run.finish(END, &before).unwrap();
    assert_eq!(after.end.sample.upper, 481);
    assert_eq!(after.end.sample.periodic.game_time, 419);
    assert_eq!(after.timing, Completion::Unproved(Timing::TickExpired));
    run.session
        .bind(&run.host, contracts(), &run.saved)
        .unwrap();
    assert_eq!(
        run.check(END + 1, None).unwrap().evidence().point,
        Timing::TickExpired
    );
    assert_eq!(
        run.session
            .select(&run.host, &run.current(END + 1), &run.choice(&run.saved)),
        Err(Error::Rejected(Rejection::AlreadySelected))
    );
    assert_eq!(&run.session.selection().unwrap().sample, &e.sample);
}
