use anyhow::{Context, Result, ensure};
use clap::{ArgGroup, Parser};
use decision_witness::{Knowledge, MAX_BYTES, Query};
use std::{fs::File, io::Read, path::PathBuf};
#[derive(Parser)]
#[command(about="Read witnessed participant positions at an immutable decision or receipt prefix",group(ArgGroup::new("knowledge").args(["at","decision"]).required(true)))]
struct Args {
    #[arg(long, requires = "historical_pin")]
    historical_view: Option<PathBuf>,
    #[arg(long, requires = "historical_view")]
    historical_pin: Option<String>,
    #[arg(long)]
    case: PathBuf,
    #[arg(long)]
    sha256: String,
    #[arg(long)]
    agent: String,
    #[arg(long)]
    branch: String,
    /// Native body generation, or the literal 'unrecorded' for v1 historical journals.
    #[arg(long)]
    body: String,
    #[arg(long)]
    proposal: String,
    #[arg(long)]
    at: Option<u64>,
    #[arg(long)]
    decision: Option<u64>,
}
fn read_limited(path: PathBuf) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    ensure!(
        raw.len() <= MAX_BYTES,
        "unassessed_budget: archive exceeds byte limit"
    );
    Ok(raw)
}
fn main() -> Result<()> {
    let a = Args::parse();
    let raw = read_limited(a.case)?;
    let body = if a.body == "unrecorded" {
        None
    } else {
        Some(a.body.parse().context("invalid body generation")?)
    };
    let knowledge = if let Some(n) = a.at {
        Knowledge::At(n)
    } else {
        Knowledge::Decision(a.decision.unwrap())
    };
    let mut output = decision_witness::project(
        &raw,
        &a.sha256,
        Query {
            agent: &a.agent,
            branch: &a.branch,
            body,
            proposal: &a.proposal,
            knowledge,
        },
    )?;
    if let Some(path) = a.historical_view {
        decision_witness::attach_historical(
            &mut output,
            &read_limited(path)?,
            a.historical_pin.as_deref().unwrap(),
        )?;
    }
    println!("{}", serde_json::to_string(&output)?);
    Ok(())
}
