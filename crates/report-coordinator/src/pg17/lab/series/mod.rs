//! D-T10e-01. Only the registered exact test can create these new labs.
//! Synthetic proposals are passed to the receipt boundary in this test;
//! neither the executable nor a worker has a fixture or clock input.
use super::*;
use evidence::Snapshot;
use setup::{Distribution, Edition, Person};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::{Deref, DerefMut},
};
mod controls;
mod delivery;
mod evidence;
mod memory;
mod setup;

const PROGRAM: &str = "report-coordinator";
const CLOSED: &[&str] = &["issue", "decide"];
const UNROUTED: &str = "127.0.0.1:1";
const NO_NOTIFY: &str = "127.0.0.1:0";

struct Run {
    lab: Lab,
    retained: u64,
}

impl Deref for Run {
    type Target = Lab;
    fn deref(&self) -> &Lab {
        &self.lab
    }
}
impl DerefMut for Run {
    fn deref_mut(&mut self) -> &mut Lab {
        &mut self.lab
    }
}

impl Run {
    fn check(&self) -> Result<()> {
        self.monitor()?;
        let total = self.retained + used(&self.root)?;
        self.evidence(
            json!({"combined_bytes":total,"elapsed_ms":self.start.elapsed().as_millis()}),
        )?;
        if total >= 1536 << 20 {
            return Err("aggregate cleanup reserve".into());
        }
        Ok(())
    }

    fn cleanup(&mut self) -> Result<()> {
        if self.postmaster.is_some() {
            self.shutdown()?;
        }
        self.finish()?;
        let mut spawned = BTreeMap::new();
        let mut reaped = BTreeMap::new();
        for line in fs::read_to_string(self.root.join("steps.jsonl"))?.lines() {
            let e = serde_json::from_str::<Value>(line)?["event"].clone();
            assert!(e["cleanup_unconfirmed"].is_null());
            for (name, map) in [("spawned", &mut spawned), ("reaped", &mut reaped)] {
                if let Some(pid) = e[name].as_u64() {
                    *map.entry(pid).or_insert(0usize) += 1;
                }
            }
        }
        assert_eq!(spawned, reaped);
        assert_eq!(spawned.values().sum::<usize>(), self.serial.get());
        self.evidence(json!({"spawned_and_reaped":spawned,"postmaster_live":false}))?;
        self.check()
    }
}

fn reject(run: &Run, p: Process, reason: &str) -> Result<()> {
    let pid = p.pid();
    let error = String::from_utf8(p.wait(false)?)?;
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
    run.evidence(json!({"rejected":pid,"reason":reason,"rc":1}))
}

fn legacy(run: &mut Run) -> Result<Value> {
    let start = run.initialize()?;
    let mut old = Life::new(run, 1, "legacy")?;
    let issuance = Snapshot::take(run, "L before issue")?;
    old.issue(run)?;
    issuance.changes(
        run,
        "L issue",
        &["emo_delivery.events", "emo_delivery.events_seq_seq"],
        &[("emo_delivery.events", 1)],
    )?;
    let before = Snapshot::take(run, "L issued")?;
    old.issue(run)?;
    let status = old.cli(run, "inspect", &[])?.json()?;
    assert!(status["id"] == old.id() && status["issued"] == true && status["consumed"] == false);
    reject(
        run,
        run.cli(
            &old.publisher,
            PROGRAM,
            &["series", "3", "inspect", old.id()],
        )?,
        "select_revision",
    )?;
    reject(
        run,
        run.cli(
            &old.publisher,
            PROGRAM,
            &[
                "cancel",
                "wrong",
                "stop.legacy",
                "1",
                NO_NOTIFY,
                &old.keys(),
            ],
        )?,
        "report or enrollment differs",
    )?;
    reject(run, old.cli(run, "decide", &[])?, "no durable receipt")?;
    before.same(run, "L replays and rejections")?;
    old.advance(run)?;
    let initial = Snapshot::take(run, "L advanced")?;
    reject(
        run,
        old.cli(
            run,
            "dispatch",
            &[
                UNROUTED,
                &old.keys(),
                old.dir.join("blobs").to_str().unwrap(),
            ],
        )?,
        "advanced",
    )?;
    initial.same(run, "L blocked dispatch")?;
    assert_eq!(
        old.cli(run, "recover", &[])?.json()?["decision"],
        "advanced"
    );
    let closed = Snapshot::take(run, "L recovered")?;
    initial.changes(
        run,
        "L recovery",
        &["emo_delivery.events", "emo_delivery.events_seq_seq"],
        &[("emo_delivery.events", 1)],
    )?;
    assert_eq!(
        old.cli(run, "recover", &[])?.json()?["decision"],
        "advanced"
    );
    old.finish(run, "advanced", CLOSED)?;
    closed.same(run, "L final")?;
    closed.totals(run, false)?;
    Ok(
        json!({"case":"L","cluster":start,"life":old.life,"agent":old.agent,"report":status,"expected":CLOSED,"actual":old.events(run)?,"candidate_reception":old.counts(run)?}),
    )
}

fn current(run: &mut Run) -> Result<Value> {
    let start = run.initialize_profile(true)?;
    let c = Contracts::new()?;
    let a = delivery::continuity(run, &c)?;
    let b = memory::hear(run, &c)?;
    let restart = delivery::unresolved(run, &c, &start)?;
    let d = controls::cancellation(run, &c)?;
    let e = controls::denials(run, &c)?;
    let final_data = Snapshot::take(run, "L and A to E completed")?;
    final_data.totals(run, true)?;
    let counts=run.owner.connect()?.query_one(
        "SELECT (SELECT count(*) FROM emo_delivery.events),(SELECT count(*) FROM emo_delivery.retirements),
         (SELECT count(*) FROM emo_episode.candidates),(SELECT count(*) FROM emo_episode.receptions),
         (SELECT count(*) FROM emo_episode.chat)",&[])?;
    assert_eq!(
        (
            counts.get::<_, i64>(2),
            counts.get::<_, i64>(3),
            counts.get::<_, i64>(4)
        ),
        (4, 4, 0)
    );
    Ok(json!({"cluster":start,"A":a,"B":b,"C":restart,"D":d,"E":e,
     "events":counts.get::<_,i64>(0),"retirements":counts.get::<_,i64>(1),"candidates":4,"receptions":4,
     "tables":final_data.0,"real_execute":1,"real_failed":1,"real_proposals":0,"synthetic_offers":4,
     "inference":0,"qualification":"NOT_QUALIFIED","subjective_experience":"not_determined"}))
}

fn trial(run: &mut Run, test: fn(&mut Run) -> Result<Value>) -> Result<Value> {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(run)));
    let cleanup = run.cleanup();
    if !matches!(outcome, Ok(Ok(_))) || cleanup.is_err() {
        run.evidence(json!({"incomplete":true,"cleanup_confirmed":cleanup.is_ok()}))?;
    }
    cleanup?;
    let value = match outcome {
        Ok(value) => value?,
        Err(failure) => std::panic::resume_unwind(failure),
    };
    save(&run.root.join("result.json"), &value)?;
    Ok(value)
}

#[test]
#[ignore = "D-T10e-01 registered dedicated PG17.12 clusters and local guarded mTLS only"]
fn same_life() -> Result<()> {
    let start = Instant::now();
    let mut old = Run {
        lab: Lab::create(start)?,
        retained: 0,
    };
    let l = trial(&mut old, legacy)?;
    old.check()?;
    let mut run = Run {
        lab: Lab::create(start)?,
        retained: used(&old.root)?,
    };
    assert_ne!(run.root, old.root);
    assert_eq!(run.binaries, old.binaries);
    run.evidence(json!({"legacy_root":old.root,"legacy_bytes":run.retained}))?;
    let series = trial(&mut run, current)?;
    assert_ne!(l["cluster"]["system"], series["cluster"]["system"]);
    assert_eq!(run.retained, used(&old.root)?);
    run.check()?;
    save(
        &run.root.join("complete.json"),
        &json!({"L":l,"series":series,"legacy_root":old.root,"completed":timestamp()}),
    )?;
    assert!(
        used(&old.root)? + used(&run.root)? < 2 << 30
            && start.elapsed() < Duration::from_secs(1200)
    );
    Ok(())
}
