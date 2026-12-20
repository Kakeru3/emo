use super::*;
use crate::resident::cohort::stream::usage;
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Plan(Identity),
    Start(PathBuf, PathBuf, Identity, String),
    Existing(PathBuf, PathBuf, String, Operation),
    Verify(Mode),
}
fn step(s: &str) -> Result<Step> {
    STEPS
        .into_iter()
        .find(|x| s == x.key())
        .ok_or_else(|| "unknown step".into())
}
fn identity(m: &str, s: &str, run: &str) -> Result<Identity> {
    let mode = match m {
        "check" => Mode::Check,
        "full" => Mode::Full,
        _ => return Err("unknown mode".into()),
    };
    let series = match s {
        "A" => Series::A,
        "B" => Series::B,
        _ => return Err("unknown series".into()),
    };
    Identity::new(mode, series, run)
}
fn checked(s: &str) -> Result<String> {
    protocol::digest(s)?;
    Ok(s.into())
}

fn parse(args: &[&str]) -> Result<Command> {
    match args {
        ["plan", m, s, run] => Ok(Command::Plan(identity(m, s, run)?)),
        ["start", r, o, m, s, run, pin] => Ok(Command::Start(
            PathBuf::from(r),
            PathBuf::from(o),
            identity(m, s, run)?,
            checked(pin)?,
        )),
        ["advance", r, o, pin, t] => Ok(Command::Existing(
            PathBuf::from(r),
            PathBuf::from(o),
            checked(pin)?,
            Operation::Advance(step(t)?),
        )),
        ["inspect", r, o, pin] => Ok(Command::Existing(
            PathBuf::from(r),
            PathBuf::from(o),
            checked(pin)?,
            Operation::Inspect,
        )),
        ["replay", r, o, pin, t] if *t != "fast1" => Ok(Command::Existing(
            PathBuf::from(r),
            PathBuf::from(o),
            checked(pin)?,
            Operation::Replay(step(t)?),
        )),
        ["verify-v1"] => Ok(Command::Verify(Mode::Check)),
        ["full-v1"] => Ok(Command::Verify(Mode::Full)),
        _ => Err("expected exact arguments from cohort-stages-v1.md".into()),
    }
}

pub(super) fn deliver(output: &Output) -> Result<()> {
    if !TRACK.get() {
        return Ok(());
    }
    write_reply(output, io::stdout().lock())
}

pub(super) fn write_reply(output: &Output, mut out: impl Write) -> Result<()> {
    for bytes in std::iter::once(output.header()).chain(output.samples().map(|(_, b)| b)) {
        out.write_all(bytes)
            .and_then(|()| out.write_all(b"\n"))
            .map_err(err)?;
    }
    out.flush().map_err(err)
}

fn execute() -> Result<()> {
    TRACK.set(true);
    let args = env::args_os()
        .skip(1)
        .map(|s| {
            s.into_string()
                .map_err(|_| "UTF-8 arguments required".to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    // Stateful CLI calls deliver under both writer locks, before announcing
    // completion. Only the plan has no durable state or reservation.
    match parse(&args)? {
        Command::Plan(id) => return deliver(&plan(id.mode, id.series, &id.run)?),
        Command::Start(r, o, id, pin) => start(&r, &o, id.mode, id.series, &id.run, &pin)?,
        Command::Existing(r, o, pin, op) => match op {
            Operation::Advance(t) => advance(&r, &o, &pin, t)?,
            Operation::Inspect => inspect(&r, &o, &pin)?,
            Operation::Replay(t) => replay(&r, &o, &pin, t)?,
            _ => return Err("invalid operation".into()),
        },
        Command::Verify(mode) => return supervisor::run(mode),
    };
    Ok(())
}
pub(super) fn main() -> Result<()> {
    let result = execute();
    TRACK.set(false);
    result.inspect_err(|_|{
        eprintln!("{}",serde_json::json!({"pid":std::process::id(),"confirmed_counts":usage(),"status":"discard process, preserve possible exposure and do not resume"}));
    })
}

thread_local! {static TRACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };}
/// Keep progress on the CLI evidence stream even if a later segment is interrupted.
pub(super) fn trace<T: Serialize>(record: &T) -> Result<()> {
    if TRACK.get() {
        let mut log = io::stderr().lock();
        log.write_all(&encode(record)?)
            .and_then(|()| log.write_all(b"\n"))
            .and_then(|()| log.flush())
            .map_err(err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_cli_rejects_aliases_extra_values_and_unsupported_series() {
        let id = "abc0123456789abc0123456789abc012";
        let pin = sha(b"external");
        for line in [
            format!("plan check A {id}"),
            format!("start /a /b check B {id} {pin}"),
            format!("advance /a /b {pin} fast1"),
            format!("inspect /a /b {pin}"),
            format!("replay /a /b {pin} slow"),
            "verify-v1".into(),
            "full-v1".into(),
        ] {
            let mut args: Vec<_> = line.split_whitespace().collect();
            parse(&args).unwrap();
            assert!(parse(&args[..args.len() - 1]).is_err());
            args.push("481028");
            assert!(parse(&args).is_err());
        }
        for line in [
            format!("plan check a {id}"),
            format!("plan full B {id}"),
            format!("plan other A {id}"),
            format!("plan check A {id}x"),
            format!("plan check A {}", id.to_uppercase()),
            format!("advance /a /b {pin} f"),
            format!("inspect /a /b {}", pin.to_uppercase()),
            "inspect /a /b latest".into(),
            format!("replay /a /b {pin} fast1"),
            "verify".into(),
            "full".into(),
        ] {
            assert!(parse(&line.split_whitespace().collect::<Vec<_>>()).is_err());
        }
    }
}
