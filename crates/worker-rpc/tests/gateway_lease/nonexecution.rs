//! The durable head can arrive before the host updates its local status.
//! Tests keep Current at Running unless independently observing another fact.
use super::*;

fn observation(commit: bool) -> Event<'static> {
    if commit { Event::Commit } else { Event::Watch }
}

fn assert_discarded(out: &Outcome, contradiction: bool) {
    assert!(out.release.is_none(), "{out:?}");
    assert!(out.stopped.is_some());
    if contradiction {
        assert_eq!(out.phase, Phase::Unproved);
        assert_eq!(out.isolation, Some(Error::Target));
    } else {
        assert_eq!(out.phase, Phase::NotStarted);
        assert_eq!(out.isolation, None);
    }
}

#[test]
fn next_confirmed_nonexecution_and_local_status_have_the_same_effect() {
    for commit in [true, false] {
        for kind in [Kind::Control, Kind::Core] {
            for on in [false, true] {
                for waiting in [false, true] {
                    let mut s = running();
                    if on {
                        assert_eq!(s.signal(25 * MS, Signal::MainOn).phase, Phase::Running);
                    }
                    if waiting {
                        s.c.cancel = true;
                        s.c.opportunity = false;
                        assert_eq!(s.local(26 * MS).phase, Phase::Waiting);
                        s.c.opportunity = true;
                    }
                    let lease = s.gw.latest().cloned();
                    s.row = next(&s.row, kind, Status::NotExecuted, 30 * MS);
                    let observed = s.run(30 * MS, observation(commit));
                    assert_discarded(&observed, on);
                    assert_eq!(
                        observed.stopped.unwrap().reason,
                        if waiting {
                            Error::Cancelled
                        } else if on {
                            Error::Target
                        } else {
                            Error::Terminal
                        }
                    );
                    s.c.status = Status::NotExecuted;
                    assert_discarded(&s.local(30 * MS), on);
                    s.c.cancel = false;
                    s.c.status = Status::Running;
                    assert_discarded(&s.local(31 * MS), on);
                    assert_eq!(s.gw.latest(), lease.as_ref());
                    assert_eq!(s.gw.head().head.revision, 41);
                }
            }
        }
    }
}

#[test]
fn independent_read_precedes_pending_renewal_apply_reply_retrieval_and_bad_wire() {
    for kind in [Kind::Core, Kind::Control] {
        for path in ["watch", "renew", "apply", "reply", "replay", "invalid"] {
            let mut s = running();
            let p = s.p.clone();
            let raw = s.pending();
            let req = request(&raw);
            let malformed = request(&[0xff]);
            let applied = matches!(path, "reply" | "replay");
            let ack = if applied {
                s.apply(120 * MS, RPC)
            } else {
                vec![]
            };
            let lease = s.gw.latest().cloned();
            s.row = next(&s.row, kind, Status::NotExecuted, 125 * MS);
            let event = match path {
                "watch" => Event::Watch,
                "renew" | "replay" => Event::Renew(p.call(&req, RPC)),
                "apply" => Event::Apply,
                "reply" => p.reply(&raw, &ack, RPC),
                "invalid" => Event::Renew(p.call(&malformed, RPC)),
                _ => unreachable!(),
            };
            let out = s.run(125 * MS, event);
            assert_discarded(&out, false);
            let expected = match path {
                "watch" => Ok(Decision::Observed),
                "reply" => Ok(Decision::Historical),
                "replay" => Ok(Decision::Ack {
                    bytes: ack,
                    deadline_ns: RPC,
                    replay: true,
                }),
                "invalid" => Err(Error::Wire),
                _ => Err(Error::Terminal),
            };
            assert_eq!(out.result, expected);
            assert_eq!(s.gw.latest(), lease.as_ref());
            let application = &s.gw.rounds()[0].application;
            assert_eq!(application.is_some(), applied);
            assert!(application.as_ref().is_none_or(|a| a.matched_ns.is_none()));
            let retry = s.run(126 * MS, Event::Apply);
            assert_discarded(&retry, false);
            assert!(retry.result.is_err());
        }
    }
}

#[test]
fn body_signal_and_nonexecution_cannot_certify_each_other_in_either_order() {
    for commit in [false, true] {
        for signal in [Signal::MainOn, Signal::MainOff] {
            for order in ["body first", "same call", "record first"] {
                let mut s = running();
                if signal == Signal::MainOff {
                    assert_eq!(s.signal(25 * MS, Signal::MainOn).phase, Phase::Running);
                }
                if order == "body first" {
                    let body = s.signal(30 * MS, signal);
                    assert!(body.release.is_none());
                    assert_eq!(
                        body.phase,
                        if signal == Signal::MainOff {
                            Phase::Ended
                        } else {
                            Phase::Running
                        }
                    );
                } else if order == "same call" {
                    s.c.reading.ingress += 1;
                    s.c.reading.signal = signal;
                }
                s.row = next(&s.row, Kind::Control, Status::NotExecuted, 30 * MS);
                let out = s.run(30 * MS, observation(commit));
                if order == "record first" {
                    assert_discarded(&out, signal == Signal::MainOff);
                    assert_discarded(&s.signal(30 * MS, signal), true);
                } else {
                    assert_discarded(&out, true);
                }
                assert_discarded(&s.local(31 * MS), true);
            }
        }
    }
}

#[test]
fn independent_confirmation_survives_loss_and_the_first_controllable_boundary() {
    let losses: &[fn(&mut Current)] = &[
        |c| c.database = false,
        |c| c.coordinator = false,
        |c| c.cancel = true,
        |c| c.authorized = false,
        |c| c.paused = true,
        |c| c.status = Status::Unknown,
        |c| c.authority.fence.goal_epoch = Some(1),
    ];
    for loss in losses {
        for order in ["loss first", "same call", "record first"] {
            let mut s = running();
            if order == "loss first" {
                loss(&mut s.c);
                s.c.opportunity = false;
                assert_eq!(s.local(29 * MS).phase, Phase::Waiting);
                s.c.opportunity = true;
            } else if order == "same call" {
                loss(&mut s.c);
            } else {
                s.c.opportunity = false;
            }
            s.row = next(&s.row, Kind::Control, Status::NotExecuted, 30 * MS);
            assert_discarded(&s.run(30 * MS, Event::Commit), false);
            loss(&mut s.c);
            s.c.opportunity = true;
            assert_discarded(&s.local(31 * MS), false);
        }
    }
    let mut s = running();
    s.row = next(&s.row, Kind::Core, Status::NotExecuted, 310 * MS);
    assert_discarded(&s.run(310 * MS, Event::Watch), false);
    assert_discarded(&s.local(600 * MS), false);
}

#[test]
fn unknown_is_not_nonexecution_and_cannot_reactivate_the_old_operation() {
    for kind in [Kind::Core, Kind::Control] {
        for commit in [false, true] {
            let mut s = running();
            s.row = next(&s.row, kind, Status::Unknown, 30 * MS);
            let out = s.run(30 * MS, observation(commit));
            released(
                &out,
                if commit { Error::Progress } else { Error::Head },
                30 * MS,
            );
            assert!(s.local(30 * MS).release.is_none());
            // A later confirmation cannot retroactively undo the earlier release.
            s.c.status = Status::NotExecuted;
            let follow = s.local(30 * MS);
            assert!(follow.release.is_none());
            assert_eq!(follow.phase, Phase::Released);
        }
    }
}

fn rejects_false_proof(mut s: Scenario, commit: bool) {
    let before = s.gw.head().clone();
    let out = s.run(30 * MS, observation(commit));
    assert_eq!(out.phase, Phase::Released, "{out:?}");
    assert_eq!(out.release.unwrap().at_ns, 30 * MS);
    assert_eq!(s.gw.head(), &before);
    assert!(s.local(31 * MS).release.is_none());
}

#[test]
fn rehashed_false_claims_must_not_suppress_an_outstanding_release() {
    let changes: &[fn(&mut Row)] = &[
        |r| r.operation.action_id = "other".into(),
        |r| r.operation.step_id = "other".into(),
        |r| r.operation.message_id = "other".into(),
        |r| r.parent = None,
        |r| r.parent.as_mut().unwrap().digest = sha256(b"wrong"),
        |r| r.id = "commit-40".into(),
        |r| r.revision -= 1,
        |r| r.revision += 1,
        |r| r.input_sha256 = sha256(b"wrong"),
        |r| r.applied_revision += 1,
        |r| r.committed_ns = None,
        |r| r.committed_ns = Some(30 * MS + 1),
        |r| r.committed_ns = Some(20 * MS - 1),
        |r| r.sim_ms += 1,
        |r| {
            r.step += 1;
            r.sim_ms += 100;
        },
        |r| r.kind = Kind::Core,
        |r| r.kind = Kind::Anchor,
    ];
    for commit in [true, false] {
        for change in changes {
            let mut s = running();
            s.row = next(&s.row, Kind::Control, Status::NotExecuted, 30 * MS);
            change(&mut s.row.row);
            seal(&mut s.row);
            rejects_false_proof(s, commit);
        }
        let changes: &[fn(&mut Stored)] = &[
            |s| s.original.push(b' '),
            |s| s.head.digest = sha256(b"other"),
            |s| s.head.revision += 1,
            |s| s.row.state.push(b' '),
            |s| {
                let mut actual = s.row.state_value();
                actual["status"] = json!("Running");
                s.row.state = bytes(actual);
                s.original = bytes(s.row.record_value());
                s.head.digest = sha256(&s.original);
            },
        ];
        for change in changes {
            let mut s = running();
            s.row = next(&s.row, Kind::Core, Status::NotExecuted, 30 * MS);
            change(&mut s.row);
            rejects_false_proof(s, commit);
        }
    }
}

#[test]
fn cancellation_after_matching_reply_keeps_historical_ack_and_one_local_release() {
    let mut s = running();
    let raw = s.pending();
    let p = s.p.clone();
    assert_eq!(s.local(120 * MS).phase, Phase::Running);
    let ack = s.apply(120 * MS, RPC);
    assert_eq!(s.ok(120 * MS, p.reply(&raw, &ack, RPC)), Decision::Matched);
    s.c.cancel = true;
    let replay = s.run(120 * MS, Event::Renew(p.call(&request(&raw), RPC)));
    released(&replay, Error::Cancelled, 120 * MS);
    assert_eq!(replay.release.unwrap().until_ns, 710 * MS);
    assert_eq!(
        replay.result,
        Ok(Decision::Ack {
            bytes: ack,
            replay: true,
            deadline_ns: RPC
        })
    );
    assert!(s.local(120 * MS).release.is_none());
}

#[test]
fn waiting_proof_must_extend_the_latest_verified_revision_not_replace_it() {
    for commit in [false, true] {
        for version in [
            "successor",
            "same revision",
            "different parent",
            "reused id",
            "backdated",
        ] {
            let mut s = running();
            s.c.opportunity = false;
            s.row = next(&s.row, Kind::Control, Status::Unknown, 30 * MS);
            let pending = s.run(30 * MS, observation(commit));
            assert_eq!(pending.phase, Phase::Waiting);
            assert!(pending.release.is_none());
            let first = s.row.head.clone();
            s.row = next(&s.row, Kind::Core, Status::Unknown, 31 * MS);
            assert_eq!(s.run(31 * MS, observation(commit)).phase, Phase::Waiting);
            assert_eq!(s.run(32 * MS, Event::Watch).phase, Phase::Waiting);
            if version == "same revision" {
                s.row.row.status = Status::NotExecuted;
            } else {
                s.row = next(&s.row, Kind::Control, Status::NotExecuted, 33 * MS);
                match version {
                    "successor" => (),
                    "different parent" => s.row.row.parent = Some(first),
                    "reused id" => s.row.row.id = first.id,
                    "backdated" => s.row.row.committed_ns = Some(32 * MS - 1),
                    _ => unreachable!(),
                }
            }
            seal(&mut s.row);
            s.c.opportunity = true;
            let out = s.run(33 * MS, observation(!commit));
            if version == "successor" {
                assert_discarded(&out, false);
            } else {
                assert_eq!(out.phase, Phase::Released);
                assert_eq!(out.release.unwrap().at_ns, 33 * MS);
            }
            assert!(s.local(33 * MS).release.is_none());
            assert_eq!(s.gw.head().head.revision, 41);
            assert_eq!(s.gw.latest().unwrap().expires_ns, 310 * MS);
            assert!(s.run(34 * MS, Event::Apply).result.is_err());
        }
    }
}

#[test]
fn held_renewal_and_stopped_intermediate_core_can_never_authorize_a_new_application() {
    let mut s = running();
    let p = s.p.clone();
    let raw = s.pending();
    let req = request(&raw);
    s.c.opportunity = false;
    s.c.database = false;
    assert_eq!(s.local(119 * MS).phase, Phase::Waiting);
    s.c.database = true;
    s.row = next(&s.row, Kind::Core, Status::Running, 120 * MS);
    let out = s.run(120 * MS, Event::Commit);
    assert_eq!(out.result, Err(Error::Database));
    assert_eq!(out.phase, Phase::Waiting);
    assert_eq!(s.run(121 * MS, Event::Apply).result, Err(Error::Database));
    s.row = next(&s.row, Kind::Control, Status::NotExecuted, 122 * MS);
    s.c.opportunity = true;
    let out = s.run(122 * MS, Event::Renew(p.call(&req, RPC)));
    assert_discarded(&out, false);
    assert_eq!(out.result, Err(Error::Database));
    assert!(s.gw.rounds()[0].application.is_none());
    assert_eq!(s.gw.head().head.revision, 42);
    assert_eq!(s.gw.latest().unwrap().head.revision, 41);
}

#[test]
fn contradictory_success_reports_require_verified_records_on_the_same_operation() {
    for (before, after) in [
        (Status::NotExecuted, Status::Succeeded),
        (Status::Succeeded, Status::NotExecuted),
    ] {
        let mut s = running();
        s.c.status = before;
        s.row = next(&s.row, Kind::Control, after, 30 * MS);
        assert_discarded(&s.run(30 * MS, Event::Commit), true);
        assert_discarded(&s.local(31 * MS), true);
    }
    let mut s = running();
    s.c.status = Status::NotExecuted;
    s.row = next(&s.row, Kind::Control, Status::Succeeded, 30 * MS);
    s.row.original.push(b' ');
    assert_discarded(&s.run(30 * MS, Event::Watch), false);
    let mut s = running();
    s.c.opportunity = false;
    s.c.status = Status::Succeeded;
    assert_eq!(s.local(30 * MS).phase, Phase::Waiting);
    s.c.status = Status::Running;
    s.c.opportunity = true;
    s.row = next(&s.row, Kind::Control, Status::NotExecuted, 31 * MS);
    assert_discarded(&s.run(31 * MS, Event::Commit), true);
}
