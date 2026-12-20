//! One fresh, supervised Train-only verification. The public procedure
//! has no arguments for injecting a seed, model, origin or teacher.
mod journal;
mod model;
mod oracle;
mod pack;
mod plan;
mod process;
mod storage;
#[cfg(test)]
mod tests;
mod verify;

use crate::resident::cohort::{
    self, Registry, Result, decode, encode, err, hash, sha,
    stream::{Usage, usage},
};
use journal::Journal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
};
use storage::{Clock, Pin, now};

const FORMAT: &str = "emo.c040.cohort.action.v1";
const MIB: u64 = 1 << 20;
const LIMIT: u64 = 1280 * MIB;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Role {
    Supervisor,
    Direct,
    Restore,
}

impl Role {
    fn key(self) -> &'static str {
        match self {
            Self::Supervisor => "supervisor",
            Self::Direct => "direct",
            Self::Restore => "restore",
        }
    }
}

fn arguments() -> Result<Vec<String>> {
    env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "invalid argument".to_owned()))
        .collect()
}

/// Run the fixed verification in a fresh, dedicated cohort-action process.
/// Only the supervisor, after both children are reaped, returns a summary.
pub fn verify_v1() -> Result<Value> {
    if arguments()? != ["verify-v1"] {
        return Err("supervisor arguments".into());
    }
    process::supervise()
}

/// Entrypoint of the dedicated binary. Internal calls additionally require
/// a fresh one-shot dispatch over stdin from the live supervisor.
pub fn cli() -> Result<()> {
    let args = arguments()?;
    let result = match args.as_slice() {
        [arg] if arg == "verify-v1" => verify_v1().and_then(|summary| {
            let mut out = std::io::stdout().lock();
            out.write_all(&encode(&summary)?)
                .and_then(|()| out.write_all(b"\n"))
                .and_then(|()| out.flush())
                .map_err(err)
        }),
        [arg] if arg == "direct" => process::worker(Role::Direct),
        [arg] if arg == "restore" => process::worker(Role::Restore),
        _ => Err("expected verify-v1".into()),
    };
    result.inspect_err(|why| {
        eprintln!("{}", json!({"status":"halt","args":args,"pid":std::process::id(),
            "why":why,"confirmed":usage(),"at":now().ok(),
            "policy":"preserve partial files and first error, count all uncertain work, no restart"}));
    })
}
