use cycle_encoder::experiment;
use std::{env, path::Path, process::ExitCode};
fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, out] if cmd == "train" => experiment::train(Path::new(out)),
        [cmd, dir, key] if cmd == "replay" => experiment::replay(Path::new(dir), key),
        _ => Err("usage: cycle-encoder train NEW_DIR | replay DIR synthetic|workspace".into()),
    };
    match result {
        Ok(v) => {
            println!("{v}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
