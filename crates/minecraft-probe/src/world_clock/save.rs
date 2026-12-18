//! Whole server custody. A is copied once, and B opens the original path.
use super::*;
use azalea::protocol::simdnbt::owned::{self, NbtList};
use std::{io::Cursor, os::unix::fs::PermissionsExt};

const LIMIT: u64 = 1_048_576;
pub const LEVEL: &str = "world/level.dat";
const TICKETS: &str = "world/dimensions/minecraft/overworld/data/minecraft/chunk_tickets.dat";
const REGION: &str = "world/dimensions/minecraft/overworld/region/r.0.0.pump";
pub fn body() -> String {
    format!("world/players/data/{}.dat", uuid())
}

pub type Key = [i64; 5];
pub fn key(m: &fs::Metadata) -> Key {
    [
        m.dev() as i64,
        m.ino() as i64,
        m.len() as i64,
        m.ctime(),
        m.ctime_nsec(),
    ]
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub key: Key,
    pub hash: Option<String>,
}
pub type Tree = BTreeMap<String, Node>;

/// Also records empty directories, so a replacement by an empty world or
/// an extra data pack cannot disappear in a content-only comparison.
pub fn tree(base: &Path) -> Result<Tree> {
    let mut pending = vec![base.to_owned()];
    let mut out = Tree::new();
    while let Some(path) = pending.pop() {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.uid() == uid() && (meta.is_dir() || meta.is_file() && meta.nlink() == 1),
            "foreign, linked or special save file"
        );
        let hash = if meta.is_dir() {
            for e in fs::read_dir(&path)? {
                pending.push(e?.path());
            }
            None
        } else {
            Some(digest(&path)?)
        };
        let name = path
            .strip_prefix(base)?
            .to_str()
            .ok_or_else(|| eyre!("non-UTF8 server file"))?
            .to_owned();
        out.insert(
            name,
            Node {
                key: key(&meta),
                hash,
            },
        );
    }
    Ok(out)
}

pub fn seal(cwd: &Path, copy: &Path) -> Result<Tree> {
    let original = tree(cwd)?;
    for (name, n) in &original {
        let path = copy.join(name);
        if n.hash.is_some() {
            let mut file = File::create_new(&path)?;
            std::io::copy(&mut File::open(cwd.join(name))?, &mut file)?;
            file.sync_all()?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o400))?;
        } else {
            mkdir(&path)?;
        }
    }
    for (name, n) in original.iter().rev() {
        if n.hash.is_none() {
            fs::set_permissions(copy.join(name), fs::Permissions::from_mode(0o500))?;
        }
    }
    ensure!(tree(cwd)? == original, "save changed during preservation");
    Ok(original)
}

fn compare(original: &Tree, copy: &Path) -> Result<()> {
    let archive = tree(copy)?;
    ensure!(archive.len() == original.len(), "save archive entries");
    for (name, n) in archive {
        let Some(source) = original.get(&name) else {
            bail!("foreign archive entry")
        };
        ensure!(
            copy.join(&name).metadata()?.mode() & 0o222 == 0
                && n.hash == source.hash
                && n.key[..2] != source.key[..2]
                && (n.hash.is_none() || n.key[2] == source.key[2]),
            "save archive changed {name}"
        );
    }
    Ok(())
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
fn player(data: &[u8], words: [i32; 4]) -> Result<()> {
    let nbt = decode(data)?;
    let empty = match nbt.list("Inventory") {
        Some(NbtList::Empty) => true,
        Some(NbtList::Compound(items)) => items.is_empty(),
        _ => false,
    };
    ensure!(
        nbt.int_array("UUID") == Some(&words[..])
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
        "saved body, UUID or inventory changed"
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

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    pub level: Key,
    pub player: Key,
    pub last_played: i64,
    pub server: Key,
    pub world: Key,
    pub seal: String,
}

pub fn check(copy: &Path, original: &Tree, stop: Stamp, exit: Stamp) -> Result<Restore> {
    compare(original, copy)?;
    let settings = decode(&raw(
        &copy.join("world/data/minecraft/world_gen_settings.dat")
    )?)?;
    ensure!(
        settings.compound("data").and_then(|v| v.long("seed")) == Some(SEED),
        "missing world generation seed"
    );
    let level = decode(&raw(&copy.join(LEVEL))?)?;
    let data = level
        .compound("Data")
        .ok_or_else(|| eyre!("missing level"))?;
    let last_played = data
        .long("LastPlayed")
        .ok_or_else(|| eyre!("missing save stamp"))?;
    ensure!(
        (stop.utc_ms..=exit.utc_ms).contains(&last_played),
        "LastPlayed outside stop"
    );
    ensure!(
        data.compound("WorldGenSettings")
            .and_then(|g| g.long("seed"))
            == Some(SEED)
            && data
                .compound("Version")
                .and_then(|v| v.string("Name"))
                .is_some_and(|n| n.to_str() == "26.3")
            && data
                .string("LevelName")
                .is_some_and(|s| s.to_str() == "world")
            && data.int("SpawnX") == Some(8)
            && data.int("SpawnY") == Some(200)
            && data.int("SpawnZ") == Some(8)
            && data
                .compound("spawn")
                .is_some_and(|v| v.int_array("pos") == Some(&[8, 200, 8][..])
                    && v.string("dimension").is_some_and(|s| s.to_str() == DIM)),
        "saved world identity/spawn"
    );
    let path = copy.join(REGION);
    ensure!(path.metadata()?.len() <= 64 * LIMIT, "oversized region");
    region(&fs::read(path)?)?;
    let n = decode(&raw(&copy.join(TICKETS))?)?;
    ensure!(
        n.compound("data")
            .and_then(|c| c.list("tickets"))
            .and_then(NbtList::compounds)
            .is_some_and(|t| t.len() == 1
                && t[0].int_array("chunk_pos") == Some(&[0, 0][..])
                && t[0].int("level") == Some(31)
                && t[0]
                    .string("type")
                    .is_some_and(|s| s.to_str() == "minecraft:forced")),
        "missing force ticket"
    );
    ensure!(
        text(&copy.join("data/ops.json"))? == "[]",
        "elevated player authority"
    );
    let users: Vec<User> = read(&copy.join("data/usercache.json"))?;
    ensure!(
        users.len() == 1 && users[0].name == ACTOR && users[0].uuid == uuid(),
        "unexpected user cache"
    );
    let file = body();
    ensure!(
        original
            .keys()
            .filter(|k| k.starts_with("world/players/data/"))
            .all(|k| k == &file || k == &format!("{file}_old")),
        "foreign player data"
    );
    player(&raw(&copy.join(&file))?, words())?;
    Ok(Restore {
        level: original[LEVEL].key,
        player: original[&file].key,
        last_played,
        server: original[""].key,
        world: original["world"].key,
        seal: sha(original)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_server_covers_bytes_empty_directories_and_inodes() -> Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join(format!(
            "clock-seal-{}-{}",
            std::process::id(),
            millis()?
        ));
        mkdir(&root)?;
        let cwd = root.join("life");
        let copy = root.join("A");
        mkdir(&cwd)?;
        mkdir(&cwd.join("empty"))?;
        let path = cwd.join("file");
        fs::write(&path, b"before")?;
        let original = seal(&cwd, &copy)?;
        compare(&original, &copy)?;
        ensure!(tree(&cwd)? == original, "unexpected source mutation");
        fs::rename(&path, root.join("prior"))?;
        fs::write(&path, b"before")?;
        ensure!(tree(&cwd)? != original, "substituted source inode");
        for dir in [copy.clone(), copy.join("empty")] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        fs::remove_dir(copy.join("empty"))?;
        ensure!(compare(&original, &copy).is_err(), "lost directory");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn pump_requires_destination_chunk_and_unique_extents() -> Result<()> {
        let mut bytes = vec![0; 34 * 256];
        bytes[..8].copy_from_slice(b"PUMP\0\0\0\x01");
        ensure!(region(&bytes).is_err(), "accepted absent origin chunk");
        bytes[256..264].copy_from_slice(&[0, 0, 0, 33, 0, 0, 0, 30]);
        bytes[33 * 256 + 3] = 42;
        bytes[33 * 256 + 12..33 * 256 + 16].copy_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]);
        region(&bytes)?;
        bytes.copy_within(256..264, 264);
        ensure!(region(&bytes).is_err(), "accepted overlapping chunks");
        Ok(())
    }
}
