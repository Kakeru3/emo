use super::*;
use emo_contracts::sha256;

// A fixed synthetic Job::result with repeated Unicode text. Reconstruct its
// inputs from the worker fixtures, independently of the stored lineage.
fn fixture(c: &Contracts) -> Result<(Job, Value, Value)> {
    let mut task = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/task.json"
    ))?;
    let mut view = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/view.json"
    ))?;
    let mut intent = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/intent.json"
    ))?;
    let mut control = parse_bounded_json(include_bytes!(
        "../../../language-worker/fixtures/control.json"
    ))?;
    view["selected_memory_evidence_ids"] = json!(["event.1"]);
    view["items"][0]["memory_evidence_ids"] = json!(["event.1"]);
    intent["selected_memory_ids"] = json!(["event.1"]);
    intent["selected_claims"][0]["evidence_event_ids"] = json!(["event.1"]);
    intent["selected_claims"][0]["content"] = json!("休みたい");
    let vb = serde_json::to_vec(&view)?;
    let ib = serde_json::to_vec(&intent)?;
    for (n, bytes) in [&vb, &ib].into_iter().enumerate() {
        task["inputs"][n]["digest"] = json!(sha256(bytes));
        task["inputs"][n]["byte_length"] = json!(bytes.len());
    }
    let tb = serde_json::to_vec(&task)?;
    control["task_sha256"] = json!(sha256(&tb));
    control["view_sha256"] = json!(sha256(&vb));
    control["intent_sha256"] = json!(sha256(&ib));
    let job = Job::validate(c, &tb, &vb, &ib)?;
    let m = json!({"id":"report.test","source_episode":"ep.test","task":task,"view":view,
        "intent":intent,"control":control,"prompt":job.prompt()?});
    Ok((job, m, parse_bounded_json(include_bytes!("proposal.json"))?))
}

fn bind_raw(w: &mut Value, raw: String) {
    let output = &mut w["worker_result"]["outputs"][0];
    output["digest"] = json!(sha256(raw.as_bytes()));
    output["byte_length"] = json!(raw.len());
    w["candidate_utf8_json"] = json!(raw);
}

fn rehash(w: &mut Value) -> Result<()> {
    let raw = serde_json::to_string(&w["candidate"])?;
    bind_raw(w, raw);
    Ok(())
}

fn never_issue() -> Result<Value> {
    panic!("existing row must not trigger inference or an offer")
}

#[test]
fn preserve_proposals_and_terminal_no_output() -> Result<()> {
    let c = Contracts::new()?;
    let (job, m, mut worker) = fixture(&c)?;
    let round_trip = |w: &Value, expected: Option<&str>| -> Result<()> {
        let (report, selected) = archive(&c, &job, &m, w)?;
        assert_eq!(selected.as_deref(), expected);
        assert_eq!(report["selected_span"], json!(expected));
        assert_eq!(report["offered"], expected.is_some());
        let row = (serde_json::to_vec_pretty(&report)?, selected);
        assert_eq!(
            reuse_or_issue(&c, &job, &m, Some(row), never_issue)?,
            report
        );
        let wrong = (serde_json::to_vec(&report)?, Some("".into()));
        assert!(reuse_or_issue(&c, &job, &m, Some(wrong), never_issue).is_err());
        Ok(())
    };
    round_trip(&worker, Some("休みたい"))?;
    worker["worker_result"]["elapsed_ms"] = json!(job.budget_ms() - 1);
    worker["candidate"]["claim_spans"] = json!([]);
    worker["candidate"]["text"] = json!("判断を保留します。");
    rehash(&mut worker)?;
    round_trip(&worker, None)?;
    worker["candidate"] = Value::Null;
    worker["candidate_utf8_json"] = Value::Null;
    worker["worker_result"]["outputs"] = json!([]);
    let budget = job.budget_ms();
    for (status, reason, elapsed, valid) in [
        ("failed", "llama_cpp_failed", 1, true),
        ("cancelled", "cancelled", 0, true),
        ("cancelled", "wall_budget_exceeded", budget, true),
        ("cancelled", "wall_budget_exceeded", budget + 1, true),
        ("cancelled", "wall_budget_exceeded", budget - 1, false),
        ("cancelled", "llama_cpp_failed", 1, false),
        ("failed", "stale_source_state", 1, false),
        ("failed", "", 1, false),
    ] {
        worker["worker_result"]["status"] = json!(status);
        worker["worker_result"]["error_code"] = json!(reason);
        worker["worker_result"]["elapsed_ms"] = json!(elapsed);
        if valid {
            round_trip(&worker, None)?;
        } else {
            assert!(
                archive(&c, &job, &m, &worker).is_err(),
                "{status} {reason} {elapsed}"
            );
        }
    }
    Ok(())
}

#[test]
fn reject_worker_and_rehashed_candidate_changes() -> Result<()> {
    let c = Contracts::new()?;
    let (job, m, worker) = fixture(&c)?;
    for (path, value) in [
        ("/mode", json!("OTHER")),
        ("/lineage/allowed_memory_ids", json!([])),
        ("/lineage/source_self_model_id", json!("other")),
        ("/lineage/view_sha256", json!(sha256(b"other"))),
        ("/worker_result/attempt_id", json!("other")),
        ("/worker_result/read_set", json!([])),
        ("/worker_result/goal_epoch", json!(2)),
        ("/worker_result/cancellation_generation", json!(1)),
        ("/worker_result/model_artifact_id", json!("other")),
        (
            "/worker_result/provenance/created_sim_time_ms",
            json!(120001),
        ),
        ("/worker_result/elapsed_ms", json!(job.budget_ms())),
        ("/worker_result/elapsed_ms", json!(1.5)),
        ("/worker_result/error_code", json!("failed")),
        ("/worker_result/outputs/0/artifact_id", json!("other")),
        ("/worker_result/outputs/0/byte_length", json!(1)),
        ("/worker_result/outputs/0/digest", json!(sha256(b"other"))),
        ("/candidate_utf8_json", json!("{}")),
        ("/candidate/based_on/state_revision", json!(1201)),
        ("/candidate/communication_intent_id", json!("other")),
        ("/candidate/model_digest", json!(sha256(b"other"))),
        (
            "/candidate/claim_spans/0/grounded_evidence_event_ids",
            json!(["other"]),
        ),
        ("/candidate/claim_spans/0/start", json!(1)),
        ("/candidate/claim_spans", json!([])),
        ("/candidate/text", json!("別の文")),
    ] {
        let mut w = worker.clone();
        *w.pointer_mut(path).unwrap() = value;
        if path.starts_with("/candidate/") {
            rehash(&mut w)?;
        }
        assert!(archive(&c, &job, &m, &w).is_err(), "{path}");
    }
    // Outer whitespace is harmless, but the embedded UTF-8 bytes must match
    // the generator even if their length and digest have been updated.
    let mut w = worker.clone();
    bind_raw(&mut w, serde_json::to_string_pretty(&worker["candidate"])?);
    assert!(archive(&c, &job, &m, &w).is_err());
    let mut w = worker.clone();
    w["candidate"]["created_sim_time_ms"] = json!(120001);
    w["candidate"]["provenance"]["created_sim_time_ms"] = json!(120001);
    w["worker_result"]["provenance"]["created_sim_time_ms"] = json!(120001);
    rehash(&mut w)?;
    assert!(archive(&c, &job, &m, &w).is_err());
    let mut w = worker;
    // Both spans select the exact claim. Only the first occurrence was generated.
    w["candidate"]["claim_spans"][0]["start"] = json!(7);
    w["candidate"]["claim_spans"][0]["end"] = json!(11);
    rehash(&mut w)?;
    assert!(archive(&c, &job, &m, &w).is_err());
    Ok(())
}

#[test]
fn existing_row_is_final_even_on_disagreement_or_malformed_json() -> Result<()> {
    let c = Contracts::new()?;
    let (job, m, worker) = fixture(&c)?;
    let (report, sentence) = archive(&c, &job, &m, &worker)?;
    assert_eq!(
        reuse_or_issue(&c, &job, &m, None, || Ok(report.clone()))?,
        report
    );
    let rejects = |bytes| {
        let row = (bytes, sentence.clone());
        assert!(reuse_or_issue(&c, &job, &m, Some(row), never_issue).is_err());
    };
    let null_sentence = (serde_json::to_vec(&report)?, None);
    assert!(reuse_or_issue(&c, &job, &m, Some(null_sentence), never_issue).is_err());
    for (path, value) in [
        ("/id", json!("other")),
        ("/source_episode", json!("other")),
        ("/actual_material/control/sim_ms", json!(120001)),
        ("/selected_span", Value::Null),
        ("/offered", json!(false)),
        ("/worker/candidate/text", json!("別の文")),
        ("/worker/lineage/source_workspace_id", json!("other")),
    ] {
        let mut changed = report.clone();
        *changed.pointer_mut(path).unwrap() = value;
        rejects(serde_json::to_vec(&changed)?);
    }
    let raw = serde_json::to_string(&report)?;
    for replacement in [
        "",
        r#""offered":true,"offered":true,"#,
        r#""offered":true,"extra":null,"#,
    ] {
        let changed = raw.replacen(r#""offered":true,"#, replacement, 1);
        assert_ne!(raw, changed);
        rejects(changed.into_bytes());
    }
    rejects(b"{".to_vec());
    Ok(())
}
