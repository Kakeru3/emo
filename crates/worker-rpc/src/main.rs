use clap::{Args, Parser, Subcommand};
use serde_json::json;
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use worker_rpc::{Result, coordinator, emit, service};
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Args)]
struct ClientArgs {
    #[arg(long)]
    address: SocketAddr,
    #[arg(long)]
    keys: PathBuf,
    #[arg(long)]
    inputs: PathBuf,
    #[arg(long, default_value_t = 8000)]
    timeout_ms: u64,
}
#[derive(Subcommand)]
enum Cmd {
    /// Recheck one synthetic plan at receipt and immediately before forecasting.
    ReviewPlan {
        #[arg(long)]
        source: PathBuf,
        #[arg(long)]
        received: PathBuf,
        #[arg(long)]
        before_use: PathBuf,
    },
    Serve(service::Launch),
    Guarded {
        #[command(flatten)]
        launch: service::Launch,
        #[command(flatten)]
        login: worker_rpc::guard::Login,
    },
    Submit {
        #[command(flatten)]
        client: ClientArgs,
        #[arg(long)]
        blobs: PathBuf,
        #[arg(long, default_value = "coordinator")]
        identity: String,
    },
    Cancel {
        #[command(flatten)]
        client: ClientArgs,
        #[arg(long)]
        generation: u64,
        #[arg(long)]
        request_id: String,
    },
}
async fn run() -> Result<()> {
    let out = match Cli::parse().command {
        Cmd::ReviewPlan {
            source,
            received,
            before_use,
        } => worker_rpc::plan::review_files(&source, &received, &before_use)?,
        Cmd::Serve(launch) => {
            return service::serve(
                launch.listen,
                &launch.keys,
                &launch.inputs,
                &launch.blobs,
                &launch.llama_completion,
                &launch.model,
            )
            .await;
        }
        Cmd::Guarded { launch, login } => return launch.guarded(login, |_| Ok(())).await,
        Cmd::Submit {
            client,
            blobs,
            identity,
        } => {
            coordinator::submit(
                client.address,
                &client.keys,
                &identity,
                &client.inputs,
                &blobs,
                Duration::from_millis(client.timeout_ms),
            )
            .await?
        }
        Cmd::Cancel {
            client,
            generation,
            request_id,
        } => {
            coordinator::cancel(
                client.address,
                &client.keys,
                &client.inputs,
                generation,
                &request_id,
                Duration::from_millis(client.timeout_ms),
            )
            .await?
        }
    };
    println!("{}", serde_json::to_string(&out)?);
    Ok(())
}
#[tokio::main(worker_threads = 2)]
async fn main() {
    if let Err(e) = run().await {
        emit(json!({"event":"rpc_rejected","reason":e.to_string()}));
        std::process::exit(1);
    }
}
