use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use std::{path::PathBuf, time::Instant};
use trace_export::{Codec, Registration, export_with_codec, verify};

#[derive(Clone, Copy, ValueEnum)]
enum CodecChoice {
    Auto,
    Uncompressed,
    #[value(name = "zstd-3")]
    Zstd3,
}

#[derive(Parser)]
#[command(about = "Publish or verify a read-only derived Parquet trace of committed Core frames")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Read one pinned v2 HUD history as local observer JSON.
    HudHistory {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        manifest_sha256: String,
    },
    /// Derive the stored T07w latent trajectory from a pinned v2 Core archive, offline.
    HudLatents {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        manifest_sha256: String,
        #[arg(long)]
        out: PathBuf,
    },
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
        /// Auto resumes the registered codec, defaulting to uncompressed for new output.
        #[arg(long, value_enum, default_value = "auto")]
        codec: CodecChoice,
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
        Command::HudHistory {
            source,
            manifest_sha256,
        } => {
            use std::io::Write;
            let bytes = trace_export::hud_history(&source, &manifest_sha256)?;
            std::io::stdout().lock().write_all(&bytes)?;
            return Ok(());
        }
        Command::HudLatents {
            source,
            manifest_sha256,
            out,
        } => {
            let hash = trace_export::hud_latents(&source, &manifest_sha256, &out, |_| ())?;
            json!({"manifest_sha256":hash, "derive_ms":started.elapsed().as_millis()})
        }
        Command::Export {
            agent,
            branch,
            first,
            last,
            chunk_rows,
            codec,
            out,
        } => {
            let reg = Registration::new(agent, branch, first, last, chunk_rows)?;
            let url = std::env::var("EMO_DATABASE_URL")
                .context("set EMO_DATABASE_URL to a local socket database")?;
            let requested = match codec {
                CodecChoice::Auto => None,
                CodecChoice::Uncompressed => Some(Codec::Uncompressed),
                CodecChoice::Zstd3 => Some(Codec::Zstd3),
            };
            let hash = export_with_codec(&url, &out, reg, requested, |_| ())?;
            json!({"manifest_sha256":hash,"rows":last-first+1,"write_ms":started.elapsed().as_millis()})
        }
        Command::Verify {
            out,
            manifest_sha256,
        } => {
            let m = verify(&out, &manifest_sha256)?;
            json!({"manifest_sha256":manifest_sha256,"codec":m.registration.codec(),"first":m.registration.first,"last":m.registration.last,"parts":m.parts.len(),"bytes":m.parts.iter().map(|p|p.bytes).sum::<u64>(),"read_ms":started.elapsed().as_millis()})
        }
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
