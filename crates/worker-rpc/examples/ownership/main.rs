//! Live ownership acceptance example. The trusted orchestrator and each guarded
//! worker run as separate processes. All mutation requests are fixture constants.
mod owner;
mod probes;
use clap::{Parser, Subcommand};
use emo_contracts::sha256;
use rustls_pki_types::{CertificateDer, pem::PemObject};
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};
use worker_rpc::{Result, guard::Login, service::Launch};
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    Leaf {
        path: PathBuf,
    },
    Trial {
        dir: PathBuf,
        bin: PathBuf,
        model: PathBuf,
        exe: PathBuf,
    },
    Reopen {
        dir: PathBuf,
    },
    Probe {
        #[command(flatten)]
        launch: Launch,
        #[command(flatten)]
        login: Login,
        #[arg(long)]
        anchored: bool,
        #[arg(long)]
        offset: usize,
    },
}
fn main() -> Result<()> {
    match Cli::parse().action {
        Action::Leaf { path } => {
            println!("{}", sha256(CertificateDer::from_pem_file(path)?.as_ref()))
        }
        Action::Trial {
            dir,
            bin,
            model,
            exe,
        } => owner::trial(&dir, &bin, &model, &exe)?,
        Action::Reopen { dir } => owner::reopen(&dir)?,
        Action::Probe {
            launch,
            login,
            anchored,
            offset,
        } => {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()?
                .block_on(launch.guarded(login, move |db| {
                    for case in probes::cases(anchored, offset)? {
                        let receipt = case.attempt(db)?;
                        println!("{}", json!({"denied":receipt}));
                        io::stdout().flush()?;
                        let mut ack = String::new();
                        io::stdin().read_line(&mut ack)?;
                        if ack.trim() != case.label {
                            return Err("owner did not validate denial".into());
                        }
                    }
                    Ok(())
                }))?;
        }
    }
    Ok(())
}
