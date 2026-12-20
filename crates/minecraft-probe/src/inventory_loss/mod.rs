//! private.transfer_loss.v1 の試行と原本の検査。
use eyre::{Result, WrapErr, bail, ensure, eyre};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, MetadataExt},
            net::UnixDatagram,
        },
    },
    path::{Path, PathBuf},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "../use_route/machine.rs"]
mod machine;
#[path = "../use_route/unique.rs"]
mod unique;
use machine::{Process, Sockets};
use timing::Owned;
mod actor;
mod audit;
mod bus;
mod database;
mod events;
mod journal;
mod memory;
mod run;
mod stage;
mod timing;
use bus::*;
use events::{GameLog, Observation};
use memory::Intent;

const MAX: u64 = 16 * 1024 * 1024;
const FRAME: usize = 65536;
const MS: u64 = 1_000_000;
const SECONDS: u64 = 1000 * MS;
const ACTOR: &str = "EmoOffer";
const OTHER: &str = "EmoAccept";
const PROFILE: &str = "private.transfer_loss.v1";
const APPLE: &str = "minecraft:apple";
const SERVER: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const BASE_SHA: &str = "8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf";
const NORMALIZED: &str = "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e";

fn now() -> Result<u64> {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    ensure!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) } == 0,
        "CLOCK_MONOTONIC"
    );
    Ok(u64::try_from(
        i128::from(t.tv_sec) * i128::from(SECONDS) + i128::from(t.tv_nsec),
    )?)
}
fn millis() -> Result<u64> {
    Ok(now()? / MS)
}
fn until(t: u64, d: u64) -> Result<u64> {
    t.checked_add(d).ok_or_else(|| eyre!("deadline overflow"))
}
fn wait_until(t: u64) -> Result<()> {
    let d = t.saturating_sub(now()?);
    ensure!(d <= 13 * SECONDS, "deadline");
    sleep(Duration::from_nanos(d));
    Ok(())
}
fn mkdir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    machine::private(dir)
}
fn random() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .replace('-', ""))
}
fn utc() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_micros()
        .try_into()?)
}
fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn digest(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "regular file required");
    let mut digest = Sha256::new();
    let mut b = vec![0; 65536];
    loop {
        let n = file.read(&mut b)?;
        if n == 0 {
            break;
        }
        digest.update(&b[..n]);
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn encode(t: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(t)?)
}
fn decode<T: DeserializeOwned + Serialize>(b: &[u8]) -> Result<T> {
    let t = unique::decode::<T>(b)?;
    ensure!(serde_json::to_vec(&t)? == b, "noncanonical encoding");
    Ok(t)
}
fn save(path: &Path, b: &[u8]) -> Result<()> {
    ensure!(b.len() as u64 <= MAX, "file size");
    let mut f = File::create_new(path)?;
    f.write_all(b)?;
    f.sync_all()?;
    File::open(path.parent().ok_or_else(|| eyre!("no parent"))?)?.sync_all()?;
    Ok(())
}
fn write_new(path: &Path, t: &impl Serialize) -> Result<String> {
    let b = serde_json::to_vec(t)?;
    save(path, &b)?;
    Ok(hash(&b))
}
fn raw(path: &Path) -> Result<Vec<u8>> {
    let m = path.symlink_metadata()?;
    ensure!(
        path.canonicalize()? == path
            && m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.nlink() == 1
            && m.len() <= MAX,
        "invalid original {path:?}"
    );
    let b = fs::read(path)?;
    ensure!(m.len() == b.len() as u64, "truncated original");
    Ok(b)
}
fn read<T: DeserializeOwned + Serialize>(path: &Path) -> Result<T> {
    decode(&raw(path)?)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Mode {
    Synthetic,
    Physical,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Life {
    mode: Mode,
    world: String,
    boot: String,
    branch: String,
    action: String,
    message: String,
    step: String,
    login: [String; 2],
}
impl Life {
    fn new(mode: Mode) -> Result<Self> {
        Ok(Self {
            mode,
            world: random()?,
            boot: random()?,
            branch: random()?,
            action: random()?,
            message: random()?,
            step: random()?,
            login: [random()?, random()?],
        })
    }
    fn ids(&self) -> [&str; 8] {
        [
            &self.world,
            &self.boot,
            &self.branch,
            &self.action,
            &self.message,
            &self.step,
            &self.login[0],
            &self.login[1],
        ]
    }
    fn scope(&self) -> persistence::Scope<'_> {
        persistence::Scope {
            agent_id: ACTOR,
            branch_id: &self.branch,
        }
    }
}

pub fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["_participant"] {
        return bus::child();
    }
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy();
        ensure!(
            !key.contains("DATABASE_URL") && !key.starts_with("PG"),
            "external database settings"
        );
    }
    run::cli(&args)
}

#[cfg(test)]
fn example() -> Result<Admit> {
    let process = Process {
        pid: 42,
        parent: 41,
        start: "2".into(),
        uid: 1,
        namespace: "pid:[2]".into(),
        host: "fixture".into(),
        boot: "boot".into(),
        exe: "self".into(),
    };
    let gateway = Identity {
        process: process.clone(),
        image: (1, 2),
        role: Role::Gateway,
        admin: 1,
        recording: (1, 4),
        supervisor: 2,
        links: BTreeMap::new(),
        nonce: random()?,
        launched: 1,
    };
    Ok(Admit {
        owner: process,
        me: gateway.clone(),
        gateway,
        life: Life::new(Mode::Synthetic)?,
        fresh: false,
        port: None,
        intercept: None,
        postgres_fd: None,
    })
}
