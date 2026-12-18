//! Registration and the outbox use the same injected clock. These controls
//! deliberately separate receipt of the applied sample, commit and selection.
use super::*;

const RECEIVED: u64 = MS;
const CHOSEN: u64 = 2 * MS;

fn seal_anchor(data: &mut Data) {
    data.s.input = bytes(data.s.input_value());
    data.base.row.input_sha256 = sha256(&data.s.input);
    seal(&mut data.base);
    data.s.base = data.base.head.clone();
}

fn anchor(received: u64, committed: Option<u64>) -> Data {
    let mut data = Data::new();
    data.s.own.sync.as_mut().unwrap().received_ns = received;
    data.base.row.committed_ns = committed;
    data.base.row.selected_ns = CHOSEN;
    data.s.chosen_ns = CHOSEN;
    data.forecast.intervals[0].start_ns = CHOSEN;
    data.markers();
    seal_anchor(&mut data);
    data
}

#[test]
fn receipt_must_precede_or_coincide_with_the_commit_that_applied_it() {
    let early = anchor(RECEIVED, Some(RECEIVED - 1));
    let input = early.s.input.clone();
    assert_eq!(early.register().err(), Some(Error::Clock));

    for committed in [RECEIVED, RECEIVED + 1] {
        let data = anchor(RECEIVED, Some(committed));
        assert_eq!(data.s.input, input);
        let mut s = data.scenario();
        assert_eq!(s.gw.head().row.committed_ns, Some(committed));
        assert_eq!(s.gw.head().row.applied_revision, 40);
        assert_eq!(s.gw.hard_limit_ns(), CHOSEN + 4000 * MS);

        // The same instant orders selection, the outbox and then its claim.
        let peers = s.p.clone();
        let receipt = s.receipt.clone();
        assert_eq!(s.ok(CHOSEN, Event::Commit), Decision::Committed);
        assert_eq!(s.gw.head().head.revision, 41);
        s.c.status = Status::Committed;
        assert_eq!(
            s.ok(CHOSEN, Event::Claim(&receipt.claim)),
            Decision::Claimed
        );
        assert_eq!(
            s.ok(
                5 * MS,
                Event::Submit {
                    call: peers.call(&request(&receipt.plan.intent), RPC),
                    receipt: Some(&receipt),
                },
            ),
            Decision::Pending
        );
        s.c.status = Status::Accepted;
        assert_eq!(s.ok(10 * MS, Event::Apply), Decision::Accepted);
        assert_eq!(s.gw.initial().unwrap().stop_ns, CHOSEN + 600 * MS);
        assert_eq!(
            s.ok(
                20 * MS,
                Event::Start {
                    press: &receipt.plan.press,
                    ingress: 5
                }
            ),
            Decision::Started
        );
        s.c.status = Status::Running;

        // A later sync is a new observation. Only the applied sample was
        // needed by revision 40, whose bytes remain unchanged.
        s.c.reading.ingress = 6;
        let sync = s.c.reading.sync.as_mut().unwrap();
        sync.ingress = 6;
        sync.cursor.source_seq = Some(16);
        sync.received_ns = 21 * MS;
        sync.tick = 51;
        sync.world_ms = 372;
        assert_eq!(s.ok(21 * MS, Event::Watch), Decision::Observed);
        let raw = s.pending();
        let ack = s.apply(120 * MS, RPC);
        assert_eq!(
            s.ok(125 * MS, peers.reply(&raw, &ack, RPC)),
            Decision::Matched
        );
        let latest = s.gw.latest().unwrap();
        assert_eq!((latest.head.revision, latest.expires_ns), (42, 420 * MS));
        assert_eq!(s.gw.phase(), Phase::Running);
        assert_eq!(s.gw.commits()[0].row.input_sha256, sha256(&input));
    }
}

#[test]
fn selection_requires_a_confirmed_anchor_and_an_independent_matching_time() {
    for committed in [CHOSEN - 1, CHOSEN] {
        let gw = anchor(RECEIVED, Some(committed)).register().unwrap();
        assert_eq!(gw.hard_limit_ns(), CHOSEN + 4000 * MS);
    }
    let equal = anchor(CHOSEN, Some(CHOSEN)).register().unwrap();
    assert_eq!(equal.phase(), Phase::Selected);
    for committed in [None, Some(CHOSEN + 1)] {
        assert_eq!(
            anchor(RECEIVED, committed).register().err(),
            Some(Error::Head)
        );
    }
    let mut data = anchor(RECEIVED, Some(RECEIVED));
    data.s.chosen_ns += 1;
    data.forecast.intervals[0].start_ns = data.s.chosen_ns;
    data.markers();
    assert_eq!(data.register().err(), Some(Error::Binding));
}

#[test]
fn registration_distinguishes_invalid_sources_or_bytes_from_rehashed_time_reversal() {
    let mut missing = anchor(RECEIVED, Some(RECEIVED));
    missing.s.own.sync = None;
    seal_anchor(&mut missing);
    assert_eq!(missing.register().err(), Some(Error::Tick));

    let mut other = anchor(RECEIVED, Some(RECEIVED));
    other.s.own.sync.as_mut().unwrap().domain = "other".into();
    seal_anchor(&mut other);
    assert_eq!(other.register().err(), Some(Error::Tick));

    let mut stale = anchor(RECEIVED, Some(RECEIVED));
    stale.base.row.committed_ns = Some(RECEIVED - 1);
    assert_eq!(stale.register().err(), Some(Error::LocalRecord));

    let mut digest = anchor(RECEIVED, Some(RECEIVED));
    digest.base.row.committed_ns = Some(RECEIVED - 1);
    digest.base.original = bytes(digest.base.row.record_value());
    assert_eq!(digest.register().err(), Some(Error::Digest));

    let mut stale_input = anchor(RECEIVED, Some(RECEIVED));
    stale_input.s.own.sync.as_mut().unwrap().received_ns += 1;
    assert_eq!(stale_input.register().err(), Some(Error::LocalRecord));
    let rehashed = anchor(RECEIVED + 1, Some(RECEIVED));
    assert_eq!(rehashed.register().err(), Some(Error::Clock));
}

#[test]
fn outbox_cannot_predate_selection_even_if_the_anchor_was_earlier() {
    for committed in [CHOSEN - 1, CHOSEN, CHOSEN + 1] {
        let mut s = anchor(RECEIVED, Some(RECEIVED)).scenario();
        s.row.row.committed_ns = Some(committed);
        seal(&mut s.row);
        let out = s.run(CHOSEN.max(committed), Event::Commit);
        assert!(out.release.is_none());
        if committed < CHOSEN {
            assert_eq!(out.result, Err(Error::Head));
            assert_eq!(out.phase, Phase::NotStarted);
            assert_eq!(s.gw.head().head.revision, 40);
        } else {
            assert_eq!(out.result, Ok(Decision::Committed));
            assert_eq!(out.phase, Phase::Committed);
            assert_eq!(s.gw.head(), &s.row);
        }
    }
}
