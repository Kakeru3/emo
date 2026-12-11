use clap::{Parser, Subcommand};
use emo_contracts::{Contracts, MAX_ENVELOPE_BYTES};
use emo_cycle_intake::{Coordinator, Result, evidence, input};
use serde_json::json;
use std::{env, path::PathBuf};
#[derive(Parser)]
#[command(about = "Authenticate, admit and replay a reference resident's observed events")]
struct Args {
    #[arg(long, global = true)]
    registry: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Generate a new local source signing key and print its public key in hex.
    Keygen {
        private_key: PathBuf,
    },
    /// Validate and sign the original JSON bytes for a registered source.
    Pack {
        private_key: PathBuf,
        record: PathBuf,
        output: PathBuf,
    },
    /// Sign a captured primary observation whose v2 evidence list is empty.
    PackEvidence {
        private_key: PathBuf,
        id: String,
        primary: PathBuf,
        output: PathBuf,
    },
    /// Authenticate and persist original captures before observations cite them.
    RegisterEvidence {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Revalidate and inspect a primary capture, optionally export its original signed bytes.
    Evidence {
        id: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    Init,
    /// Acknowledge each record after durable storage; a partial batch can be retried.
    Deliver {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    Tick {
        cycle: i64,
        #[arg(long)]
        stop_after_seal: bool,
    },
    Resume,
    /// Read the stored admission cuts alongside actual receipt order and application.
    History,
    /// Independently of delivery order, recompute the saved profile and state chain.
    Replay {
        cycle: Option<i64>,
    },
}
fn run() -> Result<()> {
    let a = Args::parse();
    match a.command {
        Command::Keygen { private_key } => {
            println!("{}", input::keygen(&private_key)?);
            return Ok(());
        }
        Command::Pack {
            private_key,
            record,
            output,
        } => return input::pack(&Contracts::new()?, &private_key, &record, &output),
        Command::PackEvidence {
            private_key,
            id,
            primary,
            output,
        } => return evidence::pack(&Contracts::new()?, &private_key, &id, &primary, &output),
        _ => {}
    }
    let path = a
        .registry
        .ok_or("supply the public registration with --registry")?;
    let r = serde_json::from_slice(&input::read_bound(&path, 128 * 1024)?)?;
    let mut c = Coordinator::connect(&env::var("EMO_DATABASE_URL")?, r)?;
    let v = match a.command {
        Command::Init => c.init()?,
        Command::Evidence { id, output } => c.evidence(&id, output.as_deref())?,
        Command::RegisterEvidence { files } => {
            for file in files {
                println!(
                    "{}",
                    c.register_capture(&input::read_bound(&file, evidence::MAX)?)?
                );
            }
            return Ok(());
        }
        Command::Tick {
            cycle,
            stop_after_seal,
        } => c.tick(cycle, stop_after_seal)?,
        Command::History => c.history()?,
        Command::Replay { cycle } => c.replay(cycle)?,
        Command::Resume => c.resume()?,
        Command::Deliver { files } => {
            for file in files {
                let bytes = input::read_bound(&file, MAX_ENVELOPE_BYTES + 64)?;
                println!("{}", c.deliver(&bytes)?);
            }
            return Ok(());
        }
        _ => unreachable!(),
    };
    println!("{}", json!(v));
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
