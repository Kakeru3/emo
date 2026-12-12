//! Inspect the final private save with the grounded Survival fixture's strict
//! NBT and region checks, adapted to the single world-spawn seat.
use super::*;
use azalea::protocol::simdnbt::owned::{self, NbtList};
use std::io::Cursor;
const LIMIT: u64 = 1_048_576;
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
fn player(data: &[u8]) -> Result<()> {
    let nbt = decode(data)?;
    let empty = match nbt.list("Inventory") {
        Some(NbtList::Empty) => true,
        Some(NbtList::Compound(items)) => items.is_empty(),
        _ => false,
    };
    ensure!(
        nbt.int_array("UUID") == Some(&words()[..])
            && nbt
                .string("Dimension")
                .is_some_and(|d| d.to_str() == "minecraft:overworld")
            && nbt.list("Pos").and_then(NbtList::doubles) == Some(vec![8.5, 200., 8.5])
            && nbt.byte("OnGround") == Some(1)
            && nbt.int("playerGameType") == Some(0)
            && nbt.float("Health") == Some(20.)
            && nbt.short("DeathTime") == Some(0)
            && nbt.get("LastDeathLocation").is_none()
            && empty,
        "invalid saved Survival state for {}",
        ACTOR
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

pub(super) fn world(root: &Path, stop: &protocol::Event) -> Result<()> {
    let level = root.join("server/world/level.dat");
    ensure!(fs::metadata(&level)?.len() <= LIMIT, "invalid world save");
    let nbt = decode(&fs::read(level)?)?;
    let data = nbt
        .compound("Data")
        .ok_or_else(|| eyre!("missing world data"))?;
    let saved = data
        .long("LastPlayed")
        .ok_or_else(|| eyre!("missing save time"))?;
    let first = stop.start.utc_us.div_euclid(1000);
    let last = stop.end.utc_us.div_euclid(1000);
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
    {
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
        fs::read_to_string(root.join("server/data/ops.json"))? == "[]",
        "unexpected operator"
    );
    let users: Vec<User> =
        serde_json::from_slice(&fs::read(root.join("server/data/usercache.json"))?)?;
    ensure!(
        users.len() == 1 && users[0].name == ACTOR && users[0].uuid == uuid(),
        "unexpected roster"
    );
    let dir = root.join("server/world/players/data");
    let name = format!("{}.dat", uuid());
    for e in fs::read_dir(&dir)? {
        let file = e?;
        let n = file.file_name();
        ensure!(
            n.to_str() == Some(&name) || n.to_str() == Some(&format!("{name}_old")),
            "unexpected player save"
        );
    }
    player(&fs::read(dir.join(name))?)?;
    let log = fs::read_to_string(root.join("server.log"))?;
    let server = fs::read_to_string(root.join("server/logs/latest.log"))?;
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
    Ok(())
}
// The test build enables Azalea tracing. A clean close may print one INFO line,
// without a kick reason. It is not a substitute for the process or session checks.
pub(super) fn client_log(stderr: &str) -> bool {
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
// Pinned defaults from the registered executable, normalizing only the Java port.
pub(super) fn effective_config(root: &Path, port: u16) -> Result<()> {
    let effective = fs::read_to_string(root.join("server/pumpkin.toml"))?;
    let addr = format!("[networking.java]\nenabled = true\naddress = \"127.0.0.1:{port}\"");
    let normalized = effective.replacen(
        &addr,
        "[networking.java]\nenabled = true\naddress = \"127.0.0.1:25579\"",
        1,
    );
    ensure!(
        effective.lines().any(|line| line == "tps = 20.0")
            && effective.contains(&addr)
            && sha(normalized.as_bytes())
                == "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e",
        "effective configuration mismatch"
    );
    Ok(())
}
type Files = BTreeMap<String, String>;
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
            {
                files.insert(rel.into(), digest(&path)?);
            }
        }
    }
    Ok(())
}
pub(super) fn manifest(dir: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0,
        "unprotected evidence"
    );
    let mut files = Files::new();
    scan(dir, dir, &mut files)?;
    canonical(&files)
}
pub(super) fn pinned(root: &Path, pin: &str) -> Result<()> {
    let meta = fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0,
        "unprotected archive"
    );
    let bytes = fs::read(root.join("receipt.json"))?;
    ensure!(
        sha(&bytes) == pin && bytes == manifest(&root.join("evidence"))?.as_bytes(),
        "external pin or original archive mismatch"
    );
    Ok(())
}
