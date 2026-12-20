//! Append by exclusive creation. An unreceipted body remains on disk on
//! failure. Never recover a missing external expectation from a body.
use super::*;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Clock {
    pub utc_ns: u64,
    pub monotonic_ns: u64,
    pub cpu_ns: u64,
}

pub(super) fn now() -> Result<Clock> {
    use rustix::time::{ClockId, clock_gettime};
    let nanos = |id| {
        let t = clock_gettime(id);
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
    };
    Ok(Clock {
        utc_ns: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(err)?
            .as_nanos()
            .try_into()
            .map_err(err)?,
        monotonic_ns: nanos(ClockId::Monotonic),
        cpu_ns: nanos(ClockId::ProcessCPUTime),
    })
}

pub(super) fn hex(text: &str, n: usize) -> bool {
    text.len() == n
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|s| hex(s, 64))
}

pub(super) fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self").map_err(err)?.uid())
}

pub(super) fn private(path: &Path) -> Result<()> {
    let m = path.symlink_metadata().map_err(err)?;
    if !path.is_absolute()
        || !m.is_dir()
        || m.uid() != uid()?
        || m.mode() & 0o7777 != 0o700
        || path.to_str().is_none()
        || path.canonicalize().map_err(err)?.as_os_str() != path.as_os_str()
    {
        return Err(format!("private directory {}", path.display()));
    }
    Ok(())
}

pub(super) fn sync(path: &Path) -> Result<()> {
    File::open(path).and_then(|f| f.sync_all()).map_err(err)
}

fn parent(path: &Path) -> Result<&Path> {
    let dir = path.parent().ok_or("path parent")?;
    private(dir)?;
    Ok(dir)
}

pub(super) fn mkdir(path: &Path) -> Result<()> {
    let dir = parent(path)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(err)?;
    private(path)?;
    sync(path)?;
    sync(dir)
}

pub(super) fn exact(dir: &Path, names: impl IntoIterator<Item = impl AsRef<str>>) -> Result<()> {
    private(dir)?;
    let mut expected = BTreeSet::new();
    for name in names {
        if !expected.insert(name.as_ref().to_owned()) {
            return Err("duplicate expected name".into());
        }
    }
    for entry in fs::read_dir(dir).map_err(err)? {
        let name = entry.map_err(err)?.file_name();
        if !expected.remove(name.to_str().ok_or("invalid filename")?) {
            return Err(format!("unexpected entry in {}", dir.display()));
        }
    }
    if !expected.is_empty() {
        return Err(format!("missing entry in {}", dir.display()));
    }
    Ok(())
}

pub(super) fn create(path: &Path) -> Result<File> {
    parent(path)?;
    File::options()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(path)
        .map_err(err)
}

pub(super) fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    parent(path)?;
    let m = path.symlink_metadata().map_err(err)?;
    if m.mode() & 0o7777 != 0o600 {
        return Err("private regular file without links required".into());
    }
    read_checked(path, &m, max)
}

// Archive::new puts both directories inside its own private root.
// Check that root as well as the last directory before each archive read.
pub(super) fn archived(path: &Path) -> Result<Vec<u8>> {
    let folder = path.parent().ok_or("archive records directory")?;
    let root = folder.parent().ok_or("archive root")?;
    private(root)?;
    let meta = folder.symlink_metadata().map_err(err)?;
    if !meta.is_dir() || meta.uid() != uid()? {
        return Err("invalid archive directory".into());
    }
    read_checked(
        path,
        &path.symlink_metadata().map_err(err)?,
        cohort::CAP as u64,
    )
}

fn read_checked(path: &Path, m: &fs::Metadata, max: u64) -> Result<Vec<u8>> {
    if !m.is_file() || m.nlink() != 1 || m.uid() != uid()? {
        return Err("private regular file without links required".into());
    }
    if m.len() > max {
        return Err("file size limit".into());
    }
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = File::options()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .map_err(err)?;
    let seen = file.metadata().map_err(err)?;
    if m.ino() != seen.ino()
        || m.dev() != seen.dev()
        || m.len() != seen.len()
        || m.uid() != seen.uid()
        || m.mode() != seen.mode()
        || seen.nlink() != 1
    {
        return Err("changed file identity".into());
    }
    let mut raw = Vec::with_capacity(m.len() as usize);
    file.take(m.len() + 1).read_to_end(&mut raw).map_err(err)?;
    if raw.len() as u64 != m.len() {
        return Err("truncated or extended file".into());
    }
    Ok(raw)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    pub length: u64,
    pub sha256: String,
}
impl Pin {
    pub fn of(raw: &[u8]) -> Self {
        Self {
            length: raw.len() as u64,
            sha256: sha(raw),
        }
    }

    pub fn load(&self, path: &Path, limit: u64) -> Result<Vec<u8>> {
        if self.length > limit || !digest(&self.sha256) {
            return Err("invalid external pin".into());
        }
        let raw = read(path, self.length)?;
        if self != &Self::of(&raw) {
            return Err(format!("changed bytes {}", path.display()));
        }
        Ok(raw)
    }
}

pub(super) fn store(path: &Path, raw: &[u8]) -> Result<Pin> {
    let pin = Pin::of(raw);
    let mut out = create(path)?;
    out.write_all(raw)
        .and_then(|()| out.sync_all())
        .map_err(err)?;
    sync(parent(path)?)?;
    if pin.load(path, pin.length)? != raw {
        return Err("readback".into());
    }
    Ok(pin)
}

#[derive(Default, Serialize, Debug)]
pub(super) struct Size {
    files: u64,
    directories: u64,
    logical: u64,
    blocks: u64,
}

pub(super) fn measure(root: &Path) -> Result<Size> {
    fn visit(size: &mut Size, path: &Path, depth: u8) -> Result<()> {
        let m = path.symlink_metadata().map_err(err)?;
        if depth > 5 || !(m.is_dir() || m.is_file() && m.nlink() == 1) || m.uid() != uid()? {
            return Err("unexpected evidence tree".into());
        }
        size.blocks = size.blocks.saturating_add(m.blocks().saturating_mul(512));
        size.logical = size.logical.saturating_add(m.len());
        size.files += u64::from(m.is_file());
        size.directories += u64::from(m.is_dir());
        if size.files + size.directories > 4096 || size.logical.max(size.blocks) >= LIMIT - 32 * MIB
        {
            return Err("evidence limit".into());
        }
        if m.is_dir() {
            for item in fs::read_dir(path).map_err(err)? {
                visit(size, &item.map_err(err)?.path(), depth + 1)?;
            }
        }
        Ok(())
    }
    let mut size = Size::default();
    visit(&mut size, root, 0)?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn receipt_read_rejects_replacement_even_with_identical_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        fs::write(&path, b"{}").unwrap();
        let expected = path.symlink_metadata().unwrap();
        assert_eq!(read_checked(&path, &expected, 2).unwrap(), b"{}");
        let old = dir.path().join("old");
        fs::rename(&path, &old).unwrap();
        fs::write(&path, b"{}").unwrap();
        assert_eq!(
            read_checked(&path, &expected, 2).unwrap_err(),
            "changed file identity"
        );
        let alias = dir.path().join("alias");
        symlink(&old, &alias).unwrap();
        assert!(read_checked(&alias, &expected, 2).is_err());
        fs::hard_link(&old, dir.path().join("copy")).unwrap();
        assert_eq!(
            read_checked(&old, &expected, 2).unwrap_err(),
            "changed file identity"
        );
    }
}
