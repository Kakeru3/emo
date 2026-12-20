//! Supervises ordinary, released CLIs. Only setup-check is part of T10d.
//! See REAL_REPORT.md for authority, scope of observations and limits.
use emo_contracts::{Contracts, parse_bounded_json, sha256};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

macro_rules! require {
    ($cond:expr, $why:literal) => {
        if !($cond) {
            return Err(concat!($why, " (", file!(), ":", line!(), ")").into());
        }
    };
}

#[path = "real_report/audit.rs"]
mod audit;
#[path = "real_report/db.rs"]
mod db;
#[path = "real_report/inventory.rs"]
mod inventory;
#[path = "real_report/ledger.rs"]
mod ledger;
#[path = "real_report/life.rs"]
mod life;
#[path = "real_report/measure.rs"]
mod measure;
#[path = "real_report/runner.rs"]
mod runner;
#[path = "real_report/sampling.rs"]
mod sampling;
#[path = "real_report/source.rs"]
mod source;
#[path = "real_report/system.rs"]
mod system;
#[cfg(test)]
#[path = "real_report/tests.rs"]
mod tests;

use db::Snapshot;
use ledger::Trial;
use life::Life;
use runner::{CommandLine, Process, Report};
use system::{Stamp, now};
const SECOND: u64 = 1_000_000_000;
const WINDOW: u64 = 8 * SECOND;
const ADMIN: &str = "report_owner";
const CLAIM: &str = "I estimate that the action changed my energy by minus one.";
const PARTS: [&str; 4] = ["task", "view", "intent", "control"];
const REFERENCE: &str = "emo.workspace-reference.v1";
const MODEL_BYTES: u64 = 491_400_032;
const MIB: u64 = 1 << 20;
const PORT: &str = "56533";
const MAX_FILE: u64 = 64 * MIB;

fn string(v: &Value) -> Result<&str> {
    v.as_str().ok_or("missing string".into())
}
fn number(v: &Value) -> Result<u64> {
    v.as_u64().ok_or("missing unsigned integer".into())
}
fn array(v: &Value) -> Result<&[Value]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or("missing array".into())
}
fn rawhash(bytes: &[u8]) -> String {
    sha256(bytes)[7..].to_owned()
}
fn hash(v: &Value) -> Result<String> {
    Ok(rawhash(&serde_json::to_vec(v)?))
}
fn require_keys(v: &Value, fields: &[&str]) -> Result<()> {
    require!(
        v.as_object().is_some_and(
            |obj| obj.len() == fields.len() && fields.iter().all(|f| obj.contains_key(*f))
        ),
        "unexpected fields"
    );
    Ok(())
}
fn strict<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    let v: T = serde_json::from_slice(bytes)?;
    require!(
        serde_json::to_vec(&v)? == bytes,
        "noncanonical, duplicate or missing JSON field"
    );
    Ok(v)
}
fn text(p: &Path) -> Result<&str> {
    p.to_str().ok_or("non-UTF8 path".into())
}
fn mkdir(p: &Path) -> Result<()> {
    Ok(fs::DirBuilder::new().mode(0o700).create(p)?)
}

fn run() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let arg = |n: usize| args[n].as_str();
    match (args.first().map(String::as_str),args.len()){
        (Some("setup-check"),1)=>ledger::setup(),
        (Some("prepare"),7)=>ledger::prepare(arg(1),arg(2),arg(3),arg(4),arg(5),arg(6)),
        (Some("measure"),3)=>ledger::measure(arg(1),arg(2)),
        (Some("verify"),4)=>ledger::verify(arg(1),arg(2),arg(3)),
        _=>Err("expected setup-check | prepare DIR COMMIT REPO PGBIN DECODER MODEL | measure DIR P | verify DIR P E".into())
    }
}
fn main() -> std::process::ExitCode {
    // SAFETY: single-threaded at program entry. Descendants inherit this mask.
    unsafe {
        libc::umask(0o077);
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("real-report incomplete: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
