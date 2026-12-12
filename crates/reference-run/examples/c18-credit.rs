//! Fresh PostgreSQL proof for the C18 reference profile.
#[path = "c18_credit/audit.rs"]
mod audit;
#[path = "c18_credit/cluster.rs"]
mod cluster;
use persistence::{Commit, Delivery, Error, Scope, Source, Store, digest};
use reference_run::{Result, Run, credit::*};
use serde_json::json;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn ensure(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}
fn scope(p: &Profile) -> Scope<'_> {
    Scope {
        agent_id: &p.setup.fresh.agent,
        branch_id: &p.setup.fresh.branch,
    }
}
fn seed(url: &str, p: &Profile) -> Result<()> {
    let mut run = Run::connect(url)?;
    for agent in [&p.setup.replay, &p.setup.heldout] {
        let s = Scope {
            agent_id: &agent.agent,
            branch_id: &agent.branch,
        };
        run.init(s)?;
        for i in 1..=21 {
            run.step(s, &format!("old.{i}"), None)?;
        }
    }
    Ok(())
}
fn advance(r: &mut Resident, until: u64) -> Result<()> {
    while !r.complete() && r.snapshot().head.now_ms < until {
        if let Some(claim) = r.prepare()?.commit()? {
            claim.apply()?;
        }
    }
    Ok(())
}
fn save(out: &Path, r: &Resident, name: &str) -> Result<()> {
    let f = r.frame();
    fs::write(out.join(format!("{name}.json")), &f.state)?;
    let metadata = json!({"sha256":hex::encode(f.digest),"revision":f.revision,"writer_epoch":f.writer_epoch,"input":f.inputs});
    fs::write(
        out.join(format!("{name}.meta.json")),
        serde_json::to_vec(&metadata)?,
    )?;
    println!("{name} {metadata}");
    Ok(())
}
fn reload(out: &Path, r: &Resident, name: &str) -> Result<()> {
    ensure(
        r.frame().state == fs::read(out.join(format!("{name}.json")))?,
        "restart bytes changed",
    )?;
    save(out, r, &format!("{name}-reload-{}", std::process::id()))
}
fn stream(seq: i64) -> Source<'static> {
    Source {
        world_id: "credit-world",
        world_epoch: 1,
        world_boot_id: "v1",
        source_id: "credit-sample",
        source_boot_id: "v1",
        source_seq: seq,
    }
}
fn rollback(url: &str, p: &Profile, out: &Path) -> Result<()> {
    let mut r = Resident::open(url, p)?;
    reload(out, &r, "unknown")?;
    let s = scope(p);
    let mut store = Store::connect(url)?;
    let prior = store.frame(s, None)?.unwrap();
    let next = r.prepare()?.snapshot().clone();
    ensure(
        next.head.fresh.len() == 1
            && next.core()?.ledger().state().total_unique_credited_outcomes == 1,
        "no joint transition",
    )?;
    drop(r);
    let w = store.acquire(s)?;
    let input = store.input(s, &next.input_id)?.unwrap();
    fs::write(out.join("pending-input.json"), &input)?;
    let ack = store.ingest(w, &next.input_id, stream(next.revision), &input)?;
    assert!(ack.duplicate);
    let bytes = serde_json::to_vec(&next)?;
    let error = store
        .commit(
            w,
            Commit {
                id: &format!("credit.{}", next.revision),
                expected_revision: prior.revision,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &[&next.input_id, &next.input_id],
                messages: &[],
            },
        )
        .unwrap_err();
    assert!(
        matches!(&error,Error::Database(e) if e.code()==Some(&postgres::error::SqlState::UNIQUE_VIOLATION))
    );
    assert_eq!(store.frame(s, None)?.unwrap(), prior);
    assert!(store.frame(s, Some(next.revision))?.is_none());
    assert_eq!(
        store.pending_inputs(s)?,
        [(ack.sequence, next.input_id.clone())]
    );
    assert!(matches!(
        store.ingest(w, &next.input_id, stream(next.revision), b"changed"),
        Err(Error::ConflictingInput(_))
    ));
    let mut wrong = stream(next.revision);
    wrong.source_id = "other";
    assert!(matches!(
        store.ingest(w, &next.input_id, wrong, &input),
        Err(Error::ConflictingInput(_))
    ));
    assert!(matches!(
        store.confirm(w, &next.latest.unwrap().intent.message_id, b"changed"),
        Err(Error::ReceiptConflict)
    ));
    let mut sql = postgres::Client::connect(url, postgres::NoTls)?;
    let row = sql.query_one(
        "SELECT h.state_revision,count(q.quarantine_id) FROM emo_store.agent_heads h
        JOIN emo_store.quarantined_inputs q USING(agent_id,branch_id)
        WHERE h.agent_id=$1 AND h.branch_id=$2 GROUP BY h.state_revision",
        &[&s.agent_id, &s.branch_id],
    )?;
    assert_eq!(
        (row.get::<_, i64>(0), row.get::<_, i64>(1)),
        (prior.revision, 2)
    );
    let before = hex::encode(prior.digest);
    let after = hex::encode(store.frame(s, None)?.unwrap().digest);
    fs::write(
        out.join("rollback.json"),
        serde_json::to_vec(&json!({"before":before,"after":after,
        "failed_candidate":hex::encode(digest(&bytes)),"error":error.to_string(),"ingest_sequence":ack.sequence,
        "duplicate":ack.duplicate,"quarantined":2,"pending":store.pending_inputs(s)?}))?,
    )?;
    Ok(())
}
fn negatives(url: &str, p: &Profile, out: &Path) -> Result<()> {
    let mut run = Run::connect(url)?;
    assert!(run.resume(scope(p)).is_err());
    let mut other = p.clone();
    other.setup.fresh.agent = "ordinary".into();
    run.init(scope(&other))?;
    assert!(Resident::open(url, &other).is_err());
    let mut wrong = p.clone();
    wrong.names.swap(0, 1);
    assert!(Resident::open(url, &wrong).is_err());
    let mut store = Store::connect(url)?;
    let final_frame = store.frame(scope(p), None)?.unwrap();
    let mut foreign: Snapshot = serde_json::from_slice(&final_frame.state)?;
    foreign.head.setup.fresh.agent = "other".into();
    assert!(foreign.core().is_err());
    // A claimed but unsent action has no world receipt. No restart can resend.
    other.setup.fresh.agent = "no-send".into();
    other.schedule.truncate(3);
    let s = scope(&other);
    {
        let mut r = Resident::open(url, &other)?;
        assert!(r.prepare()?.commit()?.is_some()); // drop one-use authority
        advance(&mut r, 200)?;
    }
    let previous = store.frame(s, None)?.unwrap();
    {
        let mut r = Resident::open(url, &other)?;
        assert!(r.prepare().is_err());
        assert_eq!(r.frame(), &previous);
        save(out, &r, "no-send")?;
    }
    let pending = store.outbox(s, None)?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].delivery, Delivery::Unknown);
    let mut db = postgres::Client::connect(url, postgres::NoTls)?;
    let effects: i64 = db
        .query_one(
            "SELECT count(*) FROM emo_reference_world.receipts WHERE agent=$1 AND branch=$2",
            &[&s.agent_id, &s.branch_id],
        )?
        .get(0);
    assert_eq!(effects, 0);
    // Canonical bytes with a foreign source, and a changed observation under
    // the right source, must both fail admission before any outbound intent.
    for bad_provider in [true, false] {
        other.setup.fresh.agent = if bad_provider {
            "bad-provider"
        } else {
            "bad-body"
        }
        .into();
        drop(Resident::open(url, &other)?);
        let s = scope(&other);
        let writer = store.acquire(s)?;
        let id = "sample.x.2";
        let mut source = stream(2);
        if bad_provider {
            source.source_id = "other";
        }
        let bytes = serde_json::to_vec(&Sample {
            id: id.into(),
            time: 100,
            step: Step::Select { exposed: true },
            evidence: Evidence::Scene(Observation {
                energy: if bad_provider { 400 } else { 401 },
                sequence: 0,
            }),
        })?;
        store.ingest(writer, id, source, &bytes)?;
        assert!(Resident::open(url, &other).is_err());
        assert!(store.outbox(s, None)?.is_empty());
    }
    fs::write(
        out.join("negative.json"),
        serde_json::to_vec(&json!({"unknown_effects":effects,
        "blocked":["ordinary_as_credit","credit_as_ordinary","policy","scope","pending_provider","pending_body"]}))?,
    )?;
    Ok(())
}
fn worker(stage: &str, root: &Path, out: &Path) -> Result<()> {
    println!("stage={stage} pid={}", std::process::id());
    let url = cluster::url(
        root,
        if stage == "control" {
            "uninterrupted"
        } else {
            "postgres"
        },
    )?;
    let p = Profile::experiment(false, false);
    match stage {
        "control" | "lost" => {
            seed(&url, &p)?;
            let mut r = Resident::open(&url, &p)?;
            if stage == "control" {
                advance(&mut r, u64::MAX)?;
                save(out, &r, "continuous")?;
                drop(r);
                audit::verify(&url, &p, out, "continuous")?;
            } else {
                advance(&mut r, 200)?;
                save(out, &r, "unknown")?;
                let rows = Store::connect(&url)?.outbox(scope(&p), None)?;
                assert_eq!(rows[0].delivery, Delivery::Unknown);
            }
        }
        "rollback" => rollback(&url, &p, out)?,
        "candidate" => {
            let mut r = Resident::open(&url, &p)?;
            reload(out, &r, "unknown")?;
            let mut store = Store::connect(&url)?;
            let pending = store.pending_inputs(scope(&p))?;
            assert_eq!(pending.len(), 1);
            assert_eq!(
                store.input(scope(&p), &pending[0].1)?.unwrap(),
                fs::read(out.join("pending-input.json"))?
            );
            advance(&mut r, 599_000)?;
            ensure(
                r.snapshot().head.candidate.is_some(),
                "candidate not persisted",
            )?;
            save(out, &r, "candidate")?;
        }
        "finish" => {
            let mut r = Resident::open(&url, &p)?;
            reload(out, &r, "candidate")?;
            advance(&mut r, u64::MAX)?;
            save(out, &r, "recovered")?;
            assert_eq!(r.frame().state, fs::read(out.join("continuous.json"))?);
            drop(r);
            audit::verify(&url, &p, out, "recovered")?;
            for (variant, label) in [
                (Profile::experiment(true, false), "permutation"),
                (Profile::experiment(false, true), "zero"),
            ] {
                let mut r = Resident::open(&url, &variant)?;
                advance(&mut r, u64::MAX)?;
                save(out, &r, label)?;
                drop(r);
                audit::verify(&url, &variant, out, label)?;
            }
            let mut edge = Profile::experiment(false, false);
            edge.setup.fresh.agent = "edge".into();
            edge.initial_energy = 799;
            edge.schedule = vec![
                (100, Step::Select { exposed: false }),
                (200, Step::Receive(Reading::Regular)),
                (300, Step::Select { exposed: false }),
                (400, Step::Receive(Reading::Missing)),
                (500, Step::Select { exposed: false }),
                (600, Step::Receive(Reading::Regular)),
            ];
            let mut r = Resident::open(&url, &edge)?;
            advance(&mut r, u64::MAX)?;
            save(out, &r, "edge")?;
            drop(r);
            audit::verify(&url, &edge, out, "edge")?;
            negatives(&url, &p, out)?;
        }
        _ => return Err("unknown proof stage".into()),
    }
    Ok(())
}
fn main() -> Result<()> {
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [mode] if mode == "prove" => cluster::prove(),
        [stage, root, out] => worker(stage, Path::new(root), Path::new(out)),
        _ => Err("usage: c18-credit prove".into()),
    }
}
