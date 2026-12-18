//! REFERENCE_ONLY。単調時刻を注入し、本人受信と局所の判定根拠を JSON に残す。
#[path = "game_tick/data.rs"]
mod data;
use data::{Example, individual, periodic, start};
use emo_contracts::{Contracts, sha256};
use prost::Message;
use serde_json::{Value, json};
use worker_rpc::game_tick::*;

const MS: u64 = 1_000_000;
const L: u64 = 9_100_000_000_000_000;
const P: u64 = 20_000 * MS;

fn sample(s: &Sample) -> Value {
    json!({"low_ns":s.at.low_ns.to_string(),"high_ns":s.at.high_ns.to_string(),
        "received":s.cut.received,"processed":s.cut.processed,"checked":s.checked_seq,
        "login_seq":s.cut.login_seq,"seq":s.periodic.seq,"g":s.periodic.game_time,
        "received_low_ns":s.received.low_ns.to_string(),"received_high_ns":s.received.high_ns.to_string(),
        "upper":s.upper})
}

fn decision(e: &Evidence) -> Value {
    let d = e.deadlines;
    json!({"sample":sample(&e.sample),"point":format!("{:?}",e.point),
        "h_ns":e.span.map(|s|s.end_ns.to_string()),"last_upper":e.span.and_then(|s|s.last_upper),
        "interval":e.span.map(|s|format!("{:?}",s.timing)),
        "n":d.not_before,"x":d.expires,"ttl_ms":d.ttl_ms,"lease_ms":d.lease_ms,
        "T_ns":d.ttl_end_ns.to_string(),"X_ns":d.tick_end_ns.to_string(),
        "H_ns":d.horizon_ns.to_string(),"B_ns":d.bound_ns.to_string(),
        "other_ns":d.other_ns.map(|n|n.to_string())})
}

impl Example {
    fn boot(&self) -> Result<Value, Error> {
        let forecast = self.session.forecast()?;
        let actual = &self.current.current;
        let s = &actual.actual;
        let p = &actual.profile;
        let c = &actual.controls;
        let id = |v: &Proof| match v {
            Proof::Closed(name) => Some(name.clone()),
            _ => None,
        };
        let controls = json!({"ticker":id(&c.ticker),"overworld":id(&c.overworld),
            "configuration":id(&c.configuration),"writers":id(&c.writers),"management":id(&c.management),
            "commands":id(&c.commands),"plugins":id(&c.plugins),"packs":id(&c.packs),
            "tests":id(&c.tests),"timing":id(&c.timing)});
        let profile = json!({"revision":p.revision,"source_tree":p.source_tree,"lock":p.lock,
            "executable":p.executable,"input_config":p.input_config,"effective_config":p.effective_config,
            "client_revision":p.client_revision,"client_lock":p.client_lock,"java":p.java_version,
            "protocol":p.protocol,"rate_bits":p.rate_bits,"frozen":p.frozen,"steps":p.steps,
            "sprint":p.sprint,"count":p.initial_count,"age":p.initial_age,"world_ms":p.initial_world_ms,
            "fresh":p.fresh_world});
        let scope = json!({"host":s.domain.host,"os_boot":s.domain.os_boot,"time_ns_id":s.domain.time_namespace,
            "clock":"CLOCK_MONOTONIC","precision":"ns","pid":s.pid,"process_start":s.process_start,
            "world":[s.world.world_id,s.world.world_epoch,s.world.world_boot_id],
            "identity":[s.agent.agent_id,s.agent.branch_id,s.run],
            "epochs":[s.fence.writer_epoch,s.fence.embodiment_epoch,s.fence.goal_epoch],
            "own":[s.own.id,s.own.boot],"coordinator":[s.coordinator.id,s.coordinator.boot],
            "body":s.body,"entity":s.entity,"ecs_generation":s.ecs_generation,
            "gateway_boot":s.gateway_boot,"receiver":s.receiver,"connection":s.connection,"login":s.login});
        Ok(
            json!({"L_ns":forecast.start_ns().to_string(),"d_ns":forecast.step_ns().to_string(),
            "H_ns":forecast.horizon_ns().to_string(),"segments":forecast.segments().count(),
            "scope":scope,"profile":profile,"controls":controls}),
        )
    }

    fn check(&mut self, offset: u64, end: Option<u64>) -> Result<Assessment, Error> {
        self.current.at = Reading::Ns(L + offset);
        self.session.check(
            &self.host,
            &self.current,
            Request {
                issuer: &self.issuer,
                scope: &self.current.current.actual,
                bytes: &self.saved,
            },
            end.map(|n| L + n),
        )
    }
}

fn series(c: &Contracts, x: u64, end: u64, advance: bool) -> Result<Value, Error> {
    let mut run = start()?;
    let boot = run.boot()?;
    run.login(19_870 * MS)?;
    run.receive(19_890 * MS, individual(398))?;
    run.receive(19_950 * MS, periodic(399))?;
    run.receive(19_960 * MS, Packet::Other)?;
    run.choose(c, x)?;
    let mut checks = vec![
        decision(run.check(P, Some(end))?.evidence()),
        decision(run.check(P, Some(end + 1))?.evidence()),
        decision(run.check(20_100 * MS, Some(end))?.evidence()),
    ];
    if advance {
        run.receive(20_950 * MS, periodic(419))?;
        run.receive(20_950 * MS, Packet::Other)?;
        checks.push(decision(run.check(20_950 * MS, Some(end))?.evidence()));
    }
    let entry = run.check(end - 1, Some(end))?;
    checks.push(decision(entry.evidence()));
    run.current.at = Reading::Ns(L + end);
    let finish = run.session.finish(
        &run.host,
        &run.current,
        Request {
            issuer: &run.issuer,
            scope: &run.current.current.actual,
            bytes: &run.saved,
        },
        &entry,
    )?;
    checks.push(decision(&finish.end));
    // 再読しても選択・起算・期限は変わらない。
    run.session.bind(&run.host, c, &run.saved)?;
    checks.push(decision(run.check(end + 1, None)?.evidence()));
    let selection = run
        .session
        .selection()
        .ok_or(Error::Pending(Need::Selection))?;
    let a = &selection.choice;
    Ok(
        json!({"boot":boot,"receipts":run.receipts,"selection":sample(&selection.sample),
        "original":{"record_id":a.record_id,"action_id":a.action_id,"step_id":a.step_id,
            "source_seq":a.source_seq,"sha256":a.wire_sha256,"hex":hex::encode(&run.saved)},
        "checks":checks,"completion":format!("{:?}",finish.timing),"issued":0,"effect":"UNKNOWN"}),
    )
}

fn early() -> Result<Value, Error> {
    let mut run = start()?;
    let boot = run.boot()?;
    run.login(0)?;
    run.receive(900 * MS, individual(19))?;
    let receipt = run.receive(950 * MS - 1, periodic(19));
    run.current.at = Reading::Ns(L + 1_000 * MS);
    let later = run.session.sample(&run.host, &run.current);
    assert_eq!(receipt, Err(Error::Lost(Loss::EarlyPeriodic)));
    assert_eq!(later, Err(Error::Lost(Loss::EarlyPeriodic)));
    Ok(
        json!({"boot":boot,"receipts":run.receipts,"receipt_error":format!("{:?}",receipt.unwrap_err()),
        "sample_ns":(L+1_000*MS).to_string(),"sample_error":format!("{:?}",later.unwrap_err()),"issued":0}),
    )
}

fn main() -> Result<(), Error> {
    let contracts = Contracts::new().expect("固定済み v2 schema");
    let report = json!({"mode":"REFERENCE_ONLY","synthetic":true,"unit":"ns","issued":0,
        "series":[series(&contracts,481,24_000*MS,true)?,series(&contracts,407,20_300*MS,false)?],
        "early":early()?});
    println!("{report}");
    Ok(())
}
