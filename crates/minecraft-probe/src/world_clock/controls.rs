//! Positive controls are marked synthetic. Refusal controls also run over
//! independent, re-hashed in-memory copies of the actual trial. Never write
//! the altered data or use it as a replacement for a missing observation.
use super::*;
use audit::Capture;
use native::{Datagram, Event, Frame};
use own::{Cut, Packet, Page, Rx};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopySet {
    cases: Vec<Capture>,
    records: Vec<Value>,
}
fn decode(raw: &[u8], digest: &str) -> Result<CopySet> {
    ensure!(
        raw.len() as u64 <= MAX && hash(raw) == digest,
        "copy digest"
    );
    Ok(unique::decode(raw)?)
}
fn refused<T>(result: Result<T>, reason: &str) -> Result<()> {
    let Err(e) = result else {
        bail!("unexpectedly accepted control for {reason}")
    };
    ensure!(
        format!("{e:#}").contains(reason),
        "expected {reason}, reached {e:#}"
    );
    Ok(())
}
fn change(rows: &mut [Datagram], kind: &str, op: impl FnOnce(&mut Event)) -> Result<()> {
    for row in rows {
        let mut frame: Frame = unique::decode(row.body.as_bytes())?;
        if let Some(ev) = frame.events.iter_mut().find(|e| e.2 == kind) {
            op(ev);
            row.body = serde_json::to_string(&frame)?;
            return Ok(());
        }
    }
    bail!("control missing {kind}")
}

pub fn refusals(
    r: &Registration,
    build: &Value,
    cases: &[Capture],
    records: &[Value],
) -> Result<Value> {
    let source = CopySet {
        cases: cases.to_vec(),
        records: records.to_vec(),
    };
    let check = |set: &CopySet| -> Result<()> {
        let bytes = serde_json::to_vec(set)?;
        let copy = decode(&bytes, &hash(&bytes))?;
        let computed = audit::reconstruct(r, build, &copy.cases)?;
        audit::compare(&computed, &copy.records)
    };
    check(&source)?;
    let mut reached = BTreeMap::new();
    let mut reject =
        |name: &str, expected: &str, edit: &dyn Fn(&mut CopySet) -> Result<()>| -> Result<()> {
            let mut set = source.clone();
            edit(&mut set)?;
            refused(check(&set), expected).wrap_err_with(|| format!("control {name}"))?;
            ensure!(
                reached
                    .insert(name.to_owned(), expected.to_owned())
                    .is_none(),
                "duplicate control"
            );
            Ok(())
        };
    for (name, i, kind, index, value, error) in [
        ("origin", 0, "open", 0, 1, "initial count"),
        (
            "configured_tps",
            1,
            "rate",
            0,
            10f32.to_bits() as i64,
            "world initialization rate",
        ),
        ("tick_step", 0, "start", 1, 50_000_001, "tick number"),
        ("sprint", 1, "start", 3, 1, "tick number"),
        ("tick_jump", 1, "count", 0, 2, "tick increment"),
        ("missing_world", 0, "age", 0, 0, "overworld age"),
        ("saturation", 0, "age", 2, i64::MAX, "overworld age"),
        ("generation", 1, "period", 2, 20, "period origin"),
        ("recipient", 0, "send", 1, 0, "SetTime actor"),
        ("day", 0, "send", 5, 1, "periodic SetTime"),
        ("stop_branch", 0, "stop", 1, 0, "abnormal stop"),
        ("terminal", 1, "closed", 0, 0, "terminal count"),
        ("fallback", 1, "selected", 1, 0, "player fallback"),
        ("missing_force", 1, "forced", 0, 0, "initialization forced"),
        ("saved_level", 1, "level", 1, 0, "initialization level"),
        ("other_body_file", 1, "body", 1, 0, "player file open"),
        ("spawn", 1, "spawn", 0, 0, "spawn fallback"),
        ("permission", 1, "join", 8, 0, "native UUID"),
        ("account", 0, "leave", 6, -1, "native UUID"),
    ] {
        reject(name, error, &|set| {
            change(&mut set.cases[i].native, kind, |e| e.3[index] = value)
        })?;
    }
    reject("missing_normal_exit", "unexpected native event", &|set| {
        change(&mut set.cases[0].native, "closed", |e| {
            e.2 = "unknown".into()
        })
    })?;
    reject("duplicate_stop", "abnormal stop", &|set| {
        change(&mut set.cases[0].native, "closed", |e| e.2 = "stop".into())
    })?;
    reject("early_stop", "abnormal stop", &|set| {
        change(&mut set.cases[1].native, "start", |e| e.2 = "stop".into())
    })?;
    reject("initialization", "initialization level", &|set| {
        change(&mut set.cases[1].native, "level", |e| e.2 = "new".into())
    })?;
    reject("no_read", "unexpected native event", &|set| {
        change(&mut set.cases[1].native, "read_nbt", |e| {
            e.2 = "skip".into()
        })
    })?;
    reject("no_seal", "missing or early seal", &|set| {
        set.cases[1].native.pop();
        Ok(())
    })?;
    reject("conflict", "transport order", &|set| {
        let row = &mut set.cases[1].native[0];
        let mut frame: Frame = unique::decode(row.body.as_bytes())?;
        frame.fault = 1;
        row.body = serde_json::to_string(&frame)?;
        Ok(())
    })?;
    reject("post_terminal", "appended data", &|set| {
        let stream = &mut set.cases[1].native;
        stream.push(stream[0].clone());
        Ok(())
    })?;
    reject("foreign_pid", "observer sender", &|set| {
        set.cases[0].native[0].pid = 1;
        Ok(())
    })?;
    reject("missing_observer", "empty or excessive", &|set| {
        set.cases[0].native.clear();
        Ok(())
    })?;
    reject(
        "instrumented_control",
        "control is uninstrumented",
        &|set| {
            set.cases[2].native = set.cases[0].native.clone();
            Ok(())
        },
    )?;
    reject("identity", "unregistered identity", &|set| {
        set.cases[1].boot.plan.boot = set.cases[0].boot.plan.boot.clone();
        Ok(())
    })?;
    reject("reused_session", "unregistered identity", &|set| {
        set.cases[1].boot.plan.source = set.cases[0].boot.plan.source.clone();
        Ok(())
    })?;
    reject("stale_epoch", "unregistered identity", &|set| {
        set.cases[1].boot.plan.embodiment_epoch = 1;
        Ok(())
    })?;
    reject("rollback", "save or directory", &|set| {
        set.cases[1].reopened = Some(hash(b"replacement"));
        Ok(())
    })?;
    reject("wrong_player", "body authority", &|set| {
        cut(set, 1, 0)?.entity_uuid.clear();
        Ok(())
    })?;
    reject("power", "body authority", &|set| {
        cut(set, 0, 1)?.permission = 1;
        Ok(())
    })?;
    reject("position", "body receipts", &|set| {
        cut(set, 0, 1)?.position[0] += 1.;
        Ok(())
    })?;
    reject("inventory", "slot provenance", &|set| {
        cut(set, 1, 1)?.ecs_empty[0] = false;
        Ok(())
    })?;
    reject("receive_gap", "packet sequence", &|set| {
        set.cases[0].pages[0].records[0].seq = 0;
        Ok(())
    })?;
    reject("unprocessed", "ECS watermark", &|set| {
        cut(set, 1, 0)?.processed = 0;
        Ok(())
    })?;
    reject("split_batch", "packet sequence", &|set| {
        cut(set, 0, 0)?.batch = cut(set, 0, 1)?.batch;
        Ok(())
    })?;
    reject("clock_registry", "individual clock update", &|set| {
        for row in &mut set.cases[0].pages[0].records {
            if let Packet::Time { updates, .. } = &mut row.packet
                && let Some(u) = updates.first_mut()
            {
                u.0 = "minecraft:the_end".into();
                return Ok(());
            }
        }
        bail!("missing individual clock")
    })?;
    reject("future", "latest fresh", &|set| {
        let future = cut(set, 1, 1)?.time;
        cut(set, 1, 0)?.time = future;
        Ok(())
    })?;
    reject("stale", "latest fresh", &|set| {
        let old = cut(set, 1, 0)?.time;
        cut(set, 1, 1)?.time = old;
        Ok(())
    })?;
    reject("raw_origin", "SetTime origin", &|set| {
        let rx = &mut set.cases[0].pages[0].records;
        let row = rx
            .iter_mut()
            .find(|row| matches!(&row.packet,Packet::Time{updates,..} if updates.is_empty()))
            .ok_or_else(|| eyre!("missing control packet"))?;
        row.packet = Packet::Time {
            game_time: 0,
            updates: vec![],
        };
        Ok(())
    })?;
    reject("unreceived", "latest fresh", &|set| {
        let target = cut(set, 1, 1)?.time;
        for row in &mut set.cases[1].pages[1].records {
            if row.seq == target {
                row.packet = Packet::Other;
            }
        }
        Ok(())
    })?;
    let periods = source.cases[2].pages[0]
        .records
        .iter()
        .filter_map(|row| match &row.packet {
            Packet::Time { game_time, updates } if updates.is_empty() => {
                Some((row.seq, *game_time))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let middle = periods.len() >= 3;
    reject(
        "control_first_nonperiodic",
        "nonperiodic game_time",
        &|set| {
            let (seq, age) = *periods
                .first()
                .ok_or_else(|| eyre!("missing first C synchronization"))?;
            let row = set.cases[2].pages[0]
                .records
                .iter_mut()
                .find(|r| r.seq == seq)
                .ok_or_else(|| eyre!("missing C receipt"))?;
            row.packet = Packet::Time {
                game_time: age + 1,
                updates: vec![],
            };
            Ok(())
        },
    )?;
    let target = if middle {
        periods[periods.len() - 2]
    } else {
        *periods.last().ok_or_else(|| eyre!("missing C sync"))?
    };
    let gap = if middle {
        "missing periodic SetTime"
    } else {
        "SetTime"
    };
    for (name, replacement, why) in [
        ("control_future", Some(target.1 + 40), gap),
        (
            "control_nonperiodic",
            Some(target.1 - 19),
            "nonperiodic game_time",
        ),
        (
            "control_omitted",
            None,
            if middle { gap } else { "latest fresh" },
        ),
    ] {
        reject(name, why, &|set| {
            let row = set.cases[2].pages[0]
                .records
                .iter_mut()
                .find(|r| r.seq == target.0)
                .ok_or_else(|| eyre!("missing C receipt"))?;
            row.packet = replacement.map_or(Packet::Other, |game_time| Packet::Time {
                game_time,
                updates: vec![],
            });
            Ok(())
        })?;
    }
    for (name, offset, why) in [
        ("control_pair_jump", 20, "missing periodic SetTime"),
        ("control_pair_repeat", -20, "periodic SetTime repeated"),
    ] {
        reject(name, why, &|set| {
            let c = cut(set, 2, 1)?;
            c.game_time = c
                .game_time
                .checked_add_signed(offset)
                .ok_or_else(|| eyre!("control overflow"))?;
            let (seq, g) = (c.time, c.game_time);
            let row = set.cases[2].pages[1]
                .records
                .iter_mut()
                .find(|r| r.seq == seq)
                .ok_or_else(|| eyre!("missing second C receipt"))?;
            row.packet = Packet::Time {
                game_time: g,
                updates: vec![],
            };
            Ok(())
        })?;
    }
    reject(
        "temporary_authority",
        "elevated permission receipt",
        &|set| {
            let row = set.cases[2].pages[0]
                .records
                .iter_mut()
                .find(|r| matches!(&r.packet, Packet::Permission(_)))
                .ok_or_else(|| eyre!("missing authority receipt"))?;
            row.packet = Packet::Permission(1);
            Ok(())
        },
    )?;
    reject(
        "personal_pair_outside_spawn",
        "individual SetTime",
        &|set| {
            let a = &mut set.cases[0];
            let l = native::decode(
                &a.native,
                &a.boot.server.process,
                a.boot.launch.ms,
                None,
                true,
            )?;
            let wrong = if l.spawn_age > 0 { 0 } else { 8192 };
            change(&mut a.native, "personal", |e| e.3[4] = wrong)?;
            for row in &mut a.pages[0].records {
                if let Packet::Time { game_time, updates } = &mut row.packet
                    && !updates.is_empty()
                {
                    *game_time = wrong as u64;
                    return Ok(());
                }
            }
            bail!("missing personal receipt")
        },
    )?;
    reject("integer_boundary", "latest fresh", &|set| {
        cut(set, 2, 1)?.game_time = u64::MAX;
        Ok(())
    })?;
    reject("duplicate_key", "duplicate JSON field", &|set| {
        set.cases[0].native[0].body.insert_str(1, "\"n\":1,");
        Ok(())
    })?;
    reject("cut_utc", "UTC disagreement", &|set| {
        cut(set, 1, 1)?.begin.utc_ms += 60000;
        Ok(())
    })?;
    for (name, index, key, value) in [
        ("wall_addition", 3, "world_sim_time_ms", json!(0)),
        ("bad_utc", 0, "received_at", json!("2000-01-01T00:00:00Z")),
        ("core", 1, "core_step", json!(1)),
        ("gap_tick", 2, "game_tick", json!(0)),
        ("world_reset", 3, "world_epoch", json!(2)),
    ] {
        reject(name, "record mismatch", &|set| {
            set.records[index]["clock"][key] = value.clone();
            Ok(())
        })?;
    }
    reject("gap_source", "record mismatch", &|set| {
        set.records[2]["last_confirmed_source"] = set.records[0]["source"].clone();
        Ok(())
    })?;
    reject("extra_experience", "record mismatch", &|set| {
        set.records[2]["unobserved_events_imported_as_experience"] = json!(true);
        Ok(())
    })?;
    Ok(json!(reached))
}
fn cut(set: &mut CopySet, boot: usize, page: usize) -> Result<&mut Cut> {
    set.cases[boot].pages[page]
        .cut
        .as_mut()
        .ok_or_else(|| eyre!("missing control cut"))
}

fn stamp(ms: u64) -> Stamp {
    Stamp {
        ms,
        utc_ms: 1_700_000_000_000 + ms as i64,
    }
}
fn fixture(prior: Option<&save::Restore>) -> Result<(Process, Vec<Datagram>, Vec<Page>)> {
    let process = Process {
        pid: 42,
        parent: 11,
        start: "100".into(),
        host: "fixture".into(),
        namespace: "test".into(),
        boot: "test".into(),
        uid: 12,
        exe: "fixture".into(),
    };
    let peer = [1, 6000, 99, 123];
    let mut identity = peer.to_vec();
    identity.extend(words().map(|v| v as u32 as i64));
    identity.extend([1, 1]);
    let mut events = vec![];
    let mut emit = |ms, kind: &str, v: &[i64]| {
        events.push(Event(events.len() + 1, ms, kind.into(), v.to_vec()))
    };
    let rate = native::RATE;
    let width = 50_000_000;
    let resume = i64::from(prior.is_some());
    if let Some(s) = prior {
        emit(1, "level", &s.level);
        emit(
            1,
            "loaded",
            &[SEED >> 32, SEED as u32 as i64, 8, 200, 8, s.last_played],
        );
    } else {
        emit(1, "new", &[]);
    }
    emit(1, "rate", &[rate, rate, width]);
    emit(1, "forced", &[resume, resume]);
    emit(1, "world", &[54]);
    emit(1, "open", &[0, rate, width]);
    emit(2, "start", &[0, width, rate, 0, 0, 0, 1]);
    emit(2, "age", &[54, 0, 1]);
    emit(2, "count", &[0]);
    emit(2, "done", &[0, 1]);
    emit(3, "accept", &[0, 5999]);
    emit(4, "accept", &[1, 6000]);
    if let Some(s) = prior {
        emit(5, "dimension", &[1]);
        emit(5, "body", &s.player);
    } else {
        emit(5, "body", &[0; 5]);
    }
    emit(5, "selected", &[54, resume]);
    if prior.is_some() {
        emit(5, "read_nbt", &[17, 400, 17, 1]);
    }
    emit(5, "join", &identity);
    emit(10, "spawn", &[resume, 1]);
    emit(
        10,
        "personal",
        &[1, 6000, 99, 123, 1, 1, 0, 0, 0, 1f32.to_bits() as i64],
    );
    for n in 1i64..43 {
        let ms = 450 + n as u64 * 50;
        emit(ms, "start", &[n, width, rate, 0, 0, 0, 1]);
        if (n + 1) % 20 == 0 {
            emit(ms, "period", &[54, n, n]);
            emit(ms, "generated", &[n, 0]);
            emit(ms, "send", &[1, 6000, 99, 123, n, 0, 0, 0, 0, 0]);
        }
        emit(ms, "age", &[54, n, n + 1]);
        emit(ms, "count", &[n]);
        emit(ms, "done", &[n, n + 1]);
    }
    emit(2600, "leave", &identity);
    emit(2610, "stop", &[43, 2, 1]);
    emit(2610, "closed", &[43]);
    let mut stream = vec![];
    let mut through = 0;
    for chunk in events.chunks(16).chain([&[][..]]) {
        through += chunk.len();
        let frame = json!({"n":stream.len()+1,"ms":2610,"pid":42,"through":through,"events":chunk,"fault":0,"end":chunk.is_empty()});
        stream.push(Datagram {
            pid: 42,
            uid: 12,
            at: 2610,
            body: serde_json::to_string(&frame)?,
        });
    }
    let periodic = |g: u64| Packet::Time {
        game_time: g,
        updates: vec![],
    };
    let packets = [
        Packet::Login {
            entity: 99,
            dimension: DIM.into(),
            survival: true,
        },
        Packet::Position([8.5, 200., 8.5]),
        Packet::Spawn(DIM.into(), [8, 200, 8]),
        Packet::Abilities([false; 4]),
        Packet::Permission(0),
        Packet::Content {
            empty: vec![true; 46],
            carried_empty: true,
        },
        Packet::Health {
            hp: 20.,
            metadata: false,
        },
        Packet::Time {
            game_time: 1,
            updates: vec![(DIM.into(), 0, 0., 1.)],
        },
        periodic(19),
        periodic(39),
    ];
    let mut pages = vec![];
    let mut packets = packets.into_iter().enumerate();
    for (i, ms) in [1400, 2400, 2500].into_iter().enumerate() {
        let watermark = 9 + i as u64;
        let records = packets
            .by_ref()
            .take(if i == 0 { 9 } else { 1 })
            .map(|(j, packet)| Rx {
                seq: j as u64 + 1,
                batch: i as u64 + 1,
                index: if i == 0 { j as u64 + 1 } else { 1 },
                ecs: "101".into(),
                at: stamp(if j < 8 { 10 } else { ms }),
                packet,
            })
            .collect();
        let cut = (i < 2).then(|| Cut {
            index: i as u64 + 1,
            begin: stamp(ms),
            end: stamp(ms),
            watermark,
            processed: watermark,
            batch: i as u64 + 1,
            login: 1,
            time: watermark,
            game_time: 19 + 20 * i as u64,
            position_seq: 2,
            hp: (7, 20.),
            ecs_hp: 20.,
            permission: 0,
            abilities: [false; 4],
            profile: ACTOR.into(),
            uuid: uuid(),
            entity_uuid: uuid(),
            entity: 99,
            ecs: "101".into(),
            survival: true,
            world: DIM.into(),
            position: [8.5, 200., 8.5],
            on_ground: true,
            menu: true,
            slots: vec![(6, true); 46],
            ecs_empty: vec![true; 46],
        });
        pages.push(Page {
            pid: 43,
            spawned: stamp(10),
            records,
            cut,
            sent: 1,
            invalid: false,
            archived: stamp(ms),
        });
    }
    Ok((process, stream, pages))
}

pub fn synthetic(with_contracts: bool) -> Result<Value> {
    let (owner, mut rows, mut pages) = fixture(None)?;
    let verify = |native: &[Datagram]| native::decode(native, &owner, 1, None, true);
    let l = verify(&rows)?;
    let ingest = [stamp(1400), stamp(2400), stamp(2500)];
    let cuts = |pages: &[Page], ledger: Option<&native::Ledger>| {
        reception::cuts(pages, &ingest, 43, stamp(1), stamp(2600), ledger)
    };
    let points = cuts(&pages, Some(&l))?;
    ensure!(
        points[0].received == points[0].cut.begin && points[1].cut.time > points[0].cut.watermark,
        "equal ms causal controls"
    );
    let a = projection::Interval::closed(&l, 0)?;
    let b = projection::Interval::closed(&l, a.at(a.z)?)?;
    let gap = projection::boundary(a, 39, b, 19)?;
    if with_contracts {
        validate_fixture(&points, a, b)?;
    }
    ensure!(
        gap == json!({"tail_ms":200,"head_ms":950,"world_delta_ms":1150,"stopped_wall_ms_added":0}),
        "restart arithmetic"
    );
    refused(projection::boundary(a, 43, b, 19), "nonpositive")?;
    refused(projection::Interval::closed(&l, SAFE), "overflow")?;
    refused(verify(&rows[..rows.len() - 1]), "missing or early seal")?;
    change(&mut rows, "closed", |e| e.3[0] -= 1)?;
    refused(verify(&rows), "terminal count")?;
    let repeated = pages[0]
        .records
        .last()
        .ok_or_else(|| eyre!("fixture packet"))?
        .packet
        .clone();
    pages[1].records[0].packet = repeated;
    pages[1]
        .cut
        .as_mut()
        .ok_or_else(|| eyre!("fixture cut"))?
        .game_time = 19;
    refused(cuts(&pages, None), "latest fresh")?;
    let bad = br#"{"cases":[],"records":[],"\u0063ases":[]}"#;
    refused(decode(bad, &hash(bad)), "duplicate JSON field")?;
    refused(decode(bad, &hash(b"else")), "copy digest")?;
    Ok(json!({"ok":true,"scope":"synthetic_only","boundary":gap}))
}

fn validate_fixture(
    points: &[reception::Point; 2],
    a: projection::Interval,
    b: projection::Interval,
) -> Result<()> {
    let before = Plan::new("synthetic", "A", 25579);
    let after = Plan::new("synthetic", "B", 25579);
    let mut restored = points.clone();
    for point in &mut restored {
        point.ingested.ms += 30_000;
        point.ingested.utc_ms += 30_000;
    }
    let last = projection::inventory(&before, &points[1], a)?;
    let first = projection::inventory(&after, &restored[0], b)?;
    let gap = projection::gap(&after, &last, &first);
    let records = vec![
        projection::inventory(&before, &points[0], a)?,
        last,
        gap,
        first,
        projection::inventory(&after, &restored[1], b)?,
    ];
    let hash = digest(&setting("CONTRACTS")?)?;
    let dir = std::env::temp_dir().canonicalize()?.join(format!(
        "schema-clock-{}-{}",
        std::process::id(),
        millis()?
    ));
    mkdir(&dir)?;
    projection::validate(&dir, &records, &hash, true)?;
    projection::validate(&dir, &records, &hash, false)?;
    fs::remove_dir_all(&dir)?;
    eprintln!(
        "synthetic_only emo-contracts {hash}: 4 InventorySnapshot and 1 ObservationGap verified twice"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn temporary(name: &str) -> Result<PathBuf> {
        let dir = std::env::temp_dir().canonicalize()?.join(format!(
            "clock-{name}-{}-{}",
            std::process::id(),
            millis()?
        ));
        mkdir(&dir)?;
        Ok(dir)
    }

    #[test]
    fn seqpacket_credentials_complete_only_at_real_eof() -> Result<()> {
        let dir = temporary("credentials")?;
        let (mut channel, end) = native::Channel::open(&dir)?;
        let (mut owner, rows, _) = fixture(None)?;
        owner.pid = std::process::id();
        owner.uid = uid();
        for row in rows {
            let mut frame: Frame = unique::decode(row.body.as_bytes())?;
            frame.pid = owner.pid;
            let body = serde_json::to_vec(&frame)?;
            ensure!(end.send(&body)? == body.len(), "fixture send");
        }
        refused(channel.poll(&owner, 1, None, true), "observer EOF")?;
        drop(end);
        ensure!(
            channel
                .poll(&owner, 1, None, true)?
                .is_some_and(|l| l.age == 43),
            "real EOF"
        );
        let logged: Vec<Datagram> = super::rows(&dir.join("observer.jsonl"))?;
        ensure!(
            logged
                .iter()
                .all(|d| d.uid == owner.uid && d.pid == owner.pid as i32),
            "real credentials"
        );
        drop(channel);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn rejected_run_is_rebuilt_from_first_fault_and_stages() -> Result<()> {
        let dir = temporary("failure")?;
        let (owner, _, _) = fixture(None)?;
        let reg = Registration {
            id: "test".into(),
            owner,
            at: Stamp::now()?,
            description: Value::Null,
            probe: String::new(),
            contracts: String::new(),
            domain: String::new(),
            plans: ["A", "B", "C"].map(|name| Plan::new("test", name, 25779)),
        };
        interruption::stage(&dir, "build")?;
        interruption::stage(&dir, "A")?;
        interruption::save(&dir, &eyre!("early shutdown"))?;
        let first = interruption::reconstruct(&dir, &reg, 0)?;
        ensure!(
            first["first"]["cause"] == "early shutdown"
                && first["unqualified"] == "A"
                && first["last_confirmed"].is_null(),
            "failure reconstruction"
        );
        ensure!(
            interruption::save(&dir, &eyre!("replacement")).is_err(),
            "overwrote first fault"
        );
        interruption::stage(&dir, "B")?;
        refused(interruption::reconstruct(&dir, &reg, 0), "stage order")?;
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn real_chain_rules_on_synthetic_rows() -> Result<()> {
        ensure!(synthetic(false)?["scope"] == "synthetic_only", "scope");
        Ok(())
    }

    #[test]
    fn a_period_cannot_disappear_from_both_sources() -> Result<()> {
        let (owner, rows, mut pages) = fixture(None)?;
        let mut ledger = native::decode(&rows, &owner, 1, None, true)?;
        // Extra empty sync in the interior. A matching pair of cut values
        // is insufficient without the unselected intervening observation.
        ledger.generations.insert(1, (85, 1700));
        let ingest = [stamp(1400), stamp(2400), stamp(2500)];
        refused(
            reception::cuts(&pages, &ingest, 43, stamp(1), stamp(2600), Some(&ledger)),
            "missing active periodic send",
        )?;
        pages[0].records[7].packet = Packet::Time {
            game_time: 0,
            updates: vec![("minecraft:the_end".into(), 0, 0., 1.)],
        };
        refused(
            reception::cuts(&pages, &ingest, 43, stamp(1), stamp(2600), None),
            "individual clock update",
        )?;
        Ok(())
    }
    #[test]
    fn altered_or_missing_counter_is_not_a_closed_epoch() -> Result<()> {
        for (tag, index, value, why) in [
            ("age", 2, 0, "overworld age"),
            ("count", 0, 2, "tick increment"),
            ("start", 1, 51_000_000, "tick number"),
            ("send", 4, 20, "periodic SetTime"),
            ("spawn", 0, 1, "spawn fallback"),
            ("open", 0, 1, "initial count"),
            ("stop", 1, 0, "abnormal stop"),
        ] {
            let (p, mut rows, _) = fixture(None)?;
            change(&mut rows, tag, |e| e.3[index] = value)?;
            refused(native::decode(&rows, &p, 1, None, true), why)?;
        }
        Ok(())
    }

    pub(super) fn simulated(
        plan: &Plan,
        number: u32,
        prior: Option<&save::Restore>,
    ) -> Result<Capture> {
        let (process, mut native, mut pages) = fixture(prior)?;
        let offset = u64::from(number) * 30_000;
        let at = |ms| stamp(ms + offset);
        let image = |client: bool| -> Result<runtime::Image> {
            let mut process = process.clone();
            process.pid += number * 2 + u32::from(client);
            if client {
                process.exe = "actor".into();
            } else if !plan.measured() {
                process.exe = CONTROL.into();
            }
            let file = [100, 101, 102, 103, 104];
            let socket = (client || plan.measured()).then_some(u64::from(process.pid));
            let id = if client { &plan.source } else { &plan.boot };
            let binding = sha(&(id, &process, file, socket))?;
            Ok(runtime::Image {
                process,
                file,
                socket,
                binding,
            })
        };
        let server = image(false)?;
        let actor = image(true)?;
        if !plan.measured() {
            native.clear();
            // Two unselected synchronizations precede the first cut.
            let page = &mut pages[0];
            let earlier = page.records.last().unwrap().clone();
            page.records.insert(8, earlier.clone());
            page.records.insert(9, earlier);
            for (j, page) in pages[..2].iter_mut().enumerate() {
                for (i, row) in page.records.iter_mut().enumerate() {
                    row.seq = if j == 0 { i as u64 + 1 } else { 12 };
                    row.index = i as u64 + 1;
                    if let Packet::Time { game_time, updates } = &mut row.packet
                        && updates.is_empty()
                    {
                        *game_time = 19 + (row.seq - 9) * 20;
                    }
                }
                let c = page.cut.as_mut().unwrap();
                c.time += 2;
                c.watermark += 2;
                c.processed += 2;
                c.game_time += 40;
            }
        }
        for row in &mut native {
            row.at += offset;
            row.pid = server.process.pid as i32;
            let mut f: Frame = unique::decode(row.body.as_bytes())?;
            f.ms += offset;
            f.pid = server.process.pid;
            for e in &mut f.events {
                e.1 += offset;
            }
            row.body = serde_json::to_string(&f)?;
        }
        for page in &mut pages {
            page.pid = actor.process.pid;
            page.archived = at(page.archived.ms);
            page.spawned = at(page.spawned.ms);
            for row in &mut page.records {
                row.at = at(row.at.ms);
            }
            if let Some(c) = &mut page.cut {
                c.begin = at(c.begin.ms);
                c.end = at(c.end.ms);
            }
        }
        let snapshot = |ms, online| {
            let addr = format!("0100007F:{:04X}", plan.port);
            let peer = "0100007F:1770";
            let socket = |n: u64, a: &str, b: &str, pid, state: &str| machine::Socket {
                family: "tcp".into(),
                inode: offset + n,
                local: a.into(),
                remote: b.into(),
                owner: Some(pid),
                state: state.into(),
            };
            let mut rows = vec![socket(10, &addr, "00000000:0000", server.process.pid, "0A")];
            if online {
                rows.push(socket(11, &addr, peer, server.process.pid, "01"));
                rows.push(socket(12, peer, &addr, actor.process.pid, "01"));
            }
            Sockets {
                stamp_ms: ms + offset,
                rows,
            }
        };
        let connected = snapshot(10, true);
        let checked = snapshot(1500, true);
        let connection = sha(&(plan, &server, &actor, &connected, &checked))?;
        let boot = runtime::Boot {
            launch: at(1),
            ready: snapshot(1, false),
            polls: 1,
            player_start: at(2),
            before: snapshot(2, false),
            permit: at(3),
            connected,
            checked,
            ingested: vec![at(1400), at(2400), at(2500)],
            actor_exit: at(2600),
            separated: snapshot(2600, false),
            stop: at(2610),
            exit: at(2620),
            eof: plan.measured(),
            plan: plan.clone(),
            actor,
            server,
            connection,
        };
        let world = [10, if plan.measured() { 11 } else { 12 }, 13, 14, 15];
        let save = save::Restore {
            level: [3; 5],
            player: [4; 5],
            last_played: at(2610).utc_ms,
            server: [5; 5],
            world,
            seal: hash(plan.boot.as_bytes()),
        };
        Ok(Capture {
            boot,
            save,
            pages,
            native,
            reopened: prior.map(|p| p.seal.clone()),
        })
    }
    #[test]
    fn every_mutation_reaches_its_intended_check_before_physical_use() -> Result<()> {
        let (mut owner, _, _) = fixture(None)?;
        owner.pid = 11;
        owner.parent = 1;
        let plans = [
            Plan::new("sample", "A", 25779),
            Plan::new("sample", "B", 25779),
            Plan::new("sample", "C", 25780),
        ];
        let a = simulated(&plans[0], 0, None)?;
        let b = simulated(&plans[1], 1, Some(&a.save))?;
        let c = simulated(&plans[2], 2, None)?;
        let r = Registration {
            owner,
            description: Value::Null,
            id: "sample".into(),
            probe: "actor".into(),
            contracts: String::new(),
            domain: String::new(),
            at: stamp(1),
            plans,
        };
        let captures = [a, b, c];
        let build = json!({"instrumented_sha256":"fixture"});
        let out = audit::reconstruct(&r, &build, &captures)?;
        ensure!(
            out.report["boundary"]["world_delta_ms"] == 1150,
            "wall time or restart included"
        );
        let expected = refusals(&r, &build, &captures, &out.records)?;
        ensure!(
            expected.as_object().is_some_and(|m| m.len() >= 45),
            "insufficient refusal controls"
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "regression.rs"]
mod regression;
