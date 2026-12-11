use crate::Result;
use persistence::Scope;
use postgres::{Client, Config, NoTls, config::Host};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Database {
    pub socket: PathBuf,
    pub port: u16,
    pub name: String,
    pub oid: i64,
}
pub fn connect(url: &str) -> Result<(Client, Database)> {
    let cfg: Config = url.parse()?;
    let [Host::Unix(socket)] = cfg.get_hosts() else {
        return Err("one explicit local Unix socket is required".into());
    };
    let name = cfg
        .get_dbname()
        .ok_or("provide an explicit dedicated database name")?;
    if !socket.is_absolute()
        || !cfg.get_hostaddrs().is_empty()
        || ["postgres", "template0", "template1"].contains(&name)
    {
        return Err("choose a dedicated local database".into());
    }
    let mut client = Client::connect(url, NoTls)?;
    let row = client.query_one(
        "SELECT current_database(), oid::bigint FROM pg_database WHERE datname=current_database()",
        &[],
    )?;
    Ok((
        client,
        Database {
            socket: socket.canonicalize()?,
            port: cfg.get_ports().first().copied().unwrap_or(5432),
            name: row.get(0),
            oid: row.get(1),
        },
    ))
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub version: u32,
    pub mode: String,
    pub source_sha256: String,
    pub reference_base: String,
    pub agent: String,
    pub branch: String,
    pub total_steps: u32,
    pub interval_ms: u64,
    pub database: Database,
}
impl Spec {
    pub fn scope(&self) -> Scope<'_> {
        Scope {
            agent_id: &self.agent,
            branch_id: &self.branch,
        }
    }
    pub fn check(&self) -> Result<()> {
        let valid = |s: &str| {
            (1..=100).contains(&s.len())
                && s.as_bytes()[0].is_ascii_alphanumeric()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        };
        if self.version != 1
            || self.mode != "REFERENCE_ONLY"
            || self.source_sha256 != crate::source_hash()
            || self.reference_base != crate::BASE
            || !valid(&self.agent)
            || !valid(&self.branch)
            || !(1..=128).contains(&self.total_steps)
            || !(50..=60000).contains(&self.interval_ms)
        {
            return Err("invalid or incompatible runner specification".into());
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Life {
    pub run_id: String,
    pub spec: Spec,
}

pub fn directory(path: &Path, create: bool) -> Result<PathBuf> {
    if create && !path.exists() {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err("state directory must be private (0700) and owned by this account".into());
    }
    Ok(path.canonicalize()?)
}
pub fn open_lock(dir: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("owner.lock"))?)
}
pub fn existing_lock(dir: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("owner.lock"))?)
}
pub fn read<T: DeserializeOwned>(p: &Path) -> Result<T> {
    Ok(serde_json::from_reader(File::open(p)?)?)
}
pub fn publish<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<()> {
    let tmp = dir.join(format!(".{}.{}.tmp", name, std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(&tmp)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(tmp, dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn optional<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>> {
    match File::open(dir.join(name)) {
        Ok(f) => Ok(Some(serde_json::from_reader(f)?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub fn lock_scope(db: &mut Client, s: &Spec) -> Result<()> {
    let key = format!("emo.local-runner/{}/{}", s.agent, s.branch);
    let acquired: bool = db
        .query_one(
            "SELECT pg_try_advisory_lock(hashtextextended($1,0))",
            &[&key],
        )?
        .get(0);
    if !acquired {
        return Err("another local runner owns this database scope".into());
    }
    Ok(())
}
pub fn register(db: &mut Client, dir: &Path, s: Spec) -> Result<Life> {
    let mut t = db.transaction()?;
    t.query_one("SELECT pg_advisory_xact_lock(7104383441792422)", &[])?;
    t.batch_execute(
        "CREATE SCHEMA IF NOT EXISTS emo_local_runner;
        CREATE TABLE IF NOT EXISTS emo_local_runner.lives(agent text NOT NULL,branch text NOT NULL,
        run_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),state_dir text NOT NULL UNIQUE,
        spec bytea NOT NULL,PRIMARY KEY(agent,branch));",
    )?;
    let raw = serde_json::to_vec(&s)?;
    let path = dir.to_str().ok_or("state path must be UTF-8")?;
    if let Some(row)=t.query_opt("SELECT run_id::text,state_dir,spec FROM emo_local_runner.lives WHERE agent=$1 AND branch=$2",&[&s.agent,&s.branch])? {
        if row.get::<_,&str>(1)!=path || row.get::<_,&[u8]>(2)!=raw {return Err("this scope is already bound to another state directory or specification".into())}
        let life=Life{run_id:row.get(0),spec:s}; t.commit()?; return Ok(life);
    }
    let exists: bool = t
        .query_one(
            "SELECT to_regclass('emo_store.agent_heads') IS NOT NULL",
            &[],
        )?
        .get(0);
    if exists
        && t.query_opt(
            "SELECT 1 FROM emo_store.agent_heads WHERE agent_id=$1 AND branch_id=$2",
            &[&s.agent, &s.branch],
        )?
        .is_some()
    {
        return Err(
            "choose a fresh scope; existing histories require their original runner binding".into(),
        );
    }
    let row=t.query_one("INSERT INTO emo_local_runner.lives(agent,branch,state_dir,spec) VALUES($1,$2,$3,$4) RETURNING run_id::text",&[&s.agent,&s.branch,&path,&raw])?;
    t.commit()?;
    Ok(Life {
        run_id: row.get(0),
        spec: s,
    })
}
pub fn verify(db: &mut Client, dir: &Path, life: &Life, actual: &Database) -> Result<()> {
    life.spec.check()?;
    if actual != &life.spec.database {
        return Err("database identity differs from the saved life".into());
    }
    let row=db.query_opt("SELECT run_id::text,state_dir,spec FROM emo_local_runner.lives WHERE agent=$1 AND branch=$2",&[&life.spec.agent,&life.spec.branch])?.ok_or("saved life missing from this database")?;
    if row.get::<_, String>(0) != life.run_id
        || Path::new(row.get::<_, &str>(1)) != dir
        || row.get::<_, &[u8]>(2) != serde_json::to_vec(&life.spec)?
    {
        return Err("state directory and durable runner binding differ".into());
    }
    Ok(())
}
