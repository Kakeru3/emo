//! Local Linux reference diagnostic, goal-review-load 1.
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{fs::File, io::Write, time::Instant};

mod archive;
mod controls;
mod ledger;
mod monitor;
mod plan;
mod process;
mod report;
#[cfg(test)]
mod tests;
mod timing;
mod verbal;

type Result<T> = language_worker::Result<T>;

const SECOND: u64 = 1_000_000_000;
const STEP: u64 = SECOND / 10;
const STEPS: u64 = 600;

fn require(condition: bool, why: &'static str) -> Result<()> {
    if !condition {
        return Err(why.into());
    }
    Ok(())
}
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b).ok_or_else(|| "overflow".into())
}
fn sub(a: u64, b: u64) -> Result<u64> {
    a.checked_sub(b)
        .ok_or_else(|| "time or counter regression".into())
}
fn mul(a: u64, b: u64) -> Result<u64> {
    a.checked_mul(b).ok_or_else(|| "overflow".into())
}
fn ns(base: Instant, at: Instant) -> Result<u64> {
    Ok(at
        .checked_duration_since(base)
        .ok_or("clock regression")?
        .as_nanos()
        .try_into()?)
}
fn now(base: Instant) -> Result<u64> {
    ns(base, Instant::now())
}

fn bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(value)?)
}
fn decode<T: Serialize + DeserializeOwned>(raw: &[u8]) -> Result<T> {
    let value: T = serde_json::from_slice(raw)?;
    require(
        bytes(&value)? == raw,
        "noncanonical or duplicate journal field",
    )?;
    Ok(value)
}
fn line<T: Serialize>(file: &mut File, entry: &T) -> Result<()> {
    let mut buffer = bytes(entry)?;
    buffer.push(b'\n');
    file.write_all(&buffer)?;
    Ok(())
}
fn lines<T: Serialize + DeserializeOwned>(raw: &[u8]) -> Result<Vec<T>> {
    if raw.is_empty() {
        return Ok(vec![]);
    }
    raw.strip_suffix(b"\n")
        .ok_or("torn journal")?
        .split(|&c| c == b'\n')
        .map(decode)
        .collect()
}

fn run(args: &[String]) -> Result<Value> {
    match args {
        [op] if op == "preflight" => controls::preflight(),
        [
            op,
            dir,
            trial,
            commit,
            decoder,
            model,
            seconds,
            capacity,
            cumulative,
        ] if op == "prepare" => ledger::prepare(
            dir,
            trial,
            commit,
            decoder,
            model,
            ledger::Limits::new(seconds.parse()?, capacity.parse()?, cumulative.parse()?)?,
        ),
        [op, dir, prepared] if op == "measure" => ledger::measure(dir, prepared),
        [op, dir, prepared, sealed] if op == "verify" => ledger::verify(dir, prepared, sealed),
        _ => Err("see README for preflight | prepare | measure | verify".into()),
    }
}
fn main() -> std::process::ExitCode {
    let result = run(&std::env::args().skip(1).collect::<Vec<_>>());
    let ok = result
        .as_ref()
        .is_ok_and(|report| report.get("ran_to_end") != Some(&Value::Bool(false)));
    let out = json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED","P02":"NOT_RUN","ok":ok,"result":result.unwrap_or_else(|e|json!({"error":e.to_string()}))});
    println!("{out}");
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
