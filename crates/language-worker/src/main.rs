use clap::Parser;
use emo_contracts::Contracts;
use language_worker::{
    Job, Result,
    inference::{Backend, bounded},
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Propose one utterance from a bounded v2 report using local llama.cpp")]
struct Args {
    #[arg(long)]
    task: PathBuf,
    #[arg(long)]
    view: PathBuf,
    #[arg(long)]
    intent: PathBuf,
    #[arg(long)]
    control: PathBuf,
    #[arg(long)]
    llama_completion: PathBuf,
    #[arg(long)]
    model: PathBuf,
}

fn run() -> Result<()> {
    let a = Args::parse();
    let contracts = Contracts::new()?;
    let job = Job::validate(
        &contracts,
        &bounded(&a.task)?,
        &bounded(&a.view)?,
        &bounded(&a.intent)?,
    )?;
    let result = Backend {
        executable: a.llama_completion,
        model: a.model,
        control: a.control,
    }
    .run(&contracts, &job)?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
