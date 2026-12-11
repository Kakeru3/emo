use anyhow::{Context, Result, bail, ensure};
use axum::{Router, http::header, routing::get};
use base64::{Engine, engine::general_purpose::STANDARD};
use burn::tensor::Device;
use clap::Parser;
use emo_training_model::{Profile, SavedForward, checkpoint::Manifest};
#[path = "../escape.rs"]
mod html;
#[path = "../latent/render.rs"]
mod render;
use std::{collections::BTreeMap, fs, io, path::Path as FsPath, sync::Arc};

#[derive(Parser)]
#[command(about = "View explicitly pinned full research checkpoints on loopback")]
struct Args {
    #[arg(long, default_value_t = 8752)]
    port: u16,
    #[arg(long, required = true, num_args = 3, value_names = ["LABEL","MANIFEST_SHA256","DIRECTORY"], action = clap::ArgAction::Append)]
    checkpoint: Vec<String>,
}
struct Entry {
    label: String,
    pin: String,
    problem: Option<String>,
    data: Option<Frozen>,
}
struct Frozen {
    manifest: Manifest,
    history: u32,
    groups: [Vec<f32>; 3],
    peak: f32,
    forward_base64: String,
}
type Catalog = Arc<BTreeMap<String, Entry>>;

fn digest(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)
        .trim_start_matches("sha256:")
        .into()
}
fn contents(dir: &FsPath, name: &str) -> Result<Vec<u8>> {
    fs::read(dir.join(name)).with_context(|| format!("Cannot read {name}"))
}
fn load(source: &FsPath, pin: &str) -> Result<Frozen> {
    // Snapshot into private storage before calling the canonical verifier, which
    // opens several files more than once. All HTTP responses use retained bytes.
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let manifest = contents(source, "manifest.json")?;
    ensure!(digest(&manifest) == pin, "Manifest digest mismatch");
    let parsed: Manifest = serde_json::from_slice(&manifest).context("Invalid manifest format")?;
    ensure!(parsed.tick > 0, "No completed training window at tick zero");
    ensure!(
        parsed.profile == Profile::Full,
        "Full 512/1024/512 profile required"
    );
    fs::write(dir.join("manifest.json"), &manifest)?;
    for name in ["model.bpk", "adam.bpk", "forward.json", "stream.json"] {
        fs::copy(source.join(name), dir.join(name))
            .with_context(|| format!("Cannot read {name}"))?;
    }
    Manifest::inference(dir, &Device::flex())
        .map_err(|e| anyhow::anyhow!("Checkpoint verification failed: {e}"))?;
    let bytes = contents(dir, "forward.json")?;
    let groups = serde_json::from_slice::<SavedForward>(&bytes)?.h;
    let peak = groups.iter().flatten().map(|v| v.abs()).fold(0.0, f32::max);
    let stream = emo_training_data::Stream::restore(&contents(dir, "stream.json")?)
        .map_err(anyhow::Error::msg)?;
    Ok(Frozen {
        manifest: parsed,
        history: stream.spec().history,
        groups,
        peak,
        forward_base64: STANDARD.encode(bytes),
    })
}
fn catalog(args: &[String]) -> Result<Catalog> {
    let mut entries = BTreeMap::new();
    let (specs, remainder) = args.as_chunks::<3>();
    ensure!(remainder.is_empty(), "Incomplete checkpoint registration");
    for [label, pin, directory] in specs {
        ensure!(
            !label.is_empty()
                && label.len() <= 64
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "Invalid checkpoint label"
        );
        ensure!(
            pin.len() == 64
                && pin
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "Invalid SHA-256 pin"
        );
        if entries.values().any(|e: &Entry| &e.label == label) {
            bail!("Duplicate checkpoint label {label}");
        }
        let (data, problem) = match load(FsPath::new(directory), pin) {
            Ok(data) => (Some(data), None),
            Err(e) => (None, Some(e.to_string())),
        };
        entries.insert(
            format!("{label}~{pin}"),
            Entry {
                label: label.clone(),
                pin: pin.clone(),
                data,
                problem,
            },
        );
    }
    Ok(Arc::new(entries))
}
#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let app = Router::new()
        .route("/", get(render::page))
        .route(
            "/style.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../style.css"),
                )
            }),
        )
        .route(
            "/latent.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../latent/latent.css"),
                )
            }),
        )
        .with_state(catalog(&args.checkpoint)?);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
    let scope = format!("/desk/{}/", uuid::Uuid::new_v4());
    let app = Router::new().nest(&scope, app);
    println!("http://{}{scope}", listener.local_addr()?);
    io::Write::flush(&mut io::stdout())?;
    axum::serve(listener, app).await?;
    Ok(())
}
