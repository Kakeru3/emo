use super::*;

pub struct Driver {
    pub host: Host,
    pub owner: b::Owner,
    pub history: Vec<Stored>,
    pub reading: Reading,
    pub status: Status,
}

pub fn frame(at: &t::Boundary, current: Current) -> b::Frame<'_> {
    b::Frame {
        boundary: at,
        current,
        last: None,
        earlier: vec![],
        loss: None,
    }
}

pub fn success(report: b::Report) -> Decision {
    let e = report.time.as_ref().unwrap().evidence();
    assert_eq!(e.point, t::Timing::Within);
    assert_eq!(e.span.unwrap().timing, t::Timing::Within);
    assert_eq!(e.span.unwrap().end_ns, e.deadlines.bound_ns);
    assert!(report.outcome.stopped.is_none(), "{report:?}");
    assert!(report.outcome.release.is_none());
    report.outcome.result.unwrap()
}

pub fn earlier(host: &Host, row: &b::Observation, status: Status) -> b::Earlier {
    let t::Reading::Ns(at) = row.arrival.receipt.at else {
        panic!()
    };
    let mut current = host.current(at, status, &row.reading);
    current.opportunity = false;
    b::Earlier {
        arrival: row.arrival.clone(),
        current,
    }
}

pub fn committed(case: Case) -> Driver {
    let (d, r) = case.choose().unwrap().commit().unwrap();
    assert_eq!(success(r), Decision::Committed);
    assert_eq!(d.owner.gateway().commits(), d.history);
    d
}

pub fn running(on: bool) -> Driver {
    let mut d = committed(Case::normal());
    d.pending();
    d.accept();
    d.start();
    if on {
        let signal = other(&d.reading, P + 30 * MS, Signal::MainOn);
        assert_eq!(
            success(d.ingest(P + 30 * MS, &[signal], Event::Watch)),
            Decision::Observed
        );
    }
    d
}

pub fn nine() -> Driver {
    let mut d = running(true);
    for i in 1..=9 {
        d.extend(i);
    }
    d
}

pub fn ticks(at: u64) -> [b::Observation; 2] {
    let first = periodic(11, at);
    let last = other(&first.reading, NEXT, Signal::OtherSample);
    let mut rows = [first, last];
    batch(&mut rows);
    rows
}

pub fn ten() -> Driver {
    ten_with_sample().0
}

pub fn ten_with_sample() -> (Driver, t::Sample) {
    let mut d = nine();
    let report = d.ingest(NEXT, &ticks(NEXT), Event::Watch);
    let e = report.time.as_ref().unwrap().evidence();
    assert_eq!(
        (
            e.sample.checked_seq,
            e.sample.periodic.seq,
            e.sample.periodic.game_time,
            e.sample.upper
        ),
        (12, 11, 419, 420)
    );
    assert_eq!(e.deadlines.bound_ns, B);
    let sample = e.sample.clone();
    assert_eq!(success(report), Decision::Observed);
    d.extend(10);
    (d, sample)
}

pub fn renewal(i: u64) -> Vec<u8> {
    LeaseRenewal {
        request_id: format!("renew-{i}"),
        scope: Some(binding().scope),
        action_id: "apple".into(),
        step_id: "eat".into(),
        caller_fence: Some(binding().fence),
        world: Some(binding().world),
        lease_sequence: Some(70 + i),
        committed_state_revision: Some(41 + i),
        requested_duration_ms: 300,
    }
    .encode_to_vec()
}

pub fn ack(i: u64) -> Vec<u8> {
    LeaseAck {
        request_id: format!("renew-{i}"),
        action_id: "apple".into(),
        step_id: "eat".into(),
        acknowledged_fence: Some(binding().fence),
        lease_sequence: Some(70 + i),
        committed_state_revision: Some(41 + i),
        granted_duration_ms: 300,
        gateway_boot_id: "gw-7".into(),
    }
    .encode_to_vec()
}

impl Driver {
    pub fn current(&self, at: u64) -> Current {
        self.host.current(at, self.status, &self.reading)
    }

    pub fn head(&self) -> Stored {
        self.history.last().unwrap().clone()
    }

    pub fn decide(
        &mut self,
        at: u64,
        c: Current,
        read: Option<&Stored>,
        event: Event<'_>,
    ) -> b::Report {
        self.owner
            .process(frame(&boundary(at, &self.reading), c), read, event)
    }

    pub fn ingest(&mut self, at: u64, rows: &[b::Observation], event: Event<'_>) -> b::Report {
        let (last, prefix) = rows.split_last().unwrap();
        let earlier = prefix
            .iter()
            .map(|r| earlier(&self.host, r, self.status))
            .collect();
        self.reading = last.reading.clone();
        let boundary = boundary(at, &self.reading);
        let mut f = frame(&boundary, self.current(at));
        f.earlier = earlier;
        f.last = Some(last);
        let read = (!matches!(event, Event::Watch)).then(|| self.head());
        self.owner.process(f, read.as_ref(), event)
    }

    pub fn watch(&mut self, at: u64, opportunity: bool) -> b::Report {
        let mut c = self.current(at);
        c.opportunity = opportunity;
        self.decide(at, c, None, Event::Watch)
    }

    pub fn send(&mut self, at: u64, event: Event<'_>) -> b::Report {
        self.decide(at, self.current(at), Some(&self.head()), event)
    }

    pub fn claim(&mut self) -> Receipt {
        let claim = Claim {
            binding: binding(),
            operation: operation(),
            head: self.head().head,
            ticket: "ticket-1".into(),
            count: 1,
            delivery: Delivery::Unknown,
            at_ns: P + 8 * MS,
            deadline_ns: P + 188 * MS,
        };
        assert_eq!(
            success(self.send(P + 8 * MS, Event::Claim(&claim))),
            Decision::Claimed
        );
        Receipt {
            claim,
            plan: self.head().row.outbox.unwrap(),
            saved_ns: Some(P + 10 * MS),
            status: Status::Accepted,
            count: 1,
        }
    }

    pub fn submit(&mut self, receipt: &Receipt) -> b::Report {
        let host = self.host.clone();
        let bytes = self.head().row.outbox.unwrap().intent;
        let report = self.send(
            P + 10 * MS,
            Event::Submit {
                call: host.call(&rpc(&bytes, 178), P + 188 * MS),
                receipt: Some(receipt),
            },
        );
        self.status = Status::Accepted;
        report
    }

    pub fn pending(&mut self) {
        let receipt = self.claim();
        assert_eq!(success(self.submit(&receipt)), Decision::Pending);
        assert!(self.owner.gateway().initial().is_none());
    }

    pub fn accept(&mut self) {
        assert_eq!(
            success(self.send(P + 12 * MS, Event::Apply)),
            Decision::Accepted
        );
    }

    pub fn start(&mut self) {
        let row = other(&self.reading, P + 18 * MS, Signal::OtherSample);
        let press = self.head().row.outbox.unwrap().press;
        let r = self.ingest(
            P + 20 * MS,
            &[row],
            Event::Start {
                press: &press,
                ingress: 9,
            },
        );
        assert_eq!(success(r), Decision::Started);
        self.status = Status::Running;
    }

    pub fn progress(&mut self, i: u64, timeout: u64) -> Vec<u8> {
        let t = P + 100 * i * MS;
        self.history
            .push(next(&self.head(), t, Kind::Core, Status::Running));
        assert_eq!(success(self.send(t, Event::Commit)), Decision::Committed);
        let event = Event::Issue {
            request_id: &format!("renew-{i}"),
            sequence: 70 + i,
            deadline_ns: t + (12 + timeout) * MS,
        };
        let Decision::Issued(bytes) = success(self.send(t + 12 * MS, event)) else {
            panic!()
        };
        assert_eq!(bytes, renewal(i));
        bytes
    }

    pub fn arrive(&mut self, i: u64, timeout: u64) -> Vec<u8> {
        let issued = self.progress(i, timeout);
        let host = self.host.clone();
        let t = P + 100 * i * MS;
        let request = rpc(&issued, timeout - 5);
        let event = Event::Renew(host.call(&request, t + (12 + timeout) * MS));
        assert_eq!(success(self.send(t + 17 * MS, event)), Decision::Pending);
        assert!(
            self.owner
                .gateway()
                .rounds()
                .last()
                .unwrap()
                .application
                .is_none()
        );
        issued
    }

    pub fn replay(&mut self, i: u64, now: u64) -> b::Report {
        let host = self.host.clone();
        let request = rpc(&self.owner.gateway().rounds()[i as usize - 1].bytes, 180);
        self.decide(
            now,
            self.current(now),
            None,
            Event::Renew(host.call(&request, now + 180 * MS)),
        )
    }

    pub fn extend(&mut self, i: u64) {
        let bytes = self.arrive(i, 180);
        let t = P + 100 * i * MS;
        let r = success(self.send(t + 22 * MS, Event::Apply));
        assert_eq!(
            r,
            Decision::Ack {
                bytes: ack(i),
                deadline_ns: t + 192 * MS,
                replay: false
            }
        );
        let (reply, intake) = if i == 1 {
            // First reply lost. Re-deliver the original request at +150.
            (success(self.replay(i, P + 150 * MS)), P + 155 * MS)
        } else {
            (r, t + 27 * MS)
        };
        let Decision::Ack {
            bytes: answer,
            deadline_ns,
            replay,
        } = reply
        else {
            panic!()
        };
        assert_eq!(answer, ack(i));
        assert_eq!(replay, i == 1);
        assert_eq!(
            deadline_ns,
            if i == 1 { P + 330 * MS } else { t + 192 * MS }
        );
        let host = self.host.clone();
        assert_eq!(
            success(self.send(intake, host.reply(&bytes, &answer, deadline_ns))),
            Decision::Matched
        );
        let round = &self.owner.gateway().rounds()[i as usize - 1];
        assert_eq!(
            (round.scheduled_ns, round.issued_ns, round.deadline_ns),
            (t + 12 * MS, t + 12 * MS, t + 192 * MS)
        );
        let a = round.application.as_ref().unwrap();
        assert_eq!(a.matched_ns, Some(intake));
        assert_eq!(
            a.lease,
            Lease {
                head: self.head().head,
                step: 18 + i,
                started_ns: t + 12 * MS,
                arrived_ns: t + 17 * MS,
                applied_ns: t + 22 * MS,
                expires_ns: t + 322 * MS,
                stop_ns: t + 612 * MS,
                deadline_ns: t + 192 * MS
            }
        );
        assert_eq!(a.lease.head.revision, 41 + i);
        if i == 2 {
            let lease = a.lease.clone();
            assert_eq!(
                success(self.replay(1, P + 245 * MS)),
                Decision::Ack {
                    bytes: ack(1),
                    deadline_ns: P + 425 * MS,
                    replay: true
                }
            );
            assert_eq!(self.owner.gateway().latest(), Some(&lease));
        }
    }
}
