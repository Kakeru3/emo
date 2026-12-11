#[path = "../annotation/render.rs"]
mod render;

use axum::{
    Form, Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};
use clap::Parser;
use emo_contracts::Contracts;
use serde::Deserialize;
#[path = "../annotation/record.rs"]
mod record;
use record::Annotation;
use std::{env, io, sync::Arc};
use tokio::sync::Semaphore;
use tokio_postgres::{Client, Config, NoTls, error::SqlState};

const SCHEMA: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/Annotation";
const MAX: i64 = 9_007_199_254_740_991;
const PAGE: i64 = 20;
const SELECT_TARGET: &str = "SELECT agent_id,branch_id,run_id,revision,digest,author_id,may_append,commit_id,preview,size,registered_by::text,gen_random_uuid()::text AS form_id FROM emo_annotation.my_targets WHERE ($1::bigint IS NULL OR revision=$1) ORDER BY revision DESC LIMIT 1";

#[derive(Parser)]
#[command(about = "実験者の注釈と訂正履歴 (EMO_ANNOTATION_URL)")]
struct Args {
    #[arg(long, default_value_t = 8742)]
    port: u16,
    /// Enable the submission route for a provisioned writer login.
    #[arg(long)]
    write: bool,
}
struct App {
    config: Config,
    boot: String,
    base: String,
    origin: String,
    contracts: Contracts,
    limit: Semaphore,
    write: bool,
}
type Shared = Arc<App>;
type Result<T> = std::result::Result<T, Problem>;

struct Problem(StatusCode, &'static str);
impl Problem {
    fn bad() -> Self {
        Self(
            StatusCode::BAD_REQUEST,
            "入力と対象フレームを確認してください。",
        )
    }
    fn missing() -> Self {
        Self(
            StatusCode::NOT_FOUND,
            "この範囲に該当する記録はありません。",
        )
    }
}
impl From<tokio_postgres::Error> for Problem {
    fn from(e: tokio_postgres::Error) -> Self {
        match e.code() {
            Some(&SqlState::NO_DATA_FOUND | &SqlState::FOREIGN_KEY_VIOLATION) => Self::missing(),
            Some(&SqlState::UNIQUE_VIOLATION) => Self(
                StatusCode::CONFLICT,
                "同じ送信 ID が別の注釈に使用されています。",
            ),
            Some(c) if c.code().starts_with("22") || c == &SqlState::CHECK_VIOLATION => Self::bad(),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE) => {
                Self(StatusCode::FORBIDDEN, "この接続の権限では追記できません。")
            }
            _ => {
                eprintln!("annotation storage error: {:?}", e.code());
                Self(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "データベースを利用できません。",
                )
            }
        }
    }
}
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}
async fn connect(config: &Config) -> std::result::Result<Client, tokio_postgres::Error> {
    let (db, connection) = config.connect(NoTls).await?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("annotation connection ended: {:?}", e.code());
        }
    });
    db.batch_execute("SET statement_timeout='10s'; SET search_path=pg_catalog")
        .await?;
    Ok(db)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Locate {
    rev: Option<i64>,
    before: Option<i64>,
}
impl App {
    fn permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        self.limit
            .try_acquire()
            .map_err(|_| Problem(StatusCode::SERVICE_UNAVAILABLE, "接続待ちです。"))
    }
    fn validated(&self, raw: String) -> Result<Annotation> {
        let validated = self
            .contracts
            .validate_record(SCHEMA, raw.as_bytes())
            .map_err(|_| {
                Problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "注釈を v2 契約で照合できません。",
                )
            })?;
        serde_json::from_value(validated)
            .map_err(|_| Problem(StatusCode::INTERNAL_SERVER_ERROR, "型を読み取れません。"))
    }
}
async fn show(State(app): State<Shared>, Query(query): Query<Locate>) -> Result<Html<String>> {
    let _permit = app.permit()?;
    if [query.rev, query.before]
        .into_iter()
        .flatten()
        .any(|v| !(1..=MAX).contains(&v))
    {
        return Err(Problem::bad());
    }
    let db = connect(&app.config).await?;
    let target = db
        .query_opt(SELECT_TARGET, &[&query.rev])
        .await?
        .ok_or_else(Problem::missing)?;
    let rev: i64 = target.get("revision");
    let rows = db.query("SELECT sequence,payload::text FROM emo_annotation.my_notes WHERE revision=$1 AND ($2::bigint IS NULL OR sequence<$2) ORDER BY sequence DESC LIMIT $3",&[&rev,&query.before,&(PAGE+1)]).await?;
    let mut notes = Vec::new();
    for row in rows.iter().take(PAGE as usize) {
        notes.push(app.validated(row.get(1))?);
    }
    let next = (rows.len() > PAGE as usize).then(|| rows[PAGE as usize - 1].get::<_, i64>(0));
    Ok(Html(render::page(&app, &target, &notes, next)))
}

async fn payload(State(app): State<Shared>, Path(id): Path<String>) -> Result<Json<Annotation>> {
    let _permit = app.permit()?;
    let db = connect(&app.config).await?;
    let row = db
        .query_opt(
            "SELECT payload::text FROM emo_annotation.my_notes WHERE record_id=$1::text::uuid",
            &[&id],
        )
        .await?
        .ok_or_else(Problem::missing)?;
    Ok(Json(app.validated(row.get(0))?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    agent: String,
    branch: String,
    run: String,
    revision: i64,
    digest: String,
    id: String,
    label: String,
    explanation: String,
    confidence: String,
    supersedes: String,
}
async fn submit(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(f): Form<Submission>,
) -> Result<Redirect> {
    if headers.get(header::ORIGIN).and_then(|s| s.to_str().ok()) != Some(&app.origin) {
        return Err(Problem(
            StatusCode::FORBIDDEN,
            "画面を開いた接続から送信してください。",
        ));
    }
    let _permit = app.permit()?;
    let conf = (!f.confidence.is_empty()).then_some(&f.confidence);
    if f.label.trim().is_empty()
        || f.label.chars().count() > 4096
        || f.explanation.chars().count() > 16384
        || conf.is_some_and(|s| s.len() > 64 || !decimal_confidence(s))
    {
        return Err(Problem::bad());
    }
    let mut db = connect(&app.config).await?;
    let tx = db.transaction().await?;
    let previous = (!f.supersedes.is_empty()).then_some(&f.supersedes);
    let row=tx.query_one("SELECT emo_annotation.append($1,$2,$3,$4,$5,$6::text::uuid,$7::text::uuid,$8,$9,$10::text::numeric,$11::text::uuid)::text",
       &[&f.agent,&f.branch,&f.run,&f.revision,&f.digest,&f.id,&app.boot,&f.label,&f.explanation,&conf,&previous]).await?;
    app.validated(row.get(0))?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("{}?rev={}", app.base, f.revision)))
}
// Decimal fraction without binary rounding, exponent expansion or exceptional values.
// The HTML form accepts either 0/1 or up to 62 fractional digits.
fn decimal_confidence(s: &str) -> bool {
    match s.split_once('.') {
        None => matches!(s, "0" | "1"),
        Some((whole, frac)) => {
            !frac.is_empty()
                && frac.len() <= 62
                && match whole {
                    "0" => frac.bytes().all(|b| b.is_ascii_digit()),
                    "1" => frac.bytes().all(|b| b == b'0'),
                    _ => false,
                }
        }
    }
}

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let mut config: Config = env::var("EMO_ANNOTATION_URL")?.parse()?;
    config.connect_timeout(std::time::Duration::from_secs(5));
    let db = connect(&config).await?;
    // Reject owner/admin and misprovisioned logins before serving even a read route.
    let unsafe_login: bool = db
        .query_one(include_str!("../../annotation/check_login.sql"), &[])
        .await?
        .get(0);
    if unsafe_login {
        return Err(
            io::Error::other("provision a restricted annotation-only database login").into(),
        );
    }
    let scope = db
        .query_opt(SELECT_TARGET, &[&None::<i64>])
        .await?
        .ok_or("no registered target for this login")?;
    let may_append: bool = scope.get("may_append");
    let can_execute:bool=db.query_one("SELECT has_function_privilege(current_user,'emo_annotation.append(text,text,text,bigint,text,uuid,uuid,text,text,numeric,uuid)','EXECUTE')",&[]).await?.get(0);
    if may_append != can_execute || (args.write && !may_append) {
        return Err("inconsistent annotation role grants or writer mode unavailable".into());
    }
    let ids = db
        .query_one(
            "SELECT gen_random_uuid()::text,gen_random_uuid()::text",
            &[],
        )
        .await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", args.port)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let base = format!("/desk/{}", ids.get::<_, String>(0));
    let app = Arc::new(App {
        config,
        boot: ids.get(1),
        base: base.clone(),
        origin: origin.clone(),
        contracts: Contracts::new()?,
        limit: Semaphore::new(8),
        write: args.write,
    });
    let desk = if args.write {
        get(show).post(submit)
    } else {
        get(show)
    };
    let router=Router::new().route(&base,desk)
        .route(&format!("{base}/records/{{id}}"),get(payload))
        .route("/style.css",get(async || { ([(header::CONTENT_TYPE,"text/css; charset=utf-8")],concat!(include_str!("../style.css"),include_str!("../annotation/style.css"))) }))
        .layer(DefaultBodyLimit::max(384*1024))
        .layer(axum::middleware::map_response(async |mut r:Response<Body>|{
            let h=r.headers_mut();h.insert(header::CACHE_CONTROL,"no-store".parse().unwrap());
            h.insert(header::REFERRER_POLICY,"same-origin".parse().unwrap());
            h.insert(header::X_CONTENT_TYPE_OPTIONS,"nosniff".parse().unwrap());
            h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'none'; style-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'".parse().unwrap()); r
        })).with_state(app);
    println!("{origin}{base}");
    axum::serve(listener, router).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::decimal_confidence;
    #[test]
    fn confidence_preserves_decimal_bounds() {
        for x in ["0", "1", "1.00", "0.9999999999999999999999"] {
            assert!(decimal_confidence(x));
        }
        for x in [
            "1.0000000000000000001",
            "-0.1",
            ".",
            "",
            "NaN",
            "1e100",
            " 1",
        ] {
            assert!(!decimal_confidence(x));
        }
    }
}
