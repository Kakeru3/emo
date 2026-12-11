use emo_training_data::{FORMAT, HORIZONS, Kind, Spec, Stream};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const HELP: &str = "emo-training-data generate short|long HISTORY SEED [--ticks N] [--limit N] [--checkpoint NEW_FILE] [--jsonl]\nemo-training-data resume FILE [--limit N] [--checkpoint NEW_FILE] [--jsonl]";
fn number<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("invalid integer: {s}"))
}
/// Publish a complete checkpoint without replacing an existing checkpoint.
fn save(path: &Path, contents: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = fs::File::open(parent).map_err(|e| e.to_string())?;
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(name);
    let mut file = fs::File::create_new(&temp).map_err(|e| e.to_string())?;
    let result = (|| -> io::Result<()> {
        file.write_all(contents)?;
        file.sync_all()?;
        fs::hard_link(&temp, path)
    })();
    let cleanup = fs::remove_file(&temp);
    result
        .and(cleanup)
        .and_then(|()| directory.sync_all())
        .map_err(|e| e.to_string())
}
fn run(args: &[String]) -> Result<(), String> {
    let (mut spec, checkpoint, rest) = match args {
        [cmd, kind, id, seed, rest @ ..] if cmd == "generate" => {
            let k = match kind.as_str() {
                "short" => Kind::Short,
                "long" => Kind::Long,
                _ => return Err(HELP.into()),
            };
            (
                Some(Spec::standard(k, number(id)?, number(seed)?)),
                None,
                rest,
            )
        }
        [cmd, path, rest @ ..] if cmd == "resume" => (None, Some(path), rest),
        _ => return Err(HELP.into()),
    };
    let mut limit = u64::MAX;
    let mut emit = false;
    let mut save_to = None;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--ticks" => {
                spec.as_mut()
                    .ok_or("--ticks is allowed only for generate")?
                    .ticks = number(iter.next().ok_or("missing tick count")?)?
            }
            "--limit" => limit = number(iter.next().ok_or("missing limit")?)?,
            "--checkpoint" => save_to = Some(iter.next().ok_or("missing checkpoint path")?),
            "--jsonl" => emit = true,
            _ => return Err(HELP.into()),
        }
    }
    let mut stream = match (spec, checkpoint) {
        (Some(s), None) => Stream::new(s)?,
        (None, Some(p)) => Stream::restore(&fs::read(p).map_err(|e| e.to_string())?)?,
        _ => unreachable!(),
    };
    let start = stream.consumed();
    let spec = stream.spec();
    let mut digest = Sha256::new();
    let (mut mid, mut slow) = (0u64, 0u64);
    let mut future = [0u64; 5];
    let mut stdout = BufWriter::new(io::stdout().lock());
    let mut line = Vec::new();
    while stream.consumed() - start < limit {
        let Some(row) = stream.next() else { break };
        mid += u64::from(row.mid_update);
        slow += u64::from(row.slow_update);
        for (count, target) in future.iter_mut().zip(&row.future) {
            *count += u64::from(target.observed.is_some());
        }
        line.clear();
        // Metadata identifies the training partition; only the input object enters the model.
        #[derive(serde::Serialize)]
        struct Record<'a> {
            format: &'static str,
            kind: Kind,
            history: u32,
            seed: u64,
            split: emo_training_data::Split,
            row: &'a emo_training_data::Row,
        }
        serde_json::to_writer(
            &mut line,
            &Record {
                format: FORMAT,
                kind: spec.kind,
                history: spec.history,
                seed: spec.dataset_seed,
                split: spec.split(),
                row: &row,
            },
        )
        .map_err(|e| e.to_string())?;
        line.push(b'\n');
        digest.update(&line);
        if emit {
            stdout.write_all(&line).map_err(|e| e.to_string())?;
        }
    }
    stdout.flush().map_err(|e| e.to_string())?;
    if let Some(p) = save_to {
        save(Path::new(p), &stream.checkpoint()?)?;
    }
    let summary = json!({"format":FORMAT,"spec":spec,"split":spec.split(),"family":spec.family(),"start_cursor":start,"end_cursor":stream.consumed(),"fast_updates":stream.consumed()-start,"mid_updates":mid,"slow_updates":slow,"horizon_ticks":HORIZONS,"available_targets":future,"sha256_jsonl":format!("{:x}",digest.finalize())});
    if emit {
        eprintln!("{summary}")
    } else {
        writeln!(stdout, "{summary}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
