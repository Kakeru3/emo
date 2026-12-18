//! Deterministic REFERENCE_ONLY replay. No channels, sockets or wall-clock waits.
#[path = "gateway_lease/data.rs"]
mod data;

use data::{Files, anchor, bytes, successor};
use emo_contracts::{Contracts, sha256};
use prost::Message;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tonic::Request;
use worker_rpc::{Result, gateway_lease::*};

const MS: u64 = 1_000_000;
const BUDGET: u64 = 180 * MS;

struct Route {
    coordinator: Peer,
    gateway: Peer,
    binding: Binding,
}

impl Route {
    fn call<'a>(&'a self, request: &'a Request<Vec<u8>>, deadline_ns: u64) -> Call<'a> {
        Call {
            from: &self.coordinator,
            to: &self.gateway,
            binding: &self.binding,
            deadline_ns,
            request,
        }
    }
    fn reply<'a>(&'a self, request: &'a [u8], ack: &'a [u8], deadline_ns: u64) -> Event<'a> {
        Event::Reply(Reply {
            from: &self.gateway,
            to: &self.coordinator,
            binding: &self.binding,
            request,
            ack,
            deadline_ns,
        })
    }
}

fn request(raw: &[u8], remaining: u64) -> Result<Request<Vec<u8>>> {
    let mut req = Request::new(raw.to_owned());
    req.metadata_mut()
        .insert("grpc-timeout", format!("{}m", remaining / MS).parse()?);
    Ok(req)
}

struct Example {
    gateway: Gateway,
    index: Stored,
    current: Current,
    observations: Vec<Value>,
    releases: u32,
}

impl Example {
    fn step(&mut self, files: &Files, at: u64, event: Event<'_>) -> Result<Decision> {
        let current = files.read(&self.index)?;
        self.current.now_ns = Some(at);
        let out = self.gateway.process(&self.current, Some(&current), event);
        assert!(out.release.is_none() && out.stopped.is_none(), "{out:?}");
        out.result
            .map_err(|e| format!("unexpected rejection at {at} ns: {e:?}").into())
    }

    fn watch(&mut self, at: u64, opportunity: bool, expected: Phase) {
        // In particular, there is no file or Coordinator access on DB loss.
        self.current.now_ns = Some(at);
        self.current.opportunity = opportunity;
        let out = self.gateway.process(&self.current, None, Event::Watch);
        assert_eq!(out.result, Ok(Decision::Observed));
        assert_eq!(out.phase, expected);
        self.releases += u32::from(out.release.is_some());
        self.observations.push(json!({"at_ns":at,"opportunity":opportunity,
            "database":self.current.database,"phase":format!("{:?}",out.phase),
            "cause":out.stopped.map(|s|format!("{:?}",s.reason)),"stopped_ns":out.stopped.and_then(|s|s.at_ns),
            "isolation":out.isolation.map(|e|format!("{e:?}")),
            "release":out.release.map(|r| json!({"at_ns":r.at_ns,"until_ns":r.until_ns,
                "binding":r.binding.value(),"operation":r.operation.value(),"original":sha256(&r.original)}))
        }));
    }

    fn repeat(&mut self, files: &Files, route: &Route, at: u64) -> Result<(Vec<u8>, Vec<u8>)> {
        let first = &self.gateway.rounds()[0];
        let raw = first.bytes.clone();
        let original = first.application.as_ref().unwrap().bytes.clone();
        let before = self.gateway.latest().cloned();
        let req = request(&raw, BUDGET)?;
        let result = self.step(files, at, Event::Renew(route.call(&req, at + BUDGET)))?;
        assert_eq!(
            result,
            Decision::Ack {
                bytes: original.clone(),
                replay: true,
                deadline_ns: at + BUDGET
            }
        );
        assert_eq!(self.gateway.latest(), before.as_ref());
        Ok((raw, original))
    }

    fn cycle(&mut self, files: &mut Files, route: &Route, i: u64, drop_first: bool) -> Result<()> {
        let at = (10 + 100 * i) * MS;
        let (arrival, apply, matched) = match i {
            1 => (118 * MS, 120 * MS, 125 * MS),
            2 => (215 * MS, 225 * MS, 230 * MS),
            _ => (at + 5 * MS, at + 10 * MS, at + 15 * MS),
        };
        let deadline = at + BUDGET;
        self.index = successor(files, &self.index, None, at - MS)?;
        assert_eq!(
            self.step(files, at - MS, Event::Commit)?,
            Decision::Committed
        );
        let id = format!("renew-{i}");
        let issued = self.step(
            files,
            at,
            Event::Issue {
                request_id: &id,
                sequence: i,
                deadline_ns: deadline,
            },
        )?;
        let Decision::Issued(raw) = issued else {
            return Err("missing request".into());
        };
        let raw = files.put(&raw)?;
        let req = request(&raw, deadline - arrival)?;
        assert_eq!(
            self.step(files, arrival, Event::Renew(route.call(&req, deadline)))?,
            Decision::Pending
        );
        let Decision::Ack {
            bytes,
            deadline_ns,
            replay: false,
        } = self.step(files, apply, Event::Apply)?
        else {
            return Err("missing original reply".into());
        };
        let ack = files.put(&bytes)?;
        assert_eq!(deadline_ns, deadline);
        let lease = self.gateway.latest().unwrap();
        assert_eq!(
            (
                lease.head.revision,
                lease.applied_ns,
                lease.expires_ns,
                lease.stop_ns
            ),
            (41 + i, apply, apply + 300 * MS, at + 600 * MS)
        );
        if i == 1 && drop_first {
            let (request, replay) = self.repeat(files, route, 150 * MS)?;
            assert_eq!(
                self.step(files, 150 * MS, route.reply(&request, &replay, 330 * MS))?,
                Decision::Matched
            );
        } else {
            assert_eq!(
                self.step(files, matched, route.reply(&raw, &ack, deadline))?,
                Decision::Matched
            );
        }
        if i == 2 && drop_first {
            let (request, replay) = self.repeat(files, route, 245 * MS)?;
            assert_eq!(
                self.step(files, 245 * MS, route.reply(&request, &replay, 425 * MS))?,
                Decision::Historical
            );
            let latest = self.gateway.latest().unwrap();
            assert_eq!(
                (latest.head.revision, latest.expires_ns, latest.stop_ns),
                (43, 525 * MS, 810 * MS)
            );
        }
        Ok(())
    }
}

fn activate(
    files: &mut Files,
    s: &Selection,
    route: &Route,
    e: &mut Example,
) -> Result<(String, String)> {
    let first = successor(files, &e.index, Some(&s.plan), 0)?;
    e.index = first;
    assert_eq!(e.step(files, 0, Event::Commit)?, Decision::Committed);
    e.current.status = Status::Committed;
    let claim = Claim {
        binding: s.binding.clone(),
        operation: s.operation.clone(),
        head: e.index.head.clone(),
        ticket: "dispatch-1".into(),
        count: 1,
        delivery: Delivery::Unknown,
        at_ns: 0,
        deadline_ns: BUDGET,
    };
    let claim_raw=files.put(&bytes(json!({"claim":claim.ticket,"head":claim.head.digest,
        "operation":claim.operation.value(),"binding":claim.binding.value(),
        "at_ns":claim.at_ns,"deadline_ns":claim.deadline_ns,"delivery":"unknown","count":claim.count})))?;
    assert_eq!(e.step(files, 0, Event::Claim(&claim))?, Decision::Claimed);
    let plan = files.read(&e.index)?.row.outbox.unwrap();
    let receipt = Receipt {
        claim,
        plan,
        saved_ns: Some(5 * MS),
        status: Status::Accepted,
        count: 1,
    };
    let receipt_raw=files.put(&bytes(json!({"claim":sha256(&claim_raw),"status":"accepted",
        "saved_ns":receipt.saved_ns,"intent":sha256(&receipt.plan.intent),
        "press":sha256(&receipt.plan.press),"release":sha256(&receipt.plan.release),"count":receipt.count})))?;
    let req = request(&receipt.plan.intent, 175 * MS)?;
    let submit = Event::Submit {
        call: route.call(&req, BUDGET),
        receipt: Some(&receipt),
    };
    assert_eq!(e.step(files, 5 * MS, submit)?, Decision::Pending);
    e.current.status = Status::Accepted;
    assert_eq!(e.step(files, 10 * MS, Event::Apply)?, Decision::Accepted);
    let l = e.gateway.initial().unwrap();
    assert_eq!(
        (l.head.revision, l.expires_ns, l.stop_ns),
        (41, 310 * MS, 600 * MS)
    );
    let start = Event::Start {
        press: &receipt.plan.press,
        ingress: 90,
    };
    assert_eq!(e.step(files, 20 * MS, start)?, Decision::Started);
    e.current.status = Status::Running;
    Ok((sha256(&claim_raw), sha256(&receipt_raw)))
}

fn lease(l: &Lease) -> Value {
    json!({"revision":l.head.revision,"head":l.head.digest,"step":l.step,
        "s_ns":l.started_ns,"arrival_ns":l.arrived_ns,"r_ns":l.applied_ns,
        "e_ns":l.expires_ns,"b_ns":l.stop_ns,"effective_deadline_ns":l.deadline_ns})
}

fn round(r: &Round) -> Value {
    let a = r.application.as_ref().unwrap();
    let replies: Vec<_> = a.replies.iter().map(|reply| {
        json!({"at_ns":reply.at_ns,"deadline_ns":reply.deadline_ns,"replay":reply.replay})
    }).collect();
    let intakes: Vec<_> = a.intakes.iter().map(|intake| {
        json!({"at_ns":intake.at_ns,"deadline_ns":intake.deadline_ns,"historical":intake.historical})
    }).collect();
    json!({"id":r.request.request_id,"sequence":r.request.lease_sequence,"request":sha256(&r.bytes),
        "ack":sha256(&a.bytes),"scheduled_ns":r.scheduled_ns,"issued_ns":r.issued_ns,
        "late_ns":r.issued_ns-r.scheduled_ns,"original_deadline_ns":r.deadline_ns,
        "lease":lease(&a.lease),"replies":replies,"intakes":intakes,"matched_ns":a.matched_ns})
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Case {
    Immediate,
    LastInstant,
    AtLimit,
    DatabaseLoss,
    EndObserved,
}

fn scenario(
    contracts: &Contracts,
    case: Case,
    originals: &mut BTreeMap<String, String>,
) -> Result<Value> {
    let mut files = Files::new()?;
    let (s, index) = anchor(contracts, &mut files)?;
    let registry = Registry::default();
    let route = Route {
        coordinator: registry.peer(Role::Coordinator, "coordinator"),
        gateway: registry.peer(Role::Gateway, "gateway"),
        binding: s.binding.clone(),
    };
    let forecast = Forecast {
        binding: s.binding.clone(),
        intervals: vec![
            Interval {
                start_ns: 0,
                end_ns: 2_000 * MS,
                upper_tick: 900,
            },
            Interval {
                start_ns: 2_000 * MS,
                end_ns: 4_500 * MS,
                upper_tick: 999,
            },
        ],
        horizon_ns: 4500 * MS,
        other_limit_ns: None,
    };
    let gateway = registry
        .register(
            contracts,
            &route.coordinator,
            &route.gateway,
            s.clone(),
            index.clone(),
            forecast,
        )
        .map_err(|error| format!("registration failed: {error:?}"))?;
    assert_eq!(gateway.hard_limit_ns(), 4000 * MS);
    let current = Current {
        now_ns: Some(0),
        domain: s.binding.domain.clone(),
        writer: route.coordinator.clone(),
        authority: s.binding.clone(),
        operation: s.operation.clone(),
        readable: true,
        authorized: true,
        database: true,
        coordinator: true,
        paused: false,
        cancel: false,
        catchup_cycles: Some(1),
        lag_ms: Some(0),
        limit_ns: None,
        status: Status::Selected,
        reading: s.own.clone(),
        exclusive: true,
        opportunity: true,
    };
    let mut e = Example {
        gateway,
        index,
        current,
        observations: vec![],
        releases: 0,
    };
    let (claim, receipt) = activate(&mut files, &s, &route, &mut e)?;
    let normal = case == Case::EndObserved;
    if normal {
        e.current.reading.ingress += 1;
        e.current.reading.signal = Signal::MainOn;
        e.watch(30 * MS, true, Phase::Running);
    }
    for i in 1..=if normal { 16 } else { 2 } {
        e.cycle(&mut files, &route, i, !normal)?;
    }
    let (last, phase, count) = match case {
        Case::DatabaseLoss => {
            e.current.database = false;
            (250 * MS, Phase::Released, 1)
        }
        Case::EndObserved => {
            e.current.reading.ingress += 1;
            e.current.reading.signal = Signal::MainOff;
            (1650 * MS, Phase::Ended, 0)
        }
        _ => {
            e.watch(525 * MS - 1, false, Phase::Running);
            if case != Case::Immediate {
                e.watch(525 * MS, false, Phase::Waiting);
            }
            match case {
                Case::Immediate => (525 * MS, Phase::Released, 1),
                Case::LastInstant => (810 * MS - 1, Phase::Released, 1),
                Case::AtLimit => (810 * MS, Phase::Unproved, 0),
                _ => unreachable!(),
            }
        }
    };
    e.watch(last, true, phase);
    e.watch(last, true, phase);
    e.watch(last + MS, true, phase);
    assert_eq!(e.releases, count);
    let g = &e.gateway;
    let start = g.start().unwrap();
    let chain: Vec<_> = g
        .commits()
        .iter()
        .map(|r| {
            json!({"revision":r.head.revision,"head":r.head.digest,
        "step":r.row.step,"state":sha256(&r.row.state),"committed_ns":r.row.committed_ns})
        })
        .collect();
    let rounds: Vec<_> = g.rounds().iter().map(round).collect();
    originals.extend(files.originals);
    Ok(
        json!({"case":format!("{case:?}"),"binding":s.binding.value(),"operation":s.operation.value(),
        "selected_ns":s.chosen_ns,"base_revision":s.base.revision,"B_ns":g.hard_limit_ns(),
        "input":sha256(&s.input),"intent":sha256(&s.plan.intent),"press":sha256(&s.plan.press),
        "release":sha256(&s.plan.release),"claim":claim,"saved_receipt":receipt,"commits":chain,
        "initial":lease(g.initial().unwrap()),"start_ns":start.at_ns,
        "ingress":{"E":start.ingress,"on":start.on,"off":start.off},
        "lost_first_ack":!normal,"rounds":rounds,"latest":lease(g.latest().unwrap()),
        "watch":e.observations,"release_count":e.releases,"effect":"UNKNOWN"}),
    )
}

fn main() -> Result<()> {
    if std::env::args_os().len() != 1 {
        return Err("gateway_lease takes no arguments".into());
    }
    let contracts = Contracts::new()?;
    let mut originals = BTreeMap::new();
    let mut cases = vec![];
    for case in [
        Case::Immediate,
        Case::LastInstant,
        Case::AtLimit,
        Case::DatabaseLoss,
        Case::EndObserved,
    ] {
        cases.push(scenario(&contracts, case, &mut originals)?);
    }
    println!(
        "{}",
        json!({"format":"gateway-lease-decision/1","synthetic":true,
        "profile":"REFERENCE_ONLY","unit":"ns","cases":cases,"originals_hex":originals})
    );
    Ok(())
}
