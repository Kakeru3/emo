//! Independent public API controls. All times and wire expectations are local
//! to these tests, with different principals, records and clocks from the demo.
use emo_contracts::{Envelope, MAX_ENVELOPE_BYTES, sha256};
use prost::Message;
use serde_json::{Value, json};
use tonic::Request;
use worker_rpc::{
    gateway_lease::*,
    wire::{LeaseAck, LeaseRenewal},
};

#[path = "gateway_lease/fixture.rs"]
mod fixture;
use fixture::*;
#[path = "gateway_lease/anchor.rs"]
mod anchor;
#[path = "gateway_lease/chronology.rs"]
mod chronology;
#[path = "gateway_lease/nonexecution.rs"]
mod nonexecution;
#[path = "gateway_lease/records.rs"]
mod records;
#[path = "gateway_lease/rpc.rs"]
mod rpc;
#[path = "gateway_lease/stops.rs"]
mod stops;
#[path = "gateway_lease/timing.rs"]
mod timing;

#[test]
fn original_table_and_ack_loss_do_not_restart_the_clock() {
    for opportunity in [525 * MS, 810 * MS - 1, 810 * MS, 810 * MS + 1] {
        let mut s = running();
        let p = s.p.clone();
        let initial = s.gw.initial().unwrap();
        assert_eq!(
            (
                initial.head.revision,
                initial.step,
                initial.started_ns,
                initial.arrived_ns,
                initial.applied_ns,
                initial.expires_ns,
                initial.stop_ns
            ),
            (41, 10, 0, 5 * MS, 10 * MS, 310 * MS, 600 * MS)
        );
        let first = s.issue(110 * MS, 0, 290 * MS);
        assert_eq!(
            s.ok(118 * MS, Event::Renew(p.call(&request(&first), 290 * MS))),
            Decision::Pending
        );
        let ack = s.apply(120 * MS, 290 * MS);
        assert_eq!(s.gw.latest().unwrap().expires_ns, 420 * MS);
        assert_eq!(s.gw.latest().unwrap().stop_ns, 710 * MS);
        assert_eq!(
            s.ok(150 * MS, Event::Renew(p.call(&request(&first), 330 * MS))),
            Decision::Ack {
                bytes: ack.clone(),
                replay: true,
                deadline_ns: 330 * MS
            }
        );
        assert_eq!(
            s.ok(150 * MS, p.reply(&first, &ack, 330 * MS)),
            Decision::Matched
        );
        let second = s.issue(210 * MS, 4, 390 * MS);
        assert_eq!(
            s.ok(215 * MS, Event::Renew(p.call(&request(&second), 390 * MS))),
            Decision::Pending
        );
        let ack2 = s.apply(225 * MS, 390 * MS);
        assert_eq!(
            s.ok(230 * MS, p.reply(&second, &ack2, 390 * MS)),
            Decision::Matched
        );
        let recent = s.gw.latest().unwrap().clone();
        assert_eq!(
            (
                recent.head.revision,
                recent.step,
                recent.expires_ns,
                recent.stop_ns
            ),
            (43, 12, 525 * MS, 810 * MS)
        );
        assert_eq!(
            s.ok(245 * MS, Event::Renew(p.call(&request(&first), 425 * MS))),
            Decision::Ack {
                bytes: ack.clone(),
                replay: true,
                deadline_ns: 425 * MS
            }
        );
        assert_eq!(
            s.ok(245 * MS, p.reply(&first, &ack, 425 * MS)),
            Decision::Historical
        );
        assert_eq!(s.gw.latest().unwrap(), &recent);
        assert_eq!(
            s.gw.rounds()[0].application.as_ref().unwrap().matched_ns,
            Some(150 * MS)
        );
        assert_eq!(
            s.gw.rounds()[1].application.as_ref().unwrap().matched_ns,
            Some(230 * MS)
        );
        assert_eq!(s.local(525 * MS - 1).phase, Phase::Running);
        s.c.opportunity = opportunity == 525 * MS;
        let mut o = s.local(525 * MS);
        assert_eq!(
            o.stopped,
            Some(Stop {
                reason: Error::Expired,
                at_ns: Some(525 * MS)
            })
        );
        if !s.c.opportunity {
            assert!(o.release.is_none());
            assert_eq!(o.phase, Phase::Waiting);
            s.c.opportunity = true;
            o = s.local(opportunity);
        }
        if opportunity < 810 * MS {
            let once = o.release.unwrap();
            assert_eq!(once.at_ns, opportunity);
            assert_eq!(once.until_ns, 810 * MS);
            assert_eq!(once.original, s.receipt.plan.release);
        } else {
            assert!(o.release.is_none());
            assert_eq!(o.phase, Phase::Unproved);
            assert_eq!(o.isolation, Some(Error::Limit));
        }
        assert!(s.local(opportunity).release.is_none());
        assert!(s.local(900 * MS).release.is_none());
    }
}
