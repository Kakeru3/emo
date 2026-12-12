//! Read a single retained T05r episode. No write path or external source files.
mod lifecycle;
mod store;
#[cfg(test)]
mod tests;

use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::{Value, json};
use std::{env, process::ExitCode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn require(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or_else(|| "invalid recall".into())
}

#[derive(Parser)]
#[command(about = "Read one predeath fact from a verified REFERENCE_ONLY recovery")]
struct Query {
    #[arg(long)]
    agent: String,
    #[arg(long)]
    branch: String,
    #[arg(long)]
    revision: u8,
    #[command(subcommand)]
    cue: Cue,
}

#[derive(Subcommand, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Cue {
    Position,
    Slot { index: u8 },
    Item { item_ref: String },
}

fn item_id(s: &str) -> bool {
    // Use the InventorySlot item_ref alphabet. Matching stays byte-exact.
    s.len() <= 128
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

impl Query {
    fn authorize(&self, agent: &str, branch: &str) -> Result<()> {
        require(
            !agent.is_empty()
                && !branch.is_empty()
                && self.agent == agent
                && self.branch == branch
                && matches!(self.revision, 6 | 12)
                && match &self.cue {
                    Cue::Position => true,
                    Cue::Slot { index } => *index < 46,
                    Cue::Item { item_ref } => item_id(item_ref),
                },
        )
    }
}

// Only the retained value and its two references cross the audit boundary.
// Neither current observations nor outbox records are available to the search.
struct Episode {
    retained: Value,
    provenance: Value,
}

impl Episode {
    fn recall(&self, cue: &Cue) -> Result<Value> {
        let slots = self.retained["own_inventory_before_first_death"]
            .as_array()
            .ok_or("inventory")?;
        let answer = match cue {
            Cue::Position => {
                json!({"status":"found","position":self.retained.get("position").ok_or("position")?})
            }
            Cue::Slot { index } => {
                let slot = slots.get(usize::from(*index)).ok_or("slot")?;
                let status = if slot["item_ref"].is_null() {
                    "empty"
                } else {
                    "found"
                };
                json!({"status":status, "slot":slot})
            }
            Cue::Item { item_ref } => {
                require(item_id(item_ref))?;
                let matches: Vec<_> = slots
                    .iter()
                    .filter(|s| s["item_ref"] == item_ref.as_str())
                    .collect();
                let status = if matches.is_empty() {
                    "absent"
                } else {
                    "found"
                };
                json!({"status":status, "slots":matches})
            }
        };
        Ok(
            json!({"version":1, "kind":"scoped_respawn_recall","mode":"REFERENCE_ONLY",
            "cue":cue, "answer":answer, "provenance":self.provenance}),
        )
    }
}

fn run() -> Result<Value> {
    let query = Query::try_parse()?;
    query.authorize(
        &env::var("EMO_RECALL_AGENT")?,
        &env::var("EMO_RECALL_BRANCH")?,
    )?;
    let episode = store::load(&query)?;
    episode.recall(&query.cue)
}

fn main() -> ExitCode {
    match run() {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!("recall unavailable");
            ExitCode::FAILURE
        }
    }
}
