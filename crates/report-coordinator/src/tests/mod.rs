//! Independent v2 inputs to the receipt boundary. No worker, clock override,
//! decoded source rows or pre-decided archive are injected in the binary.
use super::*;
use contract::{logical, review_received};
use language_worker::{Job, OUTPUT, RESULT};
use worker_rpc::coordinator::response::Reply;
mod metadata;

#[test]
fn all_external_packages_are_already_locked() -> Result<()> {
    fn external(lock: &str) -> Result<std::collections::BTreeSet<[String; 4]>> {
        let v: toml::Value = toml::from_str(lock)?;
        Ok(v["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p.get("source").is_some())
            .map(|p| {
                ["name", "version", "source", "checksum"]
                    .map(|key| p[key].as_str().unwrap().to_owned())
            })
            .collect())
    }
    let root = include_str!("../../../../Cargo.lock");
    let unique = external(include_str!("../../Cargo.lock"))?;
    let allowed = external(root)?;
    assert!(!unique.is_empty());
    assert_eq!(
        sha256(root.as_bytes()),
        "sha256:ba71235fe27b6cb1d4b9678c694a40bf162b9d583c912d3ab9cf01da3a06b395"
    );
    assert_eq!(
        sha256(include_bytes!("../../../../Cargo.toml")),
        "sha256:b2f761803712ce734c37fb5854f148bf29a724e5ef2843355fb533d87b143b4e"
    );
    assert!(
        unique.is_subset(&allowed),
        "{:?}",
        unique.difference(&allowed).collect::<Vec<_>>()
    );
    println!(
        "checked {} distinct external packages against {} root lock entries",
        unique.len(),
        allowed.len()
    );
    Ok(())
}

pub(super) fn fixture(c: &Contracts) -> Result<(Job, Value)> {
    let mut m = json!({});
    for name in contract::PARTS {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../language-worker/fixtures/{name}.json"));
        m[name] = emo_contracts::parse_bounded_json(&fs::read(p)?)?;
    }
    let statement = json!(["result.sample"]);
    m["view"]["selected_memory_evidence_ids"] = statement.clone();
    m["view"]["items"][0]["memory_evidence_ids"] = statement.clone();
    m["intent"]["selected_memory_ids"] = statement.clone();
    m["intent"]["selected_claims"][0]["evidence_event_ids"] = statement;
    for (n, key) in ["view", "intent"].iter().enumerate() {
        let raw = serde_json::to_vec(&m[*key])?;
        m["task"]["inputs"][n]["digest"] = json!(sha256(&raw));
        m["task"]["inputs"][n]["byte_length"] = json!(raw.len());
    }
    for key in ["task", "view", "intent"] {
        m["control"][format!("{key}_sha256")] = json!(sha256(&serde_json::to_vec(&m[key])?));
    }
    let job = Job::validate(
        c,
        &serde_json::to_vec(&m["task"])?,
        &serde_json::to_vec(&m["view"])?,
        &serde_json::to_vec(&m["intent"])?,
    )?;
    job.check(&serde_json::from_value(m["control"].clone())?)?;
    Ok((job, m))
}

pub(super) fn proposal(c: &Contracts, m: &Value, with_span: bool) -> Result<Reply> {
    let original = emo_contracts::parse_bounded_json(include_bytes!(
        "../../../episode-memory/src/verbal/proposal.json"
    ))?;
    let t = &m["task"];
    let id = sha256(
        format!(
            "{}:{}:{}",
            t["task_id"],
            t["attempt_id"],
            m["control"]["task_sha256"].as_str().unwrap()
        )
        .as_bytes(),
    );
    let suffix = &id[7..39];
    let mut r = original["worker_result"].clone();
    let mut a = original["candidate"].clone();
    for body in [&mut r, &mut a] {
        for key in ["identity", "task_id", "attempt_id", "read_set"] {
            body[key] = t[key].clone();
        }
        body["based_on"] = t["state"].clone();
        body["provenance"]["created_sim_time_ms"] = t["clock"]["sim_time_ms"].clone();
    }
    r["record_id"] = json!(format!("result.{suffix}"));
    r["source"]["source_boot_id"] = json!(format!("boot.{suffix}"));
    a["created_sim_time_ms"] = t["clock"]["sim_time_ms"].clone();
    a["payload_id"] = json!(format!("utterance.{suffix}"));
    a["communication_intent_id"] = m["intent"]["communication_intent_id"].clone();
    let claim = &m["intent"]["selected_claims"][0];
    let sentence = claim["content"].as_str().unwrap();
    a["claim_spans"][0]["grounded_evidence_event_ids"] = claim["evidence_event_ids"].clone();
    a["claim_spans"][0]["end"] = json!(2 + sentence.chars().count());
    a["text"] = json!(format!("話🙂{sentence}。区間外"));
    if !with_span {
        a["text"] = json!("まだ分からない。");
        a["claim_spans"] = json!([]);
    }
    r["outputs"][0]["artifact_id"] = a["payload_id"].clone();
    bind(c, r, Some(&a))
}

pub(super) fn bind(c: &Contracts, mut result: Value, output: Option<&Value>) -> Result<Reply> {
    let candidate = output.map(serde_json::to_vec).transpose()?;
    if let Some(bytes) = &candidate {
        c.validate_record(OUTPUT, bytes)?;
        result["outputs"][0]["digest"] = json!(sha256(bytes));
        result["outputs"][0]["byte_length"] = json!(bytes.len());
    }
    let bytes = serde_json::to_vec_pretty(&result)?;
    let envelope = worker_rpc::envelope(c, RESULT, bytes).map_err(worker_rpc::err)?;
    c.verify_envelope(RESULT, &envelope)?;
    Ok(Reply {
        envelope,
        candidate,
        rejection: None,
    })
}

#[test]
fn inner_changes_with_correct_digests() -> Result<()> {
    let c = Contracts::new()?;
    let (job, m) = fixture(&c)?;
    let reply = proposal(&c, &m, true)?;
    let review = |r: &Reply| review_received(&c, &job, &m, r);
    let outcome = review(&reply)?;
    assert_eq!(outcome["candidate"]["claim_spans"][0]["start"], 2);
    assert_eq!(
        outcome["candidate_utf8_json"].as_str().unwrap().as_bytes(),
        reply.candidate.as_ref().unwrap()
    );
    let none = review(&proposal(&c, &m, false)?)?;
    assert_eq!(none["candidate"]["claim_spans"], json!([]));
    let a = outcome["candidate"].clone();
    let r = outcome["worker_result"].clone();
    for (ptr, replacement) in [
        ("/claim_spans/0/start", json!(3)),
        (
            "/claim_spans/0/grounded_evidence_event_ids",
            json!(["other"]),
        ),
        ("/communication_intent_id", json!("other")),
        ("/based_on/writer_epoch", json!(2)),
        ("/read_set/0/revision", json!(7)),
        ("/created_sim_time_ms", json!(120001)),
        ("/provenance/created_sim_time_ms", json!(120001)),
        ("/provenance/confidence", json!(0.4)),
        ("/model_digest", json!(sha256(b"other"))),
        ("/payload_id", json!("different")),
        ("/text", json!("  invalid")),
    ] {
        let mut changed = a.clone();
        *changed.pointer_mut(ptr).unwrap() = replacement;
        let bad = bind(&c, r.clone(), Some(&changed))?;
        assert!(review(&bad).is_err(), "accepted {ptr}");
    }
    for (ptr, replacement) in [
        ("/source/source_boot_id", json!("other")),
        ("/record_id", json!("other")),
        ("/read_set", json!([])),
        ("/attempt_id", json!("attempt.x")),
        ("/goal_epoch", json!(2)),
        ("/embodiment_epoch", json!(2)),
        ("/cancellation_generation", json!(1)),
        ("/outputs/0/artifact_id", json!("foreign")),
        ("/outputs/0/schema_digest", json!(sha256(b"foreign"))),
        ("/provenance/created_sim_time_ms", json!(120001)),
        ("/elapsed_ms", json!(8000)),
        ("/elapsed_ms", json!(8001)),
    ] {
        let mut changed = r.clone();
        *changed.pointer_mut(ptr).unwrap() = replacement;
        assert!(
            review(&bind(&c, changed, Some(&a))?).is_err(),
            "accepted {ptr}"
        );
    }
    let mut in_time = r.clone();
    in_time["elapsed_ms"] = json!(7999);
    review(&bind(&c, in_time, Some(&a))?)?;
    let mut no_blob = proposal(&c, &m, true)?;
    no_blob.candidate = None;
    assert!(review(&no_blob).is_err());
    let mut malformed = reply;
    let bytes = String::from_utf8(malformed.envelope.payload_utf8_json)?.replacen(
        '{',
        "{\"schema_version\":2,",
        1,
    );
    malformed.envelope.payload_utf8_json = bytes.into_bytes();
    malformed.envelope.payload_sha256 = sha256(&malformed.envelope.payload_utf8_json);
    assert!(review(&malformed).is_err());
    Ok(())
}

#[test]
fn terminal_reasons_and_logical_boundaries() -> Result<()> {
    let c = Contracts::new()?;
    let (job, mut m) = fixture(&c)?;
    let wire = proposal(&c, &m, true)?;
    let mut r = c.verify_envelope(RESULT, &wire.envelope)?;
    r["outputs"] = json!([]);
    for (status, code, elapsed, ok) in [
        ("failed", "model unavailable", 0, true),
        ("failed", "実\0際\\u0000", 0, true),
        ("failed", " \n\t", 0, false),
        ("failed", "cancelled", 0, false),
        ("cancelled", "cancelled", 1, true),
        ("cancelled", "model unavailable", 0, false),
        ("cancelled", "wall_budget_exceeded", 7999, false),
        ("cancelled", "wall_budget_exceeded", 8000, true),
    ] {
        r["status"] = json!(status);
        r["elapsed_ms"] = json!(elapsed);
        r["error_code"] = json!(code);
        let valid = review_received(&c, &job, &m, &bind(&c, r.clone(), None)?).is_ok();
        assert_eq!(valid, ok, "{status}/{code} at {elapsed}");
    }
    for (n, ok) in [
        (119999, false),
        (120000, true),
        (127999, true),
        (128000, true),
        (128001, false),
    ] {
        assert_eq!(logical(&m, n), ok);
    }
    for field in [
        "/task/valid_until_sim_time_ms",
        "/intent/expires_sim_time_ms",
    ] {
        *m.pointer_mut(field).unwrap() = json!(127999);
        assert!(!logical(&m, 128000));
        *m.pointer_mut(field).unwrap() = json!(128000);
    }
    Ok(())
}

#[test]
fn exact_blobs_and_original_envelope() -> Result<()> {
    let c = Contracts::new()?;
    let (job, m) = fixture(&c)?;
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("inputs");
    contract::prepare(&input, &m)?;
    assert!(contract::unchanged(&input, &m));
    assert!(contract::prepare(&input, &m).is_err());
    let (saved, request) = contract::request(&c, &m)?;
    assert_eq!(
        request.payload_utf8_json,
        fs::read(input.join("task.json"))?
    );
    for name in ["view", "intent", "control"] {
        let path = input.join(format!("{name}.json"));
        let mut raw = fs::read(&path)?;
        assert_eq!(saved[name]["bytes_utf8"].as_str().unwrap().as_bytes(), raw);
        raw.push(b' ');
        fs::write(&path, &raw)?;
        assert!(!contract::unchanged(&input, &m));
        fs::write(&path, &raw[..raw.len() - 1])?;
    }
    let proposed = proposal(&c, &m, true)?;
    let mut result = c.verify_envelope(RESULT, &proposed.envelope)?;
    let original = proposed.candidate.as_ref().unwrap();
    let parsed = c.validate_record(OUTPUT, original)?;
    let mut extra = result.clone();
    let second = extra["outputs"][0].clone();
    extra["outputs"].as_array_mut().unwrap().push(second);
    assert!(review_received(&c, &job, &m, &bind(&c, extra, Some(&parsed))?).is_err());
    // New byte_length, blob digest and Envelope digest, same JSON value.
    let mut changed = original.clone();
    changed.push(b' ');
    assert_eq!(parsed, c.validate_record(OUTPUT, &changed)?);
    result["outputs"][0]["byte_length"] = json!(changed.len());
    result["outputs"][0]["digest"] = json!(sha256(&changed));
    let envelope =
        worker_rpc::envelope(&c, RESULT, serde_json::to_vec(&result)?).map_err(worker_rpc::err)?;
    let receipt = Reply {
        envelope,
        candidate: Some(changed),
        rejection: None,
    };
    assert!(review_received(&c, &job, &m, &receipt).is_err());
    let before = proposed.envelope.clone();
    let captured = Observation::from_wire(Ok(proposed));
    assert_eq!(captured.payload, Some(before.payload_utf8_json));
    assert_eq!(captured.info["envelope"]["schema_id"], before.schema_id);
    assert_eq!(
        captured.info["envelope"]["schema_digest"],
        before.schema_digest
    );
    assert_eq!(
        captured.info["envelope"]["payload_sha256"],
        before.payload_sha256
    );
    Ok(())
}
