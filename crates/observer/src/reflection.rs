//! Read two independent timelines: immutable actor revisions and UTC issuance.
use crate::navigation::{Links, utc};
use crate::{
    Error, Result,
    db::{Kind, Reader, Source, valid_id},
    revision,
    view::{escape, page},
};
use axum::{
    Router,
    extract::{Query, State},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};
use emo_contracts::{Contracts, sha256};
use serde::Deserialize;
use serde_json::Value;
use std::{env, fmt::Write, sync::OnceLock};
use tokio_postgres::{Config, IsolationLevel, NoTls, Row};
mod display;
const PAGE: i64 = 12;
const ROLE: &str = include_str!("../../post-reflection/sql/check_session.sql");
const READ_CLOCK: &str =
    r#"SELECT to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#;
const VISIBLE_REVIEWS: &str = r#"agent_id=$1 AND branch_id=$2 AND run_id=$3
    AND revision<=$4 AND review_revision<=$4 AND recorded_at COLLATE "C"<=$5"#;
const VISIBLE_NOTES: &str = r#"SELECT payload::text FROM emo_annotation.my_notes
    WHERE payload#>>'{identity,agent_id}'=$1 AND payload#>>'{identity,branch_id}'=$2
      AND payload#>>'{identity,run_id}'=$3 AND revision<=$4
      AND (payload->>'created_at') COLLATE "C"<=$5
      AND ($6::bigint IS NULL OR revision=$6) AND ($8::text IS NULL OR record_id::text=$8)
    ORDER BY sequence LIMIT 13 OFFSET $7"#;
const RECORD: &str = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/ReflectionOutput";
const NOTE: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/Annotation";
static CONTRACTS: OnceLock<Option<Contracts>> = OnceLock::new();

#[derive(Clone)]
struct Scope {
    core: Source,
    profile: Option<(Config, String)>,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Filters {
    rev: Option<i64>,
    at: Option<String>,
    p: Option<u32>,
    n: Option<u32>,
    job: Option<String>,
    note: Option<String>,
}
pub fn router(core: &Source) -> Router<Source> {
    let profile = (|| {
        let user = env::var("EMO_REFLECTION_READER").ok()?;
        let password = env::var("EMO_REFLECTION_PASSWORD").ok()?;
        let run = env::var("EMO_REFLECTION_RUN").ok()?;
        if password.is_empty() || !valid_id(&user) || !valid_id(&run) {
            return None;
        }
        let mut config = core.config.clone();
        // Preserve the exact database even when the original libpq database default
        // was derived from the original login name.
        let db = config.get_dbname().or(config.get_user())?.to_owned();
        if config.get_hosts().len() != 1 {
            return None;
        }
        config.dbname(&db).user(&user).password(password);
        Some((config, run))
    })();
    Router::new()
        .route("/reflections", get(screen))
        .with_state(Scope {
            core: core.clone(),
            profile,
        })
}
fn unavailable(core: &Source, rev: Option<i64>, links: Links<'_>) -> Html<String> {
    let href = links.query(false);
    Html(crate::view::page_at(
        Some(core),
        "/reflections",
        "振り返りと研究者注釈",
        &format!(
            r#"<section><p>この観測用接続では振り返りと注釈を閲覧できません。</p><a href="/history{href}">個体の履歴を開く</a></section>"#
        ),
        rev,
        links,
    ))
}
async fn screen(State(scope): State<Scope>, Query(f): Query<Filters>) -> Result<Response> {
    if f.note
        .as_deref()
        .is_some_and(|s| uuid::Uuid::try_parse(s).is_err())
        || (f.note.is_some() && (f.job.is_some() || f.n.unwrap_or(0) > 0))
        || f.at.as_deref().is_some_and(|s| !s.is_empty() && !utc(s))
        || f.job.as_deref().is_some_and(|s| {
            s.len() != 64
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err(Error::Bad);
    }
    let core = &scope.core;
    let supplied = match (f.rev, f.at.as_deref().filter(|v| !v.is_empty())) {
        (Some(rev), Some(at)) => Links::from_query(Some(rev), Some(at))?,
        _ => Links::default(),
    };
    let Some((config, run)) = &scope.profile else {
        return Ok(unavailable(core, f.rev, supplied).into_response());
    };
    let source = core.open().await?;
    let rev = match f.rev {
        Some(r) => revision(r)?,
        None => match source.latest().await? {
            Some(r) => r,
            None => {
                return Ok(Html(page(
                    Some(core),
                    "/reflections",
                    "振り返りと研究者注釈",
                    "<section>この範囲に個体の版がありません。</section>",
                ))
                .into_response());
            }
        },
    };
    source.frame(rev).await?;
    let outcome = load(config, run, core, &source, rev, &f).await;
    match outcome {
        Ok(response) => Ok(response),
        Err(Error::Database(_) | Error::Busy) => {
            Ok(unavailable(core, f.rev, supplied).into_response())
        }
        Err(e) => Err(e),
    }
}
async fn load(
    config: &Config,
    run: &str,
    core: &Source,
    source: &Reader,
    rev: i64,
    f: &Filters,
) -> Result<Response> {
    let _permit = core
        .connections
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Busy)?;
    let (mut db, connection) = config.connect(NoTls).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let tx = db
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await?;
    tx.batch_execute("SET LOCAL statement_timeout='5s'").await?;
    if !tx
        .query_one("SELECT system_user IS NOT NULL", &[])
        .await?
        .get::<_, bool>(0)
        || !tx.query_one(ROLE, &[&false]).await?.get::<_, bool>(0)
    {
        return Err(Error::Busy);
    }
    if tx
        .query_one(crate::db::DATABASE_INSTANCE, &[])
        .await?
        .get::<_, String>(0)
        != source.database_instance().await?
    {
        return Err(Error::Busy);
    }
    let at = match f.at.as_deref().filter(|s| !s.is_empty()) {
        Some(v) => v.to_owned(),
        None => tx.query_one(READ_CLOCK, &[]).await?.get(0),
    };
    let links = Links::from_query(Some(rev), Some(&at))?;
    if f.rev.is_none() || f.at.as_deref().is_none_or(str::is_empty) {
        // A bookmark without both bounds resolves to a stable URL. Back, refresh
        // and opening the current detail in another tab keep the original horizon.
        let mut url = format!("/reflections?rev={rev}&at={at}");
        for (key, value) in [("p", f.p), ("n", f.n)] {
            if let Some(value) = value {
                write!(url, "&{key}={value}").unwrap();
            }
        }
        if let Some(job) = &f.job {
            write!(url, "&job={job}").unwrap();
        }
        if let Some(note) = &f.note {
            let id = uuid::Uuid::try_parse(note).map_err(|_| Error::Bad)?;
            write!(url, "&note={id}").unwrap();
        }
        tx.commit().await?;
        return Ok(Redirect::temporary(&url).into_response());
    }
    let linkage = VISIBLE_REVIEWS;
    let p = f.p.unwrap_or(0);
    let n = f.n.unwrap_or(0);
    let mut html = format!(
        r#"<form action="/reflections"><label>個体の版の上限<input name="rev" type="number" min="1" value="{rev}" required></label><label>追記の上限（UTC）<input class="utc-cutoff" name="at" value="{at}" size="29"></label><button>この時点を表示</button> <a href="/reflections">最新の版と追記を表示</a></form><p class="caption">run {} · 元の行為と結果は個体の版でたどれます。振り返りには後日の版、反省と研究者注釈にはそれぞれの記録時刻の上限を適用します。</p>"#,
        escape(run)
    );
    let prefix = format!("/reflections?rev={rev}&amp;at={at}");
    let annotations_for = if let Some(job) = f.job.as_deref() {
        let sql = format!(
            "SELECT revision,review_revision,record_id,message_id,evidence,view_bytes,output_bytes,produced_by::text,recorded_at FROM emo_reflection.history WHERE {linkage} AND job=$6"
        );
        let row = tx
            .query_opt(&sql, &[&core.agent, &core.branch, &run, &rev, &at, &job])
            .await?
            .ok_or(Error::Missing)?;
        write!(
            html,
            r#"<p><a href="{prefix}&amp;p={p}&amp;n={n}">記録の一覧へ</a></p>"#
        )
        .unwrap();
        display::detail(&mut html, core, source, run, job, &row, links).await?;
        Some(row.get::<_, i64>(0))
    } else if f.note.is_some() {
        write!(html, r#"<p><a href="{prefix}">記録の一覧へ</a></p>"#).unwrap();
        None
    } else {
        let sql = format!(
            "SELECT job,revision,review_revision,record_id,recorded_at FROM emo_reflection.history WHERE {linkage} ORDER BY revision,review_revision,job LIMIT 13 OFFSET $6"
        );
        let rows = tx
            .query(
                &sql,
                &[
                    &core.agent,
                    &core.branch,
                    &run,
                    &rev,
                    &at,
                    &(i64::from(p) * PAGE),
                ],
            )
            .await?;
        html.push_str("<section id=\"reviews\"><h2>保存済みの振り返り</h2>");
        if rows.is_empty() {
            html.push_str("<p>この範囲に記録はありません。</p>");
        }
        for row in rows.iter().take(PAGE as usize) {
            let job: &str = row.get(0);
            let source: i64 = row.get(1);
            let later: i64 = row.get(2);
            write!(html,r#"<p><a href="{prefix}&amp;p={p}&amp;job={}">{}</a>　元の版 {source} → 振り返った版 {later}　<time>{}</time></p>"#,escape(job),escape(row.get(3)),escape(row.get(4))).unwrap();
        }
        display::pager(&mut html, &prefix, p, n, true, rows.len() > PAGE as usize);
        html.push_str("</section>");
        None
    };
    if f.job.is_none() && f.note.is_none() {
        let available = tx.query_one("SELECT EXISTS(SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='emo_episode' AND c.relname='observer_history' AND has_schema_privilege(n.oid,'USAGE') AND has_table_privilege(c.oid,'SELECT'))",&[]).await?.get::<_,bool>(0);
        if available {
            let episodes=tx.query("SELECT id,kind,cue,entry,sha256,recall_lineage::text FROM emo_episode.observer_history WHERE agent=$1 AND branch=$2 AND run=$3 AND available<=$4 AND recorded_at COLLATE \"C\"<=$5 ORDER BY ord LIMIT 13 OFFSET $6",&[&core.agent,&core.branch,&run,&rev,&at,&(i64::from(p)*PAGE)]).await?;
            html.push_str("<section id=\"episode-memory\"><h2>本人のエピソード記憶</h2>");
            for row in episodes.iter().take(PAGE as usize) {
                let bytes: Vec<u8> = row.get(3);
                if sha256(&bytes) != format!("sha256:{}", row.get::<_, String>(4)) {
                    return Err(Error::Busy);
                }
                let record = std::str::from_utf8(&bytes).map_err(|_| Error::Busy)?;
                write!(
                    html,
                    r#"<details data-episode-id="{}"><summary>{} · {} · {}</summary><pre>{}</pre>"#,
                    escape(row.get(0)),
                    escape(row.get(1)),
                    escape(row.get(2)),
                    escape(row.get(0)),
                    escape(record)
                )
                .unwrap();
                if let Some(info) = row.get::<_, Option<String>>(5) {
                    let diag: Value = serde_json::from_str(&info).map_err(|_| Error::Busy)?;
                    let label = match diag["status"].as_str() {
                        Some("verified_two_frames") => "元の時点と取込時点を照合済み",
                        Some("legacy_same_frame") => "旧形式（同じ版を参照）",
                        Some("legacy_admission_hash_in_source_field") => {
                            "旧記録の元フレーム欄には取込時点のハッシュが入っています。原本を保持し、照合した両方の参照を下に示します。"
                        }
                        _ => "保存された想起と元フレームの参照が一致しません",
                    };
                    write!(html, "<p>{}</p><pre>{}</pre>", label, escape(&info)).unwrap();
                }
                html.push_str("</details>");
            }
            display::pager(
                &mut html,
                &prefix,
                p,
                n,
                true,
                episodes.len() > PAGE as usize,
            );
            html.push_str("</section>");
        }
    }
    let offset = i64::from(n) * PAGE;
    let notes = tx
        .query(
            VISIBLE_NOTES,
            &[
                &core.agent,
                &core.branch,
                &run,
                &rev,
                &at,
                &annotations_for,
                &offset,
                &f.note,
            ],
        )
        .await?;
    html.push_str("<section id=\"notes\"><h2>研究者が追記した注釈</h2>");
    if f.note.is_some() && notes.is_empty() {
        return Err(Error::Missing);
    }
    if notes.is_empty() {
        html.push_str("<p>この範囲に注釈はありません。</p>");
    }
    for row in notes.iter().take(PAGE as usize) {
        display::note(&mut html, source, &prefix, row.get(0), links).await?;
    }
    let prefix = if let Some(job) = f.job.as_deref() {
        format!("{prefix}&amp;job={job}")
    } else {
        prefix
    };
    display::pager(&mut html, &prefix, p, n, false, notes.len() > PAGE as usize);
    html.push_str("</section>");
    tx.commit().await?;
    Ok(Html(crate::view::page_at(
        Some(core),
        "/reflections",
        "振り返りと研究者注釈",
        &html,
        Some(rev),
        links,
    ))
    .into_response())
}
fn contracts() -> Result<&'static Contracts> {
    CONTRACTS
        .get_or_init(|| Contracts::new().ok())
        .as_ref()
        .ok_or(Error::Busy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utc_filter_preserves_the_order_and_precision_of_database_issuance() {
        for accepted in ["2024-02-29T00:00:00.000000Z", "2026-12-11T15:35:33.590688Z"] {
            assert!(utc(accepted));
        }
        for rejected in [
            "2026-02-29T00:00:00.000000Z",
            "2026-12-11",
            "2026-12-11T15:35:33Z",
            "2026-12-11T15:35:33.590688+00:00",
            "2026-12-11T15:35:33.590688Z?",
        ] {
            assert!(!utc(rejected));
        }
    }
}
