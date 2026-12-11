use super::App;
use super::record::Annotation;
use std::fmt::Write;
use tokio_postgres::Row;

fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(super) fn page(app: &App, target: &Row, notes: &[Annotation], next: Option<i64>) -> String {
    let field = |key: &str| html(target.get::<_, &str>(key));
    let base = &app.base;
    let rev: i64 = target.get("revision");
    let agent = field("agent_id");
    let branch = field("branch_id");
    let run = field("run_id");
    let size: i32 = target.get("size");
    let hash = field("digest");
    let preview: &[u8] = target.get("preview");
    let content = match std::str::from_utf8(preview) {
        Ok(s) => html(s),
        Err(_) => preview
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let author = field("author_id");
    let commit = field("commit_id");
    let curator = field("registered_by");
    let mut out = format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>実験者の注釈 · revision {rev}</title><link rel="stylesheet" href="/style.css"></head><body><header><div class="bar"><strong>個体観測</strong><span class="scope">個体 <b>{agent}</b> ／ ブランチ <b>{branch}</b> ／ Run <b>{run}</b></span></div></header><main><h1>実験者の注釈</h1>
    <form action="{base}"><label>対象 revision<input name="rev" type="number" min="1" value="{rev}" required></label><button>この版を開く</button></form>
    <section><h2>Revision {rev}</h2><dl class="meta"><div><dt>コミット ID</dt><dd>{commit}</dd></div><div><dt>保存サイズ</dt><dd>{size} B</dd></div><div><dt>Run 対応の登録者</dt><dd>{curator}</dd></div></dl><p class="hash">SHA-256 <code>{hash}</code></p><details><summary>保存状態の先頭 {} B を確認</summary><pre>{content}</pre></details></section>"#,
        preview.len()
    );
    if app.write && target.get::<_, bool>("may_append") {
        let id = field("form_id");
        write!(out,r#"<section><h2>解釈を追記</h2><form class="note-entry" method="post" action="{base}">
        <input type="hidden" name="agent" value="{agent}"><input type="hidden" name="branch" value="{branch}"><input type="hidden" name="run" value="{run}"><input type="hidden" name="digest" value="{hash}"><input type="hidden" name="revision" value="{rev}"><input type="hidden" name="id" value="{id}">
        <label>解釈<input name="label" required maxlength="4096"></label><label>説明<textarea name="explanation" maxlength="16384"></textarea></label>
        <label>確信度（任意・0〜1）<input name="confidence" inputmode="decimal" placeholder="0.5"></label>
        <label>訂正する注釈 ID（任意）<input name="supersedes"></label>
        <p>記録者 <strong>{author}</strong>。このフレームを根拠に保存します。</p><button type="submit">注釈を保存</button></form></section>"#).unwrap();
    }
    write!(out, "<section><h2>この版の注釈履歴</h2>").unwrap();
    if notes.is_empty() {
        out.push_str("<p>この範囲の注釈はありません。</p>");
    }
    for n in notes {
        let id = html(&n.record_id);
        write!(out,r#"<article><h3>{}</h3><p>{}</p><dl class="meta"><div><dt>記録者</dt><dd>{}</dd></div><div><dt>UTC</dt><dd>{}</dd></div><div><dt>確信度</dt><dd>{}</dd></div></dl><p>注釈 ID <code>{id}</code></p>"#,html(&n.label_text),html(&n.explanation),html(&n.author_id),html(&n.created_at),n.confidence.as_ref().map_or_else(||"未指定".into(),ToString::to_string)).unwrap();
        if let Some(prev) = n.supersedes.as_deref() {
            write!(
                out,
                r#"<p>訂正対象 <a href="{base}/records/{prev}">{prev}</a></p>"#
            )
            .unwrap();
        }
        write!(
            out,
            r#"<a href="{base}/records/{id}">出典と v2 記録を開く</a></article>"#
        )
        .unwrap();
    }
    if let Some(before) = next {
        write!(
            out,
            r#"<a href="{base}?rev={rev}&amp;before={before}">さらに古い注釈</a>"#
        )
        .unwrap();
    }
    out.push_str("</section></main></body></html>");
    out
}
