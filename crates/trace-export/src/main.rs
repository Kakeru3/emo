use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::{path::PathBuf, time::Instant};
use trace_export::{Registration, export, verify};

#[derive(Parser)]
#[command(about = "Publish or verify a read-only derived Parquet trace of committed Core frames")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Export {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        branch: String,
        #[arg(long, default_value_t = 1)]
        first: i64,
        #[arg(long)]
        last: i64,
        #[arg(long, default_value_t = 600)]
        chunk_rows: i64,
        #[arg(long)]
        out: PathBuf,
    },
    Verify {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        manifest_sha256: String,
    },
}
fn main() -> Result<()> {
    let started = Instant::now();
    let result = match Args::parse().command {
        Command::Export {
            agent,
            branch,
            first,
            last,
            chunk_rows,
            out,
        } => {
            let reg = Registration::new(agent, branch, first, last, chunk_rows)?;
            let url = std::env::var("EMO_DATABASE_URL")
                .context("set EMO_DATABASE_URL to a local socket database")?;
            let hash = export(&url, &out, reg, |_| ())?;
            json!({"manifest_sha256":hash,"rows":last-first+1,"write_ms":started.elapsed().as_millis()})
        }
        Command::Verify {
            out,
            manifest_sha256,
        } => {
            let m = verify(&out, &manifest_sha256)?;
            json!({"manifest_sha256":manifest_sha256,"first":m.registration.first,"last":m.registration.last,"parts":m.parts.len(),"bytes":m.parts.iter().map(|p|p.bytes).sum::<u64>(),"read_ms":started.elapsed().as_millis()})
        }
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
