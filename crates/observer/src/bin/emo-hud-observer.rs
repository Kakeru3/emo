use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Bytes,
    extract::{RawQuery, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use clap::Parser;
use std::{io::Write, path::PathBuf, process::Command, sync::Arc};

#[path = "../hud_history/data.rs"]
mod data;
#[path = "../escape.rs"]
mod html;
#[path = "../hud_history/render.rs"]
mod render;
use data::{History, Selection};

#[derive(Parser)]
#[command(about = "View one pinned v2 HUD history on loopback")]
struct Args {
    #[arg(long)]
    source: PathBuf,
    #[arg(long)]
    manifest_sha256: String,
    #[arg(long, default_value_t = 0)]
    port: u16,
}
struct Frozen {
    history: History,
    bytes: Bytes,
}

async fn page(State(view): State<Arc<Frozen>>, RawQuery(q): RawQuery) -> Response {
    match Selection::parse(q.as_deref(), view.history.samples) {
        Some(sel) => Html(render::page(&view.history, sel)).into_response(),
        None => (
            StatusCode::BAD_REQUEST,
            "版・次元・入力の指定を確認してください。",
        )
            .into_response(),
    }
}

async fn download(State(view): State<Arc<Frozen>>, RawQuery(q): RawQuery) -> Response {
    if q.is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"hud-history.json\"",
            ),
        ],
        view.bytes.clone(),
    )
        .into_response()
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let reader = std::env::current_exe()?.with_file_name("trace-export");
    let output = Command::new(reader)
        .args(["hud-history", "--source"])
        .arg(args.source)
        .arg("--manifest-sha256")
        .arg(&args.manifest_sha256)
        .output()
        .context("Build trace-export alongside emo-hud-observer")?;
    ensure!(
        output.status.success(),
        "履歴の検証に失敗しました。{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let history = History::parse(&output.stdout, &args.manifest_sha256)?;
    let app = Router::new()
        .route("/", get(page))
        .route("/history.json", get(download))
        .route(
            "/screen.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../hud_history/screen.css"),
                )
            }),
        )
        .with_state(Arc::new(Frozen {
            history,
            bytes: output.stdout.into(),
        }));
    let scope = format!("/desk/{}/", uuid::Uuid::new_v4());
    let app = Router::new().nest(&scope,app).layer(axum::middleware::map_response(|mut res: Response| async move {
        for (key,value) in [
            (header::CACHE_CONTROL,"no-store"),
            (header::REFERRER_POLICY,"no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS,"nosniff"),
            (header::CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"),
        ] { res.headers_mut().insert(key,header::HeaderValue::from_static(value)); }
        res
    }));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
    println!("http://{}{scope}", listener.local_addr()?);
    std::io::stdout().flush()?;
    axum::serve(listener, app).await?;
    Ok(())
}
