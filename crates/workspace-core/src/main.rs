use clap::{Parser, Subcommand};
use emo_workspace_core::{Profile, Result, repository::Repository, source::Calibration};
use persistence::Scope;
use std::{fs, path::PathBuf, process::ExitCode};
#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    Calibrate {
        fit_agent: String,
        fit_branch: String,
        fit_revision: u64,
        heldout_agent: String,
        heldout_branch: String,
        heldout_revision: u64,
    },
    Derive(Study),
    Inspect(Study),
    Verify(Study),
    /// Produce a read-only bounded language view of a verified historical commit.
    ReportView(Study),
}
#[derive(clap::Args)]
struct Study {
    agent: String,
    branch: String,
    #[arg(value_enum)]
    profile: Profile,
    revision: u64,
    #[arg(long)]
    calibration: Option<PathBuf>,
}
fn run() -> Result<()> {
    let args = Args::parse();
    let url = std::env::var("EMO_DATABASE_URL")?;
    let mut repo = Repository::connect(&url)?;
    let result = match args.cmd {
        Cmd::Calibrate {
            fit_agent,
            fit_branch,
            fit_revision,
            heldout_agent,
            heldout_branch,
            heldout_revision,
        } => {
            let c = Calibration {
                fit: repo.sample(
                    Scope {
                        agent_id: &fit_agent,
                        branch_id: &fit_branch,
                    },
                    fit_revision,
                )?,
                heldout: repo.sample(
                    Scope {
                        agent_id: &heldout_agent,
                        branch_id: &heldout_branch,
                    },
                    heldout_revision,
                )?,
            };
            c.validate()?;
            serde_json::to_value(c)?
        }
        cmd => {
            let (op, study) = match cmd {
                Cmd::Derive(s) => (0, s),
                Cmd::Inspect(s) => (1, s),
                Cmd::Verify(s) => (2, s),
                Cmd::ReportView(s) => (3, s),
                _ => unreachable!(),
            };
            let scope = Scope {
                agent_id: &study.agent,
                branch_id: &study.branch,
            };
            let cal = study
                .calibration
                .as_ref()
                .map(fs::read)
                .transpose()?
                .map(|b| serde_json::from_slice::<Calibration>(&b))
                .transpose()?;
            match op {
                0 => repo.derive(scope, study.profile, cal, study.revision)?,
                1 => repo.inspect(scope, study.profile, cal, study.revision)?,
                2 => repo.verify(scope, study.profile, cal, study.revision)?,
                _ => repo.report(scope, study.profile, cal, study.revision)?,
            }
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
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
