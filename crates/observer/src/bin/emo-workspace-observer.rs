//! Local, immutable administrator view of a single workspace-observer 1 archive.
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

#[path = "../workspace_history/archive.rs"]
mod archive;
#[path = "../workspace_history/derived.rs"]
mod derived;
#[path = "../escape.rs"]
mod html;
#[path = "../workspace_history/origins.rs"]
mod origins;
#[path = "../workspace_history/selection.rs"]
mod selection;
#[path = "../workspace_history/view.rs"]
mod view;

#[derive(Parser)]
#[command(about = "合成生活史の Workspace を検証し、ローカルの管理者画面を開く")]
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

fn route<'a>(host: &str, prefix: &str, req: &'a Request) -> Result<&'a str, StatusCode> {
    let mut hosts = req.headers().get_all(header::HOST).iter();
    if hosts.next().is_none_or(|h| h.as_bytes() != host.as_bytes())
        || hosts.next().is_some()
        || req.uri().authority().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if req.method() != Method::GET {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let path = req
        .uri()
        .path()
        .strip_prefix(prefix)
        .ok_or(StatusCode::NOT_FOUND)?;
    if !path.is_empty() && req.uri().query().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(path)
}

impl Desk {
    fn read(&self, req: &Request) -> Result<Response, StatusCode> {
        let path = route(&self.host, &self.prefix, req)?;
        if path.is_empty() {
            let page = selection::Page::parse(req.uri().query(), self.archive.through)
                .ok_or(StatusCode::BAD_REQUEST)?;
            let body = view::render(&self.archive, page).ok_or(StatusCode::BAD_REQUEST)?;
            return Ok(Html(body).into_response());
        }
        if path == "screen.css" {
            return Ok((
                [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                include_str!("../workspace_history/screen.css"),
            )
                .into_response());
        }
        let original = self.archive.files.get(path).ok_or(StatusCode::NOT_FOUND)?;
        Ok((
            [
                (header::CONTENT_TYPE, "application/json".to_owned()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{}\"", original.name),
                ),
            ],
            original.bytes.clone(),
        )
            .into_response())
    }
}

async fn serve(State(desk): State<Arc<Desk>>, req: Request) -> Response {
    let mut response = desk.read(&req).unwrap_or_else(|code| {
        (code, "版・条件・検索語と管理用 URL を確認してください。").into_response()
    });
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
    let desk = Arc::new(Desk {
        archive,
        host,
        prefix,
    });
    axum::serve(listener, Router::new().fallback(serve).with_state(desk)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    fn check(path: &str, method: Method, hosts: &[&str]) -> bool {
        let mut b = axum::http::Request::builder().method(method).uri(path);
        for h in hosts {
            b = b.header(header::HOST, *h);
        }
        route(
            "127.0.0.1:10",
            "/desk/live/",
            &b.body(Body::empty()).unwrap(),
        )
        .is_ok()
    }
    #[test]
    fn all_routes_require_one_exact_host_and_a_fresh_prefix() {
        let host = "127.0.0.1:10";
        for tail in ["", "screen.css", "target-1-state.json", "session.json"] {
            let path = format!("/desk/live/{tail}");
            assert!(check(&path, Method::GET, &[host]));
            for bad in [&[][..], &[host, host], &["localhost:10"], &["127.0.0.1"]] {
                assert!(!check(&path, Method::GET, bad));
            }
            assert!(!check(&path.replace("live", "old"), Method::GET, &[host]));
            assert!(!check(
                &format!("http://{host}{path}"),
                Method::GET,
                &[host]
            ));
            for verb in [Method::POST, Method::HEAD, Method::PUT] {
                assert!(!check(&path, verb, &[host]));
            }
            if !tail.is_empty() {
                assert!(!check(&format!("{path}?x=1"), Method::GET, &[host]));
            }
        }
    }
}
