//! Real, explicitly requested development worlds only. Never use an existing save.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    net::TcpListener,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const TOOL: &str = env!("CARGO_BIN_EXE_grounded-survival");
const CLIENT: &str = env!("CARGO_BIN_EXE_emo-minecraft-probe");

fn digest(path: &Path) -> String {
    use std::fmt::Write;
    let mut file = fs::File::open(path).unwrap();
    let mut buf = [0; 65536];
    let mut h = Sha256::new();
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let mut result = String::new();
    for b in h.finalize() {
        write!(&mut result, "{b:02x}").unwrap();
    }
    result
}

fn copy_tree(source: &Path, dest: &Path) {
    fs::DirBuilder::new().mode(0o700).create(dest).unwrap();
    for e in fs::read_dir(source).unwrap() {
        let e = e.unwrap();
        let target = dest.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            assert!(e.file_type().unwrap().is_file());
            fs::copy(e.path(), target).unwrap();
        }
    }
}

fn read(root: &Path, external: &str, code: i32) -> Option<Value> {
    let out = Command::new(TOOL)
        .env_clear()
        .arg("read")
        .arg(root)
        .arg(external)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    if code == 1 {
        assert!(out.stdout.is_empty());
        None
    } else {
        Some(serde_json::from_slice(&out.stdout).unwrap())
    }
}

// Re-sign altered originals in a private copy, preserving the acquired world.
fn reject_mutation(root: &Path, seal: &str, file: &str, mutate: impl FnOnce(&mut Vec<u8>)) {
    let mut altered = fs::read(root.join(file)).unwrap();
    mutate(&mut altered);
    reject_changes(root, seal, vec![(file, altered)]);
}

fn reject_changes(root: &Path, seal: &str, changes: Vec<(&str, Vec<u8>)>) {
    let manifest = root.join(seal);
    let saved = fs::read(&manifest).unwrap();
    let mut hashes: Value = serde_json::from_slice(&saved).unwrap();
    let mut originals = vec![];
    for (file, bytes) in changes {
        let path = root.join(file);
        let original = fs::read(&path).unwrap();
        assert_ne!(bytes, original);
        fs::write(&path, bytes).unwrap();
        assert!(hashes.get(file).is_some());
        hashes[file] = Value::String(digest(&path));
        originals.push((path, original));
    }
    fs::write(&manifest, serde_json::to_vec(&hashes).unwrap()).unwrap();
    read(root, &digest(&manifest), 1);
    for (path, original) in originals {
        fs::write(path, original).unwrap();
    }
    fs::write(manifest, saved).unwrap();
}

fn reject_inconsistent_pair(root: &Path, seal: &str) {
    let text = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    let server = "server.log";
    let latest = "server/logs/latest.log";
    let boot = [server, latest]
        .into_iter()
        .map(|name| {
            (
                name,
                text(name).replace("0.2.2+26.3", "0.2.2+26.7").into_bytes(),
            )
        })
        .collect();
    reject_changes(root, seal, boot);
    reject_mutation(root, seal, latest, |b| {
        b.extend_from_slice(b"[WARN] GroundOne died\n")
    });
    let log = text(server);
    let line = log
        .lines()
        .find(|l| l.ends_with("GroundOne left the game"))
        .unwrap();
    let stamp = &line[4..12];
    let early = chrono::NaiveTime::parse_from_str(stamp, "%H:%M:%S").unwrap()
        - chrono::Duration::seconds(9);
    let changed = log.replace(line, &line.replace(stamp, &early.to_string()));
    reject_changes(root, seal, vec![(server, changed.into_bytes())]);
    let first = text("GroundOne.stderr");
    let second = text("GroundTwo.stderr");
    // The locked integration build emits a dated disconnect, unlike a quiet build.
    assert_ne!(first, second, "missing distinct test-build diagnostics");
    reject_changes(root, seal, vec![("GroundTwo.stderr", first.into_bytes())]);
    reject_mutation(
        root,
        seal,
        "server/world/dimensions/minecraft/overworld/region/r.0.0.pump",
        |bytes| *bytes = vec![b'x'],
    );
    // A valid gzip/NBT from the wrong day, without touching another development save.
    reject_mutation(root, seal, "server/world/level.dat", |bytes| {
        use std::io::Write;
        let mut raw = vec![];
        flate2::read::GzDecoder::new(bytes.as_slice())
            .read_to_end(&mut raw)
            .unwrap();
        let key = b"\x04\0\x0aLastPlayed";
        let at = raw.windows(key.len()).position(|s| s == key).unwrap() + key.len();
        let timestamp = i64::from_be_bytes(raw[at..at + 8].try_into().unwrap());
        raw[at..at + 8].copy_from_slice(&(timestamp - 86_400_000).to_be_bytes());
        let mut encoder = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
        encoder.write_all(&raw).unwrap();
        *bytes = encoder.finish().unwrap();
    });
    eprintln!(
        "rehashed pair inconsistencies rejected: boot, warning, early departure, other client, truncated region, old world time"
    );
}

fn exercise(profile: &str) {
    let parent = PathBuf::from(std::env::var_os("EMO_GROUNDED_OUTPUT").expect("private parent"));
    let pumpkin = PathBuf::from(std::env::var_os("EMO_GROUNDED_PUMPKIN").expect("pinned Pumpkin"));
    assert_eq!(
        Path::new(TOOL).with_file_name("emo-minecraft-probe"),
        Path::new(CLIENT)
    );
    let tag = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = parent.join(format!("grounded-{profile}-{tag}"));
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let control = profile == "obstruct";
    let mut cmd = Command::new(TOOL);
    cmd.env_clear()
        .arg(if control { "obstruct" } else { "prepare" })
        .arg(&pumpkin)
        .arg(&root)
        .arg(port.to_string());
    if !control {
        cmd.arg(profile);
    }
    eprintln!("private {} port={port}", root.display());
    let out = cmd.output().unwrap();
    eprintln!("acquisition {out:?}");
    let (seal, key, code) = if control {
        ("rejection.json", "rejection_sha256", 2)
    } else {
        ("receipt.json", "receipt_sha256", 0)
    };
    assert_eq!(out.status.code(), Some(code));
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    let external = result[key].as_str().unwrap();
    let path = root.join(seal);
    assert_eq!(digest(&path), external);
    assert_eq!(root.metadata().unwrap().mode() & 0o777, 0o700);
    let raw = fs::read_to_string(root.join("server.log")).unwrap();
    let commands = fs::read_to_string(root.join("commands")).unwrap();
    let count = match profile {
        "pair" => 2,
        "solo" => 1,
        _ => 0,
    };
    assert_eq!(
        commands.lines().filter(|l| l.starts_with("tp ")).count(),
        count
    );
    assert_eq!(raw.matches(" joined the game").count(), count);
    assert_eq!(raw.matches("Teleported ").count(), count);
    assert_eq!(raw.matches(" left the game").count(), count);
    if control {
        assert_eq!(result["reason"], "GroundOne y201 oak_log");
        assert!(!root.join("receipt.json").exists() && !commands.contains("fixture-hold"));
        assert!(
            raw.contains("Changed the block at 8, 201, 5")
                && raw.contains("_GroundOne_201_oak_log")
                && !raw.contains("_GroundOne_201_air")
        );
    } else {
        assert_eq!(result["outcome"], "grounded");
        assert_eq!(result["players"], count);
        let before = raw.split_once(" joined the game").unwrap().0;
        let floor = if count == 1 { "stone" } else { "glowstone" };
        for (name, x) in [("GroundOne", 8), ("GroundTwo", 6)].into_iter().take(count) {
            for suffix in [format!("199_{floor}"), "200_air".into(), "201_air".into()] {
                assert!(before.contains(&format!("_{name}_{suffix}")));
            }
            assert!(raw.contains(&format!("Teleported {name} to {x}.5, 200, 5.5")));
            assert!(raw.contains(&format!(
                "{name} has the following entity data: [{x}.5d, 200d, 5.5d]"
            )));
        }
    }
    let modified = path.metadata().unwrap().modified().unwrap();
    assert_eq!(read(&root, external, code), Some(result.clone()));
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
    eprintln!("offline verified {result} exit={code}");
    read(&root, &"0".repeat(64), 1);
    let scratch = parent.join(format!("grounded-tamper-{profile}-{tag}"));
    copy_tree(&root, &scratch);
    reject_mutation(&scratch, seal, "history.jsonl", |data| {
        data.truncate(data.len() / 2);
    });
    reject_mutation(&scratch, seal, "commands", |data| {
        data.extend_from_slice(b"stop\n")
    });
    reject_mutation(&scratch, seal, "server.log", |data| {
        data.extend_from_slice(b"GroundOne died\n")
    });
    if !control {
        reject_mutation(&scratch, seal, "server/data/usercache.json", |bytes| {
            *bytes = String::from_utf8(bytes.clone())
                .unwrap()
                .replace("GroundOne", "GroundTwo")
                .into_bytes();
        });
        let uid = azalea::account::Account::offline("GroundOne").uuid();
        reject_mutation(
            &scratch,
            seal,
            &format!("server/world/players/data/{uid}.dat"),
            |bytes| bytes.push(0),
        );
    }
    if profile == "pair" {
        reject_inconsistent_pair(&scratch, seal);
    }
    assert_eq!(read(&scratch, external, code), Some(result));
    fs::remove_dir_all(scratch).unwrap();
}

#[test]
#[ignore = "requires pinned private development server"]
fn obstructed_before_login() {
    exercise("obstruct");
}
#[test]
#[ignore = "requires pinned private development server"]
fn solo_stone() {
    exercise("solo");
}
#[test]
#[ignore = "requires pinned private development server"]
fn pair_glowstone() {
    exercise("pair");
}
