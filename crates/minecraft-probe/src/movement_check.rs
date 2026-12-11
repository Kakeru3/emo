//! Recalculate G01 measurements from original client rows and the server log.
use super::*;
#[path = "movement_chronology.rs"]
mod chronology;
const EPS: f64 = 0.001;
fn num(v: &Value) -> Result<f64> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| eyre!("missing finite measurement: {v}"))
}
fn count(v: &Value) -> Result<u64> {
    v.as_u64().ok_or_else(|| eyre!("missing counter: {v}"))
}
fn pos(row: &Value) -> Result<[f64; 3]> {
    let v = &row["body"]["position"];
    Ok([num(&v[0])?, num(&v[1])?, num(&v[2])?])
}
fn angle(a: f64, b: f64) -> f64 {
    ((a - b + 180.).rem_euclid(360.) - 180.).abs()
}
fn seen(row: &Value, p: [i32; 3], name: &str) -> Result<bool> {
    Ok(row["visible_cells"]
        .as_array()
        .ok_or_else(|| eyre!("sight unavailable"))?
        .iter()
        .any(|v| {
            v["position"] == json!(p)
                && v["material"] == name
                && v["sample_hits"].as_u64().is_some_and(|n| n > 0)
        }))
}
fn check_body(row: &Value) -> Result<()> {
    let [x, y, z] = pos(row)?;
    let width = num(&row["standing_width"])?;
    let yaw = num(&row["body"]["yaw"])?;
    let pitch = num(&row["body"]["pitch"])?;
    ensure!(
        row["protocol"] == 777
            && row["dimension"] == "minecraft:overworld"
            && row["actor"] == ACTOR
            && row["alive"] == true
            && row["survival"] == true
            && row["body"]["grounded"] == true,
        "ordinary grounded living player required"
    );
    ensure!(
        (x - 8.5).abs() <= EPS
            && (y - 200.).abs() <= EPS
            && (width - 0.6).abs() <= EPS
            && z >= 3.5 - EPS
            && z <= 11. - width / 2. + EPS,
        "player outside registered lane bounds"
    );
    let seq = count(&row["watermark"])?;
    for field in [
        &row["login"],
        &row["sight_source"],
        &row["body"]["vitals"]["source_packet_seq"],
        &row["absolute_teleport"][0],
    ] {
        ensure!((1..=seq).contains(&count(field)?), "unbound source receipt");
    }
    ensure!(
        count(&row["entity"])? > 0 && num(&row["body"]["vitals"]["health_points"])? > 0.,
        "missing live actor"
    );
    let turned = row["phase"] == "turned";
    ensure!(
        angle(yaw, if turned { 180. } else { 0. }) <= 0.1 && pitch.abs() <= 0.1,
        "gaze mismatch"
    );
    ensure!(
        seen(row, [8, 201, 11], "glowstone")? != turned
            && seen(row, [8, 201, 1], "shroomlight")? == turned,
        "wrong first-surface view"
    );
    Ok(())
}
pub(super) fn displacement(first: &Value, last: &Value) -> Result<(u64, f64)> {
    let elapsed = count(&last["stamp_ms"])?
        .checked_sub(count(&first["stamp_ms"])?)
        .ok_or_else(|| eyre!("time reversed"))?;
    let travel = pos(last)?[2] - pos(first)?[2];
    Ok((elapsed, travel))
}
fn movement(rows: &[Value], blocked: bool) -> Result<(u64, f64)> {
    ensure!(rows.len() == 8, "comparison requires eight samples");
    for r in rows {
        ensure!(
            r["forward"] == true && r["sent_forward"] == true && r["collision"] == blocked,
            "movement input or collision state mismatch"
        );
    }
    let (elapsed, travel) = displacement(&rows[0], &rows[7])?;
    ensure!(
        (550..=1050).contains(&elapsed),
        "window time outside registration"
    );
    if blocked {
        for r in rows {
            ensure!(
                (pos(r)?[2] - (11. - num(&r["standing_width"])? / 2.)).abs() <= EPS,
                "no wall contact"
            );
        }
        ensure!(travel.abs() <= EPS, "blocked player continued progressing");
    } else {
        ensure!(
            travel > 2.,
            "unobstructed player made insufficient progress"
        );
    }
    Ok((elapsed, travel))
}
fn numbers(text: &str) -> Result<Vec<f64>> {
    let text = text.trim().trim_start_matches('[').trim_end_matches(']');
    text.split(',')
        .map(|x| Ok(x.trim().trim_end_matches(['d', 'f']).parse()?))
        .collect()
}
fn uuid_nbt(text: &str) -> Result<String> {
    let words = text
        .trim()
        .strip_prefix("[I;")
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| eyre!("missing NBT UUID"))?;
    let words: Vec<_> = words
        .split(',')
        .map(|v| v.trim().parse::<i32>())
        .collect::<std::result::Result<_, _>>()?;
    ensure!(words.len() == 4, "bad UUID length");
    Ok(words.iter().map(|i| format!("{:08x}", *i as u32)).collect())
}
fn server_tick(line: &str) -> Result<u64> {
    Ok(line
        .trim()
        .strip_prefix("The game time is ")
        .and_then(|s| s.strip_suffix(" tick(s)"))
        .ok_or_else(|| eyre!("missing server clock: {line}"))?
        .parse()?)
}
fn compare_oracle(row: &Value, lines: &[&str]) -> Result<u64> {
    let data = |i: usize| {
        lines[i]
            .trim()
            .strip_prefix("MoveResident has the following entity data: ")
            .ok_or_else(|| eyre!("wrong server actor or field"))
    };
    let at = numbers(data(0)?)?;
    let rot = numbers(data(1)?)?;
    let hp = numbers(data(2)?)?;
    ensure!(
        at.len() == 3
            && rot.len() == 2
            && hp.len() == 1
            && at.iter().chain(&rot).chain(&hp).all(|v| v.is_finite()),
        "bad server body values"
    );
    for (server, client) in at.iter().zip(pos(row)?) {
        ensure!(
            (server - client).abs() <= EPS,
            "server disagrees on position: {at:?}, {}",
            row["body"]["position"]
        );
    }
    ensure!(
        angle(rot[0], num(&row["body"]["yaw"])?) <= 0.1
            && (rot[1] - num(&row["body"]["pitch"])?).abs() <= 0.1
            && (hp[0] - num(&row["body"]["vitals"]["health_points"])?).abs() <= EPS,
        "server disagrees on gaze/health"
    );
    ensure!(
        Some(uuid_nbt(data(3)?)?) == row["uuid"].as_str().map(|s| s.replace('-', "")),
        "server UUID mismatch"
    );
    let t = server_tick(lines[4])?;
    let w = server_tick(lines[5])?;
    let r = server_tick(lines[6])?;
    ensure!(t <= w && w <= r, "server clock reversed");
    let own = count(&row["game_tick"])?;
    ensure!(
        own <= r && r - own <= 80,
        "server tick and client carrier are not contemporaneous"
    );
    Ok(t)
}
pub(super) fn admit_start(r: &Value) -> Result<()> {
    check_body(r)?;
    ensure!(
        (pos(r)?[2] - 3.5).abs() <= EPS && r["forward"] == false,
        "not at registered start"
    );
    Ok(())
}
pub(super) fn setup_grounded(root: &Path) -> Result<()> {
    let records = rows(root, "setup.jsonl")?;
    let r = records.get(1).ok_or_else(|| eyre!("missing setup body"))?;
    ensure!(
        records[0]["phase"] == "terrain"
            && r["phase"] == "setup_grounded"
            && records[0]["source_session"] == r["source_session"]
            && count(&r["absolute_teleport"][0])? > count(&records[0]["watermark"])?,
        "missing fresh accepted setup teleport"
    );
    admit_start(r)?;
    let log = fs::read_to_string(root.join("server.log"))?;
    let audit = rows(root, "setup-oracle.jsonl")?;
    ensure!(audit.len() == FIELDS.len(), "missing setup oracle");
    let mut lines = Vec::new();
    let mut end = 0;
    for (q, (field, cmd)) in audit.iter().zip(FIELDS) {
        let line = q["line"]
            .as_str()
            .ok_or_else(|| eyre!("missing setup oracle line"))?;
        let off = count(&q["offset"])? as usize;
        ensure!(
            q["phase"] == "setup_grounded"
                && q["field"] == field
                && q["command"] == cmd
                && off >= end
                && log.get(off..).is_some_and(|s| s.starts_with(line)),
            "unbound setup oracle"
        );
        end = off + line.len();
        lines.push(line);
    }
    compare_oracle(r, &lines)?;
    Ok(())
}
pub(super) fn verify_records(root: &Path) -> Result<Value> {
    let id = loaded(root, "identity.json")?;
    let version = loaded(root, "startup.json")?;
    ensure!(
        fs::read_to_string(root.join("registration.md"))? == PLAN
            && version["name"] == "26.3"
            && version["protocol"] == 777
            && id["pumpkin_sha256"] == PUMPKIN
            && id["pumpkin_revision"] == "78a398a077bf4dbc74e42f718a9b042478a47a65"
            && id["azalea_revision"] == "d9735f79bb9837503eb4e72af2090d8c1ed2aee7"
            && id["model"].is_null()
            && count(&id["server_pid"])? > 0
            && [&id["probe_sha256"], &id["operator_sha256"]]
                .iter()
                .all(|v| v
                    .as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())))
            && id["mode"] == "REFERENCE_ONLY"
            && id["account"] == ACTOR
            && id["plan_sha256"] == digest(&root.join("registration.md"))?,
        "fixture provenance mismatch"
    );
    let scope = id["scope"].as_str().ok_or_else(|| eyre!("missing scope"))?;
    let walk = rows(root, "walk.jsonl")?;
    let rejoin = rows(root, "rejoin.jsonl")?;
    ensure!(
        walk.len() == 46 && rejoin.len() == 2,
        "incomplete ordinary stream"
    );
    let w = &walk[..45];
    let joined = &rejoin[0];
    let first = &w[0];
    let covered = motion_custody(root, &id, &walk, &rejoin)?;
    let clocked = id["clock_profile"] == CLOCK_PROFILE;
    if id.get("motion_profile").is_some() {
        chronology::verify(root, &id, &walk, &rejoin)?;
    }
    let corrected = covered && clocked;
    let attribution = if corrected {
        "ordinary_uncorrected"
    } else if covered {
        "legacy_handover_unbounded"
    } else if id["motion_profile"] == "protocol777.motion.v2" {
        "legacy_partial_correction_coverage"
    } else {
        "legacy_corrections_unmeasured"
    };
    let stopped = &w[44];
    let expected = [("start", 0usize), ("turned", 0)]
        .into_iter()
        .chain((1..=8).map(|i| ("clear", i)))
        .chain([("free_stop", 0)])
        .chain((1..=32).map(|i| ("toward_wall", i)))
        .chain([("held", 0), ("stopped", 0), ("rejoined", 0)]);
    let mut stamp = 0;
    let mut seq = 0;
    let mut tick = 0;
    let mut last_z = 3.5;
    for ((phase, i), r) in expected.zip(w.iter().chain([joined])) {
        ensure!(
            r["phase"] == phase
                && r["index"] == i
                && r["scope"] == scope
                && r["uuid"] == first["uuid"],
            "phase, scope or identity mismatch"
        );
        let same = phase != "rejoined";
        ensure!(
            r["source_session"].is_string()
                && (r["source_session"] == first["source_session"]) == same,
            "wrong connection"
        );
        if same {
            ensure!(
                r["entity"] == first["entity"] && r["login"] == first["login"],
                "actor changed within connection"
            );
        }
        let now = count(&r["stamp_ms"])?;
        let wm = count(&r["watermark"])?;
        let game = count(&r["game_tick"])?;
        ensure!(
            now > stamp && (!same || wm >= seq) && game >= tick && pos(r)?[2] >= last_z - EPS,
            "unordered physical observations"
        );
        (stamp, seq, tick, last_z) = (now, wm, game, pos(r)?[2]);
        check_body(r)?;
        let active = matches!(phase, "clear" | "toward_wall" | "held");
        ensure!(
            r["forward"] == active && r["sent_forward"] == active,
            "incorrect observed key"
        );
    }
    ensure!(
        walk[45]["complete"] == "_g01-walk"
            && walk[45]["source_session"] == first["source_session"]
            && rejoin[1]["complete"] == "_g01-rejoin"
            && rejoin[1]["source_session"] == joined["source_session"],
        "missing session completion"
    );
    for axis in 0..3 {
        let authoritative_join = num(&joined["absolute_teleport"][1][axis])?;
        ensure!(
            (authoritative_join - pos(joined)?[axis]).abs() <= EPS,
            "reconnect position differs from fresh absolute packet"
        );
    }
    let clear = movement(&w[2..10], false)?;
    let contact = movement(&w[35..43], true)?;
    let endpoint = 11. - num(&stopped["standing_width"])? / 2.;
    ensure!(
        (pos(first)?[2] - 3.5).abs() <= EPS
            && w[43]["collision"] == true
            && (pos(&w[10])?[2] - pos(first)?[2]) > 2.
            && (pos(stopped)?[2] - endpoint).abs() <= EPS
            && (pos(joined)?[2] - endpoint).abs() <= EPS,
        "invalid release or restored position"
    );
    let log = fs::read_to_string(root.join("server.log"))?;
    for marker in [
        "Successfully filled 225 block(s)",
        "Successfully filled 20 block(s)",
        "Changed the block at 8, 201, 1",
        "Teleported MoveResident to 8.5, 200, 3.5",
    ] {
        ensure!(
            log.lines().any(|l| l == marker),
            "missing server fixture receipt: {marker}"
        );
    }
    ensure!(
        log.contains(&format!(
            "Server is now running. Connect using port: Java Edition: 127.0.0.1:{}",
            count(&id["port"])?
        )),
        "wrong server port"
    );
    let join = "MoveResident joined the game";
    let left = "MoveResident left the game";
    let joins: Vec<_> = log.match_indices(join).map(|(i, _)| i).collect();
    let leaves: Vec<_> = log.match_indices(left).map(|(i, _)| i).collect();
    ensure!(
        log.matches("Starting Pumpkin ").count() == 1
            && log.matches("Server is now running").count() == 1
            && joins.len() == 3
            && leaves.len() == 3
            && joins[0] < leaves[0]
            && leaves[0] < joins[1]
            && joins[1] < leaves[1]
            && leaves[1] < joins[2]
            && joins[2] < leaves[2],
        "server lifetime or login timeline mismatch"
    );
    let commands = fs::read_to_string(root.join("commands"))?;
    let mut captured = commands.lines().peekable();
    ensure!(captured.next() == Some(PREP[0]), "missing force load");
    let mut prep = Vec::new();
    if id["setup_profile"] == "preloaded-grounded.v2" {
        ensure!(
            captured.next_if_eq(&READY).is_some(),
            "missing readiness query"
        );
        while captured.next_if_eq(&READY).is_some() {}
        prep.extend(GEOMETRY);
        prep.extend([PREP[6], PREP[1], PREP[5]]);
        prep.extend(FIELDS.map(|(_, cmd)| cmd));
        setup_grounded(root)?;
        if covered {
            let setup = rows(root, "setup.jsonl")?;
            let setup_oracle = rows(root, "setup-oracle.jsonl")?;
            for field in &setup_oracle {
                let off = usize::try_from(count(&field["offset"])?)?;
                ensure!(
                    off > joins[0] && off < leaves[0],
                    "setup server receipt outside own connection"
                );
            }
            if clocked {
                chronology::oracle_window(&setup_oracle, &setup[1], &setup[2])?;
            }
        }
    } else {
        ensure!(
            id.get("setup_profile").is_none() && captured.next() == Some(PREP[1]),
            "unknown setup profile"
        );
        while captured.next_if_eq(&READY).is_some() {}
        prep.extend_from_slice(&PREP[2..]);
    }
    let commands = prep
        .into_iter()
        .chain(PHASES.iter().flat_map(|_| FIELDS.map(|(_, cmd)| cmd)));
    ensure!(
        captured.eq(commands),
        "unexpected world input or oracle procedure"
    );
    let oracle = rows(root, "oracle.jsonl")?;
    ensure!(
        oracle.len() == PHASES.len() * FIELDS.len(),
        "incomplete oracle"
    );
    let checkpoints = [first, &w[1], &w[10], &w[43], stopped, joined];
    let mut end = 0;
    let mut ticks = Vec::new();
    let mut prior_server_end = if covered {
        let a = rows(root, "setup-oracle.jsonl")?;
        server_tick(
            a[6]["line"]
                .as_str()
                .ok_or_else(|| eyre!("missing setup server clock"))?,
        )?
    } else {
        0
    };
    for (i, ((phase, rows), body)) in PHASES
        .iter()
        .zip(oracle.as_chunks::<7>().0)
        .zip(checkpoints)
        .enumerate()
    {
        if clocked {
            chronology::oracle_window(
                rows,
                body,
                [&w[1], &w[2], &w[11], &w[44], &walk[45], &rejoin[1]][i],
            )?;
        }
        let mut lines = Vec::with_capacity(7);
        for (r, (field, cmd)) in rows.iter().zip(FIELDS) {
            let line = r["line"]
                .as_str()
                .ok_or_else(|| eyre!("missing server line"))?;
            let off = usize::try_from(count(&r["offset"])?)?;
            let conn = if *phase == "rejoined" { 2 } else { 1 };
            ensure!(
                r["phase"] == *phase
                    && r["field"] == field
                    && r["command"] == cmd
                    && off >= end
                    && off > joins[conn]
                    && off < leaves[conn]
                    && log.get(off..).is_some_and(|s| s.starts_with(line))
                    && line.ends_with('\n')
                    && line.lines().count() == 1,
                "unbound server reading"
            );
            end = off + line.len();
            lines.push(line);
        }
        let start_tick = compare_oracle(body, &lines)?;
        ensure!(
            !covered || prior_server_end <= start_tick,
            "server oracle clock reversed between checkpoints"
        );
        prior_server_end = server_tick(lines[6])?;
        ticks.push(start_tick);
    }
    ensure!(
        ticks.windows(2).all(|x| x[1] >= x[0])
            && ticks[5] > ticks[4]
            && count(&joined["game_tick"])? > count(&stopped["game_tick"])?,
        "no later reconnected world observation"
    );
    Ok(
        json!({"scope":scope,"g01_qualified":corrected,"motion_attribution":attribution,"mode":"REFERENCE_ONLY","physical_protocol":777,"actor":ACTOR,"uuid":first["uuid"],"sessions":[first["source_session"],joined["source_session"]],"ordinary_samples":46,"clear_window_ms":clear.0,"clear_progress_blocks":clear.1,"contact_window_ms":contact.0,"contact_progress_blocks":contact.1,"contact_center_z":endpoint,"start":pos(first)?,"free_stop":pos(&w[10])?,"stopped":pos(stopped)?,"reconnected":pos(joined)?,"server_ticks":ticks,"model_digest":null}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contact_requires_actual_held_key_and_collision_at_the_player_extent() {
        let original:Vec<_>=(0..8).map(|i|json!({"forward":true,"sent_forward":true,"collision":true,"standing_width":0.6,"stamp_ms":100*i,"body":{"position":[8.5,200.,10.7]}})).collect();
        assert_eq!(movement(&original, true).unwrap(), (700, 0.));
        for (key, value) in [
            ("sent_forward", false),
            ("forward", false),
            ("collision", false),
        ] {
            let mut altered = original.clone();
            altered[3][key] = json!(value);
            assert!(movement(&altered, true).is_err());
        }
        let mut crossed = original.clone();
        crossed[3]["body"]["position"][2] = json!(10.75);
        assert!(movement(&crossed, true).is_err());
        assert!(movement(&original, false).is_err());
        let mut late = original;
        late[7]["stamp_ms"] = json!(1100);
        assert!(movement(&late, true).is_err());
    }
    #[test]
    fn server_body_identity_and_clock_must_match_standing_checkpoint() {
        let r = json!({"uuid":"dff05613-0e2c-3329-9b3c-8b4ba4d1723c","game_tick":100,"body":{"position":[8.5,200.,10.7],"yaw":0.,"pitch":0.,"vitals":{"health_points":20.}}});
        let oracle = [
            "MoveResident has the following entity data: [8.5d, 200d, 10.7d]",
            "MoveResident has the following entity data: [0f, 0f]",
            "MoveResident has the following entity data: 20f",
            "MoveResident has the following entity data: [I; -537897453, 237777705, -1690530997, -1529777604]",
            "The game time is 104 tick(s)",
            "The game time is 105 tick(s)",
            "The game time is 105 tick(s)",
        ];
        assert_eq!(compare_oracle(&r, &oracle).unwrap(), 104);
        for (i, value) in [
            (
                0,
                "MoveResident has the following entity data: [8.5d, 200d, 10.8d]",
            ),
            (1, "MoveResident has the following entity data: [180f, 0f]"),
            (2, "MoveResident has the following entity data: 0f"),
            (
                3,
                "MoveResident has the following entity data: [I; 0, 0, 0, 0]",
            ),
            (5, "The game time is 103 tick(s)"),
        ] {
            let mut changed = oracle;
            changed[i] = value;
            assert!(compare_oracle(&r, &changed).is_err());
        }
    }
}

#[cfg(test)]
mod recorded_controls {
    use super::*;

    // Only the private copy is mutated. Recalculation calls the semantic reader
    // underneath the artifact checks so digest failure cannot hide a bad test.
    #[test]
    #[ignore = "requires an archived, physically completed G01 world run"]
    fn independent_recorded_controls() -> Result<()> {
        let src = PathBuf::from(std::env::var("EMO_G01_ARCHIVE")?);
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dst =
            std::env::temp_dir().join(format!("g01-record-test-{}-{stamp}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dst)?;
        for name in EVIDENCE
            .into_iter()
            .chain(SETUP_FILES.into_iter().filter(|f| src.join(f).exists()))
            .chain([CLOCK_FILE].into_iter().filter(|f| src.join(f).exists()))
        {
            fs::copy(src.join(name), dst.join(name))?;
        }
        if src.join("correction-registration.md").is_file() {
            fs::copy(
                src.join("correction-registration.md"),
                dst.join("correction-registration.md"),
            )?;
        }
        let baseline = verify_records(&dst)?;
        let original = rows(&dst, "walk.jsonl")?;
        for (index, field, replacement) in [
            (40, "sent_forward", json!(false)),
            (40, "collision", json!(false)),
            (0, "visible_cells", json!([])),
            (44, "source_session", json!("different-connection")),
        ] {
            let mut altered = original.clone();
            altered[index][field] = replacement;
            let mut out = File::create(dst.join("walk.jsonl"))?;
            for r in altered {
                record(&mut out, &r)?;
            }
            ensure!(verify_records(&dst).is_err(), "bad {field} passed");
        }
        fs::copy(src.join("walk.jsonl"), dst.join("walk.jsonl"))?;
        let mut other = rows(&dst, "rejoin.jsonl")?;
        other[0]["absolute_teleport"][1][2] = json!(3.5);
        let mut out = File::create(dst.join("rejoin.jsonl"))?;
        for r in other {
            record(&mut out, &r)?;
        }
        ensure!(
            verify_records(&dst).is_err(),
            "wrong absolute rejoin receipt passed"
        );
        fs::copy(src.join("rejoin.jsonl"), dst.join("rejoin.jsonl"))?;
        let mut audit = rows(&dst, "oracle.jsonl")?;
        audit[35]["offset"] = audit[0]["offset"].clone();
        audit[35]["line"] = audit[0]["line"].clone();
        let mut out = File::create(dst.join("oracle.jsonl"))?;
        for r in audit {
            record(&mut out, &r)?;
        }
        ensure!(
            verify_records(&dst).is_err(),
            "earlier server checkpoint passed for rejoin"
        );
        fs::copy(src.join("oracle.jsonl"), dst.join("oracle.jsonl"))?;
        ensure!(
            verify_records(&dst)? == baseline,
            "unchanged copy disagreed"
        );
        fs::remove_dir_all(&dst)?;
        Ok(())
    }
}

fn motion_custody(root: &Path, identity: &Value, walk: &[Value], rejoin: &[Value]) -> Result<bool> {
    let original = &walk[0]["absolute_teleport"];
    ensure!(
        walk[..45]
            .iter()
            .all(|s| s["absolute_teleport"] == *original),
        "a new absolute correction occurred during the measured walk"
    );
    let plan = identity.get("motion_profile");
    if plan.is_none() {
        ensure!(
            identity.get("corrections_sha256").is_none()
                && !root.join("correction-registration.md").exists()
                && walk
                    .iter()
                    .chain(rejoin)
                    .all(|r| r.get("motion_packets").is_none()),
            "inconsistent legacy motion evidence"
        );
        return Ok(false);
    }
    let profile = identity["motion_profile"]
        .as_str()
        .ok_or_else(|| eyre!("missing correction profile"))?;
    let registration = root.join("correction-registration.md");
    let sha = digest(&registration)?;
    let current = match profile {
        "protocol777.motion.v3" if identity["clock_profile"] == CLOCK_PROFILE => {
            fs::read_to_string(&registration)? == CORRECTIONS
        }
        "protocol777.motion.v3"
            if identity.get("clock_profile").is_none() && sha == R3_REGISTRATION =>
        {
            true
        }
        "protocol777.motion.v2"
            if sha == "e6598d0affb06f7e02cdb730db918cf52f310f18f0b0f9386e59b19669e1a2aa" =>
        {
            false
        }
        _ => bail!("unregistered correction capture"),
    };
    ensure!(
        identity["corrections_sha256"] == sha && (profile == "protocol777.motion.v2" || current),
        "unregistered correction capture"
    );
    for rows in [walk, rejoin] {
        let first = &rows[0];
        let history = &first["motion_packets"];
        ensure!(
            history["profile"] == profile && history["gaps"] == json!([]),
            "incomplete ordered motion history"
        );
        let logins = history["login"]
            .as_array()
            .ok_or_else(|| eyre!("no login provenance"))?;
        let updates = history["updates"]
            .as_array()
            .ok_or_else(|| eyre!("no correction provenance"))?;
        ensure!(
            logins.len() == 1 && updates.len() == 1,
            "expected only one initial login pose: {} logins, {} corrections",
            logins.len(),
            updates.len()
        );
        let login = &logins[0];
        let sync = &updates[0];
        let start = count(&first["stamp_ms"])?;
        let login_time = count(&login["received_ms"])?;
        let sync_time = count(&sync["received_ms"])?;
        let seq = count(&sync["seq"])?;
        ensure!(
            login["seq"] == first["login"]
                && login["entity"] == first["entity"]
                && count(&login["seq"])? < seq
                && sync["kind"] == "player_position"
                && sync["teleport_id"]
                    .as_u64()
                    .is_some_and(|id| u32::try_from(id).is_ok())
                && login_time <= sync_time
                && sync_time <= start
                && seq <= count(&first["watermark"])?
                && sync["seq"] == first["absolute_teleport"][0]
                && sync["position"] == first["absolute_teleport"][1],
            "ambiguous or mismatched initial login synchronization"
        );
        let flags = sync["relative"]
            .as_object()
            .ok_or_else(|| eyre!("missing correction flags"))?;
        ensure!(
            flags.len() == 9
                && [
                    "x",
                    "y",
                    "z",
                    "yaw",
                    "pitch",
                    "delta_x",
                    "delta_y",
                    "delta_z",
                    "rotate_delta"
                ]
                .iter()
                .all(|&k| flags.get(k).and_then(Value::as_bool) == Some(false)),
            "mixed or unknown initial login pose"
        );
        ensure!(
            sync["position"].as_array().is_some_and(|v| v.len() == 3)
                && sync["delta"].as_array().is_some_and(|v| v.len() == 3)
                && (!current || sync["local_entity"] == login["entity"]),
            "ambiguous initial login pose"
        );
        for (i, body) in pos(first)?.into_iter().enumerate() {
            let p = num(&sync["position"][i])?;
            ensure!(
                num(&sync["delta"][i])? == 0.,
                "initial login pose carries velocity"
            );
            ensure!(
                (p - body).abs() <= EPS,
                "login correction does not match initial position"
            );
        }
        let y = num(&sync["yaw"])?;
        let p = num(&sync["pitch"])?;
        ensure!(
            angle(y, num(&first["body"]["yaw"])?) <= 0.1
                && (p - num(&first["body"]["pitch"])?).abs() <= 0.1,
            "initial login pose rotation differs from measured body"
        );
        let mut time = start;
        let mut watermark = count(&first["watermark"])?;
        for r in rows {
            ensure!(
                r["source_session"] == first["source_session"]
                    && r["motion_packets"]["profile"] == profile
                    && r["motion_packets"]["login"] == history["login"]
                    && r["motion_packets"]["updates"] == history["updates"]
                    && r["motion_packets"]["gaps"] == history["gaps"]
                    && (!current
                        || (r["motion_packets"]["through_seq"] == r["watermark"]
                            && r["motion_packets"]["connection_errors"].as_u64() == Some(0)
                            && r["connection_alive"] == true))
                    && count(&r["watermark"])? >= watermark
                    && count(&r["stamp_ms"])? >= time,
                "correction, gap or discontinuity in measured connection"
            );
            time = count(&r["stamp_ms"])?;
            watermark = count(&r["watermark"])?;
        }
    }
    Ok(current)
}

#[cfg(test)]
#[path = "motion_controls.rs"]
mod motion_controls;

#[cfg(test)]
#[path = "movement_clock_controls.rs"]
mod clock_controls;
