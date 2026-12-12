use clap::{Parser, Subcommand};
use persistence::Scope;
use reference_run::{Result, Run, StopAfter};
#[derive(Parser)]
#[command(about = "Execute or inspect a local synthetic reference life branch")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Init {
        agent: String,
        branch: String,
        #[arg(long, value_enum)]
        frame_storage: Option<persistence::FrameStorage>,
    },
    /// Opt in to a new research-only life branch with a verified adopted C-055 head.
    ResearchInit {
        agent: String,
        branch: String,
        #[arg(value_enum)]
        scene: reference_run::InitialScene,
    },
    Step {
        agent: String,
        branch: String,
        request: String,
        #[arg(long, value_enum)]
        stop_after: Option<StopAfter>,
    },
    Inspect {
        agent: String,
        branch: String,
        revision: Option<i64>,
    },
    Resume {
        agent: String,
        branch: String,
    },
    Recompute {
        agent: String,
        branch: String,
        revision: i64,
    },
}
fn run() -> Result<()> {
    let command = Args::parse().command;
    let url = std::env::var("EMO_DATABASE_URL")
        .map_err(|_| "set EMO_DATABASE_URL to a dedicated local socket database")?;
    let mut run = Run::connect(&url)?;
    let result = match command {
        Command::Init {
            agent,
            branch,
            frame_storage,
        } => run.init_with_frame_storage(
            Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            frame_storage,
        )?,
        Command::ResearchInit {
            agent,
            branch,
            scene,
        } => run.research_init(
            Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            scene,
        )?,
        Command::Step {
            agent,
            branch,
            request,
            stop_after,
        } => run.step(
            Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            &request,
            stop_after,
        )?,
        Command::Inspect {
            agent,
            branch,
            revision,
        } => run.inspect(
            Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            revision,
        )?,
        Command::Resume { agent, branch } => run.resume(Scope {
            agent_id: &agent,
            branch_id: &branch,
        })?,
        Command::Recompute {
            agent,
            branch,
            revision,
        } => run.recompute(
            Scope {
                agent_id: &agent,
                branch_id: &branch,
            },
            revision,
        )?,
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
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
