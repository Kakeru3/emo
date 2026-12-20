//! Supervises ordinary, released CLIs. Only setup-check is part of T10f.
//! See REAL_SERIES.md for authority, scope of observations and limits.
#![recursion_limit = "256"]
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

#[path = "real_series/audit.rs"]
mod audit;
#[path = "real_series/db.rs"]
mod db;
#[path = "real_series/inventory.rs"]
mod inventory;
#[path = "real_report/ledger.rs"]
mod ledger;
#[path = "real_series/life.rs"]
mod life;
#[path = "real_series/measure.rs"]
mod measure;
#[path = "real_series/records.rs"]
mod records;
#[path = "real_report/runner.rs"]
mod runner;
#[path = "real_report/sampling.rs"]
mod sampling;
#[path = "real_series/slot.rs"]
mod slot;
#[path = "real_series/source.rs"]
mod source;
#[path = "real_report/system.rs"]
mod system;
#[cfg(test)]
#[path = "real_series/tests.rs"]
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
        (Some("verify"),4)=>verify_copy(arg(1),arg(2),arg(3)),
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
            eprintln!("real-series incomplete: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

// T10f verification accepts only detached, private evidence. The shared
// T10d ledger also accepts original directories for its older profile.
fn verify_copy(dir: &str, p: &str, e: &str) -> Result<()> {
    let root = Path::new(dir);
    root_entries(root)?;
    let plan: inventory::Plan =
        ledger::receipt(&system::read_file(&root.join("plan.json"), MAX_FILE)?, p)?;
    plan.detached(root)?;
    check_copy(root)?;
    ledger::verify(dir, p, e)
}
fn root_entries(root: &Path) -> Result<()> {
    require!(
        system::entries(root)?
            == ["plan.json", "proof", "start.json", "end.json"]
                .map(String::from)
                .into(),
        "expected evidence-only copy"
    );
    Ok(())
}
fn check_copy(root: &Path) -> Result<()> {
    let mut total = 0u64;
    let names = system::entries(&root.join("proof"))?;
    let mut previous = 0;
    let mut pos = 0;
    for p in ["plan.json", "start.json", "end.json"]
        .map(|name| root.join(name))
        .into_iter()
        .chain(names.iter().map(|n| root.join("proof").join(n)))
    {
        let m = p.symlink_metadata()?;
        require!(
            m.is_file()
                && m.mode() & 0o7777 == 0o600
                && m.uid() == system::uid()
                && m.nlink() == 1
                && m.len() <= MAX_FILE,
            "unsafe proof copy"
        );
        if p.parent() != Some(root) {
            total += m.len();
            require!(total < 512 * MIB, "oversize proof");
        }
        if !p.ends_with("plan.json") {
            let record: Value = serde_json::from_slice(&system::read_file(&p, MAX_FILE)?)?;
            limits(&record)?;
            if p.parent() != Some(root) {
                pos += 1;
                previous = proof_order(
                    text(p.strip_prefix(root.join("proof"))?)?,
                    &record,
                    pos,
                    names.len(),
                    previous,
                )?;
            }
        }
    }
    require!(pos >= 3, "missing observations");
    Ok(())
}
fn proof_order(name: &str, v: &Value, pos: usize, total: usize, previous: u64) -> Result<u64> {
    require!(
        (3..=512).contains(&total) && (1..=total).contains(&pos),
        "bad observation count"
    );
    let label = name
        .strip_prefix(&format!("{pos:04}-"))
        .and_then(|t| t.strip_suffix(".json"))
        .ok_or("bad observation sequence")?;
    let valid = match pos {
        1 => label == "spawn",
        p if p == total => label == "cleanup",
        p if p + 1 == total => label == "checked",
        _ => !matches!(label, "" | "checked" | "cleanup"),
    };
    require_keys(v, &["from", "to", "value"])?;
    let first = number(&v["from"]["ns"])?;
    let end = number(&v["to"]["ns"])?;
    require!(
        valid && previous <= first && first <= end,
        "misordered proof or missing terminal record"
    );
    Ok(end)
}
fn limits(v: &Value) -> Result<()> {
    match v {
        Value::Array(a) => {
            for child in a {
                limits(child)?;
            }
        }
        Value::Object(m) => {
            for (k, child) in m {
                match k.as_str() {
                    "utc_ns" if m.contains_key("ns") => {
                        require!(number(child)? > 0, "invalid UTC stamp")
                    }
                    "stdout" | "stderr" => require!(
                        string(child)?.len() as u64 <= 8 * MIB,
                        "oversize child stream"
                    ),
                    _ => limits(child)?,
                }
            }
        }
        _ => {}
    }
    Ok(())
}
