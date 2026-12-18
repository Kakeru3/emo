use commitments::{Clock, Journal, MAX_INPUT_BYTES};
use std::{
    env,
    error::Error,
    fs,
    io::{self, Read, Write},
    process::ExitCode,
};

fn read_input(input: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (command, rest) = args.split_first().ok_or("expected replay or snapshot")?;
    let (file, options) = rest.split_first().ok_or("expected journal file")?;
    let journal = Journal::restore(&read_input(fs::File::open(file)?)?)?;
    let out = io::stdout();
    let mut out = out.lock();
    match (command.as_str(), options) {
        ("snapshot", []) => out.write_all(&journal.save()?)?,
        ("replay", []) => serde_json::to_writer(&mut out, &journal.at_revision(journal.head())?)?,
        ("replay", [revision]) => {
            serde_json::to_writer(&mut out, &journal.at_revision(revision.parse()?)?)?
        }
        ("replay", [revision, world, ai]) => {
            let view = journal.view(
                revision.parse()?,
                Clock {
                    world_ms: world.parse()?,
                    ai_ms: ai.parse()?,
                },
            )?;
            serde_json::to_writer(&mut out, &view)?;
        }
        _ => {
            return Err(
                "usage: commitments replay FILE [REVISION [WORLD_MS AI_MS]] | snapshot FILE".into(),
            );
        }
    }
    writeln!(out)?;
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[test]
fn over_limit_stream_stops_after_one_sentinel_byte() {
    let mut input = io::repeat(b' ').take(MAX_INPUT_BYTES as u64 + 20);
    let bytes = read_input(&mut input).unwrap();
    assert_eq!(input.limit(), 19);
    assert!(matches!(
        Journal::restore(&bytes),
        Err(commitments::Error::Limit("input bytes"))
    ));
}
