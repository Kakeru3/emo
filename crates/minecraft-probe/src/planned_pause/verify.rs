//! Cold inspection of originals plus destructive controls on private in-memory copies.
use super::*;
use database::{Cluster, Snapshot};
use projection::{Input, Sample};
use protocol::{Action, Event};

pub(super) fn marker(obs: &Value, epoch: usize) -> Result<()> {
    let expected = if epoch == 1 {
        "glowstone"
    } else {
        "sea_lantern"
    };
    let hits: Vec<_> = list(&obs["frame"]["visible_cells"])?
        .iter()
        .filter(|c| c["position"] == json!([8, 201, 11]))
        .collect();
    ensure!(
        hits.len() == 1 && hits[0]["material"] == expected && number(&hits[0]["sample_hits"])? > 0,
        "missing witnessed marker"
    );
    Ok(())
}
fn index(events: &[Event], action: Action) -> Result<usize> {
    events
        .iter()
        .position(|e| e.step.action == action)
        .ok_or_else(|| eyre!("missing event {action:?}"))
}
fn stamp(value: &Value) -> Result<Stamp> {
    Ok(serde_json::from_value(value.clone())?)
}
fn process(e: &Event) -> Result<Process> {
    let p: Process = serde_json::from_value(e.evidence["process"].clone())?;
    ensure!(p.pid > 0 && p.start_ticks > 0, "invalid child identity");
    Ok(p)
}
fn exit(e: &Event, p: &Process) -> Result<()> {
    let t = stamp(&e.evidence["exited"])?;
    t.since(e.start)?;
    e.end.since(t)?;
    ensure!(
        *p == process(e)? && e.evidence["status"] == 0,
        "unverified process exit"
    );
    Ok(())
}
fn two_lines(dir: &Path, name: &str) -> Result<[String; 2]> {
    let raw = fs::read_to_string(dir.join(format!("{name}.jsonl")))?;
    let raw = if name.starts_with("player") {
        raw.strip_suffix(CLOSED)
            .ok_or_else(|| eyre!("unclosed session"))?
    } else {
        &raw
    };
    let parts: Vec<_> = raw.split_inclusive('\n').map(str::to_string).collect();
    ensure!(
        parts.len() == 2 && raw.ends_with('\n'),
        "partial or extra child records"
    );
    Ok([parts[0].clone(), parts[1].clone()])
}
fn connection(
    dir: &Path,
    r: &Registration,
    events: &[Event],
    snap: &Snapshot,
    n: usize,
) -> Result<(Sample, Value)> {
    let a = index(events, Action::Owner(n))?;
    let j = index(events, Action::Join(n))?;
    let s = index(events, Action::Sample(n))?;
    let c = index(events, Action::Commit(n))?;
    let l = index(events, Action::Leave(n))?;
    let e = index(events, Action::Exit(n))?;
    let owner = process(&events[a])?;
    let body = process(&events[j])?;
    exit(&events[l], &body)?;
    exit(&events[e], &owner)?;
    let wall = events[l].end.since(events[j].start)?;
    ensure!(wall <= 55_000_000, "connection budget exceeded");
    let [login, read] = two_lines(dir, &format!("player{n}"))?;
    let sample = Sample {
        child: body,
        started: events[j].start,
        received: stamp(&events[s].evidence["received"])?,
        read,
    };
    sample.received.since(events[s].start)?;
    events[s].end.since(sample.received)?;
    let v = sample.observation(&r.id)?;
    let tick = number(&v["frame"]["latest_server_game_tick"])?;
    let low = events[j - 1]
        .tick
        .ok_or_else(|| eyre!("no tick before login"))?;
    let high = events[s + 1]
        .tick
        .ok_or_else(|| eyre!("no tick after sample"))?;
    ensure!(
        (low..=high).contains(&tick)
            && login == canonical(&json!({"stage":"login_scene","value":v}))? + "\n"
            && events[s].evidence
                == json!({"received":sample.received,"read_sha":sha(&sample.read),"login_sha":sha(&login)}),
        "substituted read or game time"
    );
    ensure!(
        archive::client_log(&fs::read_to_string(dir.join(format!("player{n}.stderr")))?)
            && fs::read_dir(dir.join(format!("player{n}")))?
                .next()
                .is_none(),
        "unexpected client data"
    );
    marker(&v, n)?;
    let [ready, report] = two_lines(dir, &format!("core{n}"))?;
    let expected = json!({"ready":n,"run":r.id.runs[n-1],"restored":if n==1{None}else{Some(2)}});
    ensure!(
        events[a].evidence["ready"] == expected
            && ready == canonical(&expected)? + "\n"
            && fs::read(dir.join(format!("core{n}.stderr")))?.is_empty(),
        "wrong owner startup"
    );
    let ack = &events[c].evidence["ack"];
    let t = stamp(&ack["started"])?;
    let first = stamp(&ack["committed"])?;
    let next = stamp(&ack["next_start"])?;
    let last = stamp(&ack["finished"])?;
    t.since(events[c].start)?;
    let elapsed1 = first.since(t)?;
    next.since(first)?;
    let elapsed2 = last.since(next)?;
    events[c].end.since(last)?;
    let cycle = if n == 1 { elapsed1 } else { elapsed2 };
    ensure!(
        cycle >= 100_000
            && report == canonical(ack)? + "\n"
            && ack["acks"]
                == if n == 1 {
                    json!([1, 2, 3])
                } else {
                    json!([4, 5, 6, 7])
                }
            && ack["revision"] == 2 * n
            && ack["recovery_controls"]
                == if n == 1 {
                    Value::Null
                } else {
                    json!({"duplicates":[4,5,6,7],"replayed_revision":3,"state_sha256":snap.frames[2]["sha"],"old_writer":"Fenced","conflict_quarantine_id":1})
                }
            && ack["sha256"] == snap.frames[n * 2 - 1]["sha"]
            && events[c].evidence["snapshot"] == snap.fingerprint()?,
        "invalid durable ACK"
    );
    let start = if n == 1 { 0 } else { 3 };
    for row in &snap.journal[start..] {
        ensure!(
            row["utc_us"]
                .as_i64()
                .is_some_and(|v| (t.utc_us..=first.utc_us).contains(&v)),
            "input outside real commit"
        );
    }
    if n == 2 {
        ensure!(
            snap.quarantined[0]["utc_us"]
                .as_i64()
                .is_some_and(|v| (first.utc_us..=next.utc_us).contains(&v)),
            "wrong conflict time"
        );
    }
    Ok((
        sample,
        json!({"epoch":n,"tick":tick,"lower":low,"upper":high,"connection_us":wall,"cycle_with_commit_us":cycle}),
    ))
}

fn absence(events: &[Event]) -> Result<Value> {
    let e = index(events, Action::Exit(1))?;
    let a = index(events, Action::Owner(2))?;
    let fo = index(events, Action::CheckPrefix)?;
    let initial = &events[e + 1];
    let changed = &events[e + 3];
    let last = &events[fo - 1];
    let controls = &events[index(events, Action::Controls)?];
    let from = initial.tick.ok_or_else(|| eyre!("absence start missing"))?;
    let to = last.tick.ok_or_else(|| eyre!("absence end missing"))?;
    initial.start.since(events[e].end)?;
    changed.start.since(initial.end)?;
    last.start.since(changed.end)?;
    events[a].start.since(controls.end)?;
    let us = last.start.since(initial.end)?;
    ensure!(
        to > from
            && us >= 2_000_000
            && controls.end.since(controls.start)? >= 1_000_000
            && changed.step.command
                == "execute in minecraft:overworld run setblock 8 201 11 sea_lantern",
        "no witnessed absence"
    );
    Ok(
        json!({"from_tick":from,"to_tick":to,"lower_bound_us":us,"control_cycles_us":controls.end.since(controls.start)?}),
    )
}

// Verify the links directly as well as comparing a deterministic projection.
fn links(rows: &[Input]) -> Result<()> {
    ensure!(rows.len() == 7, "invalid resident input count");
    let old = rows[2].value()?;
    let new = rows[6].value()?;
    let gap = rows[3].value()?;
    ensure!(
        gap["clock"] == new["clock"]
            && gap["last_observed_clock"] == old["clock"]
            && gap["last_observed_game_tick"] == old["clock"]["game_tick"]
            && gap["last_observed_sim_time_ms"] == old["clock"]["sim_time_ms"]
            && gap["identity"] == new["identity"]
            && gap["reason"] == "planned_pause"
            && gap["unobserved_events_imported_as_experience"] == false
            && gap["last_confirmed_source"] == old["source"]
            && gap["first_available_source"] == new["source"]
            && old["source"]["source_boot_id"] != new["source"]["source_boot_id"]
            && old["clock"]["world_boot_id"] == new["clock"]["world_boot_id"]
            && old["clock"]["world_epoch"] == new["clock"]["world_epoch"]
            && old["clock"]["world_id"] == new["clock"]["world_id"],
        "broken gap links"
    );
    for (offset, frame) in [(0, old), (4, new)] {
        let raw = rows[offset].value()?;
        let f = &raw["value"]["frame"];
        let inv = rows[offset + 1].value()?;
        let clock = &frame["clock"];
        ensure!(
            inv["clock"] == *clock
                && inv["identity"] == frame["identity"]
                && inv["inventory"] == frame["own_inventory"]
                && frame["own_inventory"] == f["own_inventory"]
                && frame["sensor_sequence"] == frame["source"]["source_seq"]
                && frame["source"]["source_boot_id"] == raw["value"]["session"]
                && inv["source"]["source_boot_id"] == raw["value"]["session"]
                && clock["game_tick"] == f["latest_server_game_tick"]
                && clock["sim_time_ms"] == 100
                && clock["core_step"] == 1
                && number(&clock["world_sim_time_ms"])?
                    == number(&clock["game_tick"])?
                        .checked_mul(50)
                        .ok_or_else(|| eyre!("tick overflow"))?,
            "incompatible perception or inventory"
        );
        ensure!(
            list(&frame["visible_cells"])?
                .iter()
                .all(|c| c["source_event_id"] == rows[offset].id),
            "broken raw reference"
        );
    }
    Ok(())
}
fn mutations(
    root: &Path,
    id: &Identity,
    events: &[Event],
    samples: &[Sample],
    snap: &Snapshot,
    rows: &[Input],
) -> Result<Value> {
    let mut denied = BTreeMap::new();
    let mut reject = |name: &str, outcome: Result<()>| -> Result<()> {
        let reason = outcome
            .err()
            .ok_or_else(|| eyre!("mutation accepted: {name}"))?;
        ensure!(
            denied
                .insert(name.to_string(), reason.to_string())
                .is_none(),
            "duplicate control"
        );
        Ok(())
    };
    reject("wrong_external_pin", archive::pinned(root, "unregistered"))?;
    for (name, i, path, v) in [
        ("source", 6, "/source/source_boot_id", json!("foreign")),
        ("generation", 6, "/clock/world_epoch", json!(2)),
        ("inventory", 5, "/inventory/slots/1/quantity", json!(5)),
        ("clock", 6, "/clock/sim_time_ms", json!(2100)),
        (
            "gap_cursor",
            3,
            "/last_confirmed_source/source_seq",
            json!(2),
        ),
        ("gap_time", 3, "/last_observed_game_tick", json!(0)),
        (
            "gap_import",
            3,
            "/unobserved_events_imported_as_experience",
            json!(true),
        ),
        (
            "raw_ref",
            6,
            "/visible_cells/0/source_event_id",
            json!("raw.1"),
        ),
    ] {
        let mut changed = rows.to_vec();
        let mut doc = changed[i].value()?;
        let field = doc
            .pointer_mut(path)
            .ok_or_else(|| eyre!("missing mutation path"))?;
        ensure!(*field != v, "inert mutation {name}");
        *field = v;
        changed[i].payload = canonical(&doc)?;
        reject(name, links(&changed))?;
        let mut altered = snap.clone();
        altered.journal[i]["payload"] = json!(changed[i].payload);
        altered.journal[i]["sha"] = json!(sha(&changed[i].payload));
        reject(
            &format!("rehash_{name}"),
            core::verify_rows(id, &altered, samples).map(drop),
        )?;
    }
    let mut wrong = samples.to_vec();
    wrong.swap(0, 1);
    reject(
        "swapped_children",
        core::verify_rows(id, snap, &wrong).map(drop),
    )?;
    let mut wrong = samples.to_vec();
    let mut raw: Value = serde_json::from_str(&wrong[1].read)?;
    raw["value"]["session"] = samples[0].observation(id)?["session"].clone();
    wrong[1].read = canonical(&raw)? + "\n";
    reject("stale_session", wrong[1].observation(id).map(drop))?;
    let mut wrong = samples.to_vec();
    let mut raw: Value = serde_json::from_str(&wrong[1].read)?;
    raw["value"]["frame"]["visible_cells"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["position"] != json!([8, 201, 11]));
    wrong[1].read = canonical(&raw)? + "\n";
    reject(
        "missing_marker",
        wrong[1]
            .project(id, 2, Some(&rows[2].value()?), 1)
            .map(drop),
    )?;
    for (name, path, v) in [
        (
            "learned",
            "/life/ledger/state/weight_update_count",
            json!(1),
        ),
        (
            "credit",
            "/life/ledger/state/total_unique_credited_outcomes",
            json!(1),
        ),
        ("fiction", "/memories/1/observed", json!(["invented"])),
        ("old_memory", "/memories/0/sha256", json!("changed")),
        ("active_life", "/life/active_life_ms", json!(2100)),
        ("gap_actor", "/gap", json!({"changed_by":"invented"})),
    ] {
        let mut copy = snap.clone();
        let mut state: Value = serde_json::from_str(string(&copy.frames[2]["state"])?)?;
        let target = state
            .pointer_mut(path)
            .ok_or_else(|| eyre!("control target missing"))?;
        ensure!(*target != v, "inert state mutation");
        *target = v;
        let bytes = canonical(&state)?;
        copy.frames[2]["sha"] = json!(sha(&bytes));
        copy.frames[2]["state"] = json!(bytes);
        reject(name, core::verify_rows(id, &copy, samples).map(drop))?;
    }
    let mut copy = snap.clone();
    copy.applied.push(copy.applied[0].clone());
    reject(
        "duplicate_application",
        core::verify_rows(id, &copy, samples).map(drop),
    )?;
    let mut copy = snap.clone();
    copy.journal.pop();
    reject(
        "missing_evidence",
        core::verify_rows(id, &copy, samples).map(drop),
    )?;
    let mut changed = events.to_vec();
    let e = index(events, Action::Exit(1))?;
    changed[e + 3].start = events[e].start;
    reject("changed_before_exit", absence(&changed).map(drop))?;
    let mut changed = events.to_vec();
    let q = index(events, Action::CheckPrefix)?;
    changed[q - 1].tick = events[e + 1].tick;
    reject("frozen_world", absence(&changed).map(drop))?;
    let mut invalid = rows[3].value()?;
    invalid["unobserved_events_imported_as_experience"] = json!(true);
    let mut cmd = Command::new(env("CONTRACTS")?)
        .env_clear()
        .args([
            "record",
            "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ObservationGap",
            "/dev/stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    cmd.stdin
        .take()
        .unwrap()
        .write_all(canonical(&invalid)?.as_bytes())?;
    let out = cmd.wait_with_output()?;
    ensure!(
        out.status.code() == Some(1)
            && String::from_utf8_lossy(&out.stderr)
                .contains("JSON Schema violation at /unobserved_events_imported_as_experience"),
        "invalid v2 mutation was not rejected"
    );
    denied.insert(
        "invalid_v2".into(),
        String::from_utf8(out.stderr)?.trim().to_string(),
    );
    Ok(json!(denied))
}
fn inspect(root: &Path, pin: &str, r: &Registration, cluster: &Cluster) -> Result<Value> {
    let dir = root.join("evidence");
    ensure!(
        fs::read(dir.join("protocol.md"))? == PLAN.as_bytes()
            && fs::read(dir.join("input.toml"))? == INPUT.as_bytes()
            && fs::read_to_string(dir.join("expanded.toml"))? == r.config()
            && fs::read(dir.join("effective.toml"))? == fs::read(dir.join("server/pumpkin.toml"))?,
        "config changed"
    );
    archive::effective_config(&dir, r.port)?;
    let log = fs::read_to_string(dir.join("server.log"))?;
    let journal = fs::read_to_string(dir.join("history.jsonl"))?;
    let events: Vec<Event> = journal
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    ensure!(
        journal.ends_with('\n')
            && journal
                .lines()
                .zip(&events)
                .all(|(l, e)| canonical(e).is_ok_and(|s| s == l)),
        "invalid event journal"
    );
    protocol::history(r, &log, &events)?;
    let stop = events.last().unwrap();
    archive::world(&dir, stop)?;
    let commands = fs::read_to_string(dir.join("commands"))?;
    ensure!(
        commands.ends_with('\n')
            && commands
                .lines()
                .eq(events.iter().map(|e| e.step.command.as_str()))
            && stop.evidence == json!({"status":0}),
        "command or stop mismatch"
    );
    let status = &events[1];
    exit(status, &process(status)?)?;
    ensure!(
        fs::read_to_string(dir.join("status.jsonl"))? == "{\"name\":\"26.3\",\"protocol\":777}\n"
            && fs::read(dir.join("status.stderr"))?.is_empty(),
        "status evidence"
    );
    let mut pids = BTreeSet::from([stop.server.pid]);
    for action in [
        Action::Status,
        Action::Owner(1),
        Action::Join(1),
        Action::Owner(2),
        Action::Join(2),
    ] {
        ensure!(
            pids.insert(process(&events[index(&events, action)?])?.pid),
            "reused process"
        );
    }
    let old: Value = load(dir.join("database.json"))?;
    let stopped: Stamp = load(dir.join("database-stop.json"))?;
    stopped.since(stop.end)?;
    let snap = Snapshot::read(&cluster.dsn)?;
    ensure!(
        old["system_id"] == snap.system
            && cluster.identity["system_id"] == snap.system
            && old["version"] == cluster.identity["version"]
            && old["read_only"] == false
            && cluster.identity["read_only"] == true
            && old["process"] != cluster.identity["process"]
            && old["started_us"]
                .as_i64()
                .is_some_and(|t| t < events[0].start.utc_us)
            && cluster.identity["started_us"]
                .as_i64()
                .is_some_and(|t| t > stopped.utc_us),
        "PG restart or database identity mismatch"
    );
    let prefix: Snapshot = load(dir.join("revision2.json"))?;
    ensure!(
        snap == load(dir.join("revision4.json"))?
            && snap.prefix() == prefix
            && prefix.fingerprint()?
                == events[index(&events, Action::CheckPrefix)?].evidence["snapshot"]
            && snap.frames.len() == 4
            && snap.journal.len() == 7
            && snap.quarantined.len() == 1,
        "database mismatch"
    );
    let controls: Value = load(dir.join("controls.json"))?;
    ensure!(
        controls == clock::Control::pause()?.resume(false)?
            && sha(canonical(&controls)?)
                == events[index(&events, Action::Controls)?].evidence["controls"],
        "control mismatch"
    );
    let (before, first) = connection(&dir, r, &events, &prefix, 1)?;
    let (after, second) = connection(&dir, r, &events, &snap, 2)?;
    let samples = [before, after];
    core::verify_rows(&r.id, &prefix, &samples[..1])?;
    let rows = core::verify_rows(&r.id, &snap, &samples)?;
    links(&rows)?;
    let contracts = env("CONTRACTS")?;
    for row in &rows {
        let path = dir
            .join(if row.id.ends_with(".1") {
                "core1"
            } else {
                "core2"
            })
            .join(&row.id);
        ensure!(
            fs::read_to_string(&path)? == row.payload,
            "archived input mismatch"
        );
        row.validate(&contracts, &path)?;
    }
    let pause = absence(&events)?;
    let denied = mutations(root, &r.id, &events, &samples, &snap, &rows)?;
    ensure!(
        Snapshot::read(&cluster.dsn)? == snap,
        "changed while verifying"
    );
    archive::pinned(root, pin)?;
    Ok(
        json!({"role":r.role,"profile":"REFERENCE_ONLY","external_sha256":pin,"postgres_restart_verified":true,"world_us":stop.end.since(events[0].start)?,"sessions":[first,second],"absence":pause,"v2_documents":5,"inputs":rows.len(),"revisions":snap.frames.len(),"logical_ms":[100,100,100,200],"control_updates":[0,1],"mutation_count":denied.as_object().unwrap().len(),"denied":denied}),
    )
}
pub(super) fn cold(root: &Path, pin: &str) -> Result<()> {
    archive::pinned(root, pin)?;
    let r: Registration = load(root.join("evidence/registration.json"))?;
    r.check()?;
    let mut pg = Cluster::start(root, true)?;
    let result = inspect(root, pin, &r, &pg);
    pg.stop()?;
    println!("{}", result?);
    Ok(())
}
