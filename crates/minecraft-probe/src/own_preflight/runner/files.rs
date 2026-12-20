//! Files under a newly reserved, real socket directory. Originals are never
//! truncated or replaced. The supervisor holds comparison hashes independently.
use super::super::*;
use serde::de::DeserializeOwned;
use std::{
    env,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const UUID: &str = "94cde630-4e6a-4414-9e7a-4bb9406fbada";
const BASE: &str = "/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development";
const MIB: u64 = 1024 * 1024;
const MAX_FILE: u64 = 16 * MIB;
pub(super) const ENV: [&str; 4] = [
    "CARGO_TARGET_DIR",
    "EMO_OWN_DEADLINE",
    "EMO_PG17_BIN",
    "EMO_OWN_PREFLIGHT_ROOT",
];

pub(in crate::own_preflight) fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

pub(in crate::own_preflight) fn private(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        path.canonicalize()? == path
            && m.is_dir()
            && m.uid() == uid()?
            && m.mode() & 0o7777 == 0o700,
        "private directory required: {path:?}"
    );
    Ok(())
}

pub(in crate::own_preflight) fn exe_hash(path: &Path, owner: u32) -> Result<String> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        path.canonicalize()? == path
            && m.is_file()
            && m.uid() == owner
            && m.mode() & 0o111 != 0
            && m.mode() & 0o6022 == 0,
        "untrusted executable {path:?}"
    );
    Ok(hud::hash(&fs::read(path)?))
}

pub(super) fn target() -> PathBuf {
    Path::new(BASE).join("cargo-own-preflight")
}
pub(super) fn root() -> PathBuf {
    Path::new(BASE).join("oaf")
}

pub(super) fn registered() -> Result<Value> {
    let base = Path::new(BASE);
    let target = target();
    let root = root();
    let probe = target.join("debug/own-preflight");
    let verifier = base.join("cargo-workspace-T05af/debug/examples/own-deadline");
    let device = fs::metadata(Path::new("/dev/disk/by-uuid").join(UUID))?.rdev();
    for (name, path) in [(ENV[0], &target), (ENV[1], &verifier), (ENV[3], &root)] {
        ensure!(
            env::var_os(name).as_deref() == Some(path.as_os_str())
                && fs::metadata(path)?.dev() == device
                && device != 0,
            "registration {name}"
        );
    }
    private(base)?;
    private(&root)?;
    let cli = exe_hash(&probe, uid()?)?;
    let worker = exe_hash(&verifier, uid()?)?;
    ensure!(
        env::current_exe()? == probe && fs::metadata(&probe)?.dev() == device,
        "unexpected CLI path"
    );
    ensure!(
        sha(hud::PROFILE.as_bytes())
            == "sha256:23a323f1ce5c953de0dd49ac4edb30b3cab4c07526ce96b951409910089ab25f",
        "unexpected reference policy"
    );
    let probe_lock = hud::hash(include_bytes!("../../../Cargo.lock"));
    let workspace_lock = hud::hash(include_bytes!("../../../../../Cargo.lock"));
    ensure!(
        probe_lock == "6aec4c6ab16e7243da337c1f2685c664dc235ce04b3d1300710f13d6f89949a9"
            && workspace_lock == "ba71235fe27b6cb1d4b9678c694a40bf162b9d583c912d3ab9cf01da3a06b395",
        "unregistered dependency locks"
    );
    Ok(
        json!({"purpose":"private-own-preflight","version":1,"game":"synthetic","authority":"REFERENCE_ONLY",
        "probe":[probe,cli,probe_lock],"worker":[verifier,worker,workspace_lock],"postgres":cluster::binaries()?,
        "reference_profile":sha(hud::PROFILE.as_bytes()),"hud":sha(include_bytes!("../../hud.rs")),
        "device":device,"utc":"UTC","monotonic":"CLOCK_MONOTONIC"}),
    )
}

pub(super) fn hex_id(s: &str) -> bool {
    s.len() == 8
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn allocate() -> Result<PathBuf> {
    let root = root();
    let mut previous = 0;
    for entry in fs::read_dir(&root)? {
        let e = entry?;
        ensure!(
            e.file_type()?.is_dir() && e.file_name().to_str().is_some_and(hex_id),
            "foreign trial path"
        );
        previous += 1;
    }
    ensure!(previous < 4, "attempt budget exhausted");
    free(&root)?;
    let mut nonce = [0; 4];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let area = root.join(format!("{:08x}", u32::from_be_bytes(nonce)));
    ensure!(
        area.join(".s.PGSQL.5432").as_os_str().len() < 108,
        "socket too long"
    );
    fs::DirBuilder::new().mode(0o700).create(&area)?;
    private(&area)?;
    File::open(root)?.sync_all()?;
    Ok(area)
}

fn free(path: &Path) -> Result<()> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    let mut s = std::mem::MaybeUninit::uninit();
    // SAFETY: C string and writable stat buffer valid through the call.
    let s = unsafe {
        if libc::statvfs(name.as_ptr(), s.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        s.assume_init()
    };
    ensure!(
        s.f_bavail.saturating_mul(s.f_frsize) > 384 * MIB,
        "insufficient free SSD space"
    );
    Ok(())
}

fn usage(path: &Path) -> Result<u64> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let mut n = m.len().max(m.blocks() * 512);
    if m.is_dir() {
        for entry in fs::read_dir(path)? {
            n = n.saturating_add(usage(&entry?.path())?);
        }
    }
    Ok(n)
}

pub(super) fn measure(area: &Path) -> Result<u64> {
    free(area)?;
    let bytes = usage(area)?;
    ensure!(bytes < 352 * MIB, "trial budget, retaining cleanup margin");
    Ok(bytes)
}

pub(in crate::own_preflight) fn log(area: &Path, name: &str) -> Result<File> {
    Ok(OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(area.join(name))?)
}

pub(in crate::own_preflight) fn limited(path: &Path) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == uid()?
            && m.mode() & 0o7777 == 0o600
            && m.nlink() == 1
            && m.len() <= MAX_FILE,
        "unexpected file {path:?}"
    );
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == m.len(), "file changed {path:?}");
    Ok(bytes)
}

pub(in crate::own_preflight) fn file_hash(path: &Path) -> Result<String> {
    Ok(sha(&limited(path)?))
}

pub(super) fn save(area: &Path, name: &str, value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() as u64 <= MAX_FILE, "original exceeds limit");
    let mut f = log(area, name)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    File::open(area)?.sync_all()?;
    let expected = sha(&bytes);
    ensure!(
        file_hash(&area.join(name))? == expected,
        "read after save {name}"
    );
    Ok(expected)
}

pub(super) fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8], expected: &str) -> Result<T> {
    ensure!(sha(bytes) == expected, "independent digest");
    let value = serde_json::from_slice(bytes)?;
    ensure!(
        serde_json::to_vec(&value)? == bytes,
        "noncanonical local original"
    );
    Ok(value)
}

pub(super) fn load<T: DeserializeOwned + Serialize>(
    area: &Path,
    name: &str,
    expected: &str,
) -> Result<T> {
    decode(&limited(&area.join(name))?, expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sealed_original_requires_the_external_hash_and_exact_encoding() -> Result<()> {
        let raw = br#"{"record":"fresh"}"#;
        let hash = sha(raw);
        let value: Value = decode(raw, &hash)?;
        assert_eq!(value["record"], "fresh");
        for altered in [
            br#"{"record":"other"}"#.as_slice(),
            br#"{"record":"fresh"} "#,
            br#"{"record":"other","record":"fresh"}"#,
        ] {
            assert!(decode::<Value>(altered, &hash).is_err());
        }
        for equivalent in [
            br#"{"record":"fresh"} "#.as_slice(),
            br#"{"record":"other","record":"fresh"}"#,
        ] {
            assert!(decode::<Value>(equivalent, &sha(equivalent)).is_err());
        }
        assert!(hex_id("0123abcd"));
        for wrong in ["../trial", "1234567", "123456789", "0000000A"] {
            assert!(!hex_id(wrong));
        }
        Ok(())
    }
}
