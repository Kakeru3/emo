//! Cross-checks on otherwise valid, independently sealed event streams.
use super::{
    journal::{proposals, replace_lines, reseal, stop},
    *,
};

fn failure(c: &Contracts, r: &verbal::Request, reason: &str) -> Result<Value> {
    let mut out = response(c, r, false)?;
    let result = &mut out["worker_result"];
    result["status"] = json!("failed");
    result["error_code"] = json!(reason);
    result["elapsed_ms"] = json!(1100);
    let (job, control) = r.job(c)?;
    job.validate_fixed_result(c, &control, &out)?;
    Ok(out)
}

#[test]
fn watch_bounds_and_terminal_reasons() -> Result<()> {
    let c = Contracts::new()?;
    let r = &verbal::requests(&c, 1)?[0];
    let mark = process::MARKER;
    for (reason, before, after) in [
        ("unregistered model size or file type", true, false),
        ("unregistered_model_digest", true, false),
        ("llama_cpp_failed", false, true),
        ("oversize_generated_output", false, true),
        ("empty_or_oversize_generated_output", false, true),
        ("invalid generated utterance", false, true),
        ("Input/output error (os error 5)", true, true),
        ("wall_budget_exceeded", true, true),
    ] {
        let raw = if reason == "wall_budget_exceeded" {
            bytes(&response(&c, r, false)?)?
        } else {
            bytes(&failure(&c, r, reason)?)?
        };
        let valid = |stderr, identified| monitor::receipt(&c, r, &raw, stderr, identified).usable();
        assert_eq!(valid(&[], false), before, "{reason}");
        assert!(!valid(&[], true), "{reason}");
        assert_eq!(valid(mark, false), after, "{reason}");
        assert_eq!(valid(mark, true), after, "{reason}");
    }

    let mut proposal = response(&c, r, true)?;
    proposal["worker_result"]["elapsed_ms"] = json!(538);
    let answer = monitor::receipt(&c, r, &bytes(&proposal)?, mark, true);
    assert!(answer.usable());
    for minimum in [539 * MS - 1, 539 * MS, 539 * MS + 1] {
        let mut times = monitor::DecoderTimes::default();
        times.check_elapsed(&answer, 538 * MS)?;
        times.record_live(470 * MS, 471 * MS);
        times.check_elapsed(&answer, 538 * MS)?;
        assert!(times.check_elapsed(&answer, 538 * MS - 1).is_err());
        let last = 471 * MS + minimum;
        times.record_live(last, last + MS);
        assert_eq!(
            times.check_elapsed(&answer, 1200 * MS).is_ok(),
            minimum < 539 * MS
        );
    }
    for raw in [0, 1 << 8, 255 << 8, libc::SIGKILL, libc::SIGABRT | 0x80] {
        process::check_terminal(raw)?;
    }
    for raw in [0x137f, 0xffff, 0x80, 0x10000, 0x109, -1, i32::MIN] {
        assert!(process::check_terminal(raw).is_err(), "{raw}");
    }
    println!(
        "AC5-7 Watch 538 ms vs 539 ms -1/0/+1 ns, 8 startup reason pairs, exit/signal vs nonterminal and malformed wait encodings"
    );
    Ok(())
}

#[test]
fn resealed_worker_lifetime() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let root = &p.root;
    let stage = &plan::stages()?[2];
    let c = Contracts::new()?;
    let r = &stage.requests[0];
    let original = read(&root.join("sealed.json"))?;
    let baseline = proposals(&p, stage, 124 * SECOND, &c)?;
    for (kind, expected_error) in [
        ("exact minimum", None),
        ("short", Some("elapsed outside")),
        ("missing tick", Some("elapsed outside")),
        ("before spawn", Some("contradictory worker transcript")),
        ("after spawn", Some("contradictory worker transcript")),
        ("fast unobserved", None),
    ] {
        let mut events = baseline.clone();
        let mut out = response(&c, r, true)?;
        match kind {
            "exact minimum" => out["worker_result"]["elapsed_ms"] = json!(539),
            "missing tick" => out["worker_result"]["elapsed_ms"] = json!(530),
            "before spawn" => out = failure(&c, r, "unregistered model size or file type")?,
            "after spawn" => out = failure(&c, r, "llama_cpp_failed")?,
            _ => out["worker_result"]["elapsed_ms"] = json!(1),
        }
        let raw = bytes(&out)?;
        let answer = verbal::reply(&c, r, &raw);
        assert!(answer.usable());
        if matches!(kind, "after spawn" | "fast unobserved") {
            events.retain(|e| e.job != 0 || !matches!(e.action, Action::Read { .. }));
        }
        let mut missing = kind == "missing tick";
        for e in events.iter_mut().filter(|e| e.job == 0) {
            match &mut e.action {
                Action::Read { value, .. } if missing && matches!(value, Observation::Tick(_)) => {
                    *value = Observation::Missing;
                    missing = false;
                }
                Action::Received { stdout, stderr, .. } => {
                    *stdout = raw.clone();
                    if kind == "after spawn" {
                        stderr.clear();
                    }
                }
                Action::Checked(value) => *value = answer.clone(),
                _ => {}
            }
        }
        let mut meta: Seal = decode(&original)?;
        meta.segments[2].worker_events = events.len() as u64;
        replace_lines(&root.join("2.workers"), &events)?;
        let pin = reseal(root, meta)?;
        let result = ledger::inspect(root, &digest, &pin, Mode::SelfTest);
        if let Some(reason) = expected_error {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(reason), "{kind}: {err}");
        } else {
            let report = result?;
            let w = &report["stages"][2]["workers"];
            assert_eq!(report["complete"], true);
            assert_eq!(w["timely_proposals"], 12);
            assert_eq!(w["load_confirmed"], kind == "exact minimum");
        }
    }
    println!(
        "AC5-7 re-sealed 539 ms lower bound accepted. Rejected 1 ms with live samples, 530 ms across a missing tick, inconsistent startup failures. Unobserved fast reply remains unconfirmed"
    );
    Ok(())
}

#[test]
fn resealed_aborted_supervision() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let root = &p.root;
    let stage = &plan::stages()?[2];
    let b = 124 * SECOND;
    let original = read(&root.join("sealed.json"))?;
    let cycles = root.join("2.cycles");
    let rows = lines::<timing::Row>(&read(&cycles)?)?;
    let all = proposals(&p, stage, b, &Contracts::new()?)?;
    for (kind, n, reason) in [
        ("full load", 4, Some("supervisor lag")),
        ("busy after cutoff", 4, Some("supervisor lag")),
        ("exact lag", 80, None),
        ("lag by one ns", 80, Some("supervisor lag")),
        ("failed head", 80, Some("supervisor lag")),
        ("stopped head", 80, Some("supervisor lag")),
        ("repeated poll", 4, Some("supervisor lag")),
        ("wake after kill", 4, Some("cycle started")),
        ("two in progress", 4, Some("cycle started")),
        ("one in progress", 4, None),
        ("uncertain tail", 3, None),
    ] {
        let mut data = rows[..n].to_vec();
        let mut log = all.clone();
        let mut committed = n;
        match kind {
            "full load" => {}
            "busy after cutoff" | "exact lag" | "lag by one ns" | "failed head"
            | "stopped head" => {
                // Previous requests are still pending at the second wave.
                // The first check can see exactly 80 steps (8 seconds).
                log.retain(|e| e.at < b + SECOND);
                let due = b + 10 * SECOND;
                for job in 0..2 {
                    log.push(Event {
                        job: job + 2,
                        at: due + u64::from(kind == "lag by one ns") + job as u64,
                        action: Action::Busy { previous: job },
                    });
                }
                stop(&mut log, due, 2);
                if kind == "failed head" {
                    let last = data.last_mut().unwrap();
                    last.error = Some("apply failure".into());
                    last.after = None;
                    last.review_id = None;
                    last.frame = None;
                    committed -= 1;
                } else if kind == "stopped head" {
                    let last = data.last_mut().unwrap();
                    last.start = Some(b + 9900 * MS + 1);
                    last.finish = b + 9900 * MS + 2;
                }
            }
            "repeated poll" => {
                log.retain(|e| e.at < b + SECOND);
                for e in log.iter_mut().filter(|e| e.at >= b + 800 * MS) {
                    e.at += 3 * SECOND;
                    if let Action::Read { before, .. } = &mut e.action {
                        *before += 3 * SECOND;
                    }
                }
                stop(&mut log, b + 4 * SECOND, 2);
            }
            _ => {
                log.retain(|e| e.at < b + 480 * MS);
                stop(&mut log, b, 2);
                if kind == "two in progress" {
                    data[2].wake = data[3].wake;
                    data[2].published = b + 481 * MS;
                    data[2].enter = b + 482 * MS;
                    data[2].finish = b + 483 * MS;
                    data[3].within_wake = 2;
                }
                if kind == "wake after kill" {
                    data[3].wake = b + 481 * MS;
                }
                if kind != "uncertain tail" {
                    data[3].published = b + 484 * MS;
                    data[3].enter = b + 485 * MS;
                    data[3].finish = b + 486 * MS;
                }
                // An interrupted recovery can take longer than the lag
                // limit. Waiting for a killed child is not a new poll.
                for e in log.iter_mut().filter(|e| e.at >= b + 490 * MS) {
                    e.at += 3 * SECOND;
                }
            }
        }
        replace_lines(&cycles, &data)?;
        replace_lines(&root.join("2.workers"), &log)?;
        fs::write(root.join("2.save"), partial_save(stage, committed)?)?;
        let mut meta: Seal = decode(&original)?;
        let s = &mut meta.segments[2];
        s.abort.push("interrupted".into());
        s.end = b + 62 * SECOND;
        s.attempts = n as u64;
        s.uncertain_tail = kind == "uncertain tail";
        s.worker_events = log.len() as u64;
        meta.stop.push("stage aborted".into());
        let pin = reseal(root, meta)?;
        let result = ledger::inspect(root, &digest, &pin, Mode::SelfTest);
        if let Some(reason) = reason {
            let err = result.unwrap_err();
            assert!(err.to_string().contains(reason), "{kind}: {err}");
        } else {
            let report = result?;
            assert_eq!(report["complete"], false);
            let main = &report["timing"]["primary"];
            if kind == "exact lag" {
                assert_eq!(report["stages"][2]["workers"]["busy"], 2);
                assert_eq!(main["A"], 256);
            } else {
                let unknown = kind == "uncertain tail";
                assert_eq!(main["A"], 240);
                assert_eq!(main["M"], if unknown { 120 } else { 0 });
                assert_eq!(main["U"], if unknown { 0 } else { 120 });
            }
        }
    }
    println!(
        "AC4-7 rejected late Submit/Busy and polling, failed and stopped heads, post-kill wake and extra catch-up. Exact 2 s guard and one in-progress row accepted with U and M distinct"
    );
    Ok(())
}
