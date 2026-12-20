//! Trusted offline verifier. Never print a bundle, child output or source error.
use emo_minecraft_probe::hearing::reference;
use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

fn valid(args: impl Iterator<Item = OsString>) -> bool {
    args.eq([OsString::from("verify")])
}

fn run() -> eyre::Result<()> {
    eyre::ensure!(valid(env::args_os().skip(1)), "arguments");
    let data = reference::verify()?;
    writeln!(io::stdout().lock(), "{data}")?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("hearing-reference verification failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_verify() {
        assert!(valid(["verify"].into_iter().map(Into::into)));
        for args in [vec![], vec!["other"], vec!["verify", "extra"]] {
            assert!(!valid(args.into_iter().map(Into::into)));
        }
    }
}
