//! Single cooperative writer. The two media are not one transaction.
//! Staging paths are deliberately retained on every error.
use super::*;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

pub(in crate::resident::cohort::stages) fn owner() -> Result<u32> {
    Ok(fs::metadata("/proc/self").map_err(err)?.uid())
}

pub(in crate::resident::cohort::stages) fn private(path: &Path) -> Result<()> {
    let m = path.symlink_metadata().map_err(err)?;
    if !path.is_absolute()
        || path.canonicalize().map_err(err)?.as_os_str() != path.as_os_str()
        || !m.is_dir()
        || m.uid() != owner()?
        || m.mode() & 0o7777 != 0o700
        || path.to_str().is_none()
    {
        return Err("expected unaliased private absolute directory".into());
    }
    Ok(())
}

pub(in crate::resident::cohort::stages) fn sync(path: &Path) -> Result<()> {
    File::open(path).and_then(|f| f.sync_all()).map_err(err)
}
fn parent(path: &Path) -> Result<&Path> {
    path.parent().ok_or_else(|| "missing parent".into())
}

pub(in crate::resident::cohort::stages) fn mkdir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(err)?;
    private(path)?;
    sync(path)?;
    sync(parent(path)?)
}

pub(in crate::resident::cohort::stages) fn create(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(err)
}
pub(in crate::resident::cohort::stages) fn store(path: &Path, raw: &[u8]) -> Result<()> {
    if raw.is_empty() {
        return Err("empty output".into());
    }
    let mut file = create(path)?;
    file.write_all(raw)
        .and_then(|()| file.sync_all())
        .map_err(err)?;
    sync(parent(path)?)
}

pub(in crate::resident::cohort::stages) fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let m = path.symlink_metadata().map_err(err)?;
    if !m.is_file() || m.nlink() != 1 || m.mode() & 0o7777 != 0o600 || m.uid() != owner()? {
        return Err("expected private unlinked regular file".into());
    }
    if m.len() == 0 || m.len() > max {
        return Err("file size".into());
    }
    let file = File::open(path).map_err(err)?;
    let actual = file.metadata().map_err(err)?;
    if actual.ino() != m.ino() || actual.dev() != m.dev() {
        return Err("file replaced".into());
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    file.take(m.len() + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 != m.len() {
        return Err("changed file size".into());
    }
    Ok(bytes)
}

pub(super) fn names(dir: &Path) -> Result<BTreeSet<String>> {
    private(dir)?;
    fs::read_dir(dir)
        .map_err(err)?
        .map(|e| {
            e.map_err(err)?
                .file_name()
                .into_string()
                .map_err(|_| "non UTF-8 filename".to_owned())
        })
        .collect()
}
pub(super) fn exact(dir: &Path, expected: impl IntoIterator<Item = String>) -> Result<()> {
    if names(dir)? != expected.into_iter().collect() {
        return Err("missing or extra entry".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Location {
    path: PathBuf,
    device: u64,
    inode: u64,
}
impl Location {
    fn lock(path: &Path) -> Result<(File, Self)> {
        private(path)?;
        let lock = File::open(path).map_err(err)?;
        lock.try_lock().map_err(|_| "single writer lock")?;
        let meta = lock.metadata().map_err(err)?;
        Ok((
            lock,
            Self {
                path: path.into(),
                device: meta.dev(),
                inode: meta.ino(),
            },
        ))
    }
}

pub(super) struct Pair<'a> {
    pub root: &'a Path,
    pub outside: &'a Path,
    pub ids: [Location; 2],
    _locks: [File; 2],
}
impl<'a> Pair<'a> {
    pub fn new(root: &'a Path, outside: &'a Path) -> Result<Self> {
        if root.starts_with(outside) || outside.starts_with(root) {
            return Err("overlapping directories".into());
        }
        let (a, x) = Location::lock(root)?;
        let (b, y) = Location::lock(outside)?;
        if (x.device, x.inode) == (y.device, y.inode) {
            return Err("aliased directories".into());
        }
        Ok(Self {
            root,
            outside,
            ids: [x, y],
            _locks: [a, b],
        })
    }
}

fn rename(base: &Path, src: &str, dst: &str) -> Result<()> {
    let fd = File::open(base).map_err(err)?;
    rustix::fs::renameat_with(&fd, src, &fd, dst, rustix::fs::RenameFlags::NOREPLACE)
        .map_err(err)?;
    fd.sync_all().map_err(err)
}

pub(super) fn publish(
    dir: &Path,
    name: &str,
    write_and_check: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let pending = dir.join(".publishing");
    mkdir(&pending)?;
    write_and_check(&pending)?;
    sync(&pending)?;
    rename(dir, ".publishing", name)
}

pub(super) fn external(dir: &Path, name: &str, raw: &[u8]) -> Result<()> {
    let p = dir.join(".receiving");
    store(&p, raw)?;
    if read(&p, MIB)? != raw {
        return Err("receipt read-back".into());
    }
    rename(dir, ".receiving", name)?;
    if read(&dir.join(name), MIB)? != raw {
        return Err("receipt changed".into());
    }
    Ok(())
}
