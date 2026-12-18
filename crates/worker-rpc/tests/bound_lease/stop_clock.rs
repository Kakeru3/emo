use super::*;
use b::Fault;
use t::{Control, Loss, Reading as Time};

fn lost(reason: Loss) -> Fault {
    Fault::Tick(t::Error::Lost(reason))
}

fn assert_closed(d: &mut Driver, report: b::Report, fault: Fault, at_ns: Option<u64>) {
    let reason = if at_ns.is_some() {
        Error::Target
    } else {
        Error::Clock
    };
    let stop = Some(Stop { at_ns, reason });
    assert_eq!(report.time.unwrap_err(), fault);
    assert_eq!(d.owner.fault(), Some(fault));
    assert_eq!(report.outcome.stopped, stop);
    assert_eq!(report.outcome.isolation, Some(reason));
    assert_eq!(report.outcome.phase, Phase::Unproved);
    assert!(report.outcome.release.is_none());

    // Fresh, correctly ordered host data cannot restore this operation.
    let retry = d.send(P + 50 * MS, Event::Apply);
    assert_eq!(retry.time.unwrap_err(), fault);
    assert_eq!(retry.outcome.result, Err(reason));
    assert_eq!(retry.outcome.stopped, stop);
    assert_eq!(retry.outcome.phase, Phase::Unproved);
    assert!(retry.outcome.release.is_none());
}

#[test]
fn decision_before_receipt_loses_stop_time_even_with_another_fault() {
    let received = P + 40 * MS;
    for now in [received - 1, received, received + 1] {
        for case in ["unchanged", "ingress", "sync", "commands"] {
            let mut d = running(true);
            let last = other(&d.reading, received, Signal::OtherSample);
            d.reading = last.reading.clone();
            let mut cut = boundary(now, &d.reading);
            let mut current = d.current(now);
            let expected = match case {
                "ingress" => {
                    current.reading.ingress -= 1;
                    Some(Fault::Reading)
                }
                "sync" => {
                    current.reading.sync.as_mut().unwrap().tick += 1;
                    Some(Fault::Reading)
                }
                "commands" => {
                    cut.current.controls.commands = t::Proof::Changed;
                    Some(lost(Loss::Changed(Control::ConsoleAndCommands)))
                }
                _ => (now < received).then_some(lost(Loss::Regression)),
            };
            let mut f = frame(&cut, current);
            f.last = Some(&last);
            let r = d.owner.process(f, None, Event::Watch);
            println!(
                "case={case} receipt_ns={received} decision_ns={now} fault={:?} stopped={:?}",
                r.time.as_ref().err(),
                r.outcome.stopped
            );
            if let Some(fault) = expected {
                assert_closed(&mut d, r, fault, (now >= received).then_some(now));
            } else {
                assert_eq!(r.outcome.phase, Phase::Running);
                assert_eq!(r.time.as_ref().unwrap().evidence().sample.checked_seq, 11);
                assert_eq!(success(r), Decision::Observed);
            }
        }
    }
}

#[test]
fn trusted_loss_cannot_hide_bad_clock_inputs_anywhere_in_the_intake() {
    let prior = P + 35 * MS;
    let at = P + 40 * MS;
    for case in 0..=16 {
        let mut d = running(true);
        assert_eq!(success(d.watch(prior, true)), Decision::Observed);
        let mut rows = [
            other(&d.reading, prior, Signal::OtherSample),
            other(&reading(11), at, Signal::OtherSample),
            other(&reading(12), at, Signal::OtherSample),
        ];
        batch(&mut rows);
        let mut first = earlier(&d.host, &rows[0], Status::Running);
        let mut second = earlier(&d.host, &rows[1], Status::Running);
        let last = &mut rows[2];
        d.reading = last.reading.clone();
        let mut cut = boundary(at, &d.reading);
        let mut current = d.current(at);
        match case {
            0 => (),
            1 => {
                first.arrival.receipt.at = Time::Ns(prior - 1);
                first.current.now_ns = Some(prior - 1);
            }
            2 => {
                first.arrival.receipt.at = Time::Ns(at);
                first.current.now_ns = Some(at);
                second.arrival.receipt.at = Time::Ns(at - 1);
                second.current.now_ns = Some(at - 1);
            }
            3 => first.arrival.receipt.at = Time::FloorMs(prior / MS),
            4 => second.arrival.receipt.at = Time::Failed,
            5 => second.arrival.receipt.scope.domain.os_boot = "other".into(),
            6 => first.current.now_ns = None,
            7 => second.current.now_ns = Some(at - 1),
            8 => second.current.domain = "monotonic-B".into(),
            9 => last.arrival.receipt.at = Time::Ns(at - 1),
            10 => last.arrival.receipt.at = Time::FloorMs(at / MS),
            11 => last.arrival.receipt.scope.domain.time_namespace = "other".into(),
            12 => cut.at = Time::FloorMs(at / MS),
            13 => cut.current.actual.domain.clock = t::ClockSource::Other,
            14 => current.domain = "monotonic-B".into(),
            15 => current.now_ns = None,
            _ => current.now_ns = Some(at + 1),
        }
        let mut f = frame(&cut, current);
        f.earlier = vec![first, second];
        f.last = Some(last);
        f.loss = Some(Loss::Disconnected);
        let r = d.owner.process(f, None, Event::Watch);
        println!(
            "intake_case={case} fault={:?} stopped={:?}",
            r.time.as_ref().err(),
            r.outcome.stopped
        );
        assert_closed(
            &mut d,
            r,
            lost(Loss::Disconnected),
            (case == 0).then_some(at),
        );
    }
}

#[test]
fn clock_loss_at_finish_preserves_an_earlier_stop_and_prevents_release() {
    let mut d = running(true);
    let at = P + 40 * MS;
    let mut c = d.current(at);
    c.opportunity = false;
    c.database = false;
    let wait = d.decide(at, c, None, Event::Watch);
    let stop = Some(Stop {
        at_ns: Some(at),
        reason: Error::Database,
    });
    assert_eq!(wait.outcome.phase, Phase::Waiting);
    assert_eq!(wait.outcome.stopped, stop);
    assert!(wait.outcome.release.is_none());

    let last = other(&d.reading, at + 2, Signal::OtherSample);
    d.reading = last.reading.clone();
    let mut cut = boundary(at + 1, &d.reading);
    cut.current.controls.commands = t::Proof::Changed;
    let mut f = frame(&cut, d.current(at + 1));
    f.last = Some(&last);
    let (r, finished) = d.owner.finish(f, None, &wait.time.unwrap());
    let fault = lost(Loss::Changed(Control::ConsoleAndCommands));
    assert_eq!(finished.unwrap_err(), fault);
    assert_eq!(r.time.unwrap_err(), fault);
    assert_eq!(r.outcome.stopped, stop);
    assert_eq!(r.outcome.isolation, Some(Error::Clock));
    assert_eq!(r.outcome.phase, Phase::Unproved);
    assert!(r.outcome.release.is_none());
    let later = d.watch(at + 3, true);
    assert_eq!(later.outcome.stopped, stop);
    assert!(later.outcome.release.is_none());
}
