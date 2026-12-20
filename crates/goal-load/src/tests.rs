//! Independent expectations and no-inference adversarial controls.
use crate::{
    archive::{inventory, put, read},
    controls::{response, synthetic_series},
    ledger::{Files, Limits, Mode, Prepared, Seal, Segment, Start},
    monitor::{Action, Event, Recovery},
    process::{Observation, Proof, Sample, Stat},
    *,
};
use emo_contracts::{Contracts, sha256};
use emo_interests::goal_clock::Clock;
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

mod births;
mod correlation;
mod journal;

#[test]
fn exact_dependency_headers_and_root_digests() {
    let root = include_str!("../../../Cargo.lock");
    let lock = include_str!("../Cargo.lock");
    assert_eq!(
        sha256(root.as_bytes()),
        "sha256:ba71235fe27b6cb1d4b9678c694a40bf162b9d583c912d3ab9cf01da3a06b395"
    );
    assert_eq!(
        sha256(include_bytes!("../../../Cargo.toml")),
        "sha256:b2f761803712ce734c37fb5854f148bf29a724e5ef2843355fb533d87b143b4e"
    );
    fn headers(lock: &str) -> BTreeSet<Vec<&str>> {
        lock.split("[[package]]\n")
            .skip(1)
            .map(|entry| {
                entry
                    .lines()
                    .take_while(|l| l.contains(" = \""))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
    let expected = headers(root);
    let actual = headers(lock);
    assert_eq!(actual.len(), lock.matches("[[package]]").count());
    let mut external = 0;
    for header in actual {
        if header[0] == "name = \"goal-load\"" {
            continue;
        }
        assert!(expected.contains(&header), "{header:?}");
        assert!(header[0].starts_with("name = ") && header[1].starts_with("version = "));
        if header.len() > 2 {
            assert_eq!(header.len(), 4);
            assert!(header[2].starts_with("source = ") && header[3].starts_with("checksum = "));
            external += 1;
        }
    }
    assert!(external > 0);
    println!(
        "AC1 matched {external} external name/version/source/checksum headers and both root files"
    );
}

#[test]
fn complete_profiles_and_ordinary_markers() -> Result<()> {
    for stage in plan::stages()? {
        let (rows, saved, totals) = synthetic_series(&stage)?;
        let mut reasons = [0; 6];
        let mut ids = BTreeSet::new();
        for input in &stage.cycles {
            let t = input.t;
            let f = &input.input.forecasts;
            let count = if (t != 1 && t % 5 != 0) || (15..30).contains(&(t % 100)) {
                0
            } else if t % 100 == 5 {
                1
            } else {
                2
            };
            assert_eq!(f.len(), count);
            if count == 1 {
                assert_eq!(f[0].prediction.activity.topic, "river")
            }
            for q in f {
                assert!(ids.insert(q.id.clone()));
                assert_eq!(q.base_revision, t);
                assert_eq!(q.at.ai_ms, 100 * t);
                assert_eq!(q.valid_through_ai_ms, 100 * t);
            }
            if t == 1 {
                reasons[0] += 1
            }
            if t % 10 == 0 {
                reasons[1] += 1
            }
            if t % 10 == 5 {
                reasons[2] += 1
            }
            if t % 100 == 15 {
                reasons[3] += 1
            }
            if t % 100 == 20 {
                reasons[4] += 1
            }
            if t % 100 == 25 {
                reasons[5] += 1
            }
            assert_eq!(rows[t as usize - 1].start.is_some(), t == 1 || t % 5 == 0);
        }
        assert_eq!(reasons, [1, 60, 60, 6, 6, 6]);
        assert_eq!(ids.len(), 200);
        assert_eq!(rows.len(), 600);
        println!(
            "AC2-3 stage {} {totals:?}, reasons {reasons:?}, {} save bytes, restored",
            stage.level,
            saved.len()
        );
    }
    Ok(())
}

fn partial_save(stage: &plan::Stage, n: usize) -> Result<Vec<u8>> {
    let mut clock = Clock::new(stage.setup.clone())?;
    for input in &stage.cycles[..n] {
        clock.apply(input.input.clone())?;
    }
    Ok(clock.save()?)
}

#[test]
fn timing_fractions_follow_up_and_missingness() -> Result<()> {
    let stage = &plan::stages()?[0];
    let (rows, saved, _) = synthetic_series(stage)?;
    let boundaries = controls::timing_cases(stage, &rows, &saved)?;
    println!("AC4 {boundaries}");
    let mut batch = rows.clone();
    for (i, r) in batch[..5].iter_mut().enumerate() {
        r.wake = 5 * STEP;
        r.within_wake = i as u64 + 1;
        r.published = r.wake + i as u64;
        r.enter = r.published;
        r.start = r.start.map(|_| r.enter);
        r.finish = r.enter;
    }
    assert!(timing::audit(stage, 0, 61 * SECOND, &batch, Some(&saved), false).is_err());
    batch[4].within_wake = 1;
    batch[4].wake += 4;
    assert!(timing::audit(stage, 0, 61 * SECOND, &batch, Some(&saved), false)?.timing_complete);
    for defect in 0..6 {
        let mut bad = rows.clone();
        match defect {
            0 => bad[1].start = Some(bad[1].enter),
            1 => bad[1].t = 1,
            2 => bad[4].published -= 2,
            3 => bad[4].start = Some(bad[4].enter - 1),
            4 => bad[4].finish = bad[4].enter,
            _ => bad[4].due += 1,
        }
        assert!(timing::audit(stage, 0, 61 * SECOND, &bad, Some(&saved), false).is_err());
    }
    let mut unknown = rows.clone();
    unknown[14].start = None;
    let result = timing::audit(stage, 0, 61 * SECOND, &unknown, Some(&saved), false)?;
    assert!(!result.timing_complete);
    let stats = timing::summarize(&result.events, false)?;
    assert_eq!(stats["primary"]["M"], 1);
    let prefix = partial_save(stage, 14)?;
    let mut cut = rows[..15].to_vec();
    let last = &mut cut[14];
    last.error = Some("synthetic failure".into());
    last.frame = None;
    last.after = None;
    last.review_id = None;
    for (start, uncertain, a, u, m) in [
        (true, false, 3, 117, 0),
        (false, false, 2, 118, 0),
        (true, true, 3, 0, 117),
    ] {
        cut[14].start = start.then_some(rows[14].enter);
        let result = timing::audit(stage, 0, 2 * SECOND, &cut, Some(&prefix), uncertain)?;
        assert!(!result.decisions_complete && !result.events[3].finished);
        let stats = timing::summarize(&result.events, false)?;
        let primary = &stats["primary"];
        assert_eq!(primary["N"], 120);
        assert_eq!(primary["A"], a);
        assert_eq!(primary["U"], u);
        assert_eq!(primary["M"], m);
        assert!(primary["at_most_one_percent"].is_null());
        println!("AC4 synthetic failure started={start} uncertain={uncertain} {primary}");
    }
    assert!(ns(Instant::now() + Duration::from_secs(1), Instant::now()).is_err());
    Ok(())
}

#[test]
fn authorized_requests_and_results() -> Result<()> {
    let stages = plan::stages()?;
    let c = Contracts::new()?;
    let mut ids = BTreeSet::new();
    let mut producers = BTreeSet::new();
    let mut prompts = BTreeSet::new();
    for stage in &stages {
        assert_eq!(stage.requests.len(), stage.level as usize * 6);
        for request in &stage.requests {
            let (job, control) = request.job(&c)?;
            let raw: Value = serde_json::from_str(&request.task)?;
            assert_eq!(
                raw["source"]["source_seq"],
                request.offset_ns / (10 * SECOND) + 1
            );
            assert_ne!(raw["identity"]["agent_id"], stage.setup.series.agent);
            producers.insert(raw["source"]["source_boot_id"].to_string());
            for name in ["task_id", "attempt_id", "record_id"] {
                assert!(ids.insert(raw[name].to_string()))
            }
            assert_eq!(control.task_sha256, sha256(request.task.as_bytes()));
            assert_eq!(control.sim_ms, 120000);
            assert_eq!(job.seed(), 42);
            assert_eq!(job.budget_ms(), 8000);
            let prompt = job.prompt()?;
            assert!(prompt.contains("I think I could use a short rest."));
            for forbidden in [
                "workspace",
                "resident",
                "load.",
                "goal_epoch",
                "source_state",
            ] {
                assert!(!prompt.contains(forbidden))
            }
            prompts.insert(prompt);
        }
    }
    assert_eq!((ids.len(), producers.len(), prompts.len()), (54, 3, 1));
    let jobs = &stages[1].requests;
    let cases = controls::reply_cases(&c, jobs)?;
    for property in ["digest", "byte_length", "artifact_id"] {
        let mut wrong = response(&c, &jobs[0], true)?;
        wrong["worker_result"]["outputs"][0][property] = Value::Null;
        assert_eq!(
            verbal::reply(&c, &jobs[0], &bytes(&wrong)?),
            verbal::Reply::Invalid
        );
    }
    println!(
        "AC5 requests=18 unique record/task/attempt ids=54 producer boots=3 authorized prompts=1 {cases}"
    );
    Ok(())
}

fn temporary() -> Result<tempfile::TempDir> {
    let temp = tempfile::tempdir()?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    Ok(temp)
}
fn prepared(temp: &Path, stages: &[plan::Stage]) -> Result<Prepared> {
    let root = temp.canonicalize()?.join("private");
    let pin = |name: &str| controls::placeholder(&root.join(name));
    let mut files = Files {
        harness: pin("self"),
        worker: pin("worker"),
        decoder: pin("decoder"),
        model: pin("model"),
    };
    files.worker.node.inode = 1;
    files.decoder.node.inode = 2;
    let limits = Limits::new(900, 4 << 30, 12 << 30)?;
    Prepared::new(
        &root,
        Mode::SelfTest,
        "diagnostic",
        "synthetic",
        files,
        limits,
        stages,
    )
}

fn proof(p: &Prepared, r: &verbal::Request, pid: u32, b: u64) -> Proof {
    let context = p.context(std::process::id());
    let start = 100 + (b + r.offset_ns) * p.host.hz / SECOND;
    let work = r.directory(&p.root).join("tmp").join("isolated");
    let mut cli_args = vec![p.files.worker.path.display().to_string()];
    cli_args.extend(r.args(&p.root, &p.files.decoder.path, &p.files.model.path));
    let mut decoder_args = vec![p.files.decoder.path.display().to_string()];
    decoder_args.extend("--offline --no-display-prompt --no-conversation --no-warmup --no-context-shift -t 2 -ngl 0 -c 8192 -n 64 --temp 0 --seed 42 -m".split_whitespace().map(str::to_string));
    decoder_args.extend([
        format!("/proc/{pid}/fd/9"),
        "-f".into(),
        work.join("prompt").display().to_string(),
    ]);
    Proof {
        boot: context.boot.into(),
        cli_args,
        decoder_args,
        work,
        prompt: r.prompt.clone(),
        model_fd: 9,
        model_len: 491400032,
        model_links: 0,
        cli: Sample {
            stat: Stat {
                pid,
                parent: context.supervisor,
                group: pid,
                start,
                state: 'S',
                user: 10,
                system: 1,
            },
            node: p.files.worker.node.clone(),
        },
        decoder: Sample {
            stat: Stat {
                pid: pid + 1,
                parent: pid,
                group: pid,
                start: start + 470 * MS * p.host.hz / SECOND,
                state: 'R',
                user: 0,
                system: 0,
            },
            node: p.files.decoder.node.clone(),
        },
    }
}

const MS: u64 = 1_000_000;
fn traces(
    p: &Prepared,
    stage: &plan::Stage,
    b: u64,
    c: &Contracts,
    proposal: bool,
) -> Result<Vec<Event>> {
    let mut records = vec![];
    for (index, r) in stage.requests.iter().enumerate() {
        let pid = 20_000_000 + index as u32 * 2;
        let proof = proof(p, r, pid, b);
        let base = b + r.offset_ns;
        let mut push = |t, action| {
            records.push(Event {
                job: index,
                at: base + t * MS,
                action,
            })
        };
        let shift = 2 * r.lane;
        push(1 + shift, Action::Submit);
        push(
            2 + shift,
            Action::Launched {
                pid,
                start_ticks: Some(proof.cli.stat.start),
            },
        );
        for n in 0..10 {
            let time = 470 + 60 * n + shift;
            let mut sample = proof.decoder.clone();
            sample.stat.user = n;
            let value = if n == 0 {
                Observation::Identified(Box::new(proof.clone()))
            } else {
                Observation::Tick(sample)
            };
            push(
                time + 1,
                Action::Read {
                    before: base + time * MS,
                    value,
                },
            );
        }
        push(
            1021 + shift,
            Action::Read {
                before: base + (1020 + shift) * MS,
                value: Observation::Gone,
            },
        );
        let stdout = bytes(&response(c, r, proposal)?)?;
        let checked = verbal::reply(c, r, &stdout);
        push(8100 + 3 * r.lane, Action::Wait { raw: 0 });
        push(
            8101 + 3 * r.lane,
            Action::Received {
                stdout,
                stderr: process::MARKER.to_vec(),
                overflow: false,
            },
        );
        push(8102 + 3 * r.lane, Action::Checked(checked));
    }
    records.sort_by_key(|e| e.at);
    Ok(records)
}

#[test]
fn identity_and_intervals_reject_false_positives() -> Result<()> {
    let stages = plan::stages()?;
    let temp = temporary()?;
    let p = prepared(temp.path(), &stages)?;
    let r = &stages[1].requests[0];
    let context = p.context(std::process::id());
    let pid = 20_000_000;
    let original = proof(&p, r, pid, 0);
    original.check(&context, r, pid)?;
    for defect in 0..13 {
        let mut wrong = original.clone();
        match defect {
            0 => wrong.boot.push('x'),
            1 => wrong.cli.stat.pid += 1,
            2 => wrong.decoder.stat.parent += 1,
            3 => wrong.decoder.stat.start = 50,
            4 => wrong.decoder.node.inode += 1,
            5 => wrong.cli.node.inode += 1,
            6 => wrong.decoder_args[7] = "4".into(),
            7 => wrong.model_len += 1,
            8 => wrong.model_fd += 1,
            9 => wrong.prompt.push('x'),
            10 => wrong.decoder.stat.state = 'Z',
            11 => wrong.cli_args[2].push('x'),
            _ => wrong.model_links = 1,
        }
        assert!(wrong.check(&context, r, pid).is_err(), "proof {defect}");
    }
    for span in [100 * MS - 1, 100 * MS, 100 * MS + 1] {
        let mut intervals = report::Intervals::default();
        let mut sample = original.decoder.clone();
        intervals.point(0, 1, &sample)?;
        sample.stat.user = 3;
        intervals.point(span - 1, span, &sample)?;
        if span <= 100 * MS {
            assert_eq!(intervals.positive, [(1, span - 1)]);
            assert_eq!(intervals.ticks, 3);
        } else {
            assert_eq!(intervals.ticks, 0);
            assert_eq!(intervals.gaps, 1)
        }
        let previous = intervals.ticks;
        intervals.gap();
        sample.stat.system = 3;
        intervals.point(span + 1, span + 2, &sample)?;
        sample.stat.state = 'S';
        intervals.point(span + 3, span + 4, &sample)?;
        assert_eq!(intervals.ticks, previous);
        for defect in 0..5 {
            let mut changed = sample.clone();
            match defect {
                0 => changed.stat.start += 1,
                1 => changed.stat.pid += 1,
                2 => changed.stat.user -= 1,
                3 => changed.stat.state = 'Z',
                _ => changed.node.device += 1,
            }
            assert!(intervals.point(span + 5, span + 6, &changed).is_err());
        }
    }
    let parsed = process::parse_stat(
        "13 (one (two) ) three) S 8 9 6 7 8 9 10 11 12 13 42 35 16 17 18 19 20 21 321 23",
    )?;
    assert_eq!(
        (
            parsed.pid,
            parsed.parent,
            parsed.start,
            parsed.user,
            parsed.system
        ),
        (13, 8, 321, 42, 35)
    );
    println!(
        "AC6 identity failures=13, sample mutations=5, spans 99999999/100000000/100000001 ns, sleeping and missing excluded"
    );
    Ok(())
}

#[test]
fn correlation_requires_actual_overlapping_cpu() -> Result<()> {
    let c = Contracts::new()?;
    let stages = plan::stages()?;
    let temp = temporary()?;
    let p = prepared(temp.path(), &stages)?;
    let stage = &stages[2];
    let recovery = Recovery {
        all_waited: true,
        ..Recovery::default()
    };
    let w = report::Window {
        level: 2,
        beginning: 0,
        end: 61 * SECOND,
        aborted: false,
        recovery: &recovery,
        context: p.context(std::process::id()),
    };
    let (rows, save, _) = synthetic_series(stage)?;
    let goals = timing::audit(stage, 0, 61 * SECOND, &rows, Some(&save), false)?.events;
    let log = traces(&p, stage, 0, &c, false)?;
    let check = |events: &[Event]| report::check(&w, &stage.requests, events, &goals, &c);
    let confirmed = check(&log)?.value;
    assert_eq!(confirmed["cpu_peak"], 2);
    assert_eq!(confirmed["load_confirmed"], true);
    assert_eq!(confirmed["timely_proposals"], 0);
    assert_eq!(confirmed["wall_budget_exceeded"], 12);
    assert_eq!(confirmed["cancelled"], 12);
    // First pair [471,530) and [473,532) overlaps for 57 ms.
    // The latter also overlaps [531,590) by 1 ms at each of eight joins.
    assert_eq!(confirmed["cpu_full_ns"], 6 * (9 * 57 + 8) * MS);
    assert_eq!(confirmed["periodic"], 6);
    assert_eq!(confirmed["inventory"], 6);
    assert_eq!(confirmed["jobs"][0]["cpu_ticks"], 9);
    let mut serial = log.clone();
    for event in &mut serial {
        if event.job % 2 == 1
            && let Action::Read { before, .. } = &mut event.action
        {
            event.at += SECOND;
            *before += SECOND;
        }
    }
    serial.sort_by_key(|e| e.at);
    let serial = check(&serial)?.value;
    assert_eq!(serial["cpu_peak"], 1);
    assert_eq!(serial["load_confirmed"], false);
    let mut no_cpu = traces(&p, stage, 0, &c, true)?;
    no_cpu.retain(|event| !matches!(event.action, Action::Read { .. }));
    let result = check(&no_cpu)?.value;
    assert_eq!(result["load_confirmed"], false);
    assert_eq!(result["identified"], 0);
    assert_eq!(result["timely_proposals"], 0);
    let mut duplicate = log.clone();
    duplicate.insert(0, log[0].clone());
    assert!(check(&duplicate).is_err());
    let mut truncated = log.clone();
    truncated.pop();
    assert!(check(&truncated).is_err());
    let mut wrong_end = log.clone();
    wrong_end[0].at = 7 * SECOND;
    assert!(check(&wrong_end).is_err());
    let mut changed_cli = log.clone();
    if let Action::Launched { start_ticks, .. } = &mut changed_cli[1].action {
        *start_ticks = Some(99)
    }
    assert!(check(&changed_cli).is_err());
    let mut late = log.clone();
    for event in &mut late {
        if event.job == 0
            && matches!(
                event.action,
                Action::Wait { .. } | Action::Received { .. } | Action::Checked(_)
            )
        {
            event.at += 2 * SECOND
        }
    }
    late.retain(|event| event.job != 2);
    late.push(Event {
        job: 2,
        at: 10 * SECOND + MS,
        action: Action::Busy { previous: 0 },
    });
    late.sort_by_key(|event| event.at);
    let result = check(&late)?.value;
    assert_eq!(result["submitted"], 11);
    assert_eq!(result["busy"], 1);
    assert_eq!(result["load_confirmed"], false);
    assert_eq!(result["jobs"][2]["busy_with"], 0);
    println!(
        "AC5-6 timeouts=12, positive overlap=3126000000 ns, periodic=6 inventory=6, serialized peak=1, proposal only=unconfirmed, unresolved skipped"
    );
    Ok(())
}

fn write_lines<T: Serialize>(path: &Path, list: &[T]) -> Result<()> {
    let mut file = archive::create(path)?;
    for item in list {
        line(&mut file, item)?;
    }
    Ok(())
}

fn fixture(temp: &Path, cut: bool) -> Result<(Prepared, String, String)> {
    let stages = plan::stages()?;
    let mut p = prepared(temp, &stages)?;
    // Synthetic files have a deterministic tick scale independent of the
    // host used to create or re-read them.
    p.host.hz = 100;
    let root = &p.root;
    let digest = p.save(&stages)?;
    assert!(p.save(&stages).is_err());
    Start::claim(&p, &digest, &stages)?;
    assert!(Start::claim(&p, &digest, &stages).is_err());
    let c = Contracts::new()?;
    let mut segments = vec![];
    for stage in &stages {
        let (mut rows, mut saved, _) = synthetic_series(stage)?;
        let n = stage.level;
        let b = n * 62 * SECOND;
        for row in &mut rows {
            row.due += b;
            row.wake += b;
            row.published += b;
            row.enter += b;
            row.finish += b;
            if let Some(at) = &mut row.start {
                *at += b
            }
        }
        if cut {
            rows.truncate(15);
            saved = partial_save(stage, 15)?;
        }
        let jobs = traces(&p, stage, b, &c, n == 1)?;
        write_lines(&root.join(format!("{n}.cycles")), &rows)?;
        write_lines(&root.join(format!("{n}.workers")), &jobs)?;
        put(&root.join(format!("{n}.save")), &saved)?;
        segments.push(Segment {
            level: n,
            beginning: b,
            end: b + if cut { 2 } else { 61 } * SECOND,
            attempts: rows.len() as u64,
            worker_events: jobs.len() as u64,
            uncertain_tail: false,
            abort: if cut { vec!["signal".into()] } else { vec![] },
            recovery: Recovery {
                all_waited: true,
                ..Recovery::default()
            },
        });
        put(
            &root.join(format!("{n}.terminal")),
            &bytes(segments.last().unwrap())?,
        )?;
        if cut {
            break;
        }
    }
    let seal = Seal {
        mode: p.mode,
        prepared: digest.clone(),
        segments,
        files: Default::default(),
        stop: if cut {
            vec!["interrupted".into()]
        } else {
            vec![]
        },
        signal: if cut { libc::SIGTERM } else { 0 },
        finished: if cut { 3 } else { 186 } * SECOND,
    };
    let sealed = ledger::seal(root, seal)?;
    Ok((p, digest, sealed))
}
fn self_test(name: &str) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", name, "--nocapture"])
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::null());
    Ok(command)
}

#[test]
fn separate_read_only_replay_and_resealed_substitutions() -> Result<()> {
    if let Ok(root) = std::env::var("GL_READ_SELF_TEST") {
        let replay = ledger::inspect(
            Path::new(&root),
            &std::env::var("GL_PREP")?,
            &std::env::var("GL_SEAL")?,
            Mode::SelfTest,
        )?;
        assert_eq!(replay["complete"], true);
        assert_eq!(replay["timing"]["primary"]["N"], 360);
        assert_eq!(replay["timing"]["including_initial"]["A"], 363);
        assert_eq!(replay["accounting"]["model_peak_bytes"], 982800064);
        assert_eq!(
            replay["accounting"]["model_cumulative_bytes"],
            8845200576_u64
        );
        for stage in replay["stages"].as_array().unwrap() {
            assert_eq!(stage["workers"]["load_confirmed"], true);
        }
        println!("verified exactly three synthetic stages");
        return Ok(());
    }
    let tmp = temporary()?;
    let (p, digest, sealed) = fixture(tmp.path(), false)?;
    let root = &p.root;
    let verify = |d: &str, s: &str| ledger::inspect(root, d, s, Mode::SelfTest);
    assert!(ledger::verify(root.to_str().unwrap(), &digest, &sealed).is_err());
    assert!(verify("wrong", &sealed).is_err());
    assert!(verify(&digest, "wrong").is_err());
    let before = inventory(root)?;
    let out = self_test("tests::separate_read_only_replay_and_resealed_substitutions")?
        .env("GL_READ_SELF_TEST", root)
        .env("GL_PREP", &digest)
        .env("GL_SEAL", &sealed)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8(out.stdout)?.contains("verified exactly three synthetic stages"));
    assert_eq!(inventory(root)?, before);
    let path = root.join("sealed.json");
    let original = read(&path)?;
    for defect in 0..8 {
        fs::remove_file(&path)?;
        let mut meta: Seal = decode(&original)?;
        let victim = root.join(match defect {
            0 => "load.1.0.0/task",
            1 | 2 => "0.cycles",
            3 => "1.workers",
            4 => "2.save",
            5 => "1.cycles",
            6 => "1.terminal",
            _ => "plan.json",
        });
        let raw = read(&victim)?;
        let mut changed = vec![];
        match defect {
            1 | 2 => {
                let mut rows = lines::<timing::Row>(&raw)?;
                if defect == 1 {
                    rows[14].frame = rows[24].frame.clone();
                } else {
                    rows[14].start = rows[24].start;
                }
                for row in rows {
                    changed.extend(bytes(&row)?);
                    changed.push(b'\n')
                }
            }
            3 => {
                let mut events = lines::<Event>(&raw)?;
                let outputs = events
                    .iter()
                    .filter_map(|e| {
                        if let Action::Received { stdout, .. } = &e.action {
                            Some(stdout.clone())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                for event in &mut events {
                    if event.job == 0
                        && let Action::Received { stdout, .. } = &mut event.action
                    {
                        *stdout = outputs[1].clone()
                    }
                    changed.extend(bytes(event)?);
                    changed.push(b'\n');
                }
            }
            5 => changed.extend_from_slice(&raw[..raw.len() - 1]),
            6 => {
                meta.segments[1].recovery.all_waited = false;
                changed = bytes(&meta.segments[1])?
            }
            _ => {
                changed = raw.clone();
                changed.push(b' ')
            }
        }
        fs::write(&victim, &changed)?;
        let forged = ledger::seal(root, meta)?;
        assert!(
            verify(&digest, &forged).is_err(),
            "accepted re-sealed substitution {defect}"
        );
        fs::write(&victim, &raw)?;
        fs::write(&path, &original)?;
    }
    assert_eq!(inventory(root)?, before);
    put(&root.join("extra"), b"unplanned")?;
    assert!(verify(&digest, &sealed).is_err());
    fs::remove_file(root.join("extra"))?;
    fs::remove_file(root.join("2.cycles"))?;
    assert!(verify(&digest, &sealed).is_err());
    println!(
        "AC7 read-only child verifier N=360 all=363, 8 re-sealed substitutions, missing/extra files and external mismatches rejected"
    );
    Ok(())
}

#[test]
fn aborted_trial_retains_untouched_levels_and_caps() -> Result<()> {
    let tmp = temporary()?;
    let (p, digest, sealed) = fixture(tmp.path(), true)?;
    let audit = ledger::inspect(&p.root, &digest, &sealed, Mode::SelfTest)?;
    assert_eq!(audit["complete"], false);
    let primary = &audit["timing"]["primary"];
    assert_eq!(primary["N"], 360);
    assert_eq!(primary["A"], 3);
    assert_eq!(primary["U"], 357);
    assert_eq!(primary["M"], 0);
    assert!(primary["at_most_one_percent"].is_null());
    for n in [1, 2] {
        let stage = &audit["stages"][n];
        assert!(stage["timing"]["primary"]["max_ns"].is_null());
        assert_eq!(stage["workers"]["submitted"], 0);
        assert_eq!(stage["timing"]["primary"]["U"], 120);
    }
    assert!(p.limits.check(840 * SECOND - 1).is_ok());
    assert!(p.limits.check(840 * SECOND).is_err());
    assert!(p.limits.accounting(3, 18).is_err());
    assert!(p.limits.accounting(2, 19).is_err());
    assert!(Limits::new(900, 1 << 30, 12 << 30).is_err());
    assert!(Limits::new(900, 4 << 30, 8 << 30).is_err());
    let mut input = vec![0_u8; monitor::OUTPUT + 1];
    let mut buffer = vec![];
    assert!(monitor::drain(&mut input.as_slice(), &mut buffer)?);
    assert_eq!(buffer.len(), monitor::OUTPUT);
    input.pop();
    assert!(!monitor::drain(&mut input.as_slice(), &mut vec![])?);
    println!(
        "AC7 ordered stop A=3 U=357 M=0, trial 840s cutoff, output 65536/65537, two unstarted stages"
    );
    Ok(())
}

fn subprocess(kind: &str, root: &Path) -> Result<Command> {
    let mut cmd = self_test("tests::isolated_subreaper")?;
    cmd.env("GL_PROC_TEST", kind).env("GL_PROC_ROOT", root);
    Ok(cmd)
}

#[test]
fn isolated_subreaper() -> Result<()> {
    let role = std::env::var("GL_PROC_TEST").unwrap_or_default();
    if role.is_empty() {
        let temp = temporary()?;
        let mut unrelated = subprocess("sleep", temp.path())?
            .stdout(Stdio::null())
            .spawn()?;
        let result = subprocess("supervise", temp.path())?.output();
        let untouched = unrelated.try_wait()?.is_none();
        unrelated.kill()?;
        unrelated.wait()?;
        assert!(untouched);
        let result = result?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let stdout = String::from_utf8(result.stdout)?;
        let observation = stdout
            .lines()
            .find(|l| l.contains("adopted=1"))
            .ok_or("missing recovery report")?;
        println!("AC6-7 {observation}, unrelated sibling survived");
        return Ok(());
    }
    let root = std::env::var("GL_PROC_ROOT")?;
    let root = Path::new(&root);
    match role.as_str() {
        "sleep" => thread::sleep(Duration::from_secs(15)),
        "exit" => {}
        "orphan" => {
            let grandchild = subprocess("sleep", root)?
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            fs::write(root.join("grandchild"), grandchild.id().to_string())?;
            // Intentionally leave this private child to the dedicated subreaper.
            drop(grandchild);
        }
        "supervise" => {
            process::supervise()?;
            let mut early = subprocess("exit", root)?.spawn()?;
            let pid = early.id();
            assert!(early.wait()?.success());
            assert!(process::sample(pid).is_err());
            let stages = plan::stages()?;
            let profile = prepared(root, &stages)?;
            let contracts = Contracts::new()?;
            let mut journal = archive::create(&root.join("stopped.workers"))?;
            let origin = Instant::now();
            let mut log = monitor::Journal {
                file: &mut journal,
                origin,
                written: 0,
            };
            let jobs = &stages[1].requests[..1];
            let mut supervisor =
                monitor::Parent::new(profile.context(std::process::id()), jobs, &contracts);
            let mut command = subprocess("sleep", root)?;
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            process::restrict(&mut command);
            let submitted = log.write(0, Action::Submit)?;
            let child = command.spawn()?;
            let id = child.id();
            supervisor.track(&mut log, 0, submitted, child)?;
            let first = process::sample(id)?;
            assert_eq!(first.stat.parent, std::process::id());
            assert_eq!(first.stat.group, id);
            let second = process::sample(id)?;
            assert_eq!(second.stat.identity(), first.stat.identity());
            let recovery = supervisor.close(&mut log);
            assert!(recovery.all_waited && supervisor.idle());
            let transcript = lines::<Event>(&read(&root.join("stopped.workers"))?)?;
            let stop = report::Window {
                level: 1,
                beginning: 0,
                end: now(origin)?,
                aborted: true,
                recovery: &recovery,
                context: profile.context(std::process::id()),
            };
            let report = report::check(&stop, jobs, &transcript, &[], &contracts)?;
            assert!(!report.complete);
            assert!(report.value["jobs"][0]["kill"].is_number());
            assert!(process::no_children()?);
            let mut orphan = subprocess("orphan", root)?;
            process::restrict(&mut orphan);
            let mut parent = orphan.spawn()?;
            let groups = BTreeSet::from([parent.id()]);
            assert!(parent.wait()?.success());
            let adopted = fs::read_to_string(root.join("grandchild"))?.parse::<u32>()?;
            assert_eq!(process::stat(adopted)?.parent, std::process::id());
            let mut signalled = BTreeSet::new();
            assert!(process::adopted(&BTreeSet::new(), &mut signalled).is_err());
            let mut recovered = vec![];
            for _ in 0..200 {
                recovered.extend(process::adopted(&groups, &mut signalled)?);
                if process::no_children()? {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(recovered.len(), 1);
            assert_eq!(recovered[0].child.pid, adopted);
            assert!(recovered[0].killed);
            assert!(process::no_children()?);
            for sig in [libc::SIGINT, libc::SIGTERM] {
                // SAFETY: send to this dedicated control process only.
                assert_eq!(unsafe { libc::raise(sig) }, 0);
                assert_eq!(process::signal(), sig);
            }
            println!("normal=1 early=1 stopped=1 adopted=1 outstanding=0 SIGINT/TERM");
        }
        _ => return Err("unknown private child mode".into()),
    }
    Ok(())
}
