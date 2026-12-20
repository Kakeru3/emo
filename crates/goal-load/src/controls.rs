//! Public no-inference controls. These helpers do not enter measure().
use crate::{
    Result, SECOND, STEP, archive, bytes,
    ledger::{self, Files, Node, Pin},
    lines,
    monitor::{self, Action, Event, Journal, Parent},
    now,
    plan::{self, Stage},
    process::{self, Context},
    report, require,
    timing::{self, Row},
    verbal::{self, Reply, Request},
};
use emo_contracts::{Contracts, sha256};
use emo_interests::goal_clock::Clock;
use language_worker::{MODEL_ID, MODEL_SHA256, OUTPUT};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, thread, time::Instant};

pub fn synthetic_series(stage: &Stage) -> Result<(Vec<Row>, Vec<u8>, plan::Counts)> {
    let mut plain = Clock::new(stage.setup.clone())?;
    let mut timed = Clock::new(stage.setup.clone())?;
    let origin = Instant::now();
    let mut rows = vec![];
    for due in &stage.cycles {
        let actual = plain.apply(due.input.clone())?;
        let mut row = timing::attempt(&mut timed, origin, stage.level, due, 0, 1, None)?;
        require(
            timed.history().last() == Some(actual)
                && row.error.is_none()
                && row.start.is_some() == actual.review.is_some()
                && row
                    .start
                    .is_none_or(|at| row.enter <= at && at <= row.finish),
            "actual marker or comparison mismatch",
        )?;
        // Discard physical readings. Only invented nanoseconds enter the
        // scheduling controls and SELF_TEST journals below.
        row.wake = row.due;
        row.published = row.due + 1;
        row.enter = row.due + 2;
        row.start = due.trigger.map(|_| row.due + 3);
        row.finish = row.due + 4;
        rows.push(row);
    }
    let saved = timed.save()?;
    require(
        plain.save()? == saved
            && Clock::restore(&stage.setup, plain.position().head, &saved)?.history()
                == timed.history(),
        "save or restore mismatch",
    )?;
    let mut stamp = Some(origin);
    let mut bad = stage.cycles[0].input.clone();
    require(
        timed.apply_timed(bad.clone(), &mut stamp).is_err() && stamp.is_none(),
        "stale entry marker",
    )?;
    let mut clock = Clock::new(stage.setup.clone())?;
    bad.expected.goal_epoch += 1;
    stamp = Some(origin);
    require(
        clock.apply_timed(bad, &mut stamp).is_err() && stamp.is_none(),
        "pre-entry failure marker",
    )?;
    clock.apply_timed(stage.cycles[0].input.clone(), &mut stamp)?;
    require(stamp.is_some(), "initial marker")?;
    clock.apply_timed(stage.cycles[1].input.clone(), &mut stamp)?;
    require(stamp.is_none(), "quiet cycle retained marker")?;
    Ok((rows, saved, plan::check_history(plain.history())?))
}

pub fn timing_cases(stage: &Stage, rows: &[Row], saved: &[u8]) -> Result<Value> {
    let mut delayed = rows.to_vec();
    let mut results = vec![];
    for (i, delay, late) in [
        (4, 199_999_999, 0),
        (9, 200_000_000, 1),
        (14, 200_000_001, 2),
    ] {
        let start = delayed[i].due + delay;
        delayed[i].published = start - 2;
        delayed[i].enter = start - 1;
        delayed[i].start = Some(start);
        delayed[i].finish = start;
        let wake = start + 1;
        for ordinal in 1..=2 {
            let next = &mut delayed[i + ordinal];
            next.wake = wake;
            next.within_wake = ordinal as u64;
            next.published = wake + ordinal as u64;
            next.enter = next.published;
            next.finish = next.enter;
        }
        let audit = timing::audit(stage, 0, 61 * SECOND, &delayed, Some(saved), false)?;
        let totals = timing::summarize(&audit.events, audit.timing_complete)?;
        let primary = &totals["primary"];
        require(
            primary["N"] == 120
                && primary["L"] == late
                && primary["at_most_one_percent"] == (late <= 1)
                && primary["max_ns"] == delay
                && totals["including_initial"]["N"] == 121
                && totals["multiple_reasons"]["N"] == 18
                && audit
                    .events
                    .iter()
                    .any(|e| e.t == i as u64 + 1 && e.from_publication_ns == Some(2)),
            "threshold controls",
        )?;
        results.push(primary.clone());
    }
    require(
        !timing::lagged(0, 1, 2 * SECOND + STEP)? && timing::lagged(0, 1, 2 * SECOND + STEP + 1)?,
        "lag limit",
    )?;
    Ok(json!({"boundaries":results,"lag_limit_checked":true}))
}

// Construct the expected no-span, no-memory proposal or wall timeout by
// hand. Job::validate_fixed_result remains the sole acceptance path.
pub fn response(c: &Contracts, r: &Request, proposal: bool) -> Result<Value> {
    let task: Value = serde_json::from_str(&r.task)?;
    let view: Value = serde_json::from_str(&r.view)?;
    let intent: Value = serde_json::from_str(&r.intent)?;
    let digest = sha256(r.task.as_bytes());
    let id =
        &sha256(format!("{}:{}:{}", task["task_id"], task["attempt_id"], digest).as_bytes())[7..39];
    let provenance = json!({"kind":"inferred","source_event_ids":[],"confidence":0,"created_sim_time_ms":120000});
    let candidate = if proposal {
        json!({
            "schema_version":2,"kind":"utterance_output","payload_id":format!("utterance.{id}"),
            "identity":task["identity"],"task_id":task["task_id"],"attempt_id":task["attempt_id"],
            "based_on":task["state"],"created_sim_time_ms":120000,"model_artifact_id":MODEL_ID,
            "model_digest":MODEL_SHA256,"read_set":task["read_set"],"provenance":provenance,
            "direct_state_write_authority":false,"new_external_evidence_credit":false,
            "communication_intent_id":intent["communication_intent_id"],"input_scope":"verbal_report_view",
            "text":"Perhaps I need some rest.","span_unit":"unicode_code_point","claim_spans":[],
            "fact_policy":"evidence_bound_no_fabrication","direct_dispatch_allowed":false
        })
    } else {
        Value::Null
    };
    let raw = bytes(&candidate)?;
    let outputs = if proposal {
        json!([{"artifact_id":candidate["payload_id"],"digest":sha256(&raw),"byte_length":raw.len(),
        "media_type":"application/json","schema_id":OUTPUT,"schema_digest":c.schema_digest(OUTPUT)?}])
    } else {
        json!([])
    };
    let worker = json!({
        "schema_version":2,"kind":"worker_result","record_id":format!("result.{id}"),"identity":task["identity"],
        "source":{"source_id":"reference_language_worker","source_boot_id":format!("boot.{id}"),"source_seq":1},
        "task_id":task["task_id"],"attempt_id":task["attempt_id"],"based_on":task["state"],
        "embodiment_epoch":1,"goal_epoch":1,"cancellation_generation":0,"read_set":task["read_set"],
        "status":if proposal{"proposed"}else{"cancelled"},"outputs":outputs,"provenance":provenance,
        "model_artifact_id":MODEL_ID,"elapsed_ms":if proposal{1100}else{8000},
        "error_code":(!proposal).then_some("wall_budget_exceeded")
    });
    Ok(
        json!({"candidate":candidate,"candidate_utf8_json":proposal.then(||String::from_utf8(raw)).transpose()?,
        "worker_result":worker,"mode":"REFERENCE_ONLY","qualification":"unqualified_local_inference",
        "lineage":{"task_sha256":digest,"view_sha256":sha256(r.view.as_bytes()),"intent_sha256":sha256(r.intent.as_bytes()),
            "model_sha256":MODEL_SHA256,"source_workspace_id":view["source_workspace_id"],
            "source_self_model_id":view["source_self_model_id"],"verbal_report_view_id":view["verbal_report_view_id"],
            "allowed_memory_ids":[]}}),
    )
}

pub fn reply_cases(c: &Contracts, jobs: &[Request]) -> Result<Value> {
    let r = &jobs[0];
    let mut proposal = response(c, r, true)?;
    let raw = bytes(&proposal)?;
    let answer = verbal::reply(c, r, &raw);
    let timeout = verbal::reply(c, r, &bytes(&response(c, r, false)?)?);
    require(
        answer.timely_proposal(8 * SECOND - 1)
            && !answer.timely_proposal(8 * SECOND)
            && matches!(&timeout,Reply::Valid{status,error:Some(reason),elapsed_ms:8000,outputs:0} if status=="cancelled"&&reason=="wall_budget_exceeded"),
        "deadline classification",
    )?;
    require(
        verbal::reply(c, &jobs[1], &raw) == Reply::Invalid
            && verbal::reply(c, r, &[]) == Reply::NoResponse,
        "wrong request or empty response",
    )?;
    let mut duplicate = b"{\"mode\":\"REFERENCE_ONLY\",".to_vec();
    duplicate.extend_from_slice(&raw[1..]);
    require(
        verbal::reply(c, r, &duplicate) == Reply::Invalid,
        "duplicate field",
    )?;
    proposal["candidate"]["direct_state_write_authority"] = json!(true);
    require(
        verbal::reply(c, r, &bytes(&proposal)?) == Reply::Invalid,
        "unauthorized output",
    )?;
    Ok(json!({"proposal":answer,"timeout":timeout,"rejections":3,"empty":"NoResponse"}))
}

pub fn placeholder(path: &Path) -> Pin {
    Pin {
        path: path.into(),
        node: Node {
            device: 0,
            inode: 0,
        },
        length: 0,
        digest: sha256(&[]),
    }
}

fn cli_control(c: &Contracts, stages: &[Stage]) -> Result<Value> {
    let temp = tempfile::tempdir()?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    let root = temp.path().canonicalize()?;
    archive::inputs(&root, stages)?;
    let model = root.join("unregistered");
    archive::put(&model, b"size mismatch")?;
    let files = Files {
        harness: placeholder(&std::env::current_exe()?),
        worker: Pin::load(&ledger::sibling()?)?,
        decoder: placeholder(&root.join("nonexistent-decoder")),
        model: Pin::load(&model)?,
    };
    require(
        !files.decoder.path.try_exists()? && files.model.length == 13,
        "invalid preflight assets",
    )?;
    let boot = process::boot()?;
    let hz = process::tick_rate()?;
    let context = || Context {
        files: &files,
        boot: &boot,
        hz,
        root: &root,
        supervisor: std::process::id(),
    };
    let mut out = archive::create(&root.join("self.workers"))?;
    let origin = Instant::now();
    let mut log = Journal {
        file: &mut out,
        origin,
        written: 0,
    };
    let jobs = &stages[1].requests[..1];
    let mut parent = Parent::new(context(), jobs, c);
    let run = (|| -> Result<()> {
        parent.dispatch(&mut log, 0)?;
        while !parent.idle() {
            require(process::signal() == 0, "interrupted")?;
            parent.poll(&mut log)?;
            thread::sleep(monitor::POLL);
        }
        Ok(())
    })();
    let recovery = parent.close(&mut log);
    run?;
    let events = lines::<Event>(&archive::read(&root.join("self.workers"))?)?;
    let w = report::Window {
        level: 1,
        beginning: 0,
        end: now(origin)?,
        aborted: false,
        recovery: &recovery,
        context: context(),
    };
    let report = report::check(&w, jobs, &events, &[], c)?;
    require(report.complete&&report.launches==1&&events.iter().all(|e|!matches!(e.action,Action::Read{..}))
        && events.iter().any(|e|matches!(&e.action,Action::Received{stderr,..} if stderr.is_empty()))
        && events.iter().any(|e|matches!(&e.action,Action::Checked(Reply::Valid{status,error:Some(code),outputs:0,..}) if status=="failed"&&code=="unregistered model size or file type")),"CLI control failed")?;
    Ok(
        json!({"worker_sha256":files.worker.digest,"status":"failed","reason":"unregistered model size or file type",
        "outputs":0,"candidate":null,"inference_started":false,"fixed_result_checked":true,"reaped":recovery.all_waited}),
    )
}

pub fn preflight() -> Result<Value> {
    process::supervise()?;
    let stages = plan::stages()?;
    let mut summaries = vec![];
    let mut timing_checks = None;
    for stage in &stages {
        let (rows, saved, counts) = synthetic_series(stage)?;
        if stage.level == 0 {
            timing_checks = Some(timing_cases(stage, &rows, &saved)?);
        }
        summaries.push(json!({"level":stage.level,"frames":rows.len(),"reviews":counts,"saved_bytes":saved.len(),"requests":stage.requests.len()}));
    }
    let c = Contracts::new()?;
    Ok(
        json!({"profile":"SELF_TEST","stages":summaries,"synthetic_timing":timing_checks,
        "synthetic_responses":reply_cases(&c,&stages[1].requests)?,"cli":cli_control(&c,&stages)?}),
    )
}
