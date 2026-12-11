use emo_training_model::bounded::evaluation::action_branches as study;
use std::{env, path::Path, process::ExitCode};

const USAGE: &str = concat!(
    "usage: bounded-action-branches register NEW_DIR | issue MODEL DIR | ",
    "observe DIR ISSUED_SHA256 | verify MODEL DIR ISSUED_SHA256 OBSERVED_SHA256"
);
fn run() -> Result<String, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, dir] if cmd == "register" => study::register(Path::new(dir)),
        [cmd, model, dir] if cmd == "issue" => study::issue(Path::new(model), Path::new(dir)),
        [cmd, dir, issue] if cmd == "observe" => study::observe(Path::new(dir), issue),
        [cmd, model, dir, issue, observed] if cmd == "verify" => {
            study::verify(Path::new(model), Path::new(dir), issue, observed)
        }
        _ => Err(USAGE.into()),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(hash) => {
            println!("{hash}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
