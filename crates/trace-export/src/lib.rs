//! Derived, immutable exports of committed PostgreSQL frames. The manifest is the publication point.
mod format;
use anyhow::{Context, Result, bail, ensure};
use parquet::file::writer::SerializedFileWriter;
use postgres::{Client, IsolationLevel, NoTls, config::Host};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, openat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::fd::AsRawFd;
use std::{
    fs::{self, File},
    io::{self, Seek, Write},
    path::Path,
};
pub fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
fn file_sha(f: &mut File) -> Result<String> {
    f.rewind()?;
    let mut hasher = Sha256::new();
    io::copy(f, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}
const MAX_REV: i64 = 9_007_199_254_740_991;
const VERSION: &str = "emo.core-trace.parquet.v1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    format: String,
    schema_sha256: String,
    source_table: String,
    time_basis: String,
    pub agent: String,
    pub branch: String,
    pub first: i64,
    pub last: i64,
    pub chunk_rows: i64,
}
impl Registration {
    pub fn new(
        agent: String,
        branch: String,
        first: i64,
        last: i64,
        chunk_rows: i64,
    ) -> Result<Self> {
        let r = Self {
            format: VERSION.into(),
            schema_sha256: sha(format::SCHEMA.as_bytes()),
            source_table: "emo_store.core_frames".into(),
            time_basis: "reference-run AI logical milliseconds when present".into(),
            agent,
            branch,
            first,
            last,
            chunk_rows,
        };
        r.validate()?;
        Ok(r)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.format == VERSION
                && self.schema_sha256 == sha(format::SCHEMA.as_bytes())
                && self.source_table == "emo_store.core_frames"
                && self.time_basis == "reference-run AI logical milliseconds when present",
            "unrecognized export schema"
        );
        for id in [&self.agent, &self.branch] {
            ensure!(
                (1..=128).contains(&id.len())
                    && id.as_bytes()[0].is_ascii_alphanumeric()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b)),
                "invalid scope identifier"
            );
        }
        ensure!(
            self.first >= 1
                && (self.first..=MAX_REV).contains(&self.last)
                && (1..=100_000).contains(&self.chunk_rows),
            "invalid revision interval or chunk size"
        );
        Ok(())
    }
    fn part_last(&self, first: i64) -> i64 {
        (first + self.chunk_rows - 1).min(self.last)
    }
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub name: String,
    pub first: i64,
    pub last: i64,
    pub rows: i64,
    pub timed_rows: i64,
    pub min_sim_ms: Option<i64>,
    pub max_sim_ms: Option<i64>,
    pub bytes: u64,
    pub sha256: String,
}
impl Part {
    fn new(first: i64, last: i64) -> Self {
        Self {
            name: format!("part-{first:016}-{last:016}.parquet"),
            first,
            last,
            rows: last - first + 1,
            timed_rows: 0,
            min_sim_ms: None,
            max_sim_ms: None,
            bytes: 0,
            sha256: String::new(),
        }
    }
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub registration: Registration,
    pub parts: Vec<Part>,
}
fn json<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(v)?;
    bytes.push(b'\n');
    Ok(bytes)
}
// An unnamed inode cannot become an orphaned staging file after a process exits.
fn staging(dir: &Path) -> Result<File> {
    Ok(File::from(
        openat(
            CWD,
            dir,
            OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .context("create unnamed staging file in output filesystem")?,
    ))
}
fn publish(mut temp: File, path: &Path) -> Result<()> {
    temp.flush()?;
    temp.sync_all()?;
    let source = format!("/proc/self/fd/{}", temp.as_raw_fd());
    match linkat(CWD, source.as_str(), CWD, path, AtFlags::SYMLINK_FOLLOW) {
        Ok(()) => (),
        Err(rustix::io::Errno::EXIST) => {
            ensure!(
                file_sha(&mut temp)? == file_sha(&mut File::open(path)?)?,
                "refusing unlike existing artifact {}",
                path.display()
            );
        }
        Err(e) => return Err(io::Error::from(e).into()),
    }
    File::open(path.parent().context("output directory")?)?.sync_all()?;
    Ok(())
}
fn publish_json<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<()> {
    let mut f = staging(dir)?;
    f.write_all(&json(value)?)?;
    publish(f, &dir.join(name))
}
/// Lifecycle notifications used to exercise process interruption without changing export logic.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    BeforePart,
    AfterPart,
    BeforeManifest,
    AfterManifest,
}
pub fn export(
    url: &str,
    dir: &Path,
    reg: Registration,
    mut notify: impl FnMut(Stage),
) -> Result<String> {
    reg.validate()?;
    let config: url_config::Local = url.parse()?;
    let mut client = config.connect()?;
    let mut tx = client
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let head = tx
        .query_opt(
            "SELECT state_revision FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id=$2",
            &[&reg.agent, &reg.branch],
        )?
        .context("unknown agent/branch")?
        .try_get::<_, i64>(0)?;
    ensure!(head >= reg.last, "requested end exceeds committed head");
    create_output(dir)?;
    publish_json(dir, "registration.json", &reg)?;
    let path = dir.join("manifest.json");
    match fs::read(&path) {
        Ok(bytes) => {
            verify(dir, &sha(&bytes))?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let query = tx.prepare(include_str!("frames.sql"))?;
    let mut parts = Vec::new();
    let mut first = reg.first;
    while first <= reg.last {
        let last = reg.part_last(first);
        let mut part = Part::new(first, last);
        let mut tmp = staging(dir)?;
        let mut writer =
            SerializedFileWriter::new(&mut tmp, format::schema()?, Default::default())?;
        let mut page = first;
        while page <= last {
            let end = (page + 15).min(last);
            let rows = tx.query(&query, &[&reg.agent, &reg.branch, &page, &end])?;
            ensure!(
                rows.len() == usize::try_from(end - page + 1)?,
                "missing revisions in {page}..={end}"
            );
            let mut group = Vec::with_capacity(rows.len());
            for (offset, row) in rows.iter().enumerate() {
                let fields = format::fields(row, &reg, page + i64::try_from(offset)?)?;
                format::observe(&mut part, &fields)?;
                group.push(fields);
            }
            format::write_group(&mut writer, &group)?;
            page = end + 1;
        }
        writer.close()?;
        part.bytes = tmp.metadata()?.len();
        part.sha256 = file_sha(&mut tmp)?;
        notify(Stage::BeforePart);
        publish(tmp, &dir.join(&part.name))?;
        notify(Stage::AfterPart);
        parts.push(part);
        first = last + 1;
    }
    tx.commit()?;
    let manifest = Manifest {
        registration: reg,
        parts,
    };
    let digest = sha(&json(&manifest)?);
    notify(Stage::BeforeManifest);
    publish_json(dir, "manifest.json", &manifest)?;
    notify(Stage::AfterManifest);
    Ok(digest)
}

fn create_output(dir: &Path) -> Result<()> {
    if !dir.as_os_str().is_empty() && !dir.is_dir() {
        let parent = dir.parent().context("invalid output directory")?;
        create_output(parent)?;
        match fs::create_dir(dir) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => (),
            Err(e) => return Err(e.into()),
        }
        File::open(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .sync_all()?;
    }
    Ok(())
}
pub fn verify(dir: &Path, expected: &str) -> Result<Manifest> {
    let raw = fs::read(dir.join("manifest.json"))?;
    ensure!(sha(&raw) == expected, "manifest digest mismatch");
    let manifest: Manifest = serde_json::from_slice(&raw)?;
    let reg = &manifest.registration;
    reg.validate()?;
    ensure!(
        fs::read(dir.join("registration.json"))? == json(reg)?,
        "registration mismatch"
    );
    let mut first = reg.first;
    for part in &manifest.parts {
        ensure!(first <= reg.last, "unexpected extra chunk");
        let last = reg.part_last(first);
        let layout = Part::new(first, last);
        ensure!(
            part.name == layout.name
                && part.first == first
                && part.last == last
                && part.rows == layout.rows,
            "wrong partition layout"
        );
        let mut f =
            File::open(dir.join(&part.name)).with_context(|| format!("open {}", part.name))?;
        ensure!(
            f.metadata()?.len() == part.bytes && file_sha(&mut f)? == part.sha256,
            "chunk bytes mismatch: {}",
            part.name
        );
        f.rewind()?;
        format::check(f, reg, part)?;
        first = last + 1;
    }
    ensure!(first == reg.last + 1, "incomplete manifest");
    Ok(manifest)
}
mod url_config {
    use super::*;
    pub struct Local(postgres::Config);
    impl std::str::FromStr for Local {
        type Err = anyhow::Error;
        fn from_str(s: &str) -> Result<Self> {
            let c: postgres::Config = s
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid database configuration"))?;
            if !c.get_hostaddrs().is_empty()
                || c.get_hosts().is_empty()
                || !c
                    .get_hosts()
                    .iter()
                    .all(|h| matches!(h,Host::Unix(p) if p.is_absolute()))
            {
                bail!("an explicit local PostgreSQL Unix socket directory is required");
            }
            Ok(Self(c))
        }
    }
    impl Local {
        pub fn connect(self) -> Result<Client> {
            self.0.connect(NoTls).context("connect to local PostgreSQL")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_preserves_revision_and_scope_boundaries() {
        let register = |agent: &str, first, last, chunk| {
            Registration::new(agent.into(), "branch".into(), first, last, chunk)
        };
        assert!(register("a", MAX_REV, MAX_REV, 100_000).is_ok());
        for args in [
            ("a", 0, 1, 1),
            ("a", 2, 1, 1),
            ("a", 1, MAX_REV + 1, 1),
            ("a", 1, 1, 0),
            ("a", 1, 1, 100_001),
            ("../x", 1, 1, 1),
        ] {
            assert!(register(args.0, args.1, args.2, args.3).is_err());
        }
    }
}
