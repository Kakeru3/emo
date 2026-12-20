//! Controls for observations that looked individually valid but could not
//! describe one run of the scheduler, CLI and supervisor together.
use super::*;

#[test]
fn lag_uses_the_previous_commit_through_comparison() -> Result<()> {
    let stage = &plan::stages()?[0];
    let (mut rows, save, _) = synthetic_series(stage)?;
    let prior = 59_900_000_000;
    for lag in [1_999_999_999, 2_000_000_000, 2_000_000_001] {
        let r = &mut rows[599];
        r.start = Some(prior + lag);
        r.finish = prior + lag + 1;
        let audit = timing::audit(stage, 0, 62 * SECOND, &rows, Some(&save), false)?;
        assert_eq!(audit.lag_exceeded, lag > 2 * SECOND);
        assert_eq!(audit.timing_complete, lag <= 2 * SECOND);
        let summary = timing::summarize(&audit.events, audit.timing_complete)?;
        let counts = &summary["primary"];
        assert_eq!(counts["A"], 120);
        assert_eq!(counts["L"], 1);
        assert_eq!(
            counts["at_most_one_percent"],
            if lag > 2 * SECOND {
                Value::Null
            } else {
                json!(true)
            }
        );
    }
    // On a quiet step no comparison marker can expose the same problem.
    rows[1].enter = STEP + 2 * SECOND + 1;
    rows[1].finish = rows[1].enter + 1;
    let quiet = timing::audit(
        stage,
        0,
        3 * SECOND,
        &rows[..2],
        Some(&partial_save(stage, 2)?),
        false,
    )?;
    assert!(quiet.lag_exceeded);
    // Exercise the actual guard on a late first input without sleeping.
    let mut clock = Clock::new(stage.setup.clone())?;
    let row = timing::attempt(
        &mut clock,
        Instant::now() - Duration::from_secs(3),
        0,
        &stage.cycles[0],
        STEP,
        1,
        Some(0),
    )?;
    assert!(row.lag_exceeded(0)? && row.error.is_some() && row.start.is_none());
    assert!(clock.history().is_empty());
    println!(
        "AC4 prior-step lag 1999999999/2000000000/2000000001 ns: complete/complete/incomplete, A=120 L=1. Quiet entry and live admission guarded"
    );
    Ok(())
}

pub(super) fn proposals(
    p: &Prepared,
    stage: &plan::Stage,
    b: u64,
    c: &Contracts,
) -> Result<Vec<Event>> {
    let mut events = traces(p, stage, b, c, true)?;
    for e in &mut events {
        if matches!(
            e.action,
            Action::Wait { .. } | Action::Received { .. } | Action::Checked(_)
        ) {
            e.at -= 6900 * MS; // waits at 1200 ms, well before the next wave
        }
    }
    events.sort_by_key(|e| e.at);
    Ok(events)
}

pub(super) fn stop(events: &mut Vec<Event>, b: u64, count: usize) {
    for job in 0..count {
        events.push(Event {
            job,
            at: b + 480 * MS + job as u64,
            action: Action::Kill,
        });
    }
    for job in 0..count {
        for action in [
            Action::Wait { raw: libc::SIGKILL },
            Action::Received {
                stdout: vec![],
                stderr: vec![],
                overflow: false,
            },
            Action::Checked(verbal::Reply::NoResponse),
        ] {
            events.push(Event {
                job,
                at: b + 490 * MS + events.len() as u64,
                action,
            });
        }
    }
}

#[test]
fn peer_admission_and_fast_result_contract() -> Result<()> {
    let stages = plan::stages()?;
    let stage = &stages[2];
    let tmp = temporary()?;
    let p = prepared(tmp.path(), &stages)?;
    let c = Contracts::new()?;
    let recovery = Recovery {
        all_waited: true,
        ..Recovery::default()
    };
    let inspect = |events: &[Event], aborted: bool| {
        let window = report::Window {
            level: 2,
            beginning: 0,
            end: 61 * SECOND,
            aborted,
            recovery: &recovery,
            context: p.context(std::process::id()),
        };
        report::check(&window, &stage.requests, events, &[], &c)
    };
    let original = proposals(&p, stage, 0, &c)?;
    for delay in [500 * MS, 2 * SECOND] {
        let mut split = original.clone();
        for e in split.iter_mut().filter(|e| e.job == 1) {
            e.at += delay;
            if let Action::Read { before, .. } = &mut e.action {
                *before += delay
            }
        }
        split.sort_by_key(|e| e.at);
        assert!(inspect(&split, false).is_err());
        assert!(inspect(&split, true).is_err());
    }
    let mut partial = original[..2].to_vec();
    stop(&mut partial, 0, 1);
    let report = inspect(&partial, true)?;
    assert!(!report.complete);
    assert_eq!(report.value["unreached"], 11);
    assert!(inspect(&partial, false).is_err());
    let mut failed = original[..3].to_vec();
    failed.push(Event {
        job: 1,
        at: 4 * MS,
        action: Action::SpawnFailed {
            os_error: Some(libc::EAGAIN),
        },
    });
    stop(&mut failed, 0, 1);
    assert!(!inspect(&failed, true)?.complete);

    let mut fast = original;
    fast.retain(|e| !matches!(e.action, Action::Read { .. }));
    let accepted = inspect(&fast, false)?.value;
    assert_eq!(accepted["timely_proposals"], 12);
    assert_eq!(accepted["load_confirmed"], false);
    let r = &stage.requests[0];
    let raw = bytes(&response(&c, r, true)?)?;
    assert_eq!(
        monitor::receipt(&c, r, &raw, &[], false),
        verbal::Reply::Invalid
    );
    let deadline = bytes(&response(&c, r, false)?)?;
    assert!(monitor::receipt(&c, r, &deadline, &[], false).usable());
    assert!(!monitor::receipt(&c, r, &deadline, &[], true).usable());
    println!(
        "AC5 interleaved poll and prior wait rejected. Interrupt and spawn-failure prefixes accepted. 12 short proposals require markers but do not prove load"
    );
    Ok(())
}

// Only mutate a test-owned archive, then recalculate the inventory and
// external seal. Each defect must be caught inside replay.
pub(super) fn replace_lines<T: Serialize>(path: &Path, entries: &[T]) -> Result<()> {
    let mut file = fs::File::create(path)?;
    for entry in entries {
        line(&mut file, entry)?;
    }
    Ok(())
}

pub(super) fn reseal(root: &Path, meta: Seal) -> Result<String> {
    for s in &meta.segments {
        fs::write(root.join(format!("{}.terminal", s.level)), bytes(s)?)?;
    }
    fs::remove_file(root.join("sealed.json"))?;
    ledger::seal(root, meta)
}

#[test]
fn resealed_boundary_and_recovery_evidence() -> Result<()> {
    let temp = temporary()?;
    let (p, digest, _) = fixture(temp.path(), false)?;
    let root = &p.root;
    let stages = plan::stages()?;
    let stage = &stages[2];
    let seal_path = root.join("sealed.json");
    let original_meta = read(&seal_path)?;
    let original_cycles = read(&root.join("0.cycles"))?;
    let mut late = lines::<timing::Row>(&original_cycles)?;
    late[599].start = Some(61_900_000_001);
    late[599].finish = 61_900_000_002;
    let verify = |pin: &str| ledger::inspect(root, &digest, pin, Mode::SelfTest);
    let mut meta: Seal = decode(&original_meta)?;
    meta.segments[0].end = 62 * SECOND;
    replace_lines(&root.join("0.cycles"), &late)?;
    assert!(verify(&reseal(root, meta)?).is_err());
    fs::write(root.join("0.cycles"), original_cycles)?;

    let b = 124 * SECOND;
    let events = proposals(&p, stage, b, &Contracts::new()?)?;
    let workers = root.join("2.workers");
    for kind in ["fast", "serial", "missing marker"] {
        let mut log = events.clone();
        let mut meta: Seal = decode(&original_meta)?;
        if kind == "serial" {
            for e in log.iter_mut().filter(|e| e.job == 1) {
                e.at += 2 * SECOND;
                if let Action::Read { before, .. } = &mut e.action {
                    *before += 2 * SECOND
                }
            }
            log.sort_by_key(|e| e.at);
        } else {
            log.retain(|e| e.job != 0 || !matches!(e.action, Action::Read { .. }));
            if kind == "missing marker" {
                for e in log.iter_mut().filter(|e| e.job == 0) {
                    if let Action::Received { stderr, .. } = &mut e.action {
                        stderr.clear()
                    }
                }
            }
        }
        replace_lines(&workers, &log)?;
        meta.segments[2].worker_events = log.len() as u64;
        let result = verify(&reseal(root, meta)?);
        if kind == "fast" {
            assert_eq!(result?["stages"][2]["workers"]["timely_proposals"], 12);
        } else {
            assert!(result.is_err(), "{kind}")
        }
    }

    let mut log = events;
    log.retain(|e| e.at < b + 480 * MS);
    stop(&mut log, b, 2);
    replace_lines(&workers, &log)?;
    let cycles = root.join("2.cycles");
    let rows = lines::<timing::Row>(&read(&cycles)?)?;
    replace_lines(&cycles, &rows[..4])?;
    fs::write(root.join("2.save"), partial_save(stage, 4)?)?;
    for kind in [
        "clean",
        "duplicate",
        "supervisor",
        "other group",
        "changed birth",
        "unrelated child",
        "direct stopped",
        "direct continued",
        "adopted stopped",
        "adopted continued",
        "exit race",
    ] {
        let mut meta: Seal = decode(&original_meta)?;
        meta.signal = libc::SIGTERM;
        meta.stop.push("interrupted".into());
        meta.finished = b + SECOND;
        let s = &mut meta.segments[2];
        s.end = b + 500 * MS;
        s.attempts = 4;
        s.worker_events = log.len() as u64;
        s.abort.push("interrupted".into());
        let adopted = &mut s.recovery.adopted;
        for group in [20_000_000, 20_000_002] {
            adopted.push(process::Adopted {
                child: Stat {
                    pid: group + 1,
                    parent: std::process::id(),
                    group,
                    start: 100 + (b + 470 * MS) * p.host.hz / SECOND,
                    state: 'Z',
                    user: 1,
                    system: 1,
                },
                killed: true,
                wait_status: libc::SIGKILL,
            });
        }
        let mut data = log.clone();
        let direct = data
            .iter_mut()
            .find_map(|e| match &mut e.action {
                Action::Wait { raw } => Some(raw),
                _ => None,
            })
            .unwrap();
        match kind {
            "duplicate" => adopted.push(adopted[0].clone()),
            "supervisor" => adopted[0].child.pid = std::process::id(),
            "other group" => {
                adopted[0].child.group += 2;
                adopted[1].child.group -= 2;
            }
            "changed birth" => adopted[0].child.start += 1,
            "unrelated child" => adopted[0].child.pid += 100,
            "direct stopped" => *direct = 0x137f,
            "direct continued" => *direct = 0xffff,
            "adopted stopped" => adopted[0].wait_status = 0x137f,
            "adopted continued" => adopted[0].wait_status = 0xffff,
            "exit race" => {
                *direct = libc::SIGTERM;
                adopted[0].wait_status = 0;
            }
            _ => {}
        }
        replace_lines(&workers, &data)?;
        let result = verify(&reseal(root, meta)?);
        if matches!(kind, "clean" | "exit race") {
            let audit = result?;
            assert_eq!(audit["complete"], false);
            assert_eq!(audit["timing"]["primary"]["A"], 240);
            assert_eq!(audit["timing"]["primary"]["U"], 120);
            assert_eq!(audit["stages"][2]["workers"]["waited"], 2);
            assert_eq!(audit["stages"][2]["workers"]["all_waited"], true);
        } else {
            let reason = result.unwrap_err();
            if kind.ends_with("stopped") || kind.ends_with("continued") {
                assert!(
                    reason.to_string().contains("nonterminal"),
                    "{kind}: {reason}"
                );
            }
        }
    }
    println!(
        "AC4-7 re-sealed lag, serial admission, missing marker, 5 orphan substitutions and 4 nonterminal wait statuses rejected. Exit race accepted, two adopted children retained with A=240 U=120"
    );
    Ok(())
}
