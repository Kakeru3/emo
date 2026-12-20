//! Synthetic inputs at the receive and Cancel reply boundaries only.
//! All persistence, disposition and CLI replay use the publisher's code.
use super::*;
use language_worker::{Job, RESULT};

const DETAIL: &str = "診断\0末尾\\u0000🙂";
const NOWHERE: &str = "127.0.0.1:1";
const CANCELLED: &[&str] = &[
    "issue",
    "consume",
    "receive",
    "cancel",
    "cancel_rpc",
    "decide",
];

// Independent owner read. Inspect the JSON exactly as it went into PG,
// including the absence of any second representation of the RPC fields.
fn unpack(body: &Value, keys: &[&str]) -> Result<Value> {
    let raw = body["rpc_metadata_json"]
        .as_str()
        .ok_or("missing metadata")?;
    let inner: Value = serde_json::from_str(raw)?;
    assert_eq!(raw, serde_json::to_string(&inner)?);
    assert_eq!(inner.as_object().unwrap().len(), keys.len());
    for key in keys {
        assert!(body.get(*key).is_none() && inner.get(*key).is_some());
    }
    Ok(inner)
}

fn record(
    lab: &Lab,
    life: &Life,
    c: &Contracts,
    observed: &Observation,
    reason: &str,
) -> Result<Value> {
    let ack = life.record(c, observed.clone())?;
    assert_eq!(ack["observation"], reason);
    let events = life.events(lab)?;
    assert_eq!(events.len(), 3);
    let rx = &events[2];
    assert_eq!(rx["stage"], "receive");
    assert_eq!(rx["body"]["reason"], reason);
    let meta = if reason == "eligible" {
        assert!(rx["body"].get("rpc_metadata_json").is_none());
        rx["body"].clone()
    } else {
        unpack(&rx["body"], &["observed", "evidence"])?
    };
    assert_eq!(meta["observed"], observed.info);
    assert_eq!(meta["evidence"]["reason"], reason);
    for (name, expected) in [("payload", &observed.payload), ("blob", &observed.blob)] {
        let file = life.dir.join(format!("receive-{name}.bin"));
        assert_eq!(file.try_exists()?, expected.is_some());
        if let Some(raw) = expected {
            assert_eq!(&fs::read(file)?, raw);
            assert_eq!(rx[format!("{name}_sha256")], sha256(raw));
            assert_eq!(rx[format!("{name}_length")], raw.len());
        } else {
            assert!(rx[format!("{name}_sha256")].is_null());
        }
    }
    assert_eq!(life.counts(lab)?, (0, 0));
    lab.evidence(
        json!({"life":life.life,"synthetic_observation":reason,"raw":rx["body_sha256"],
        "payload":rx["payload_sha256"],"blob":rx["blob_sha256"]}),
    )?;
    Ok(meta["evidence"].clone())
}

pub fn failed(lab: &Lab, life: &Life, c: &Contracts) -> Result<Vec<Value>> {
    life.issue(lab)?;
    life.consume(c)?;
    let mut result =
        c.verify_envelope(RESULT, &tests::proposal(c, &life.material, true)?.envelope)?;
    result["status"] = json!("failed");
    result["outputs"] = json!([]);
    result["error_code"] = json!(DETAIL);
    let reply = tests::bind(c, result.clone(), None)?;
    assert_eq!(c.verify_envelope(RESULT, &reply.envelope)?, result);
    let observation = Observation::from_wire(Ok(reply));
    let evidence = record(lab, life, c, &observation, "failed")?;
    assert_eq!(evidence["status"], "failed");
    assert_eq!(evidence["error"], DETAIL);
    let stored = c.validate_record(RESULT, &fs::read(life.dir.join("receive-payload.bin"))?)?;
    assert_eq!(stored, result);
    life.events(lab)
}

fn duplicates(lab: &Lab, life: &Life, c: &Contracts, original: &Observation) -> Result<()> {
    let before = life.events(lab)?;
    assert_eq!(
        life.record(c, original.clone())?["observation"],
        "rpc_rejected"
    );
    assert_eq!(life.events(lab)?, before);
    for changed in ["header", "rejection", "payload", "blob"] {
        let mut different = original.clone();
        match changed {
            "header" => different.info["envelope"]["schema_id"] = json!("other"),
            "rejection" => different.info["rejection"] = Value::Null,
            "payload" => different.payload.as_mut().unwrap().push(b' '),
            "blob" => different.blob.as_mut().unwrap().push(b' '),
            _ => unreachable!(),
        }
        let error = life.record(c, different).unwrap_err().to_string();
        assert_eq!(error, "different bytes for completed receipt");
        assert_eq!(life.events(lab)?, before);
        lab.evidence(
            json!({"life":life.life,"duplicate_change":changed,"rejected":error,
            "preserved":before[2]["body_sha256"]}),
        )?;
    }
    Ok(())
}

pub fn rejections(lab: &Lab, c: &Contracts) -> Result<()> {
    for (n, label) in [
        (24, "schema-id"),
        (25, "schema-digest"),
        (26, "payload-sha"),
        (27, "rejected-blob"),
        (28, "transport-nul"),
    ] {
        let life = Life::new(lab, n, label)?;
        life.issue(lab)?;
        life.consume(c)?;
        let reason = match n {
            24..=26 => {
                let mut reply = tests::proposal(c, &life.material, true)?;
                match n {
                    24 => reply.envelope.schema_id = DETAIL.into(),
                    25 => reply.envelope.schema_digest = DETAIL.into(),
                    26 => reply.envelope.payload_sha256 = DETAIL.into(),
                    _ => unreachable!(),
                }
                let detail = c
                    .verify_envelope(RESULT, &reply.envelope)
                    .unwrap_err()
                    .to_string();
                // An invalid Envelope never authorizes a blob read.
                reply.candidate = None;
                reply.rejection = Some(detail.clone());
                let obs = Observation::from_wire(Ok(reply));
                let evidence = record(lab, &life, c, &obs, "invalid_response")?;
                assert_eq!(evidence["detail"], detail);
                "invalid_response"
            }
            27 => {
                let mut reply = tests::proposal(c, &life.material, true)?;
                let result = c.verify_envelope(RESULT, &reply.envelope)?;
                let digest = result["outputs"][0]["digest"].as_str().unwrap();
                let path = worker_rpc::artifact_path(&life.dir, digest).map_err(worker_rpc::err)?;
                fs::write(&path, reply.candidate.take().unwrap())?;
                let original = language_worker::inference::bounded(&path)?;
                assert_eq!(digest, sha256(&original));
                assert_eq!(result["outputs"][0]["byte_length"], original.len());
                // The original location is gone before review and replay.
                fs::rename(&path, life.dir.join("retrieved-blob.bin"))?;
                reply.candidate = Some(original);
                reply.rejection = Some(DETAIL.into());
                let obs = Observation::from_wire(Ok(reply));
                // Losing the rejection must not promote this valid proposal.
                let before = life.events(lab)?;
                for (label, replacement) in [("missing", None), ("wrong_type", Some(json!(false)))]
                {
                    let mut invalid = obs.clone();
                    let info = invalid.info.as_object_mut().unwrap();
                    info.remove("rejection");
                    if let Some(value) = replacement {
                        info.insert("rejection".into(), value);
                    }
                    let denied = life.record(c, invalid).unwrap_err().to_string();
                    assert_eq!(denied, "missing or malformed RPC rejection");
                    assert_eq!(life.events(lab)?, before);
                    assert_eq!(life.counts(lab)?, (0, 0));
                    lab.evidence(
                        json!({"life":life.life,"malformed_rejection":label,"refused":denied}),
                    )?;
                }
                let evidence = record(lab, &life, c, &obs, "rpc_rejected")?;
                assert_eq!(evidence["status"], "proposed");
                assert_eq!(evidence["rpc_rejection"], DETAIL);
                duplicates(lab, &life, c, &obs)?;
                "rpc_rejected"
            }
            28 => {
                let obs = Observation::from_wire(Err(DETAIL.into()));
                let evidence = record(lab, &life, c, &obs, "no_response")?;
                assert_eq!(evidence["detail"], DETAIL);
                "no_response"
            }
            _ => unreachable!(),
        };
        let expected = format!("at_receive.{reason}");
        assert_eq!(life.cli(lab, "decide", &[])?.json()?["decision"], expected);
        life.finish(lab, &expected, COMPLETE)?;
    }
    Ok(())
}

fn swapped(
    lab: &Lab,
    life: &Life,
    c: &Contracts,
    pending: &Cancellation,
    end: Instant,
) -> Result<String> {
    let target = &pending.target;
    let mut task = life.material["task"].clone();
    let mut control = life.material["control"].clone();
    task["attempt_id"] = json!("attempt.replaced");
    control["attempt_id"] = task["attempt_id"].clone();
    let bytes = serde_json::to_vec(&task)?;
    control["task_sha256"] = json!(sha256(&bytes));
    let raw = serde_json::to_vec(&control)?;
    let job = Job::validate(c, &bytes, &target.view, &target.intent)?;
    job.check(&serde_json::from_value(c.validate_language_control(&raw)?)?)?;
    assert_ne!(task["attempt_id"], life.material["task"]["attempt_id"]);
    assert_eq!(task["identity"], life.material["task"]["identity"]);
    let task_file = pending.input.join("task.json");
    let control_file = pending.input.join("control.json");
    // The regular publisher has already committed the cancellation and
    // completed its first file check. No timing or hook inside production code.
    fs::write(&task_file, &bytes)?;
    fs::write(&control_file, &raw)?;
    let failed = pending.notify(NOWHERE.parse()?, Path::new("absent-keys"), end);
    assert_eq!(fs::read(&task_file)?, bytes);
    assert_eq!(fs::read(&control_file)?, raw);
    let error = failed.unwrap_err().to_string();
    assert_eq!(
        error,
        "cancellation task differs from committed publication"
    );
    assert!(
        !pending
            .input
            .join(format!("cancel-{}.json", target.id))
            .try_exists()?
    );
    save(
        &life.dir.join("substitution.json"),
        &json!({"task":task,"control":control}),
    )?;
    lab.evidence(json!({"life":life.life,"preflight":true,"rejected_before_send":error,
        "original":sha256(&target.task),"substitute":sha256(&bytes),"control_unchanged":sha256(&raw)}))?;
    fs::write(task_file, &target.task)?;
    fs::write(control_file, &target.control)?;
    Ok(error)
}

pub fn cancellations(lab: &Lab, c: &Contracts) -> Result<()> {
    for (n, label) in [
        (29, "swapped-target"),
        (30, "cancel-nul"),
        (31, "cancel-offered"),
        (32, "boot-nul"),
        (33, "wrong-ack"),
        (34, "busy-control"),
    ] {
        let life = Life::new(lab, n, label)?;
        life.issue(lab)?;
        life.consume(c)?;
        let obs = Observation::from_wire(Ok(tests::proposal(c, &life.material, true)?));
        record(lab, &life, c, &obs, "eligible")?;
        let mut publisher = life.session(c)?;
        let id = format!("stop.{n}");
        let (status, pending) = publisher.begin_cancellation(life.id(), &id, 2)?;
        assert_eq!(status["cancellation"], 2);
        let notification = pending.ok_or("missing notification")?;
        let (pending, end) = notification.send?;
        let target = &pending.target;
        assert_eq!(target.id, id);
        assert_eq!(target.generation, 2);
        for (name, raw) in [
            ("task", &target.task),
            ("view", &target.view),
            ("intent", &target.intent),
            ("control", &target.control),
        ] {
            assert_eq!(fs::read(pending.input.join(format!("{name}.json")))?, *raw);
        }
        let before = life.events(lab)?;
        assert_eq!(before.len(), 4);
        assert_eq!(before[3]["stage"], "cancel");
        let fence = &before[3]["body"];
        assert_eq!(fence["cancel_id"], id);
        assert_eq!(fence["generation"], 2);
        assert_eq!(fence["check"]["files"], true);
        let t = &life.material["task"];
        let ack = json!({"request_id":id,"task_id":t["task_id"],"attempt_id":t["attempt_id"],
            "worker_boot_id":DETAIL,"cancellation_generation":2,"disposition":3});
        let (reply, diagnostic): (Result<Value>, String) = match n {
            29 => {
                let why = swapped(lab, &life, c, &pending, end)?;
                (Err(why.clone().into()), why)
            }
            30 => (Err(DETAIL.into()), DETAIL.into()),
            31 => (Err("offered".into()), "offered".into()),
            32 => (Ok(ack.clone()), String::new()),
            33 => {
                let mut wrong = ack.clone();
                wrong["attempt_id"] = json!("attempt.other");
                (Ok(wrong), "cancel acknowledgment mismatch".into())
            }
            34 => {
                let lock = fs::File::create(pending.input.join("control.lock"))?;
                lock.lock()?;
                let result = pending.notify(NOWHERE.parse()?, Path::new("absent-keys"), end);
                let why = result.as_ref().unwrap_err().to_string();
                assert!(why.starts_with("cancellation control lock:"));
                (result, why)
            }
            _ => unreachable!(),
        };
        let done = publisher.finish_cancellation(life.id(), reply, &notification.timing)?;
        assert_eq!(done["cancel_rpc"], n == 32);
        let after = life.events(lab)?;
        assert_eq!(after.len(), 5);
        assert_eq!(&after[..4], before);
        assert_eq!(after[4]["stage"], "cancel_rpc");
        let outcome = &after[4]["body"];
        assert_eq!(
            outcome["notification"]["cancel_ack"],
            status["commit_ack"]["at"]
        );
        assert_eq!(outcome["acknowledged"], n == 32);
        match n {
            30 => assert_eq!(unpack(outcome, &["reason"])?["reason"], DETAIL),
            32 => assert_eq!(unpack(outcome, &["ack"])?["ack"], ack),
            _ => {
                assert_eq!(outcome["reason"], diagnostic);
                assert!(outcome.get("ack").is_none() && outcome.get("rpc_metadata_json").is_none());
            }
        }
        let again = life
            .cli(lab, "cancel", &[&id, "2", NOWHERE, "absent-keys"])?
            .json()?;
        assert_eq!(again["cancel_rpc"], n == 32);
        assert_eq!(again["cancellation"], 2);
        assert_eq!(life.events(lab)?, after);
        assert!(contract::unchanged(&pending.input, &life.material));
        assert!(
            !pending
                .input
                .join(format!("cancel-{id}.json"))
                .try_exists()?
        );
        assert_eq!(
            life.cli(lab, "recover", &[])?.json()?["decision"],
            "cancelled"
        );
        lab.evidence(json!({"life":life.life,"synthetic_proposal":true,"synthetic_cancel_reply":matches!(n,30..=33),
            "cancel_preserved":true,"acknowledged":n==32,"diagnostic":diagnostic,"cancel_files":0}))?;
        life.finish(lab, "cancelled", CANCELLED)?;
    }
    Ok(())
}
