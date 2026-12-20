use super::*;
use lab::{Lab, Process, save};
use life::Life;
use std::{
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};
mod faults;
mod lab;
mod life;
mod metadata;

const COMPLETE: &[&str] = &["issue", "consume", "receive", "decide"];

/// Wait for the named publishers to actually block, so the ordering evidence
/// does not depend on a sleep, PG scheduling, or the speed of process startup.
fn wait_for(lab: &Lab, life: &Life, count: i64) -> Result<()> {
    wait_login(lab, life, &life.publisher.user, count)
}

fn wait_login(lab: &Lab, life: &Life, user: &str, count: i64) -> Result<()> {
    let mut db = lab.owner.connect()?;
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let waiting: i64 = db
            .query_one(
                "SELECT count(*) FROM pg_stat_activity
            WHERE usename::text=$1 AND wait_event_type='Lock' AND state='active'",
                &[&user],
            )?
            .get(0);
        if waiting == count {
            return lab.evidence(json!({"life":life.life,"waiting_sessions":waiting,"login":user}));
        }
        if Instant::now() >= until {
            return Err(format!("missing blocked publisher(s) {waiting}/{count}").into());
        }
        sleep(Duration::from_millis(10));
    }
}

fn compete(lab: &Lab, life: &Life, action: &str, args: &[&str]) -> Result<[(u32, Value); 2]> {
    let mut db = lab.owner.connect()?;
    let mut guard = db.transaction()?;
    guard.query_one("SELECT pg_advisory_xact_lock($1)", &[&life.life])?;
    let a = life.cli(lab, action, args)?;
    let b = life.cli(lab, action, args)?;
    wait_for(lab, life, 2)?;
    guard.commit()?;
    let results = [(a.pid(), a.json()?), (b.pid(), b.json()?)];
    lab.evidence(json!({"race":action,"life":life.life,"results":results}))?;
    Ok(results)
}

fn deny(lab: &Lab, life: &Life) -> Result<()> {
    let mut count = 0;
    for (who, queries) in [
        (
            &life.actor,
            vec![
                "SELECT emo_delivery.lock_life()",
                "SELECT * FROM emo_delivery.my_events",
            ],
        ),
        (
            &life.publisher,
            vec![
                "SELECT * FROM emo_store.core_frames",
                "SELECT * FROM emo_store.input_journal",
                "SELECT * FROM emo_episode.lives",
                "SELECT * FROM emo_delivery.events",
                "SELECT emo_episode.offer('x',3,'x',null)",
            ],
        ),
        (
            &life.receiver,
            vec![
                "SELECT emo_delivery.lock_life()",
                "SELECT * FROM emo_episode.my_records",
            ],
        ),
        (
            &life.worker,
            vec![
                "SELECT emo_delivery.lock_life()",
                "SELECT * FROM emo_delivery.my_events",
                "SELECT emo_delivery.append_event('issue','x',null,null,null,null)",
                "SELECT * FROM emo_delivery.events",
                "SELECT * FROM emo_store.core_frames",
                "UPDATE emo_store.agent_heads SET state_revision=state_revision",
                "SELECT * FROM emo_episode.my_records",
                "SELECT * FROM emo_episode.receiver_queue",
                "SELECT emo_episode.accept('x')",
                "SELECT emo_episode.offer('x',3,'x',null)",
            ],
        ),
    ] {
        let mut client = who.connect()?;
        for sql in queries {
            let error = client.batch_execute(sql).unwrap_err();
            let code = error.as_db_error().ok_or("no SQLSTATE")?.code().code();
            assert_eq!(code, "42501", "{sql}");
            lab.evidence(json!({"denial":who.user,"sql":sql,"state":code}))?;
            count += 1;
        }
    }
    assert_eq!(count, 19);
    let err = lab
        .cli(
            &life.publisher,
            "episode-memory",
            &[
                "report",
                "3",
                "--model",
                "missing",
                "--llama-completion",
                "missing",
            ],
        )?
        .wait(false)?;
    assert!(String::from_utf8(err)?.contains("local report issuance disabled"));
    assert_eq!(life.counts(lab)?, (0, 0));
    Ok(())
}

fn rpc(lab: &mut Lab, start: &Value, c: &Contracts) -> Result<String> {
    let mut life = Life::new(lab, 1, "guarded")?;
    deny(lab, &life)?;
    // Check all work on case 1 before the independent peer's enrollment.
    // Both cases then share the same unchanged application baseline.
    assert_eq!(life.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    let peer = Life::new(lab, 23, "failed-nul")?;
    assert_eq!(peer.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    life.baseline = peer.baseline.clone();
    save(&life.dir.join("before.json"), &life.baseline)?;
    let synthetic = metadata::failed(lab, &peer, c)?;
    save(&peer.dir.join("pre-restart.json"), &json!(synthetic))?;
    assert_eq!(peer.baseline, life::snapshot(&mut lab.owner.connect()?)?);
    let (mut worker, addr) = life.guarded(lab)?;
    let blobs = life.dir.join("blobs");
    let keys = life.keys();
    let args = [addr.as_str(), keys.as_str(), blobs.to_str().unwrap()];
    let ids = compete(lab, &life, "issue", &[&life.inputs()])?;
    for (_, ack) in ids {
        assert!(ack["issued"] == true && ack["consumed"] == false);
    }
    let dispatchers = compete(lab, &life, "dispatch", &args)?;
    assert!(
        dispatchers
            .iter()
            .all(|(_, v)| v["consumed"] == true && v["decision"].is_null())
    );
    assert!(
        dispatchers
            .iter()
            .any(|(_, v)| v["observation"] == "failed")
    );
    let before = life.events(lab)?;
    assert_eq!(before.len(), 3);
    let issued = &before[0]["body"];
    let claimed = &before[1]["body"];
    let received = &before[2]["body"];
    assert!(
        received["pid"] == claimed["pid"]
            && dispatchers.iter().any(|(pid, _)| received["pid"] == *pid)
    );
    assert!(
        before[0]["stage"] == "issue"
            && before[1]["stage"] == "consume"
            && before[2]["stage"] == "receive"
    );
    assert!(received["reason"] == "failed" && received["observed"]["rejection"].is_null());
    let (_, winner) = dispatchers
        .iter()
        .find(|(pid, _)| received["pid"] == *pid)
        .unwrap();
    assert_eq!(
        winner["consume_ack"]["at"],
        received["dispatch"]["consume_ack"]
    );
    assert_eq!(
        issued["window"]["end_ns"].as_u64().unwrap()
            - issued["window"]["start"]["ns"].as_u64().unwrap(),
        8_000_000_000
    );
    let hdr = &received["observed"]["envelope"];
    let raw = fs::read(life.dir.join("receive-payload.bin"))?;
    let digest = sha256(&raw);
    assert_eq!(hdr["payload_sha256"], digest);
    assert_eq!(hdr["payload"]["length"], raw.len());
    assert_eq!(hdr["schema_id"], language_worker::RESULT);
    assert_eq!(
        hdr["schema_digest"],
        c.schema_digest(language_worker::RESULT)?
    );
    let result = c.validate_record(language_worker::RESULT, &raw)?;
    assert_eq!(result["status"], "failed");
    assert_eq!(result["outputs"], json!([]));
    assert!(
        result["error_code"]
            .as_str()
            .unwrap()
            .contains("No such file or directory")
    );
    assert_eq!(result["task_id"], life.material["task"]["task_id"]);
    assert!(
        before[2]["blob_sha256"].is_null()
            && fs::read_dir(life.dir.join("blobs"))?.next().is_none()
    );
    worker.ensure_alive()?;
    // A repeat at a live listener must leave the original receipt untouched.
    life.cli(lab, "dispatch", &args)?.json()?;
    assert_eq!(before, life.events(lab)?);
    let events = fs::read_to_string(&worker.stderr)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let started = events
        .iter()
        .filter(|e| e["event"] == "execute_started")
        .collect::<Vec<_>>();
    assert_eq!(started.len(), 1);
    assert!(
        started[0]["payload_sha256"] == life.material["control"]["task_sha256"]
            && started[0]["task"] == result["task_id"]
            && started[0]["attempt"] == result["attempt_id"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["event"] == "worker_result_without_proposal"
                && e["reason"] == result["error_code"])
            .count(),
        1
    );
    lab.evidence(json!({"execute_started_count":1,"worker":worker.pid(),"task_digest":started[0]["payload_sha256"],
        "worker_events":events,"result_digest":digest,"failure":result["error_code"]}))?;
    worker.stop()?;
    save(&life.dir.join("pre-restart.json"), &json!(before))?;
    let prior = life::snapshot(&mut lab.owner.connect()?)?;
    assert_eq!(prior, life.baseline);
    lab.shutdown()?;
    let reopened = lab.start_db()?;
    assert_eq!(start["system"], reopened["system"]);
    assert_eq!(start["data"], reopened["data"]);
    assert_ne!(start["pid"], reopened["pid"]);
    assert_ne!(start["started"], reopened["started"]);
    assert_eq!(life.events(lab)?, before);
    assert_eq!(peer.events(lab)?, synthetic);
    let p = life.cli(lab, "recover", &[])?;
    assert_ne!(received["pid"], p.pid());
    let ack = p.json()?;
    assert_eq!(ack["decision"], "at_receive.failed");
    let after = life.events(lab)?;
    assert_eq!(&after[..3], &before);
    for action in ["decide", "recover", "inspect"] {
        assert_eq!(
            life.cli(lab, action, &[])?.json()?["decision"],
            "at_receive.failed"
        );
    }
    assert_eq!(life.events(lab)?, after);
    life.finish(lab, "at_receive.failed", COMPLETE)?;
    let recovery = peer.cli(lab, "recover", &[])?;
    assert_ne!(synthetic[2]["body"]["pid"], recovery.pid());
    assert_eq!(recovery.json()?["decision"], "at_receive.failed");
    assert_eq!(&peer.events(lab)?[..3], synthetic);
    peer.finish(lab, "at_receive.failed", COMPLETE)?;
    Ok(life.id().into())
}

fn receive_once(lab: &Lab, life: &Life) -> Result<()> {
    let expected = &life.material["intent"]["selected_claims"][0]["content"];
    let id = life.id();
    let queue = lab
        .cli(&life.receiver, "episode-memory", &["inbox"])?
        .json()?;
    assert_eq!(queue, json!([{"id":id,"offered":expected}]));
    assert_eq!(life.counts(lab)?, (1, 0));
    let before = lab::timestamp();
    let ack = lab
        .cli(&life.receiver, "episode-memory", &["inbox", id])?
        .json()?;
    lab.evidence(json!({"received":ack,"before":before,"after":lab::timestamp(),"receiver":life.receiver.user}))?;
    assert_eq!(ack, json!({"id":id,"heard":expected}));
    assert_eq!(life.counts(lab)?, (1, 1));
    let old = lab
        .cli(
            &life.publisher,
            "episode-memory",
            &[
                "report",
                "3",
                "--model",
                "absent",
                "--llama-completion",
                "absent",
            ],
        )?
        .json()?;
    let row=lab.owner.connect()?.query_one(
       "SELECT c.candidate,c.sentence,r.heard,r.recipient::text,c.revision,r.revision,h.state_revision
        FROM emo_episode.candidates c JOIN emo_episode.receptions r USING(life,id)
        JOIN emo_delivery.enrollment e USING(life)
        JOIN emo_store.agent_heads h ON (h.agent_id,h.branch_id)=(e.agent,e.origin)
        WHERE c.life=$1 AND c.id=$2",
       &[&life.life,&id])?;
    assert_eq!(serde_json::from_slice::<Value>(row.get(0))?, old);
    assert_eq!(row.get::<_, &str>(1), expected);
    assert_eq!(row.get::<_, &str>(2), expected);
    assert_eq!(row.get::<_, &str>(3), life.receiver.user);
    assert_eq!(row.get::<_, i64>(4), 3);
    assert_eq!(row.get::<_, i64>(5), row.get::<_, i64>(6));
    assert_eq!(
        old["worker"]["candidate_utf8_json"]
            .as_str()
            .unwrap()
            .as_bytes(),
        fs::read(life.dir.join("receive-blob.bin"))?
    );
    assert!(old["selected_span"] == *expected && old["worker"]["candidate"]["text"] != *expected);
    Ok(())
}

fn run_registered(lab: &mut Lab) -> Result<()> {
    let c = Contracts::new()?;
    let start = lab.initialize()?;
    let other = rpc(lab, &start, &c)?;
    faults::publication(lab, &c, &other)?;
    faults::expire_and_reorder(lab, &c)?;
    faults::cancellations(lab, &c)?;
    faults::lost_and_invalid(lab, &c)?;
    faults::deadline(lab, &c)?;
    faults::interlocks(lab, &c)?;
    metadata::rejections(lab, &c)?;
    metadata::cancellations(lab, &c)?;
    let mut db = lab.owner.connect()?;
    let row = db.query_one(
        "SELECT (SELECT count(*) FROM emo_delivery.enrollment),
          (SELECT count(*) FROM emo_delivery.events WHERE stage='decide'),
          (SELECT count(*) FROM emo_episode.candidates),
          (SELECT count(*) FROM emo_episode.receptions)",
        &[],
    )?;
    let totals = [0, 1, 2, 3].map(|i| row.get::<_, i64>(i));
    assert_eq!(totals, [34, 33, 3, 3]); // one enrollment rejected before issue
    let events: i64 = db
        .query_one("SELECT count(*) FROM emo_delivery.events", &[])?
        .get(0);
    assert_eq!(events, 149);
    drop(db);
    lab.shutdown()?;
    lab.finish()?;
    save(
        &lab.root.join("complete.json"),
        &json!({"lives":totals[0],"decisions":totals[1],"offers":totals[2],
       "heard":totals[3],"events":events,"synthetic_metadata_cases":12,
       "real_execute":1,"real_failed":1,"real_proposed":0,"inference":0,
       "mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED"}),
    )?;
    println!(
        "verified {totals:?} lives, decisions, offers, receptions. One guarded failed Execute, zero real proposals. {}",
        lab.root.display()
    );
    Ok(())
}

#[test]
#[ignore = "registered PG17.12 private cluster and guarded loopback only"]
fn private_publication() -> Result<()> {
    let start = Instant::now();
    let mut lab = Lab::create(start)?;
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_registered(&mut lab)));
    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            let _ = lab.evidence(
                json!({"stopped":e.to_string(),"database_error":e.downcast_ref::<postgres::Error>()
                .and_then(|p|p.as_db_error()).map(|d|d.message())}),
            );
            Err(e)
        }
        Err(panic) => {
            let _ = lab.evidence(json!({"assertion_failure":true}));
            std::panic::resume_unwind(panic);
        }
    }
}
