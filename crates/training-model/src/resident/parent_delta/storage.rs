//! Local, single-writer records on a dedicated private filesystem. All expected
//! digests come from the issuer, never from a scan of the recovery directory.
use super::{Result, err, prefix, sha};
use crate::checkpoint;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) const LIMIT: usize = 1 << 20;

fn size(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err("record size".into());
    }
    Ok(())
}

pub(super) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&serde_json::to_value(value).map_err(err)?).map_err(err)?;
    size(&bytes)?;
    Ok(bytes)
}

pub(super) fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    size(bytes)?;
    let record = serde_json::from_slice(bytes).map_err(|e| format!("invalid record {e}"))?;
    if encode(&record)? != bytes {
        return Err("noncanonical record".into());
    }
    Ok(record)
}

pub(super) fn directory(path: &Path) -> Result<()> {
    if !path.symlink_metadata().map_err(err)?.is_dir() {
        return Err("directory required".into());
    }
    Ok(())
}

pub(super) fn entries(dir: &Path, names: &[&str]) -> Result<()> {
    directory(dir)?;
    let expected: BTreeSet<_> = names.iter().map(std::ffi::OsString::from).collect();
    let actual = fs::read_dir(dir)
        .map_err(err)?
        .map(|e| e.map(|entry| entry.file_name()))
        .collect::<std::io::Result<BTreeSet<_>>>()
        .map_err(err)?;
    if actual != expected {
        return Err(format!("unexpected or missing entry in {}", dir.display()));
    }
    Ok(())
}

fn regular(meta: &fs::Metadata) -> Result<()> {
    if !meta.is_file() || meta.nlink() != 1 {
        return Err("regular file without links required".into());
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    directory(path.parent().ok_or("no record parent")?)?;
    let meta = path.symlink_metadata().map_err(err)?;
    regular(&meta)?;
    if !(1..=LIMIT as u64).contains(&meta.len()) {
        return Err("record size".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .map_err(err)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 != meta.len() {
        return Err("record length changed".into());
    }
    Ok(bytes)
}

pub(super) fn load<T: DeserializeOwned + Serialize>(path: &Path) -> Result<T> {
    decode(&read(path)?)
}

fn sync(dir: &Path) -> Result<()> {
    fs::File::open(dir).and_then(|f| f.sync_all()).map_err(err)
}

pub(super) fn create(dir: &Path) -> Result<()> {
    let parent = dir.parent().ok_or("no directory parent")?;
    directory(parent)?;
    fs::create_dir(dir).map_err(err)?;
    sync(parent)
}

pub(super) fn store(path: &Path, bytes: &[u8]) -> Result<()> {
    size(bytes)?;
    let parent = path.parent().ok_or("no record parent")?;
    directory(parent)?;
    let mut file = fs::File::create_new(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "record exists".to_owned(),
        _ => err(e),
    })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(err)?;
    sync(parent)?;
    if read(path)? != bytes {
        return Err("record not retained".into());
    }
    Ok(())
}

pub(super) fn save<T: Serialize>(path: &Path, value: &T) -> Result<String> {
    let bytes = encode(value)?;
    let expected = sha(&bytes);
    store(path, &bytes)?;
    Ok(expected)
}

pub(super) type Inventory = BTreeMap<PathBuf, (u64, String)>;

pub(super) fn inventory(root: &Path) -> Result<Inventory> {
    fn walk(root: &Path, dir: &Path, files: &mut Inventory) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(err)? {
            let path = entry.map_err(err)?.path();
            let relative = path.strip_prefix(root).map_err(err)?.to_owned();
            let meta = path.symlink_metadata().map_err(err)?;
            if meta.is_dir() {
                files.insert(relative, (0, "dir".into()));
                walk(root, &path, files)?;
            } else {
                regular(&meta)?;
                files.insert(
                    relative,
                    (meta.len(), prefix(&checkpoint::file_hash(&path)?)?),
                );
            }
        }
        Ok(())
    }
    directory(root)?;
    let mut files = Inventory::new();
    walk(root, root, &mut files)?;
    let len: u64 = files.values().map(|v| v.0).sum();
    if len > 1 << 30 {
        return Err("one GiB trial limit".into());
    }
    eprintln!(
        "trial logical bytes {len}, inventory {}",
        sha(&encode(&files)?)
    );
    Ok(files)
}
