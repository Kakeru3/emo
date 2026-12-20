//! Private write-once evidence and its externally anchored inventory.
use crate::{Result, add, bytes, decode, mul, plan::Stage, require};
use emo_contracts::sha256;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

pub const MIB: u64 = 1 << 20;
pub const FILE_LIMIT: u64 = 32 * MIB;
pub const RECORD_LIMIT: u64 = 128 * MIB;

pub fn private(root: &Path) -> Result<()> {
    let m = fs::symlink_metadata(root)?;
    require(
        root.is_absolute()
            && root.canonicalize()? == root
            && root.to_str().is_some()
            && m.is_dir()
            && m.uid() == fs::metadata("/proc/self")?.uid()
            && m.mode() & 0o777 == 0o700,
        "expected private 0700 directory with canonical absolute path",
    )
}
pub fn directory(root: &Path) -> Result<()> {
    private(root.parent().ok_or("missing parent")?)?;
    fs::DirBuilder::new().mode(0o700).create(root)?;
    private(root)
}
pub fn create(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?)
}
pub fn put(path: &Path, raw: &[u8]) -> Result<String> {
    require(raw.len() as u64 <= FILE_LIMIT, "file exceeds limit")?;
    let mut out = create(path)?;
    out.write_all(raw)?;
    out.sync_all()?;
    Ok(sha256(raw))
}
pub fn read(path: &Path) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    require(
        m.is_file()
            && m.len() <= FILE_LIMIT
            && m.nlink() == 1
            && m.mode() & 0o077 == 0
            && m.uid() == fs::metadata("/proc/self")?.uid(),
        "not a private regular file",
    )?;
    let mut raw = vec![];
    file.take(FILE_LIMIT + 1).read_to_end(&mut raw)?;
    require(raw.len() as u64 == m.len(), "file changed")?;
    Ok(raw)
}

pub fn anchored<T: Serialize + DeserializeOwned>(path: &Path, pin: &str) -> Result<T> {
    let raw = read(path)?;
    require(sha256(&raw) == pin, "external digest mismatch")?;
    decode(&raw)
}

pub fn space(root: &Path, required: u64) -> Result<()> {
    let path = CString::new(root.as_os_str().as_encoded_bytes())?;
    // SAFETY: properly terminated path, caller-owned output. Read only on success.
    let stat = unsafe {
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if libc::statvfs(path.as_ptr(), info.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.assume_init()
    };
    require(
        mul(stat.f_bavail, stat.f_frsize)? >= required,
        "insufficient free space",
    )
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileInfo {
    length: u64,
    digest: String,
}
pub type Inventory = BTreeMap<String, Option<FileInfo>>;

fn walk(root: &Path, dir: &Path, list: &mut Inventory, total: &mut u64) -> Result<()> {
    private(dir)?;
    for entry in fs::read_dir(dir)? {
        let item = entry?;
        let path = item.path();
        let name = path
            .strip_prefix(root)?
            .to_str()
            .ok_or("non-UTF8 path")?
            .to_owned();
        require(list.len() < 256, "too many evidence files")?;
        if item.file_type()?.is_dir() {
            require(name.split('/').count() <= 2, "unexpected directory")?;
            list.insert(name, None);
            walk(root, &path, list, total)?;
        } else {
            require(item.file_type()?.is_file(), "link or non-regular evidence")?;
            let raw = read(&path)?;
            let length = raw.len() as u64;
            *total = add(*total, length)?;
            require(*total <= RECORD_LIMIT, "evidence cap reached")?;
            list.insert(
                name,
                Some(FileInfo {
                    length,
                    digest: sha256(&raw),
                }),
            );
        }
    }
    Ok(())
}

pub fn inventory(root: &Path) -> Result<Inventory> {
    let mut list = BTreeMap::new();
    walk(root, root, &mut list, &mut 0)?;
    Ok(list)
}

pub fn inputs(root: &Path, stages: &[Stage]) -> Result<()> {
    put(&root.join("plan.json"), &bytes(&stages)?)?;
    for job in stages.iter().flat_map(|s| &s.requests) {
        let dir = job.directory(root);
        directory(&dir)?;
        directory(&dir.join("tmp"))?;
        for (name, value) in job.inputs() {
            put(&dir.join(name), value.as_bytes())?;
        }
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

pub fn match_inputs(
    root: &Path,
    stages: &[Stage],
    list: &Inventory,
    stage_count: Option<usize>,
) -> Result<()> {
    require(
        read(&root.join("plan.json"))? == bytes(&stages)?,
        "fixed schedule differs",
    )?;
    let mut expected = BTreeSet::from(["plan.json".to_string(), "prepared.json".to_string()]);
    for job in stages.iter().flat_map(|s| &s.requests) {
        let dir = job.directory(root);
        expected.insert(job.id.clone());
        expected.insert(format!("{}/tmp", job.id));
        for (name, value) in job.inputs() {
            require(
                read(&dir.join(name))? == value.as_bytes(),
                "fixed input differs",
            )?;
            expected.insert(format!("{}/{name}", job.id));
        }
        private(&dir.join("tmp"))?;
    }
    if let Some(count) = stage_count {
        expected.insert("start.json".to_owned());
        for n in 0..count {
            expected.insert(format!("{n}.cycles"));
            expected.insert(format!("{n}.workers"));
            expected.insert(format!("{n}.save"));
            expected.insert(format!("{n}.terminal"));
        }
    }
    require(
        expected.into_iter().eq(list.keys().cloned()),
        "missing, stale or extra evidence",
    )
}
