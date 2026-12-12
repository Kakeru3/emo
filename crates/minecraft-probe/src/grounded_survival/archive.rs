//! Evidence stays in the private world directory. The caller keeps the seal externally.
use super::*;
use azalea::protocol::simdnbt::owned::{self, NbtList};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};

const OK: &str = "receipt.json";
const NO: &str = "rejection.json";
const LIMIT: u64 = 1_048_576;

// The test build enables Azalea tracing. A clean close may print one INFO line,
// without a kick reason. It is not a substitute for the process or session checks.
fn client_log(stderr: &str) -> bool {
    let Some(rest) = stderr.strip_prefix("gateway spawned\n") else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some((time,body))=rest.strip_prefix("\x1b[2m").and_then(|s|s.split_once(
        "\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mazalea_client::plugins::disconnect\x1b[0m\x1b[2m:\x1b[0m A client "
    )) else{return false};
    let Some((index, generation)) = body
        .strip_suffix(" was disconnected\n")
        .and_then(|s| s.split_once('v'))
    else {
        return false;
    };
    time.ends_with('Z')
        && chrono::DateTime::parse_from_rfc3339(time).is_ok()
        && [index, generation].iter().all(|s| {
            !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u32>().is_ok()
        })
}

pub(super) fn capture(root: &Path, name: &str) -> Result<Capture> {
    let stdout = text(&root.join(format!("{name}.jsonl")))?;
    let stderr = text(&root.join(format!("{name}.stderr")))?;
    ensure!(
        if name == "status" {
            stdout == "{\"name\":\"26.3\",\"protocol\":777}\n" && stderr.is_empty()
        } else {
            stdout == "{\"fixture_setup_session\":true}\n" && client_log(&stderr)
        },
        "invalid {name} capture"
    );
    let info_unix_us = if let Some(line) = stderr.lines().nth(1) {
        let stamp = line
            .strip_prefix("\x1b[2m")
            .and_then(|s| s.split_once("\x1b[0m"))
            .ok_or_else(|| eyre!("missing INFO date"))?
            .0;
        let ts = chrono::DateTime::parse_from_rfc3339(stamp)?;
        ensure!(
            stamp == ts.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            "noncanonical client date"
        );
        Some(ts.timestamp_micros())
    } else {
        None
    };
    Ok(Capture {
        stderr_sha256: sha(stderr.as_bytes()),
        info_unix_us,
    })
}

fn decode(data: &[u8]) -> Result<owned::BaseNbt> {
    ensure!(data.len() <= LIMIT as usize, "oversize gzip input");
    let mut input = data;
    let mut bytes = vec![];
    flate2::bufread::GzDecoder::new(&mut input)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        input.is_empty() && bytes.len() <= LIMIT as usize,
        "oversize or trailing gzip data"
    );
    let mut cursor = Cursor::new(bytes.as_slice());
    let owned::Nbt::Some(nbt) = owned::read(&mut cursor)? else {
        bail!("missing NBT")
    };
    ensure!(cursor.position() == bytes.len() as u64, "trailing NBT");
    let mut keys = BTreeSet::new();
    ensure!(
        nbt.iter().all(|(k, _)| keys.insert(k.to_str())),
        "duplicate NBT key"
    );
    Ok(nbt)
}
fn player(data: &[u8], seat: Seat) -> Result<()> {
    let nbt = decode(data)?;
    let empty = match nbt.list("Inventory") {
        Some(NbtList::Empty) => true,
        Some(NbtList::Compound(items)) => items.is_empty(),
        _ => false,
    };
    ensure!(
        nbt.int_array("UUID") == Some(&seat.words()[..])
            && nbt
                .string("Dimension")
                .is_some_and(|d| d.to_str() == "minecraft:overworld")
            && nbt.list("Pos").and_then(NbtList::doubles)
                == Some(vec![f64::from(seat.x) + 0.5, 200., 5.5])
            && nbt.byte("OnGround") == Some(1)
            && nbt.int("playerGameType") == Some(0)
            && nbt.float("Health") == Some(20.)
            && nbt.short("DeathTime") == Some(0)
            && nbt.get("LastDeathLocation").is_none()
            && empty,
        "invalid saved Survival state for {}",
        seat.name
    );
    Ok(())
}

#[derive(Deserialize)]
struct User {
    uuid: String,
    name: String,
}

// Native PUMP v1 region (0,0), 256-byte sectors. Validate the table, extents,
// frame headers and presence of destination chunk 0. No zstd decoding here.
fn region(bytes: &[u8]) -> Result<()> {
    const HEADER: usize = 33 * 256;
    ensure!(
        bytes.len() >= HEADER
            && bytes.len().is_multiple_of(256)
            && &bytes[..8] == b"PUMP\0\0\0\x01"
            && bytes[8..256].iter().all(|b| *b == 0),
        "invalid PUMP header"
    );
    let mut occupied = vec![false; bytes.len() / 256];
    let word = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
    for (index, pair) in bytes[256..HEADER].as_chunks::<8>().0.iter().enumerate() {
        let sector = word(pair);
        let len = word(&pair[4..]);
        if sector == 0 && len == 0 && index != 0 {
            continue;
        }
        let end = sector
            .checked_add(len.div_ceil(256))
            .ok_or_else(|| eyre!("region overflow"))?;
        ensure!(
            sector >= 33
                && len > 16
                && end <= occupied.len()
                && occupied[sector..end].iter().all(|v| !*v),
            "invalid region extent at {index}"
        );
        occupied[sector..end].fill(true);
        let frame = &bytes[sector * 256..sector * 256 + len];
        ensure!(
            (1..=64 * 1024 * 1024).contains(&word(frame))
                && frame[12..16] == [0x28, 0xb5, 0x2f, 0xfd],
            "invalid region frame"
        );
    }
    Ok(())
}

fn world(root: &Path, id: &Identity, stop: &Record) -> Result<()> {
    let plan = id.plan;
    let players = plan.players();
    let level = root.join("server/world/level.dat");
    ensure!(fs::metadata(&level)?.len() <= LIMIT, "invalid world save");
    let nbt = decode(&fs::read(level)?)?;
    let data = nbt
        .compound("Data")
        .ok_or_else(|| eyre!("missing world data"))?;
    let saved = data
        .long("LastPlayed")
        .ok_or_else(|| eyre!("missing save time"))?;
    let first = id.unix_us(stop.started_us)?.div_euclid(1000);
    let last = id.unix_us(stop.finished_us)?.div_euclid(1000);
    ensure!(
        (first..=last).contains(&saved),
        "level.dat outside this shutdown"
    );
    let destination = root.join("server/world/dimensions/minecraft/overworld/region/r.0.0.pump");
    ensure!(
        destination.metadata()?.len() <= 64 * LIMIT,
        "oversized destination region"
    );
    region(&fs::read(destination)?)?;
    ensure!(
        data.compound("WorldGenSettings")
            .and_then(|g| g.long("seed"))
            == Some(1798626643491924375)
            && data
                .compound("Version")
                .and_then(|v| v.string("Name"))
                .is_some_and(|n| n.to_str() == "26.3")
            && data
                .string("LevelName")
                .is_some_and(|n| n.to_str() == "world"),
        "saved world identity"
    );
    if plan != Plan::Obstructed {
        let spawn = data
            .compound("spawn")
            .ok_or_else(|| eyre!("no saved world spawn"))?;
        ensure!(
            spawn.int_array("pos") == Some(&[8, 200, 8][..])
                && spawn
                    .string("dimension")
                    .is_some_and(|s| s.to_str() == "minecraft:overworld")
                && data.int("SpawnX") == Some(8)
                && data.int("SpawnY") == Some(200)
                && data.int("SpawnZ") == Some(8),
            "saved world spawn mismatch"
        );
    }
    ensure!(
        text(&root.join("server/data/ops.json"))? == "[]",
        "operator grant"
    );
    let path = root.join("server/data/usercache.json");
    let users: Vec<User> = if players.is_empty() && !path.exists() {
        vec![]
    } else {
        serde_json::from_str(&text(&path)?)?
    };
    ensure!(users.len() == players.len(), "unexpected roster");
    let directory = root.join("server/world/players/data");
    if directory.exists() {
        for file in fs::read_dir(&directory)? {
            let file = file?;
            let path = file.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| eyre!("unexpected player path"))?;
            ensure!(
                players.iter().any(|p| name == format!("{}.dat", p.uuid())
                    || name == format!("{}.dat_old", p.uuid())),
                "foreign saved player"
            );
        }
    }
    for &seat in players {
        ensure!(
            users
                .iter()
                .any(|u| u.name == seat.name && u.uuid == seat.uuid()),
            "identity cache mismatch"
        );
        let path = directory.join(format!("{}.dat", seat.uuid()));
        ensure!(fs::metadata(&path)?.len() <= LIMIT, "oversize player save");
        player(&fs::read(path)?, seat)?;
    }
    Ok(())
}

fn replay(root: &Path, id: &Identity) -> Result<()> {
    let log = text(&root.join("server.log"))?;
    let server = text(&root.join("server/logs/latest.log"))?;
    let tagged = log.lines().filter(|s| s.starts_with("\x1b[2m")).map(|s| {
        if let Some((_, body)) = s.split_once("\x1b[0m \x1b[32m INFO\x1b[0m ") {
            format!("[INFO] {body}")
        } else if let Some((_, body)) = s.split_once("\x1b[0m \x1b[33m WARN\x1b[0m ") {
            format!("[WARN] {body}")
        } else {
            String::from("invalid log level")
        }
    });
    ensure!(server.ends_with('\n') && tagged.eq(server.lines())
        && server.matches("[WARN] No level.dat in world, creating a new world with seed 1798626643491924375\n").count()==1
        && server.lines().all(|l|l.starts_with("[INFO] ")||l.starts_with("[WARN] ")),"inconsistent server log");
    let commands = text(&root.join("commands"))?;
    let journal = text(&root.join("history.jsonl"))?;
    ensure!(
        journal.ends_with('\n') && commands.ends_with('\n'),
        "partial history"
    );
    let mut rows = journal.lines();
    let mut requests = commands.lines();
    let mut history = History::default();
    let mut consume = |step: Step| -> Result<bool> {
        let next = rows.next().ok_or_else(|| eyre!("interrupted history"))?;
        let row: Record = serde_json::from_str(next)?;
        ensure!(
            requests.next() == Some(step.command.as_str()),
            "command audit mismatch"
        );
        history.check(id, &step, &row, &log)?;
        if matches!(step.op, Op::Stop) {
            world(root, id, &row)?;
            ensure!(
                row.saved_sha256.as_ref() == Some(&snapshot(root, id)?),
                "stopped server files differ from this run"
            );
        }
        for p in &row.processes {
            if let Some(ClientEvent::Close {
                capture: original, ..
            }) = &p.observation
            {
                ensure!(
                    &capture(root, &p.name)? == original,
                    "client stderr or INFO time does not belong to {}",
                    p.name
                );
            }
            if p.exit.is_some() {
                ensure!(
                    text(&root.join(format!("{}.exit", p.name)))?
                        == format!("{} exit status: 0\n", p.pid),
                    "inconsistent child exit"
                );
            }
        }
        Ok(!row.response.offsets.is_empty())
    };
    for step in Step::startup(id.port) {
        consume(step)?;
    }
    consume(Step::force())?;
    for seq in 0..60 {
        if consume(Step::poll(id, seq))? {
            break;
        }
        ensure!(seq < 59, "no loaded destination");
    }
    for step in Step::geometry(id) {
        consume(step)?;
    }
    if id.plan != Plan::Obstructed {
        for step in Step::placement(id) {
            consume(step)?;
        }
    }
    consume(Step::stop())?;
    ensure!(
        rows.next().is_none() && requests.next().is_none() && history.end == log.len(),
        "extra commands or unconsumed server log"
    );
    Ok(())
}

type Files = BTreeMap<String, String>;
pub(super) fn snapshot(root: &Path, id: &Identity) -> Result<String> {
    let mut files = Files::new();
    scan(root, &root.join("server"), &mut files)?;
    Ok(sha(&serde_json::to_vec(&(id, files))?))
}
fn scan(root: &Path, dir: &Path, files: &mut Files) -> Result<()> {
    ensure!(
        dir.strip_prefix(root)?.components().count() <= 24,
        "excessive archive depth"
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| eyre!("invalid archive path"))?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            scan(root, &path, files)?;
        } else {
            ensure!(
                kind.is_file() && entry.metadata()?.nlink() == 1,
                "linked or special evidence"
            );
            if !matches!(rel, OK | NO) {
                files.insert(rel.into(), digest(&path)?);
            }
        }
    }
    Ok(())
}

fn verify(root: &Path) -> Result<(Identity, Files)> {
    let m = fs::symlink_metadata(root)?;
    ensure!(
        m.is_dir() && m.mode() & 0o077 == 0,
        "nonprivate archive or link"
    );
    let mut files = Files::new();
    scan(root, root, &mut files)?;
    let id: Identity = serde_json::from_str(&text(&root.join("identity.json"))?)?;
    ensure!(
        id.run.len() == 32 && id.run.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid run"
    );
    let mut allowed: BTreeSet<String> = [
        "identity.json",
        "input.toml",
        "expanded.toml",
        "protocol.md",
        "server.log",
        "commands",
        "history.jsonl",
        "pumpkin.exit",
        "server",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for name in std::iter::once("status").chain(id.plan.players().iter().map(|s| s.name)) {
        if name == "status" {
            capture(root, name)?;
        }
        allowed.insert(name.into());
        ensure!(
            fs::read_dir(root.join(name))?.next().is_none(),
            "unexpected client side file"
        );
        for ext in ["exit", "jsonl", "stderr"] {
            allowed.insert(format!("{name}.{ext}"));
        }
    }
    for e in fs::read_dir(root)? {
        let name = e?
            .file_name()
            .into_string()
            .map_err(|_| eyre!("invalid name"))?;
        ensure!(
            matches!(name.as_str(), OK | NO) || allowed.remove(&name),
            "unexpected archive entry {name}"
        );
    }
    ensure!(allowed.is_empty(), "incomplete archive");
    let expanded = config(id.port);
    ensure!(
        text(&root.join("input.toml"))? == INPUT
            && text(&root.join("expanded.toml"))? == expanded
            && text(&root.join("protocol.md"))? == PLAN,
        "configuration or plan mismatch"
    );
    effective_config(root, id.port)?;
    replay(root, &id)?;
    ensure!(
        id.artifacts == artifacts(id.port, &File::open(probe()?)?)?,
        "binary identity mismatch"
    );
    Ok((id, files))
}

// Pinned defaults from the registered executable, normalizing only the Java port.
pub(super) fn effective_config(root: &Path, port: NonZeroU16) -> Result<()> {
    let effective = text(&root.join("server/pumpkin.toml"))?;
    let addr = format!("[networking.java]\nenabled = true\naddress = \"127.0.0.1:{port}\"");
    let normalized = effective.replacen(
        &addr,
        "[networking.java]\nenabled = true\naddress = \"127.0.0.1:25579\"",
        1,
    );
    ensure!(
        effective.contains(&addr)
            && sha(normalized.as_bytes())
                == "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e",
        "effective configuration mismatch"
    );
    Ok(())
}

fn result(id: &Identity, digest: String) -> Value {
    if id.plan == Plan::Obstructed {
        json!({"run":id.run,"plan":id.plan,"outcome":"rejected","reason":"GroundOne y201 oak_log","rejection_sha256":digest})
    } else {
        json!({"run":id.run,"plan":id.plan,"outcome":"grounded","players":id.plan.players().len(),"receipt_sha256":digest})
    }
}

pub(super) fn seal(root: &Path) -> Result<Value> {
    let (id, files) = verify(root)?;
    let name = if id.plan == Plan::Obstructed { NO } else { OK };
    ensure!(
        !root.join(OK).exists() && !root.join(NO).exists(),
        "existing seal"
    );
    let manifest = serde_json::to_vec(&files)?;
    let tmp = root.join("pending");
    let mut file = File::create_new(&tmp)?;
    file.write_all(&manifest)?;
    file.sync_all()?;
    fs::rename(tmp, root.join(name))?;
    Ok(result(&id, sha(&manifest)))
}

/// Recheck originals with the original operator/probe build, without launching any process.
pub fn read(root: &Path, external: &str) -> Result<Value> {
    let (id, files) = verify(root)?;
    let (name, other) = if id.plan == Plan::Obstructed {
        (NO, OK)
    } else {
        (OK, NO)
    };
    let manifest = text(&root.join(name))?;
    ensure!(
        !root.join(other).exists()
            && sha(manifest.as_bytes()) == external
            && manifest == serde_json::to_string(&files)?,
        "wrong external digest or archive"
    );
    Ok(result(&id, external.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use owned::{NbtCompound, NbtTag as Tag};

    const CLEAN: &str = "gateway spawned\n\x1b[2m2026-12-12T11:20:57.040722Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mazalea_client::plugins::disconnect\x1b[0m\x1b[2m:\x1b[0m A client 83v0 was disconnected\n";
    #[test]
    fn rejects_missing_overlapping_and_truncated_region_extents() {
        let mut data = vec![0; 34 * 256];
        data[..8].copy_from_slice(b"PUMP\0\0\0\x01");
        assert!(region(&data).is_err());
        data[256..260].copy_from_slice(&33u32.to_be_bytes());
        data[260..264].copy_from_slice(&64u32.to_be_bytes());
        let start = 33 * 256;
        data[start..start + 4].copy_from_slice(&128u32.to_be_bytes());
        data[start + 12..start + 16].copy_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]);
        region(&data).unwrap();
        assert!(region(&data[..start]).is_err());
        data.copy_within(256..264, 264);
        assert!(region(&data).is_err());
    }

    #[test]
    fn normal_shutdown_only_after_spawn() {
        assert!(client_log("gateway spawned\n"));
        assert!(client_log(CLEAN));
        for bad in [
            String::new(),
            CLEAN.repeat(2),
            CLEAN.replace("gateway spawned\n", ""),
            CLEAN.replace("83v0", "bad"),
            CLEAN.replace("INFO", "WARN"),
            CLEAN.replace("disconnected", "disconnected: kicked"),
            CLEAN.replace("2026", "----"),
            CLEAN.trim_end().into(),
            CLEAN.replace("plugins::disconnect", "plugins::other"),
        ] {
            assert!(!client_log(&bad));
        }
    }

    fn save(change: Option<(&str, Option<Tag>)>) -> Vec<u8> {
        let mut body = NbtCompound::new();
        for (key, value) in [
            ("UUID", Tag::IntArray(SEATS[0].words().to_vec())),
            ("Dimension", Tag::String("minecraft:overworld".into())),
            ("Pos", Tag::List(NbtList::Double(vec![8.5, 200., 5.5]))),
            ("OnGround", Tag::Byte(1)),
            ("playerGameType", Tag::Int(0)),
            ("Health", Tag::Float(20.)),
            ("DeathTime", Tag::Short(0)),
            ("Inventory", Tag::List(NbtList::Empty)),
        ] {
            body.insert(key, value);
        }
        if let Some((key, value)) = change {
            body.remove(key);
            if let Some(tag) = value {
                body.insert(key, tag);
            }
        }
        let mut data = vec![];
        owned::BaseNbt::new("", body).write(&mut data);
        let mut out = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        out.write_all(&data).unwrap();
        out.finish().unwrap()
    }
    #[test]
    fn survival_save_requires_exact_ordinary_grounded_account() {
        let valid = save(None);
        player(&valid, SEATS[0]).unwrap();
        player(
            &save(Some((
                "Inventory",
                Some(Tag::List(NbtList::Compound(vec![]))),
            ))),
            SEATS[0],
        )
        .unwrap();
        assert!(player(&valid, SEATS[1]).is_err());
        assert!(player(&valid.repeat(2), SEATS[0]).is_err());
        assert!(player(&valid[..valid.len() - 1], SEATS[0]).is_err());
        for (key, bad) in [
            ("Inventory", None),
            (
                "Inventory",
                Some(Tag::List(NbtList::Compound(vec![NbtCompound::new()]))),
            ),
            (
                "Pos",
                Some(Tag::List(NbtList::Double(vec![8.5, 40.326, 5.5]))),
            ),
            (
                "Dimension",
                Some(Tag::String("minecraft:the_nether".into())),
            ),
            ("OnGround", Some(Tag::Byte(0))),
            ("playerGameType", Some(Tag::Int(1))),
            ("Health", Some(Tag::Float(19.))),
            ("DeathTime", Some(Tag::Short(1))),
            ("LastDeathLocation", Some(Tag::Compound(NbtCompound::new()))),
        ] {
            assert!(player(&save(Some((key, bad))), SEATS[0]).is_err(), "{key}");
        }
    }
}
