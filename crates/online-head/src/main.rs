use clap::{Parser, Subcommand};
use emo_online_head::{journal, provider, *};
use serde_json::{Value, json};
use std::path::PathBuf;
#[derive(Parser)]
struct Cli {
    dir: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    Init {
        provider: PathBuf,
        fresh_agent: String,
        fresh_branch: String,
        replay_agent: String,
        replay_branch: String,
        heldout_agent: String,
        heldout_branch: String,
        #[arg(default_value_t = 0)]
        start_ms: u64,
    },
    /// Import one verified action or measurement; source history is fixed at genesis.
    Import {
        provider: PathBuf,
        role: Role,
        source_revision: u64,
        time_ms: u64,
    },
    Gap {
        selection: String,
        mask: Mask,
        time_ms: u64,
    },
    Tick {
        time_ms: u64,
    },
    Train {
        time_ms: u64,
        expected_revision: u64,
    },
    /// Explicit reference-branch decision. A failed fixture evaluation always vetoes application.
    Decide {
        candidate: String,
        base: String,
        time_ms: u64,
        expected_revision: u64,
        #[arg(long)]
        allow_research: bool,
    },
    Inspect,
    Verify {
        #[arg(long)]
        provider: Option<PathBuf>,
    },
    Artifact {
        digest: String,
    },
}
fn summary(s: &State, recorded: bool) -> Value {
    json!({"mode":"REFERENCE_ONLY","recorded":recorded,"revision":s.revision,"sim_ms":s.now_ms,
    "ready":s.ready(),"count_or_time_due":s.count_or_time_due(),"training_blocker":s.training_blocker(),
    "new_results":s.fresh.len(),"replay_results":s.replay.len(),"heldout_results":s.heldout.len(),
    "pending_forecasts":s.forecasts.values().filter(|p|p.result.is_none()).count(),
    "active":s.active,"feature_sha256":s.versions[&s.active].feature_sha256,"candidate":s.candidate,
    "evaluation":s.candidate.as_ref().map(|id|&s.candidates[id].evaluation),"last_decision":s.decisions.last()})
}
fn main() -> Result<()> {
    let c = Cli::parse();
    let d = &c.dir;
    let value = match c.cmd {
        Cmd::Init {
            provider,
            fresh_agent,
            fresh_branch,
            replay_agent,
            replay_branch,
            heldout_agent,
            heldout_branch,
            start_ms,
        } => {
            let s = journal::init(
                d,
                Setup {
                    fresh: Scope {
                        agent: fresh_agent,
                        branch: fresh_branch,
                    },
                    replay: Scope {
                        agent: replay_agent,
                        branch: replay_branch,
                    },
                    heldout: Scope {
                        agent: heldout_agent,
                        branch: heldout_branch,
                    },
                },
                start_ms,
                provider::binary_digest(&provider)?,
            )?;
            summary(&s, true)
        }
        Cmd::Inspect => summary(&journal::read(d, None)?, false),
        Cmd::Verify { provider } => {
            let s = journal::read(d, provider.as_deref())?;
            json!({"matches":true,"revision":s.revision,"state_sha256":hash(&s)?,"source_rechecked":provider.is_some()})
        }
        Cmd::Artifact { digest } => {
            let s = journal::read(d, None)?;
            serde_json::to_value(s.versions.get(&digest).ok_or("unknown artifact")?)?
        }
        cmd => {
            let (time, expected) = match &cmd {
                Cmd::Import { time_ms, .. } | Cmd::Gap { time_ms, .. } | Cmd::Tick { time_ms } => {
                    (*time_ms, None)
                }
                Cmd::Train {
                    time_ms,
                    expected_revision,
                }
                | Cmd::Decide {
                    time_ms,
                    expected_revision,
                    ..
                } => (*time_ms, Some(*expected_revision)),
                _ => unreachable!(),
            };
            let (s, recorded) = match cmd {
                Cmd::Import {
                    provider,
                    role,
                    source_revision,
                    ..
                } => journal::import(d, time, role, source_revision, &provider)?,
                Cmd::Tick { .. } => journal::control(d, time, expected, Event::Tick)?,
                Cmd::Gap {
                    selection, mask, ..
                } => journal::control(d, time, expected, Event::Gap { selection, mask })?,
                Cmd::Train { .. } => journal::control(d, time, expected, Event::Train)?,
                Cmd::Decide {
                    candidate,
                    base,
                    allow_research,
                    ..
                } => journal::control(
                    d,
                    time,
                    expected,
                    Event::Decide {
                        candidate,
                        base,
                        allow_research,
                    },
                )?,
                _ => unreachable!(),
            };
            summary(&s, recorded)
        }
    };
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
