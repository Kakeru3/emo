mod db;
mod navigation;
mod reflection;
use navigation::Links;
mod view;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use clap::Parser;
use db::{Kind, PAGE, Source, valid_id};
use futures_util::stream;
use serde::Deserialize;
use std::{
    env,
    fmt::Write as _,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};
use tokio::sync::Semaphore;
use view::{escape, frame_meta, object_view, page};

type Result<T> = std::result::Result<T, Error>;
const MAX_REV: i64 = 9_007_199_254_740_991;

#[derive(Debug)]
enum Error {
    Bad,
    Missing,
    Busy,
    Database(tokio_postgres::Error),
}
impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        Self::Database(e)
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, title, description) = match self {
            Error::Bad => (
                StatusCode::BAD_REQUEST,
                "指定を確認してください",
                "版番号、ID または表示範囲の指定が正しくありません。",
            ),
            Error::Missing => (
                StatusCode::NOT_FOUND,
                "記録が見つかりません",
                "指定した個体・ブランチには該当する記録がありません。",
            ),
            Error::Busy => (
                StatusCode::SERVICE_UNAVAILABLE,
                "接続待ち",
                "同時に閲覧できる接続数の上限です。少し待ってから開いてください。",
            ),
            Error::Database(e) => {
                eprintln!("observer database: {e}");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "記録を読めません",
                    "データベースへの接続と保存スキーマを確認してください。",
                )
            }
        };
        (
            code,
            Html(page(
                None,
                "",
                title,
                &format!("<section><p>{description}</p><a href=\"/\">現在へ戻る</a></section>"),
            )),
        )
            .into_response()
    }
}

#[derive(Parser)]
#[command(about = "個体・ブランチを固定した PostgreSQL 観測画面 (EMO_DATABASE_URL)")]
struct Args {
    #[arg(long)]
    agent: String,
    #[arg(long)]
    branch: String,
    #[arg(long, default_value_t = 8741)]
    port: u16,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Params {
    limit: Option<i64>,
    at: Option<String>,
    before: Option<i64>,
    rev: Option<i64>,
    left: Option<i64>,
    right: Option<i64>,
    after: Option<String>,
    offset: Option<i32>,
}
impl Params {
    fn links(&self) -> Result<Links<'_>> {
        Links::from_query(self.limit, self.at.as_deref())
    }
}
type Parameters = std::result::Result<Query<Params>, QueryRejection>;

fn revision(r: i64) -> Result<i64> {
    if (1..=MAX_REV).contains(&r) {
        Ok(r)
    } else {
        Err(Error::Bad)
    }
}
fn params(p: Parameters) -> Result<Params> {
    Ok(p.map_err(|_| Error::Bad)?.0)
}
fn data_key(kind: &str, id: &str) -> Result<Kind> {
    let kind = Kind::parse(kind)?;
    if matches!(kind, Kind::State) {
        revision(id.parse().map_err(|_| Error::Bad)?)?;
    }
    if !valid_id(id) {
        return Err(Error::Bad);
    }
    Ok(kind)
}

async fn current(State(src): State<Source>, p: Parameters) -> Result<Html<String>> {
    let p = params(p)?;
    let links = p.links()?;
    let reader = src.open().await?;
    if let Some(rev) = reader.latest().await? {
        show(&src, &reader, links.cap().unwrap_or(rev), "", "/", links).await
    } else {
        Ok(Html(page(
            Some(&src),
            "/",
            "現在",
            "<section>この個体・ブランチには確定済みの revision がありません。</section>",
        )))
    }
}

async fn by_revision(State(src): State<Source>, p: Parameters) -> Result<Html<String>> {
    let p = params(p)?;
    let rev = revision(p.rev.ok_or(Error::Bad)?)?;
    let after = p.after.as_deref().unwrap_or("");
    if !after.is_empty() && !valid_id(after) {
        return Err(Error::Bad);
    }
    let links = p.links()?;
    if links.cap().is_some_and(|cap| rev > cap) {
        return Err(Error::Bad);
    }
    show(&src, &src.open().await?, rev, after, "/history", links).await
}

async fn show(
    src: &Source,
    reader: &db::Reader,
    rev: i64,
    after: &str,
    active: &str,
    links: Links<'_>,
) -> Result<Html<String>> {
    let extra = links.query(true);
    let point = links.query(false);
    let f = reader.frame(rev).await?;
    let obj = reader.object(Kind::State, &rev.to_string(), 0).await?;
    let title = format!(
        "{} · revision {rev}",
        if active == "/" && links.cap().is_none() {
            "現在"
        } else {
            "履歴"
        }
    );
    let mut body = String::new();
    body.push_str("<div class=\"pager\">");
    if rev > 1 {
        write!(body,r#"<a href="/revision?rev={}{extra}">← 前の版</a><a href="/compare?left={}&amp;right={rev}{extra}">前の版と比較</a>"#,rev-1,rev-1).unwrap();
    }
    if links.cap().is_none_or(|cap| rev < cap)
        && reader.latest().await?.is_some_and(|head| head > rev)
    {
        write!(
            body,
            r#"<a href="/revision?rev={}{extra}">次の版 →</a>"#,
            rev + 1
        )
        .unwrap();
    }
    write!(
        body,
        "</div><section><h2>保存状態</h2>{}{}</section>",
        frame_meta(&f),
        object_view(Kind::State, &rev.to_string(), &obj, 0, links)
    )
    .unwrap();

    body.push_str("<section><h2>この版に適用した入力</h2>");
    let inputs = reader.inputs(rev).await?;
    if inputs.is_empty() {
        body.push_str("<p>適用入力の記録はありません。</p>");
    } else {
        body.push_str("<div class=\"scroll\"><table><thead><tr><th>入力 ID</th><th>送信元</th><th>送信元の連番</th><th>受領順</th></tr></thead><tbody>");
        for i in inputs {
            write!(body,r#"<tr><td><a href="/data/input/{}{point}">{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>"#,
            escape(&i.id),escape(&i.id),escape(&i.source),i.seq,i.ingest).unwrap();
        }
        body.push_str("</tbody></table></div>");
    }

    body.push_str("</section><section id=\"actions\"><h2>この版で確定した操作</h2><p class=\"caption\">配送状態は照会時点の記録です。</p>");
    let actions = reader.actions(rev, after).await?;
    if actions.is_empty() {
        body.push_str("<p>表示する操作はありません。</p>");
    } else {
        body.push_str("<div class=\"scroll\"><table><thead><tr><th>操作 ID</th><th>配送状態</th><th>確認根拠</th></tr></thead><tbody>");
        for a in actions.iter().take(PAGE) {
            let id = escape(&a.id);
            let (status, link) = if a.confirmed {
                (
                    "確認済み · CONFIRMED",
                    format!(r#"<a href="/data/receipt/{id}{point}">根拠を開く</a>"#),
                )
            } else if a.claimed {
                ("結果不明 · UNKNOWN", "未記録".into())
            } else {
                ("配送待ち · PENDING", "未記録".into())
            };
            write!(body,r#"<tr><td><a href="/data/command/{id}{point}">{id}</a></td><td>{status}</td><td>{link}</td></tr>"#).unwrap();
        }
        body.push_str("</tbody></table></div>");
        if actions.len() > PAGE {
            write!(
                body,
                r#"<p><a href="/revision?rev={rev}&amp;after={}{extra}#actions">次の操作</a></p>"#,
                escape(&actions[PAGE - 1].id)
            )
            .unwrap();
        }
    }
    body.push_str("</section>");
    Ok(Html(view::page_at(
        Some(src),
        active,
        &title,
        &body,
        Some(rev),
        links,
    )))
}

async fn history(State(src): State<Source>, p: Parameters) -> Result<Html<String>> {
    let p = params(p)?;
    let links = p.links()?;
    let extra = links.query(true);
    let fields = links.fields();
    let before = p
        .before
        .map(revision)
        .transpose()?
        .unwrap_or(MAX_REV + 1)
        .min(links.cap().unwrap_or(MAX_REV) + 1);
    let rows = src.open().await?.history(before).await?;
    let mut body = format!(
        r#"<form action="/revision">{fields}<label>版番号を指定<input type="number" name="rev" min="1" required></label><button>版を開く</button></form><section>"#,
    );
    if rows.is_empty() {
        body.push_str("<p>この範囲に確定済みの版はありません。</p>");
    } else {
        body.push_str("<div class=\"scroll\"><table><thead><tr><th>Revision</th><th>コミット ID</th><th>Writer 世代</th><th>サイズ</th></tr></thead><tbody>");
        for f in rows.iter().take(PAGE) {
            write!(body,r#"<tr><td><a href="/revision?rev={0}{extra}">{0}</a></td><td>{1}</td><td>{2}</td><td>{3} B</td></tr>"#,f.revision,escape(&f.commit),f.epoch,f.size).unwrap();
        }
        body.push_str("</tbody></table></div>");
        if rows.len() > PAGE {
            write!(
                body,
                r#"<p><a href="/history?before={}{extra}">さらに古い版</a></p>"#,
                rows[PAGE - 1].revision
            )
            .unwrap();
        }
    }
    body.push_str("</section>");
    Ok(Html(view::page_at(
        Some(&src),
        "/history",
        "時間をたどる",
        &body,
        None,
        links,
    )))
}

async fn compare(State(src): State<Source>, p: Parameters) -> Result<Html<String>> {
    let p = params(p)?;
    let reader = src.open().await?;
    let links = p.links()?;
    let extra = links.query(true);
    let fields = links.fields();
    let head = links.cap().or(reader.latest().await?);
    let left = revision(p.left.unwrap_or_else(|| (head.unwrap_or(1) - 1).max(1)))?;
    let right = revision(p.right.unwrap_or(head.unwrap_or(1)))?;
    if links.cap().is_some_and(|cap| left > cap || right > cap) {
        return Err(Error::Bad);
    }
    let mut body = format!(
        r#"<form action="/compare">{fields}<label>比較元の版<input type="number" name="left" min="1" value="{left}" required></label><label>比較先の版<input type="number" name="right" min="1" value="{right}" required></label><button>比較する</button></form>"#
    );
    if head.is_none() && p.left.is_none() && p.right.is_none() {
        body.push_str("<section>比較できる版がありません。</section>");
    } else {
        let (a, b) = (reader.frame(left).await?, reader.frame(right).await?);
        let change = if a.digest == b.digest {
            "保存した状態の SHA-256 は一致します。"
        } else {
            "保存した状態の SHA-256 が異なります。"
        };
        write!(body, "<p>{change}</p><div class=\"duo\">").unwrap();
        for f in [a, b] {
            let rev = f.revision;
            let obj = reader.object(Kind::State, &rev.to_string(), 0).await?;
            write!(body,r#"<section><h2><a href="/revision?rev={rev}{extra}">Revision {rev}</a></h2>{}{}</section>"#,
                frame_meta(&f),object_view(Kind::State,&rev.to_string(),&obj,0,links)).unwrap();
        }
        body.push_str("</div>");
    }
    Ok(Html(view::page_at(
        Some(&src),
        "/compare",
        "二つの版を比較",
        &body,
        None,
        links,
    )))
}

async fn data(
    State(src): State<Source>,
    Path((kind, id)): Path<(String, String)>,
    p: Parameters,
) -> Result<Html<String>> {
    let kind = data_key(&kind, &id)?;
    let p = params(p)?;
    let links = p.links()?;
    let offset = p.offset.unwrap_or(0);
    if !(0..i32::MAX).contains(&offset) {
        return Err(Error::Bad);
    }
    if matches!(kind, Kind::State)
        && links
            .cap()
            .is_some_and(|cap| id.parse::<i64>().is_ok_and(|rev| rev > cap))
    {
        return Err(Error::Bad);
    }
    let obj = src.open().await?.object(kind, &id, offset).await?;
    if offset > 0 && offset >= obj.size {
        return Err(Error::Bad);
    }
    let revision_link = if matches!(kind, Kind::State) {
        format!(
            r#"<p><a href="/revision?rev={id}{}">この版の履歴を開く</a></p>"#,
            links.query(true)
        )
    } else {
        String::new()
    };
    let content = format!(
        "<section><h2>{}</h2>{revision_link}{}</section>",
        escape(&id),
        object_view(kind, &id, &obj, offset, links)
    );
    Ok(Html(view::page_at(
        Some(&src),
        "/history",
        kind.title(),
        &content,
        None,
        links,
    )))
}

async fn export(
    State(src): State<Source>,
    Path((kind, id)): Path<(String, String)>,
) -> Result<Response> {
    let kind = data_key(&kind, &id)?;
    let reader = src.open().await?;
    let obj = reader.object(kind, &id, 0).await?;
    let size = obj.size;
    let stream = stream::try_unfold(
        (reader, id, 0_i32),
        move |(reader, id, offset)| async move {
            if offset >= size {
                return Ok(None);
            }
            let bytes = reader
                .chunk(kind, &id, offset)
                .await
                .map_err(|e| io::Error::other(format!("{e:?}")))?;
            if bytes.is_empty() {
                return Err(io::Error::other("incomplete export"));
            }
            let end = offset + bytes.len() as i32;
            Ok(Some((Bytes::from(bytes), (reader, id, end))))
        },
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}.bin\"", kind.slug()),
            ),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::ETAG, format!("\"sha256:{}\"", obj.hash)),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if !valid_id(&args.agent) || !valid_id(&args.branch) {
        return Err("agent and branch must be valid storage identifiers".into());
    }
    let mut config: tokio_postgres::Config = env::var("EMO_DATABASE_URL")?.parse()?;
    config.connect_timeout(std::time::Duration::from_secs(5));
    let src = Source {
        agent: args.agent,
        branch: args.branch,
        config,
        connections: Arc::new(Semaphore::new(12)),
    };
    let router = Router::new()
        .route("/", get(current))
        .route("/history", get(history))
        .route("/revision", get(by_revision))
        .route("/compare", get(compare))
        .route("/data/{kind}/{id}", get(data))
        .route("/export/{kind}/{id}", get(export))
        .route(
            "/style.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("style.css"),
                )
            }),
        )
        .merge(reflection::router(&src))
        .fallback(async || Error::Missing)
        .layer(axum::middleware::map_response(async |mut response: Response| {
            let headers = response.headers_mut();
            headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
            headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
            headers.insert(header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'".parse().unwrap());
            response
        }))
        .with_state(src);
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), args.port))
            .await?;
    println!("http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifiers_and_range_are_scoped() {
        for id in ["../a", "' OR true", "<script>", "", "a/b"] {
            assert!(data_key("input", id).is_err());
        }
        for id in ["0", "-1", "9007199254740992", "nan"] {
            assert!(data_key("state", id).is_err());
        }
        assert!(data_key("state", "9007199254740991").is_ok());
        assert!(data_key("receipt", "action:step-1").is_ok());
        assert!(data_key("agent_heads", "alice").is_err());
    }
}
