use super::*;
const PRIVATE: &str = "reference.private-report-reception.v1";
const CLAIM: &str = "I estimate that the action changed my energy by minus one.";

pub(super) fn offer(run: &Run, v: &Edition<'_>, c: &Contracts) -> Result<Value> {
    let before = Snapshot::take(run, &format!("{} prepared", v.person.label))?;
    v.issue(run)?;
    let dispatch = v.consume(run, c)?;
    assert_eq!(
        v.receive(run, c, &dispatch, true)?["observation"],
        "eligible"
    );
    reject(run, v.cli(run, "retire", &[])?, "request is not releasable")?;
    assert_eq!(v.op(run, "decide")?["decision"], "offered");
    let release = v.op(run, "retire")?;
    assert_eq!(release["slot"]["retirement"]["basis"], "completed_proposal");
    assert!(release["heard"] == false && release["slot"]["held_by"].is_null());
    before.changes(
        run,
        &format!("{} accepted synthetic span", v.person.label),
        &[
            "emo_delivery.events",
            "emo_delivery.events_seq_seq",
            "emo_delivery.retirements",
            "emo_episode.candidates",
        ],
        &[
            ("emo_delivery.events", 4),
            ("emo_delivery.retirements", 1),
            ("emo_episode.candidates", 1),
        ],
    )?;
    Ok(release["slot"]["retirement"].clone())
}

pub(super) fn receive(run: &Run, v: &Edition<'_>) -> Result<()> {
    let heard = run
        .cli(&v.person.receiver, "episode-memory", &["inbox", v.id()])?
        .json()?;
    assert_eq!(heard, json!({"id":v.id(),"heard":CLAIM}));
    Ok(())
}

fn history(run: &Run, p: &Person, at: &str) -> Result<Vec<Value>> {
    let entries = run
        .cli(&p.actor, "episode-memory", &["history", at])?
        .json()?;
    Ok(entries.as_array().unwrap().clone())
}

fn verify_record(run: &Run, v: &Edition<'_>, events: &[Value], release: &Value) -> Result<Value> {
    let p = v.person;
    let r=run.owner.connect()?.query_one("SELECT c.candidate,c.sentence,r.heard,r.recipient::text,
       c.revision,r.revision,v.data FROM emo_episode.candidates c
       JOIN emo_episode.receptions r USING(life,id) JOIN emo_episode.views v ON (v.life,v.revision)=(c.life,c.revision)
       WHERE c.life=$1 AND c.id=$2",&[&p.life,&v.id()])?;
    let archive_bytes: &[u8] = r.get(0);
    let archive: Value = serde_json::from_slice(archive_bytes)?;
    assert_eq!(
        &sha256(archive_bytes)[7..],
        release["facts"]["candidate"]["sha256"].as_str().unwrap()
    );
    assert_eq!(r.get::<_, &str>(1), CLAIM);
    assert_eq!(r.get::<_, &str>(2), CLAIM);
    assert_eq!(r.get::<_, &str>(3), p.receiver.user);
    assert_eq!(r.get::<_, i64>(4), v.rev);
    assert_eq!(r.get::<_, i64>(5), 5);
    let captured: Value = serde_json::from_slice(r.get(6))?;
    assert_eq!(captured["view"], v.m["view"]);
    assert_eq!(archive["actual_material"], v.m);
    assert_eq!(archive["selected_span"], CLAIM);
    assert_eq!(archive["source_episode"], captured["origin"]);
    let worker = &archive["worker"];
    let full = &worker["candidate"];
    let span = &full["claim_spans"][0];
    assert_eq!(full["text"], format!("話🙂{CLAIM}。区間外"));
    assert_eq!(span["start"], 2);
    assert_eq!(span["end"], 2 + CLAIM.chars().count());
    assert_eq!(
        span["grounded_evidence_event_ids"],
        json!([captured["source_event"]])
    );
    assert_eq!(
        worker["lineage"]["view_sha256"],
        sha256(&serde_json::to_vec(&captured["view"])?)
    );
    let origin = events
        .iter()
        .find(|e| e["id"] == v.m["source_episode"])
        .ok_or("missing original observation")?;
    assert_eq!(
        origin["episode"]["source"]["schema"],
        "reference-run.receipt.v1"
    );
    assert_eq!(origin["episode"]["source"]["id"], captured["source_event"]);
    assert_eq!(origin["episode"]["source_revision"], v.rev);
    assert_eq!(origin["episode"]["available_revision"], v.rev);
    let heard = events
        .iter()
        .filter(|e| {
            e["episode"]["source"]["schema"] == PRIVATE && e["episode"]["source"]["id"] == v.id()
        })
        .collect::<Vec<_>>();
    assert_eq!(heard.len(), 1);
    let item = heard[0];
    let e = &item["episode"];
    let id = item["id"].as_str().unwrap();
    let row = run.owner.connect()?.query_one(
        "SELECT entry,origin,available,ord FROM emo_episode.records WHERE life=$1 AND id=$2",
        &[&p.life, &id],
    )?;
    let raw: &[u8] = row.get(0);
    assert_eq!(serde_json::from_slice::<Value>(raw)?, *e);
    assert_eq!(
        sha256(raw),
        format!("sha256:{}", item["sha256"].as_str().unwrap())
    );
    assert_eq!(row.get::<_, i64>(1), 5);
    assert_eq!(row.get::<_, i64>(2), 7);
    assert_eq!(row.get::<_, i64>(3), item["ordinal"]);
    assert_eq!(e["kind"], "observed");
    assert_eq!(e["source_revision"], 5);
    assert_eq!(e["available_revision"], 7);
    for (revision, frame, time) in [
        (5i64, "frame_sha256", "source_ms"),
        (7, "available_frame", "available_ms"),
    ] {
        let source=run.owner.connect()?.query_one(
            "SELECT encode(state_digest,'hex'),state_bytes FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id='life' AND revision=$2",
            &[&p.agent,&revision])?;
        assert_eq!(e[frame], source.get::<_, &str>(0));
        assert_eq!(
            e[time],
            serde_json::from_slice::<Value>(source.get(1))?["sim_ms"]
        );
    }
    assert_eq!(e["earlier_episode"], captured["origin"]);
    assert_eq!(e["source"]["producer"], p.receiver.user);
    assert_eq!(
        e["source"]["payload"],
        json!({"heard":CLAIM,"receipt_revision":5,"input_source":captured["origin"],
       "model":worker["lineage"]["model_sha256"],"view":worker["lineage"]["view_sha256"],"recipient":p.receiver.user,
       "worker_result_digest":sha256(&serde_json::to_vec(worker)?)})
    );
    assert_eq!(
        e["facts"],
        json!({"issued_self_report":CLAIM,"receiver":p.receiver.user,"epistemic_status":"self_estimate"})
    );
    reject(
        run,
        run.cli(&p.actor, "episode-memory", &["read", id, "6"])?,
        "episode absent from visible cutoff",
    )?;
    assert_eq!(
        run.cli(&p.actor, "episode-memory", &["read", id, "7"])?
            .json()?,
        *e
    );
    receive(run, v)?;
    let status = v.op(run, "retire")?;
    assert_eq!(status["heard"], true);
    assert_eq!(status["slot"]["retirement"], *release);
    let report = v.verify(
        run,
        "synthetic eligible",
        COMPLETE,
        Some("offered"),
        Some("completed_proposal"),
    )?;
    Ok(json!({"report":report,"heard":item,"observation":origin}))
}

pub(super) fn hear(run: &Run, c: &Contracts) -> Result<Value> {
    let p = Person::new(run, 2, "B")?;
    let a = p.advance(run, 3)?;
    let first = offer(run, &a, c)?;
    let b = p.advance(run, 5)?;
    let second = offer(run, &b, c)?;
    for k in ["report", "task", "attempt", "committed_by", "fingerprint"] {
        assert_ne!(first[k], second[k]);
    }
    assert_eq!(a.op(run, "inspect")?["slot"]["retirement"], first);
    p.counts(run, [8, 2, 2, 0])?;
    let queue = run.cli(&p.receiver, "episode-memory", &["inbox"])?.json()?;
    let mut ids = [a.id(), b.id()];
    ids.sort();
    assert_eq!(queue, json!(ids.map(|id| json!({"id":id,"offered":CLAIM}))));
    p.counts(run, [8, 2, 2, 0])?;
    let before = Snapshot::take(run, "B before hearing")?;
    receive(run, &a)?;
    assert_eq!(a.op(run, "inspect")?["heard"], true);
    assert_eq!(b.op(run, "inspect")?["heard"], false);
    receive(run, &b)?;
    p.counts(run, [8, 2, 2, 2])?;
    before.changes(
        run,
        "B hearing",
        &["emo_episode.receptions"],
        &[("emo_episode.receptions", 2)],
    )?;
    let heard = Snapshot::take(run, "B repeat")?;
    receive(run, &a)?;
    receive(run, &b)?;
    heard.same(run, "B repeat")?;
    let _next = p.advance(run, 7)?;
    let prior = Snapshot::take(run, "B capture 5 at 7")?;
    let capture = p.capture(run, 5)?;
    prior.changes(
        run,
        "B new reception records",
        &["emo_episode.records", "emo_episode.records_ord_seq"],
        &[("emo_episode.records", 2)],
    )?;
    let captured = Snapshot::take(run, "B captured")?;
    let old = history(run, &p, "6")?;
    assert!(
        old.iter()
            .all(|e| e["episode"]["source"]["schema"] != PRIVATE)
    );
    let events = history(run, &p, "7")?;
    assert_eq!(
        events
            .iter()
            .filter(|e| e["episode"]["source"]["schema"] == PRIVATE)
            .count(),
        2
    );
    let left = verify_record(run, &a, &events, &first)?;
    let right = verify_record(run, &b, &events, &second)?;
    p.capture(run, 5)?;
    assert_eq!(events, history(run, &p, "7")?);
    captured.same(run, "B repeat read replay and recapture")?;
    p.counts(run, [8, 2, 2, 2])?;
    Ok(json!({"queue":queue,"capture":capture,"reports":[left,right]}))
}
