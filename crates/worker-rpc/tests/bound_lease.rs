//! Synthetic controls built entirely through the public API. The originals,
//! expected clocks, wires and cutoffs are local to this test.
use emo_contracts::{Contracts, Envelope, MAX_ENVELOPE_BYTES, sha256};
use prost::Message;
use serde_json::{Value, json};
use tonic::Request;
use worker_rpc::{
    game_tick as t,
    gateway_lease::{bound as b, *},
    wire::{AgentScope, EpochFence, LeaseAck, LeaseRenewal, StreamCursor, WorldBinding},
};

#[path = "bound_lease/support.rs"]
mod support;
use support::*;
#[path = "bound_lease/originals.rs"]
mod originals;
use originals::*;
#[path = "bound_lease/driver.rs"]
mod driver;
use driver::*;
#[path = "bound_lease/chronology.rs"]
mod chronology;
#[path = "bound_lease/continuity.rs"]
mod continuity;
#[path = "bound_lease/expiry.rs"]
mod expiry;
#[path = "bound_lease/intake.rs"]
mod intake;
#[path = "bound_lease/stop_clock.rs"]
mod stop_clock;

#[test]
fn held_use_through_ten_updates_and_end_observed() {
    let (mut d, periodic) = ten_with_sample();
    let j = d.owner.input_sample();
    let p = d.owner.choice();
    assert_eq!(
        (
            j.at.low_ns,
            j.checked_seq,
            j.received.low_ns,
            j.periodic.seq
        ),
        (J, 6, I, 5)
    );
    assert_eq!(
        (
            p.sample.at.low_ns,
            p.sample.checked_seq,
            p.sample.periodic.game_time,
            p.sample.upper
        ),
        (P, 7, 399, 401)
    );
    assert_eq!(
        (
            p.choice.world_sim_time_ms,
            p.choice.core_step,
            p.choice.sim_time_ms
        ),
        (19950, 17, 1700)
    );
    assert_eq!(d.owner.selection().own, reading(6));
    let f = d.owner.forecast();
    assert_eq!(f.horizon_ns, H);
    assert_eq!(f.intervals.len(), 101);
    let first = f.intervals.first().unwrap();
    let last = f.intervals.last().unwrap();
    assert_eq!(
        (first.start_ns, first.end_ns, first.upper_tick),
        (P, L + 20_050 * MS, 401)
    );
    assert_eq!(
        (last.start_ns, last.end_ns, last.upper_tick),
        (L + 25_000 * MS, H, 501)
    );
    let g = d.owner.gateway();
    assert_eq!(g.commits(), d.history);
    assert_eq!(g.head().row.revision, 51);
    assert_eq!(g.hard_limit_ns(), B);
    assert_eq!(g.start().unwrap().ingress, 9);
    assert_eq!(g.start().unwrap().at_ns, P + 20 * MS);
    assert_eq!(
        g.initial(),
        Some(&Lease {
            head: d.history[1].head.clone(),
            step: 18,
            started_ns: P + 8 * MS,
            arrived_ns: P + 10 * MS,
            applied_ns: P + 12 * MS,
            expires_ns: P + 312 * MS,
            stop_ns: P + 608 * MS,
            deadline_ns: P + 188 * MS
        })
    );
    let rounds = g
        .rounds()
        .iter()
        .map(|r| {
            let a = r.application.as_ref().unwrap();
            json!({"revision":a.lease.head.revision,"step":a.lease.step,"s":r.issued_ns-P,
            "arrival":a.lease.arrived_ns-P,"r":a.lease.applied_ns-P,"e":a.lease.expires_ns-P,
            "b":a.lease.stop_ns-P,"ack_match":a.matched_ns.unwrap()-P,
            "request":hex::encode(&r.bytes),"ack":hex::encode(&a.bytes),
            "responses":a.replies.iter().map(|tx|tx.at_ns-P).collect::<Vec<_>>()})
        })
        .collect::<Vec<_>>();
    let s = d.owner.reading().sync.as_ref().unwrap();
    assert_eq!(s, &sync(11, NEXT, 419, 58));
    let off = other(&d.reading, P + 1100 * MS, Signal::MainOff);
    let end = d.ingest(P + 1100 * MS, &[off], Event::Watch);
    let e = end.time.unwrap();
    let deadlines = e.evidence().deadlines;
    assert_eq!(
        deadlines,
        t::Deadlines {
            not_before: 399,
            expires: 481,
            ttl_ms: 4000,
            lease_ms: 300,
            ttl_end_ns: P + 4000 * MS,
            tick_end_ns: B,
            horizon_ns: H,
            other_ns: None,
            bound_ns: B
        }
    );
    assert_eq!(
        e.evidence().span,
        Some(t::Span {
            end_ns: B,
            last_upper: Some(480),
            timing: t::Timing::Within
        })
    );
    let g = d.owner.gateway();
    let use_state = g.start().unwrap();
    assert_eq!(
        (use_state.ingress, use_state.on, use_state.off),
        (9, Some(10), Some(13))
    );
    assert_eq!(end.outcome.phase, Phase::Ended);
    assert_eq!(
        end.outcome.stopped,
        Some(Stop {
            at_ns: Some(P + 1100 * MS),
            reason: Error::EndObserved
        })
    );
    assert!(end.outcome.release.is_none());
    let a = g.initial().unwrap();
    let original = d.owner.choice();
    let j = d.owner.input_sample();
    let seen = d.owner.reading().sync.as_ref().unwrap();
    println!(
        "{}",
        json!({"unit":"ns","L":L,"I":j.received.low_ns,"J":j.at.low_ns,
        "C":g.commits()[0].row.committed_ns,"P":original.sample.at.low_ns,"C0":g.commits()[1].row.committed_ns,
        "applied_ingress":j.checked_seq,"selected_ingress":original.sample.checked_seq,
        "selected_bounds":[original.sample.periodic.game_time,original.sample.upper],
        "original":sha256(&d.owner.selection().plan.intent),"revision":g.commits()[0].head.revision,
        "H":deadlines.horizon_ns,"T":deadlines.ttl_end_ns,"X":deadlines.tick_end_ns,"B":deadlines.bound_ns,
        "last_upper":e.evidence().span.unwrap().last_upper,
        "relative_to_P":{"initial":[a.started_ns-P,a.arrived_ns-P,a.applied_ns-P,a.expires_ns-P,a.stop_ns-P],
            "rounds":rounds,"start":use_state.at_ns-P,"ended":end.outcome.stopped.unwrap().at_ns.unwrap()-P},
        "sync":{"seq":seen.ingress,"received":seen.received_ns,"world_ms":seen.world_ms,"lower":seen.tick,"upper":periodic.upper,"ingress":periodic.checked_seq,"source_seq":seen.cursor.source_seq},"E":use_state.ingress,
        "on":use_state.on,"off":use_state.off,"phase":format!("{:?}",end.outcome.phase),
        "release":end.outcome.release.is_some(),"effect":"UNKNOWN"})
    );
    assert!(d.watch(P + 1100 * MS, true).outcome.release.is_none());
}
