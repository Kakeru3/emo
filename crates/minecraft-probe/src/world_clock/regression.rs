//! Coverage of decision points using wholly synthetic worlds and no sockets
//! to any game. The observer-frame transport test uses a private Unix pair.
use super::tests::{simulated, temporary};
use super::*;
use own::Guard;

fn plans() -> [Plan; 3] {
    ["A", "B", "C"].map(|n| Plan::new("synthetic", n, 25779 + u16::from(n == "C")))
}

fn register() -> Result<Registration> {
    let (mut owner, _, _) = fixture(None)?;
    owner.pid = 11;
    owner.parent = 1;
    Ok(Registration {
        plans: plans(),
        owner,
        at: stamp(1),
        id: "synthetic".into(),
        description: Value::Null,
        contracts: String::new(),
        domain: String::new(),
        probe: "actor".into(),
    })
}
fn period(game_time: u64) -> Packet {
    Packet::Time {
        game_time,
        updates: vec![],
    }
}
fn individual(game_time: u64) -> Packet {
    Packet::Time {
        game_time,
        updates: vec![(DIM.into(), 876, 0., 1.)],
    }
}
#[test]
fn whole_series_and_real_sources_cross_any_page_boundary() -> Result<()> {
    let (_, _, pages) = fixture(None)?;
    let run = |packets: Vec<Packet>| -> Result<()> {
        let mut guard = Guard::default();
        let mut row = pages[0].records[0].clone();
        guard.receive(&row)?;
        for p in packets {
            row.packet = p;
            row.seq += 1;
            row.index += 1;
            guard.receive(&row)?;
        }
        Ok(())
    };
    run(vec![
        individual(417),
        period(419),
        Packet::Other,
        period(439),
    ])?;
    run(vec![individual(419), period(419), period(439)])?;
    run(vec![period(419), individual(419), period(439)])?;
    run(vec![period(419), individual(427), period(439)])?;
    for (packets, expected) in [
        (vec![individual(417), period(439)], "first periodic"),
        (vec![period(419), individual(418)], "preceding period"),
        (vec![individual(419), period(419), period(419)], "repeated"),
        (
            vec![individual(417), period(419), period(399)],
            "regression",
        ),
        (
            vec![period(419), individual(427), period(459)],
            "missing periodic",
        ),
        (
            vec![period(419), Packet::Other, period(479)],
            "missing periodic",
        ),
        (vec![period(420)], "nonperiodic"),
    ] {
        refused(run(packets), expected)?;
    }
    let check = |p: &[Page]| {
        reception::cuts(
            p,
            &[stamp(1400), stamp(2400), stamp(2500)],
            43,
            stamp(1),
            stamp(2600),
            None,
        )
    };
    let mut longer = pages.clone();
    let mut last = longer[1].records[0].clone();
    last.seq += 1;
    last.index += 1;
    last.packet = period(59);
    longer[1].records.push(last);
    let cut = longer[1].cut.as_mut().unwrap();
    cut.time += 1;
    cut.watermark += 1;
    cut.processed += 1;
    cut.game_time = 59;
    let pair = check(&longer)?;
    ensure!(
        pair[1].cut.game_time - pair[0].cut.game_time == 40,
        "unselected intermediate sync"
    );
    let mut tail = longer[1].records[1].clone();
    tail.seq += 1;
    tail.batch += 1;
    tail.index = 1;
    tail.packet = period(79);
    longer[2].records.push(tail);
    check(&longer)?;
    longer[2].records[0].packet = period(79 + 20);
    refused(check(&longer), "missing periodic")?;
    longer[2].records[0].packet = period(80);
    refused(check(&longer), "nonperiodic")?;
    Ok(())
}

fn append_pages(dir: &Path, pages: &[Page]) -> Result<()> {
    if !dir.join("actor").exists() {
        mkdir(&dir.join("actor"))?;
        append(
            &dir.join("actor.jsonl"),
            &json!({"name":"26.3","protocol":777}),
        )?;
    }
    for p in pages {
        for row in &p.records {
            append(&reception::journal(dir), row)?;
        }
        append(&dir.join("actor.jsonl"), p)?;
    }
    Ok(())
}

// A process handle for try_wait tests. This test has no network, protocol,
// commands or game code. Children only hold their parent's private pipe.
#[test]
fn inert_pipe_holder() -> Result<()> {
    if std::env::var_os("EMO_CLOCK_TEST_PIPE").is_some() {
        let mut byte = [0_u8];
        assert_eq!(std::io::stdin().read(&mut byte)?, 0);
    }
    Ok(())
}
fn holder(dir: &Path) -> Result<Owned> {
    let mut command = Owned::command(&std::env::current_exe()?, dir);
    command
        .args([
            "--exact",
            "world_clock::controls::regression::inert_pipe_holder",
        ])
        .env("EMO_CLOCK_TEST_PIPE", "1")
        .stdin(std::process::Stdio::piped());
    Owned::launch(&mut command, None)
}
#[test]
fn identity_writes_nothing_after_exit_final_page_or_known_leave() -> Result<()> {
    for (label, expected) in [
        ("finished", "actor exit before identity"),
        ("killed", "actor exit before identity"),
        ("terminal", "final page before identity"),
        ("left", "native leave before identity"),
        ("console", "disconnect before identity"),
        ("client", "disconnect before identity"),
    ] {
        let dir = temporary(label)?;
        let server = holder(&dir)?;
        let mut player = holder(&dir)?;
        let (owner, rows, mut pages) = fixture(None)?;
        let now = Stamp::now()?;
        let at = |ms: u64| Stamp {
            ms: now.ms - 3000 + ms,
            utc_ms: now.utc_ms - 3000 + ms as i64,
        };
        for page in &mut pages {
            page.pid = player.0.id();
            page.spawned = at(page.spawned.ms);
            page.archived = at(page.archived.ms);
            if let Some(c) = &mut page.cut {
                c.begin = at(c.begin.ms);
                c.end = at(c.end.ms);
            }
            for row in &mut page.records {
                row.at = at(row.at.ms);
            }
        }
        let mut actor = reception::Arrival::new(player.0.id(), at(1));
        actor.connected = Some(("127.0.0.1:6000".into(), at(10).ms));
        append_pages(&dir, &pages[..1])?;
        actor.refresh(&dir, None, || Ok(at(1400)))?;
        assert!(actor.ready());
        let mut observed = None;
        let mut console = String::new();
        let mut client = String::new();
        match label {
            "finished" => {
                drop(player.0.stdin.take());
                player.wait(3)?;
            }
            "killed" => {
                player.0.kill()?;
                player.0.wait()?;
            }
            "terminal" => append_pages(&dir, &pages[1..])?,
            "left" => {
                let mut l = native::decode(&rows, &owner, 1, None, true)?;
                l.leave = now.ms;
                l.accepts[0].0 = at(2).ms;
                observed = Some(l);
            }
            "console" => console = format!("{ACTOR} left the game"),
            "client" => client = "A client 1v1 was disconnected".into(),
            _ => unreachable!(),
        }
        fs::write(dir.join("server.log"), console)?;
        fs::write(dir.join("actor.log"), client)?;
        refused(
            runtime::identity_probe(&dir, server, player, actor, observed),
            expected,
        )?;
        assert!(!dir.join("commands.jsonl").exists());
        if matches!(label, "finished" | "killed") {
            let exit: reception::Exit = read(&dir.join("actor-exit.json"))?;
            assert_eq!(exit.code == Some(0), label == "finished");
        }
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}
#[test]
fn exit_deadline_includes_the_last_page_and_wait_status() -> Result<()> {
    let (_, _, pages) = fixture(None)?;
    let dir = temporary("deadline")?;
    let mut actor = reception::Arrival::new(43, stamp(1));
    append_pages(&dir, &pages[..1])?;
    actor.refresh(&dir, None, || Ok(stamp(1400)))?;
    actor.checked = Some(1500);
    append_pages(&dir, &pages[1..])?;
    actor.refresh(&dir, None, || Ok(stamp(2500)))?;
    assert!(actor.ended(&dir)?);
    actor.progress(stamp(13400), "", "")?;
    actor.exit = Some(reception::Exit {
        at: stamp(13401),
        pid: 43,
        code: Some(0),
    });
    refused(actor.progress(stamp(13401), "", ""), "actor exit deadline")?;
    refused(
        reception::deadline(stamp(1), Some(stamp(8000)), stamp(18002)),
        "player deadline",
    )?;
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn live_parent_withholds_identity_and_all_later_boots_at_first_decidable_failure() -> Result<()> {
    let (_, _, pages) = fixture(None)?;
    for (i, expected) in [
        "nonperiodic",
        "body authority",
        "health receipt",
        "elevated permission",
        "latest fresh",
        "body receipts",
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = pages.clone();
        match i {
            0 => bad[0].records[8].packet = period(420),
            1 => bad[0].cut.as_mut().unwrap().permission = 1,
            2 => {
                bad[0].records[6].packet = Packet::Health {
                    hp: 11.,
                    metadata: false,
                }
            }
            3 => bad[0].records[4].packet = Packet::Permission(1),
            4 => bad[0].cut.as_mut().unwrap().game_time = 460,
            _ => bad[1].cut.as_mut().unwrap().ecs_hp = 0.,
        }
        let dir = temporary(&format!("withhold-{i}"))?;
        // Also test two already queued lines, with only the second invalid.
        append_pages(&dir, &bad[..if i == 5 { 2 } else { 1 }])?;
        let mut actor = reception::Arrival::new(43, stamp(1));
        let (mut started, mut identity) = (vec![], 0);
        let result = series(&plans(), |_, p| {
            started.push(p.case.clone());
            actor.refresh(&dir, None, || Ok(stamp(2500)))?;
            if actor.ready() {
                identity += 1;
            }
            Ok(())
        });
        refused(result, expected)?;
        assert!(!actor.ready());
        assert_eq!(started, ["A"]);
        assert_eq!(identity, 0);
        refused(
            actor.refresh(&dir, None, || Ok(stamp(2500))),
            "cannot resume",
        )?;
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[test]
fn native_lag_is_pending_then_checked_before_more_console_work() -> Result<()> {
    let (owner, rows, pages) = fixture(None)?;
    let first = native::decode(&rows[..1], &owner, 1, None, false)?;
    let mut all = native::decode(&rows, &owner, 1, None, true)?;
    all.leave = 0;
    let dir = temporary("native-lag")?;
    append_pages(&dir, &pages[..1])?;
    let mut actor = reception::Arrival::new(43, stamp(1));
    actor.refresh(&dir, Some(&first), || Ok(stamp(1400)))?;
    actor.refresh(&dir, Some(&all), || Ok(stamp(1400)))?;
    assert!(actor.ready());
    all.sends[1].age = 439;
    refused(
        actor.refresh(&dir, Some(&all), || Ok(stamp(1400))),
        "SetTime origin",
    )?;
    assert!(!actor.ready());
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn immediate_poll_binds_the_join_and_stops_before_the_next_datagram() -> Result<()> {
    let (mut owner, rows, pages) = fixture(None)?;
    let mut all = native::decode(&rows, &owner, 1, None, true)?;
    all.leave = 0;
    let dir = temporary("native-peer")?;
    append_pages(&dir, &pages[..1])?;
    let mut actor = reception::Arrival::new(43, stamp(1));
    actor.connected = Some(("127.0.0.1:6000".into(), 10));
    actor.refresh(&dir, Some(&all), || Ok(stamp(1400)))?;
    all.accepts[1].1 += 1;
    refused(
        actor.refresh(&dir, Some(&all), || Ok(stamp(1400))),
        "native connection boundary",
    )?;
    let (mut ch, end) = native::Channel::open(&dir)?;
    owner.pid = std::process::id();
    owner.uid = uid();
    for d in &rows[..2] {
        let mut frame: Frame = unique::decode(d.body.as_bytes())?;
        frame.pid = owner.pid;
        end.send(&serde_json::to_vec(&frame)?)?;
    }
    refused(
        ch.drain(&owner, 1, None, false, |_| bail!("injected contradiction")),
        "injected contradiction",
    )?;
    assert_eq!(ch.count(), 1);
    drop(ch);
    drop(end);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn terminal_only_omission_waits_for_evidence() -> Result<()> {
    let r = register()?;
    let p = &r.plans[0];
    let a = simulated(p, 0, None)?;
    let owner = &a.boot.server.process;
    let private = temporary("last-send")?;
    let root = private.join("interrupted");
    mkdir(&root)?;
    let dir = stage_files(&root, &a.boot, None)?;
    let mut events = vec![];
    for d in &a.native {
        events.extend(unique::decode::<Frame>(d.body.as_bytes())?.events);
    }
    events.truncate(events.len() - 2);
    let leave = events.pop().unwrap();
    assert_eq!(leave.2, "leave");
    // An additional authenticated send falls between the second cut and
    // native leave. The actor's entire ordinary stream lacks that receipt.
    let mut add = |tag: &str, data: &[i64]| {
        events.push(Event(events.len() + 1, 2600, tag.into(), data.to_vec()))
    };
    for n in 43..60 {
        add("start", &[n, 50_000_000, native::RATE, 0, 0, 0, 1]);
        if n == 59 {
            add("period", &[54, n, n]);
            add("generated", &[n, 0]);
            add("send", &[1, 6000, 99, 123, n, 0, 0, 0, 0, 0]);
        }
        add("age", &[54, n, n + 1]);
        add("count", &[n]);
        add("done", &[n, n + 1]);
    }
    let end = Event(events.len() + 1, 2600, leave.2, leave.3);
    let mut stream = vec![];
    let mut through = 0;
    for chunk in events.chunks(16).chain([std::slice::from_ref(&end)]) {
        through += chunk.len();
        let frame = json!({"n":stream.len()+1,"ms":2610,"pid":owner.pid,"through":through,"events":chunk,"fault":0,"end":false});
        let row = Datagram {
            pid: owner.pid as i32,
            uid: owner.uid,
            at: 2610,
            body: serde_json::to_string(&frame)?,
        };
        append(&dir.join("observer.jsonl"), &row)?;
        stream.push(row);
    }
    let mut actor = reception::Arrival::new(a.boot.actor.process.pid, a.boot.permit);
    append_pages(&dir, &a.pages[..1])?;
    actor.refresh(&dir, None, || Ok(stamp(1400)))?;
    actor.checked = Some(a.boot.checked.stamp_ms);
    write_new(&dir.join("checked.json"), &a.boot.checked)?;
    append_pages(&dir, &a.pages[1..])?;
    actor.refresh(&dir, None, || Ok(stamp(2500)))?;
    let ledger = native::decode(&stream[..stream.len() - 1], owner, 1, None, false)?;
    actor.refresh(&dir, Some(&ledger), || Ok(stamp(2610)))?;
    let ledger = native::decode(&stream, owner, 1, None, false)?;
    let err = actor
        .refresh(&dir, Some(&ledger), || Ok(stamp(2610)))
        .unwrap_err();
    assert!(format!("{err:#}").contains("unreceived SetTime"));
    interruption::halt(&root, p, &err, Some(&actor), stream.len(), false, owner.pid)?;
    let file = root.join("first-fault.json");
    let mut fault: interruption::Fault = read(&file)?;
    fault.at = stamp(2700);
    fault.cause = "withheld diagnostic".into();
    fs::write(file, serde_json::to_vec(&fault)?)?;
    let reason = interruption::reconstruct(&root, &r, 0)?;
    let evidence = &reason["actor"];
    assert_eq!(evidence["terminal_refusal"], "unreceived SetTime");
    assert_eq!(evidence["last_verified_cut"]["source_seq"], 2);
    assert_eq!(evidence["last_verified_cut"]["game_time"], 39);
    assert!(evidence["identity_refusal"].is_null());
    let status = json!({"ok":false,"reason":reason,"progress":logs(&root)?,"outcome":null});
    preserve(&root, &status)?;
    let saved = fs::read_to_string(root.with_extension("sha256"))?;
    assert_eq!(sha(&save::tree(&root)?)?, saved.trim());
    assert_eq!(reconstruct(&root, &r, saved.trim())?["result"], status);
    fs::remove_dir_all(private)?;
    Ok(())
}

fn stage_files(root: &Path, server: &runtime::Boot, verify: Option<Stamp>) -> Result<PathBuf> {
    let dir = root.join("A");
    mkdir(&dir)?;
    for stage in ["build", "A"] {
        append(&root.join("stages.jsonl"), &(stage, stamp(1)))?;
    }
    write_new(&dir.join("server.json"), &(server.launch, &server.server))?;
    if let Some(at) = verify {
        write_new(&dir.join("boot.json"), server)?;
        append(&root.join("stages.jsonl"), &("verify_A", at))?;
    }
    Ok(dir)
}

#[test]
fn stage_order_is_bound_to_actual_process_lifetime() -> Result<()> {
    let r = register()?;
    let mut server = simulated(&r.plans[0], 0, None)?.boot;
    server.launch = stamp(100);
    for (label, verify) in [("equal", server.exit), ("early", stamp(1))] {
        let root = temporary(label)?;
        stage_files(&root, &server, Some(verify))?;
        let proof = raw(&root.join("stages.jsonl"))?;
        assert_eq!(hash(&proof), digest(&root.join("stages.jsonl"))?);
        let checked = interruption::stages(&root, &r, 0);
        if label == "equal" {
            checked?;
        } else {
            refused(checked, "verification before boot exit")?;
        }
        fs::remove_dir_all(root)?;
    }
    let root = temporary("later-launch")?;
    stage_files(&root, &server, None)?;
    write_new(
        &root.join("first-fault.json"),
        &interruption::Fault {
            at: stamp(99),
            stage: "A".into(),
            cause: "before server".into(),
            cursor: None,
        },
    )?;
    refused(
        interruption::reconstruct(&root, &r, 0),
        "server launch after detection",
    )?;
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn command_times_reference_player_start_and_first_ingest() -> Result<()> {
    let run = simulated(&plans()[0], 0, None)?.boot;
    let player = run.player_start.ms;
    let ingested = run.ingested[0].ms;
    let checked = run.checked.stamp_ms;
    assert!(console::ordered(&run, true, player, player));
    assert!(!console::ordered(&run, true, player, player + 1));
    assert!(console::ordered(&run, false, ingested, checked));
    assert!(!console::ordered(&run, false, ingested - 1, checked));
    assert!(!console::ordered(&run, false, ingested, checked + 1));
    Ok(())
}

#[test]
fn frames_only_seen_in_cleanup_never_extend_the_decision_point() -> Result<()> {
    let r = register()?;
    let a = simulated(&r.plans[0], 0, None)?;
    let root = temporary("only-cleanup")?;
    let dir = stage_files(&root, &a.boot, None)?;
    let file = dir.join("observer.jsonl");
    append(&file, &a.native[0])?;
    interruption::halt(
        &root,
        &r.plans[0],
        &eyre!("first fault"),
        None,
        1,
        false,
        a.boot.server.process.pid,
    )?;
    for d in &a.native[1..] {
        append(&file, d)?;
    }
    write_new(&dir.join("eof.json"), &a.boot.server.binding)?;
    let mut first: interruption::Fault = read(&root.join("first-fault.json"))?;
    first.at = stamp(2700);
    fs::write(root.join("first-fault.json"), serde_json::to_vec(&first)?)?;
    let view = interruption::reconstruct(&root, &r, 0)?;
    assert_eq!(view["prefix"]["through_datagram"], 1);
    assert_eq!(view["prefix"]["closed"], false);
    assert_eq!(view["prefix"]["recovery_rows"], a.native.len() - 1);
    assert_ne!(view["prefix"]["ticks"], 43);
    first.at = stamp(2600);
    fs::write(root.join("first-fault.json"), serde_json::to_vec(&first)?)?;
    let premature = interruption::reconstruct(&root, &r, 0)?;
    assert_eq!(premature["prefix"]["through_datagram"], 0);
    assert_eq!(
        premature["prefix"]["malformed"]["reason"],
        "observer receipt after detection"
    );
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn only_the_bound_complete_eof_can_close_and_oversize_still_replays() -> Result<()> {
    let r = register()?;
    let a = simulated(&r.plans[0], 0, None)?;
    for label in [
        "normal",
        "wrong-eof",
        "tail",
        "incomplete",
        "duplicate",
        "oversize",
        "missing-seal",
        "post-seal",
    ] {
        let private = temporary(label)?;
        let root = private.join("interrupted");
        mkdir(&root)?;
        let dir = stage_files(&root, &a.boot, None)?;
        let file = dir.join("observer.jsonl");
        let n = a.native.len() - usize::from(label == "missing-seal");
        for d in &a.native[..n] {
            append(&file, d)?;
        }
        write_new(
            &dir.join("eof.json"),
            &if label == "wrong-eof" {
                "invalid"
            } else {
                a.boot.server.binding.as_str()
            },
        )?;
        match label {
            "tail" => File::options()
                .append(true)
                .open(&file)?
                .write_all(b"bad json\n")?,
            "incomplete" => File::options().append(true).open(&file)?.write_all(b"{")?,
            "duplicate" => File::options()
                .append(true)
                .open(&file)?
                .write_all(b"{\"pid\":1,\"pid\":2}\n")?,
            "oversize" => File::options().write(true).open(&file)?.set_len(MAX + 1)?,
            "post-seal" => append(&file, &a.native[0])?,
            _ => {}
        }
        write_new(
            &root.join("first-fault.json"),
            &interruption::Fault {
                at: stamp(2700),
                stage: "A".into(),
                cause: "unqualified boot".into(),
                cursor: None,
            },
        )?;
        let reason = interruption::reconstruct(&root, &r, 0)?;
        assert_eq!(
            reason["prefix"]["closed"],
            label == "normal",
            "{label}: {reason}"
        );
        if label != "normal" {
            assert!(!reason["prefix"]["closure_refusal"].is_null());
            assert!(reason["prefix"]["age"].is_null());
        }
        if label == "oversize" {
            assert_eq!(reason["prefix"]["bytes"], MAX + 1);
            assert_eq!(reason["prefix"]["oversized"], true);
        }
        let status = json!({"ok":false,"reason":reason,"progress":logs(&root)?,"outcome":null});
        let stored = preserve(&root, &status)?;
        let saved = fs::read_to_string(root.with_extension("sha256"))?;
        assert_eq!(stored["digest"], saved.trim());
        assert_eq!(sha(&save::tree(&root)?)?, saved.trim());
        let readback = reconstruct(&root, &r, saved.trim())?;
        assert_eq!(readback["ok"], false);
        assert_eq!(readback["result"], status);
        fs::remove_dir_all(private)?;
    }
    Ok(())
}

#[test]
fn control_rejection_and_later_cleanup_failure_are_distinct() -> Result<()> {
    let dir = temporary("control-abort")?;
    let p = plans()[2].clone();
    let room = dir.join(&p.case);
    mkdir(&room)?;
    let (_, _, mut pages) = fixture(None)?;
    let mut actor = reception::Arrival::new(43, stamp(1));
    append_pages(&room, &pages[..1])?;
    actor.refresh(&room, None, || Ok(stamp(1400)))?;
    assert!(actor.ready());
    pages[1].records[0].packet = Packet::Permission(1);
    append_pages(&room, &pages[1..2])?;
    let error = actor.refresh(&room, None, || Ok(stamp(2400))).unwrap_err();
    assert!(!actor.ready());
    interruption::halt(&dir, &p, &error, Some(&actor), 0, false, 42)?;
    let cleanup = room.join("cleanup-errors.jsonl");
    append(&cleanup, &json!({"cause":"stop failed"}))?;
    let first: interruption::Fault = read(&dir.join("first-fault.json"))?;
    assert!(first.cause.contains("elevated permission"));
    let children = room.join("reaped.jsonl");
    append(
        &children,
        &json!({"role":"actor","pid":43,"code":null,"success":false}),
    )?;
    let seen = interruption::recovery(&room, first.cursor.as_ref())?;
    assert_eq!(seen["matched"][0], json!(["actor", 43, null]));
    assert_eq!(seen["missing"]["server"], 42);
    append(
        &children,
        &json!({"role":"server","pid":42,"code":12,"success":true}),
    )?;
    refused(
        interruption::recovery(&room, first.cursor.as_ref()),
        "unmatched child or exit status",
    )?;
    assert!(
        interruption::bounded_log(&cleanup)
            .as_str()
            .unwrap()
            .contains("stop failed")
    );
    let evidence = interruption::parse_actor(&room, &p, first.cursor.as_ref(), None, stamp(2400))?;
    assert_eq!(evidence["last_verified_cut"]["source_seq"], 1);
    assert_eq!(evidence["last_verified_cut"]["game_time"], 19);
    assert_eq!(evidence["receipt_tail"][0], 9);
    assert_eq!(evidence["next_receipt_refusal"]["line"], 10);
    assert_eq!(evidence["next_page_refusal"]["line"], 3);
    let early = interruption::parse_actor(&room, &p, first.cursor.as_ref(), None, stamp(1))?;
    assert!(early["last_verified_cut"].is_null());
    assert!(
        early["arrival_error"]["reason"]
            .as_str()
            .unwrap()
            .contains("arrival after detection")
    );
    fs::write(reception::fault(&room), b"{")?;
    File::options()
        .append(true)
        .open(room.join("arrivals.jsonl"))?
        .write_all(b"[")?;
    let torn = interruption::parse_actor(&room, &p, first.cursor.as_ref(), None, stamp(2400))?;
    assert!(torn["abort_error"].is_string());
    assert_eq!(torn["arrival_error"]["line"], 3);
    assert_eq!(torn["receipt_tail"][0], 9);
    assert_eq!(torn["next_receipt_refusal"]["line"], 10);
    fs::remove_dir_all(dir)?;
    Ok(())
}
