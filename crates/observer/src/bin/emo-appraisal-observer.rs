//! Inspect one attested, deterministic local example. No file access after bind.
use anyhow::Result;
use axum::{
    Router,
    extract::{Request, State},
    http::{
        Method, StatusCode,
        header::{self, HeaderValue},
    },
    response::{Html, IntoResponse, Response},
};
use clap::Parser;
use std::{io::Write, path::PathBuf, sync::Arc};

#[path = "../appraisal/archive.rs"]
mod archive;
#[path = "../escape.rs"]
mod html;
#[path = "../appraisal/render.rs"]
mod render;
#[path = "../appraisal/selection.rs"]
mod selection;

#[derive(Parser)]
#[command(about = "合成の対象評価と約束の原記録を照合して開く")]
struct Args {
    #[arg(long)]
    source: PathBuf,
    #[arg(long)]
    source_sha256: String,
    #[arg(long, default_value_t = 0)]
    port: u16,
}

struct Desk {
    archive: archive::Archive,
    host: String,
    prefix: String,
}

impl Desk {
    fn read(&self, req: &Request) -> Response {
        let mut hosts = req.headers().get_all(header::HOST).iter();
        if hosts
            .next()
            .is_none_or(|h| h.as_bytes() != self.host.as_bytes())
            || hosts.next().is_some()
            || req.uri().authority().is_some()
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if req.method() != Method::GET {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let Some(route) = req.uri().path().strip_prefix(&self.prefix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let q = req.uri().query();
        if route.is_empty() {
            return match selection::Page::parse(q) {
                Some(page) => Html(render::page(&self.archive, page)).into_response(),
                None => (
                    StatusCode::BAD_REQUEST,
                    "条件と版、表示する項目を確認してください。",
                )
                    .into_response(),
            };
        }
        if q.is_some() {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if route == "screen.css" {
            return (
                [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                include_str!("../appraisal/screen.css"),
            )
                .into_response();
        }
        if let Some(original) = self.archive.files.iter().find(|file| file.name == route) {
            return (
                [
                    (header::CONTENT_TYPE, "application/json".to_owned()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{}\"", original.name),
                    ),
                ],
                original.bytes.clone(),
            )
                .into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    }
}
async fn serve(State(desk): State<Arc<Desk>>, req: Request) -> Response {
    let mut response = desk.read(&req);
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; form-action 'self'; script-src 'none'; frame-ancestors 'none'; base-uri 'none'",
        ),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    let archive = archive::Archive::load(&args.source, &args.source_sha256)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
    let host = listener.local_addr()?.to_string();
    let prefix = format!("/desk/{}/", uuid::Uuid::new_v4());
    println!("http://{host}{prefix}");
    std::io::stdout().flush()?;
    let app = Router::new().fallback(serve).with_state(Arc::new(Desk {
        archive,
        host,
        prefix,
    }));
    axum::serve(listener, app).await?;
    Ok(())
}
