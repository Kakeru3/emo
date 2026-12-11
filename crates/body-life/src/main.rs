use body_life::{Result, storage::Session};
use clap::{Parser, Subcommand};
use persistence::Scope;
use std::{fs::File, io::Read, path::PathBuf};
#[derive(Parser)]
#[command(about = "Apply observed local body-life receipts or inspect saved reference frames")]
struct Args {
    agent: String,
    branch: String,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Apply { input: PathBuf },
    Inspect { revision: Option<i64> },
    Recover,
}
fn run() -> Result<()> {
    let a = Args::parse();
    let mut session = Session::connect(&std::env::var("EMO_BODY_DATABASE_URL")?)?;
    let s = Scope {
        agent_id: &a.agent,
        branch_id: &a.branch,
    };
    let state = match a.command {
        Command::Apply { input } => {
            let mut raw = Vec::new();
            File::open(input)?.take(1_048_577).read_to_end(&mut raw)?;
            if raw.len() > 1_048_576 {
                return Err("input exceeds 1 MiB".into());
            }
            session.apply(s, &raw)?
        }
        Command::Inspect { revision } => session.inspect(s, revision)?,
        Command::Recover => session.recover(s)?,
    };
    println!("{}", serde_json::to_string_pretty(&state)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
