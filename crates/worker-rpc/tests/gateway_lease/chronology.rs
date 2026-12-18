//! A stopped operation can acquire stronger or conflicting evidence without
//! changing which revisions were available to the renewal protocol.
use super::*;

const T: u64 = 30 * MS;

fn stop(reason: Error, at_ns: u64) -> Stop {
    Stop {
        reason,
        at_ns: Some(at_ns),
    }
}

struct Frozen {
    commits: Vec<Stored>,
    lease: Lease,
    rounds: usize,
}

impl Frozen {
    fn new(s: &Scenario) -> Self {
        Self {
            commits: s.gw.commits().to_vec(),
            lease: s.gw.latest().unwrap().clone(),
            rounds: s.gw.rounds().len(),
        }
    }

    #[track_caller]
    fn check(
        &self,
        s: &Scenario,
        out: Outcome,
        phase: Phase,
        first: Stop,
        result: Result<Decision, Error>,
    ) {
        assert_eq!(out.result, result);
        assert_eq!(out.stopped, Some(first));
        assert_eq!(out.phase, phase);
        assert_eq!(
            out.isolation,
            (phase == Phase::Unproved).then_some(Error::Target)
        );
        assert!(out.release.is_none(), "{out:?}");
        assert_eq!(s.gw.commits(), self.commits);
        assert_eq!(s.gw.head(), self.commits.last().unwrap());
        assert_eq!(s.gw.latest(), Some(&self.lease));
        assert_eq!(s.gw.stop_limit_ns(), Some(self.lease.stop_ns));
        assert_eq!(s.gw.rounds().len(), self.rounds);
    }

    #[track_caller]
    fn local(&self, s: &mut Scenario, time: u64, phase: Phase, first: Stop) {
        let out = s.local(time);
        self.check(s, out, phase, first, Ok(Decision::Observed));
    }

    #[track_caller]
    fn read(&self, s: &mut Scenario, time: u64, commit: bool, phase: Phase, first: Stop) {
        let (event, expected) = if commit {
            (Event::Commit, Err(first.reason))
        } else {
            (Event::Watch, Ok(Decision::Observed))
        };
        let out = s.run(time, event);
        self.check(s, out, phase, first, expected);
    }
}

fn unexpected_head(commit: bool) -> Stop {
    stop(if commit { Error::Progress } else { Error::Head }, T)
}

#[derive(Clone, Copy, PartialEq)]
enum Intermediate {
    Before,
    Together,
    After,
    Direct,
    Missing,
}

impl Intermediate {
    fn cases(self) -> &'static [(bool, bool)] {
        // (control opportunity, attempt to replace the observed intermediate)
        match self {
            Self::Direct | Self::Missing => &[(false, false), (true, false)],
            _ => &[(false, false), (false, true), (true, false), (true, true)],
        }
    }
}

#[test]
fn local_nonexecution_and_success_must_follow_the_same_original_chain() {
    use Intermediate::*;
    for order in [Before, Together, After, Direct, Missing] {
        for kind in [Kind::Core, Kind::Control] {
            for commit in [false, true] {
                for &(opportunity, replace) in order.cases() {
                    let mut s = running();
                    let fixed = Frozen::new(&s);
                    let base = s.row.clone();
                    let unknown = next(&base, kind, Status::Unknown, T);
                    let first = if order == Before {
                        s.c.opportunity = false;
                        s.row = unknown.clone();
                        let first = unexpected_head(commit);
                        fixed.read(&mut s, T, commit, Phase::Waiting, first);
                        first
                    } else {
                        stop(Error::Terminal, T)
                    };
                    s.c.opportunity = opportunity;
                    s.c.status = Status::NotExecuted;
                    if order == Together {
                        s.row = unknown.clone();
                        fixed.read(&mut s, T, commit, Phase::NotStarted, first);
                    } else {
                        fixed.local(&mut s, T, Phase::NotStarted, first);
                    }
                    if order == After {
                        s.row = unknown.clone();
                        fixed.read(&mut s, T, commit, Phase::NotStarted, first);
                    }
                    s.c.opportunity = true;
                    if opportunity {
                        s.c.status = Status::Running;
                    }
                    if replace {
                        // Different bytes at the same ID, revision and time.
                        let success = next(&base, kind, Status::Succeeded, T);
                        assert_eq!(success.head.id, unknown.head.id);
                        assert_ne!(success.head.digest, unknown.head.digest);
                        s.row = success;
                        fixed.read(&mut s, T + 1, commit, Phase::NotStarted, first);
                    }
                    let parent = if order == Direct { &base } else { &unknown };
                    s.row = next(parent, kind, Status::Succeeded, T + 1);
                    if order == Missing {
                        fixed.read(&mut s, T + 1, commit, Phase::NotStarted, first);
                        // Rejecting 43 left 41 as the latest confirmed parent.
                        s.row = next(&base, kind, Status::Succeeded, T + 1);
                    }
                    fixed.read(&mut s, T + 1, commit, Phase::Unproved, first);
                    fixed.local(&mut s, T + 2, Phase::Unproved, first);
                }
            }
        }
    }
}

#[test]
fn final_body_sample_keeps_intermediate_originals_before_during_and_after_the_end() {
    use Intermediate::*;
    for order in [Before, Together, After, Direct, Missing] {
        for kind in [Kind::Core, Kind::Control] {
            for commit in [true, false] {
                for &(opportunity, replace) in order.cases() {
                    let mut s = running();
                    let fixed = Frozen::new(&s);
                    let base = s.row.clone();
                    let unknown = next(&base, kind, Status::Unknown, T);
                    let on = s.signal(T - 1, Signal::MainOn);
                    assert_eq!(on.phase, Phase::Running);
                    assert!(on.release.is_none() && on.stopped.is_none());
                    let first = if order == Before {
                        s.c.opportunity = false;
                        s.row = unknown.clone();
                        let first = unexpected_head(commit);
                        fixed.read(&mut s, T, commit, Phase::Waiting, first);
                        first
                    } else {
                        stop(Error::EndObserved, T)
                    };
                    s.c.opportunity = opportunity;
                    s.c.reading.ingress += 1;
                    s.c.reading.signal = Signal::MainOff;
                    if order == Together {
                        s.row = unknown.clone();
                        fixed.read(&mut s, T, commit, Phase::Ended, first);
                    } else {
                        fixed.local(&mut s, T, Phase::Ended, first);
                    }
                    if order == After {
                        s.row = unknown.clone();
                        fixed.read(&mut s, T + 1, commit, Phase::Ended, first);
                    }
                    s.c.opportunity = true;
                    if replace {
                        s.row = next(&base, kind, Status::NotExecuted, T);
                        fixed.read(&mut s, T + 1, commit, Phase::Ended, first);
                    }
                    let parent = if order == Direct { &base } else { &unknown };
                    s.row = next(parent, kind, Status::NotExecuted, T + 2);
                    if order == Missing {
                        fixed.read(&mut s, T + 2, commit, Phase::Ended, first);
                        s.row = next(&base, kind, Status::NotExecuted, T + 2);
                    }
                    fixed.read(&mut s, T + 2, commit, Phase::Unproved, first);
                    let start = s.gw.start().unwrap();
                    assert_eq!((start.ingress, start.on, start.off), (5, Some(6), Some(7)));
                    fixed.local(&mut s, T + 3, Phase::Unproved, first);
                }
            }
        }
    }
}

#[test]
fn local_nonexecution_and_body_evidence_preserve_the_first_stop_in_both_orders() {
    for signal in [Signal::MainOn, Signal::MainOff] {
        for order in ["body first", "together", "nonexecution first"] {
            let mut s = running();
            let fixed = Frozen::new(&s);
            if signal == Signal::MainOff {
                assert_eq!(s.signal(T - 2, Signal::MainOn).phase, Phase::Running);
            }
            let first = match (order, signal) {
                ("body first", Signal::MainOff) => stop(Error::EndObserved, T),
                ("nonexecution first", Signal::MainOn) => stop(Error::Terminal, T),
                _ => stop(Error::Target, T),
            };
            if order == "nonexecution first" {
                s.c.status = Status::NotExecuted;
                let phase = if signal == Signal::MainOn {
                    Phase::NotStarted
                } else {
                    Phase::Unproved
                };
                fixed.local(&mut s, T, phase, first);
                s.c.status = Status::Running;
            }
            s.c.reading.ingress += 1;
            s.c.reading.signal = signal;
            if order == "body first" {
                if signal == Signal::MainOff {
                    fixed.local(&mut s, T, Phase::Ended, first);
                } else {
                    assert_eq!(s.local(T).phase, Phase::Running);
                    // The later report must conflict even after another sample.
                    assert_eq!(s.signal(T, Signal::OtherSample).phase, Phase::Running);
                }
            }
            if order != "nonexecution first" {
                s.c.status = Status::NotExecuted;
            }
            fixed.local(&mut s, T, Phase::Unproved, first);
            s.c.status = Status::Running;
            fixed.local(&mut s, T + 1, Phase::Unproved, first);
        }
    }
}

#[test]
fn repeated_original_sets_the_time_floor_and_bad_reads_preserve_the_last_good_parent() {
    for phase in [Phase::Waiting, Phase::NotStarted, Phase::Ended] {
        for commit in [true, false] {
            let mut s = running();
            let fixed = Frozen::new(&s);
            s.c.opportunity = phase != Phase::Waiting;
            let (first, status, expected) = match phase {
                Phase::Waiting => {
                    s.c.database = false;
                    (
                        stop(Error::Database, T),
                        Status::NotExecuted,
                        Phase::NotStarted,
                    )
                }
                Phase::NotStarted => {
                    s.c.status = Status::NotExecuted;
                    (stop(Error::Terminal, T), Status::Succeeded, Phase::Unproved)
                }
                Phase::Ended => {
                    assert_eq!(s.signal(T - 1, Signal::MainOn).phase, Phase::Running);
                    s.c.reading.ingress += 1;
                    s.c.reading.signal = Signal::MainOff;
                    (
                        stop(Error::EndObserved, T),
                        Status::NotExecuted,
                        Phase::Unproved,
                    )
                }
                _ => unreachable!(),
            };
            // A normal-looking Running revision arriving at the boundary can
            // become evidence, but can never be used by Issue or Apply.
            s.row = next(&s.row, Kind::Core, Status::Running, T);
            fixed.read(&mut s, T, commit, phase, first);
            s.c.status = Status::Running;
            s.c.database = true;
            s.row = next(&s.row, Kind::Control, Status::Unknown, T + 1);
            fixed.read(&mut s, T + 1, !commit, phase, first);
            s.row = next(&s.row, Kind::Core, Status::Cancelled, T + 2);
            fixed.read(&mut s, T + 2, commit, phase, first);
            s.row = next(&s.row, Kind::Control, Status::Failed, T + 3);
            fixed.read(&mut s, T + 3, !commit, phase, first);
            let parent = s.row.clone();
            fixed.read(&mut s, T + 10, commit, phase, first);
            let good = next(&parent, Kind::Core, status, T + 10);

            let corruptions: &[fn(&mut Row)] = &[
                |r| r.committed_ns = Some(T + 9),
                |r| r.committed_ns = Some(T + 12),
                |r| r.committed_ns = None,
                |r| r.parent.as_mut().unwrap().id = "other".into(),
                |r| r.parent.as_mut().unwrap().revision -= 1,
                |r| r.parent.as_mut().unwrap().digest = sha256(b"other"),
                |r| r.id = "commit-40".into(),
                |r| r.id = "commit-41".into(),
                |r| r.id = "commit-42".into(),
                |r| r.id = "commit-43".into(),
                |r| r.operation.action_id = "other".into(),
                |r| r.operation.step_id = "other".into(),
                |r| r.input_sha256 = sha256(b"other"),
                |r| r.revision += 1,
                |r| r.sim_ms += 1,
                |r| r.kind = Kind::Control,
                |r| r.status = Status::Accepted,
            ];
            for change in corruptions {
                s.row = good.clone();
                change(&mut s.row.row);
                seal(&mut s.row);
                fixed.read(&mut s, T + 11, !commit, phase, first);
            }
            s.row = good.clone();
            s.row.original.push(b' ');
            fixed.read(&mut s, T + 11, commit, phase, first);
            s.row = good.clone();
            let mut state = s.row.row.state_value();
            state["status"] = json!("Unknown");
            s.row.row.state = bytes(state);
            s.row.original = bytes(s.row.row.record_value());
            s.row.head.digest = sha256(&s.row.original);
            fixed.read(&mut s, T + 11, !commit, phase, first);
            // An older verified original is still stale. An invalid success
            // claim in Waiting must not taint the later nonexecution proof.
            s.row = fixed.commits[1].clone();
            fixed.read(&mut s, T + 11, commit, phase, first);
            s.row = next(&parent, Kind::Core, Status::Succeeded, T + 9);
            fixed.read(&mut s, T + 11, commit, phase, first);
            s.c.opportunity = true;
            s.row = good;
            fixed.read(&mut s, T + 12, !commit, expected, first);
            fixed.local(&mut s, T + 13, expected, first);
        }
    }
}

#[test]
fn success_and_nonexecution_keep_the_first_original_in_both_orders() {
    for (earlier, later, phase) in [
        (Status::Succeeded, Status::NotExecuted, Phase::Waiting),
        (Status::NotExecuted, Status::Succeeded, Phase::NotStarted),
    ] {
        for commit in [true, false] {
            let mut s = running();
            let fixed = Frozen::new(&s);
            let first = if phase == Phase::Waiting {
                unexpected_head(commit)
            } else {
                stop(Error::Terminal, T)
            };
            s.c.opportunity = false;
            s.row = next(&s.row, Kind::Control, earlier, T);
            // Keep a distinct, valid spelling of the same JSON.
            let alternate = s.row.clone();
            s.row.original.push(b'\n');
            s.row.head.digest = sha256(&s.row.original);
            let original = s.row.clone();
            fixed.read(&mut s, T, commit, phase, first);
            s.row = alternate.clone();
            fixed.read(&mut s, T + 1, !commit, phase, first);
            s.row = next(&alternate, Kind::Core, later, T + 2);
            fixed.read(&mut s, T + 2, commit, phase, first);
            s.row = next(&original, Kind::Core, Status::Unknown, T + 2);
            fixed.read(&mut s, T + 2, !commit, phase, first);
            s.row = next(&s.row, Kind::Control, later, T + 3);
            s.c.opportunity = true;
            fixed.read(&mut s, T + 3, commit, Phase::Unproved, first);
            fixed.local(&mut s, T + 4, Phase::Unproved, first);
        }
    }
}

#[test]
fn local_and_saved_reports_conflict_in_either_order_even_after_a_local_reset() {
    for (first_status, second_status, phase) in [
        (Status::Succeeded, Status::NotExecuted, Phase::Waiting),
        (Status::NotExecuted, Status::Succeeded, Phase::NotStarted),
    ] {
        for commit in [true, false] {
            for saved_first in [true, false] {
                let mut s = running();
                let fixed = Frozen::new(&s);
                s.c.opportunity = false;
                let first = if saved_first && phase == Phase::Waiting {
                    unexpected_head(commit)
                } else {
                    stop(Error::Terminal, T)
                };
                if saved_first {
                    s.row = next(&s.row, Kind::Control, first_status, T);
                    fixed.read(&mut s, T, commit, phase, first);
                } else {
                    s.c.status = first_status;
                    fixed.local(&mut s, T, phase, first);
                }
                s.c.status = Status::Running;
                fixed.local(&mut s, T, phase, first);
                s.c.opportunity = true;
                if saved_first {
                    s.c.status = second_status;
                    fixed.local(&mut s, T, Phase::Unproved, first);
                } else {
                    s.row = next(&s.row, Kind::Core, second_status, T);
                    fixed.read(&mut s, T, commit, Phase::Unproved, first);
                }
                s.c.status = Status::Running;
                fixed.local(&mut s, T + 1, Phase::Unproved, first);
            }
        }
    }
}

#[test]
fn stopped_reads_survive_rpc_errors_replay_and_pending_application() {
    for applied in [true, false] {
        let mut s = running();
        let raw = s.pending();
        let p = s.p.clone();
        let req = request(&raw);
        let ack = if applied {
            s.apply(120 * MS, RPC)
        } else {
            vec![]
        };
        let fixed = Frozen::new(&s);
        let first = stop(Error::Terminal, 121 * MS);
        let replay = || {
            if applied {
                Ok(Decision::Ack {
                    bytes: ack.clone(),
                    deadline_ns: RPC,
                    replay: true,
                })
            } else {
                Err(Error::Terminal)
            }
        };
        s.c.status = Status::NotExecuted;
        s.row = next(&s.row, Kind::Core, Status::Unknown, 121 * MS);
        let out = s.run(121 * MS, Event::Renew(p.call(&req, RPC)));
        fixed.check(&s, out, Phase::NotStarted, first, replay());
        s.c.status = Status::Running;
        let mut other = p.clone();
        other.c = Registry::default().peer(Role::Coordinator, "C");
        let bad = request(&[0xff]);
        for (call, error) in [
            (other.call(&req, RPC), Error::Principal),
            (p.call(&bad, RPC), Error::Wire),
        ] {
            s.row = next(&s.row, Kind::Control, Status::Unknown, 122 * MS);
            let out = s.run(122 * MS, Event::Renew(call));
            fixed.check(&s, out, Phase::NotStarted, first, Err(error));
        }
        s.row = next(&s.row, Kind::Core, Status::Succeeded, 123 * MS);
        let out = s.run(123 * MS, Event::Apply);
        fixed.check(&s, out, Phase::Unproved, first, Err(Error::Terminal));
        let out = s.run(124 * MS, Event::Renew(p.call(&req, RPC)));
        fixed.check(&s, out, Phase::Unproved, first, replay());
        if applied {
            let out = s.run(125 * MS, p.reply(&raw, &ack, RPC));
            fixed.check(&s, out, Phase::Unproved, first, Ok(Decision::Historical));
            let app = s.gw.rounds()[0].application.as_ref().unwrap();
            assert_eq!(app.bytes, ack);
            assert_eq!(app.matched_ns, None);
            assert_eq!(app.replies.len(), 3);
            assert_eq!(app.intakes.len(), 1);
            assert!(app.intakes[0].historical);
        } else {
            assert!(s.gw.rounds()[0].application.is_none());
        }
        s.c.readable = false;
        let out = s.run(126 * MS, Event::Renew(p.call(&req, RPC)));
        fixed.check(&s, out, Phase::Unproved, first, Err(Error::Authority));
    }
}

#[test]
fn unrelated_current_or_clock_cannot_certify_a_post_stop_read() {
    for commit in [false, true] {
        for invalid in ["clock", "domain", "operation", "receiver", "writer"] {
            let mut s = running();
            let fixed = Frozen::new(&s);
            let first = stop(Error::Terminal, T);
            s.c.status = Status::NotExecuted;
            fixed.local(&mut s, T, Phase::NotStarted, first);
            s.c.status = Status::Running;
            let time = match invalid {
                "clock" => T - 1,
                "domain" => {
                    s.c.domain = "other".into();
                    T
                }
                "operation" => {
                    s.c.operation.action_id = "other".into();
                    T
                }
                "receiver" => {
                    s.c.reading.binding.receiver = "other".into();
                    T
                }
                "writer" => {
                    s.c.writer = Registry::default().peer(Role::Coordinator, "C");
                    T
                }
                _ => unreachable!(),
            };
            s.row = next(&s.row, Kind::Control, Status::Succeeded, T);
            fixed.read(&mut s, time, commit, Phase::NotStarted, first);
            s.c.domain = s.p.binding.domain.clone();
            s.c.operation = s.row.row.operation.clone();
            s.c.reading.binding = s.p.binding.clone();
            s.c.writer = s.p.c.clone();
            fixed.local(&mut s, T + 1, Phase::NotStarted, first);
            fixed.read(&mut s, T + 1, !commit, Phase::Unproved, first);
        }
    }
}

#[test]
fn late_evidence_cannot_create_a_start_or_reopen_a_final_disposition() {
    for phase in [Phase::NotStarted, Phase::Unproved, Phase::Released] {
        let mut s = Data::new().scenario();
        if phase == Phase::NotStarted {
            s.accept();
        } else {
            s.start();
        }
        let fixed = Frozen::new(&s);
        s.c.cancel = true;
        s.c.exclusive = phase != Phase::Unproved;
        let first = stop(
            if s.c.exclusive {
                Error::Cancelled
            } else {
                Error::Target
            },
            T,
        );
        if phase == Phase::Released {
            released(&s.local(T), Error::Cancelled, T);
        } else {
            fixed.local(&mut s, T, phase, first);
        }
        s.c.cancel = false;
        s.c.exclusive = true;
        s.c.status = Status::NotExecuted;
        s.row = next(&s.row, Kind::Control, Status::Succeeded, T);
        fixed.read(&mut s, T, true, phase, first);
        fixed.read(&mut s, T + 1, false, phase, first);
        assert_eq!(s.gw.start().is_none(), phase == Phase::NotStarted);
    }
}
