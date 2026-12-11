use crate::navigation::Links;
use std::fmt::Write;

use crate::db::{Frame, Kind, Object, PREVIEW, Source};

#[path = "escape.rs"]
mod html;
pub use html::escape;

pub fn page(source: Option<&Source>, active: &str, title: &str, body: &str) -> String {
    page_at(source, active, title, body, None, Links::default())
}
pub fn page_at(
    source: Option<&Source>,
    active: &str,
    title: &str,
    body: &str,
    revision: Option<i64>,
    links: Links,
) -> String {
    let mut nav = String::new();
    for (path, label) in [
        ("/", "現在"),
        ("/history", "履歴"),
        ("/compare", "比較"),
        ("/reflections", "振り返りと注釈"),
    ] {
        let selected = if active == path {
            " aria-current=\"page\""
        } else {
            ""
        };
        let target = if path == "/reflections" {
            links.reflection(revision)
        } else {
            format!("{path}{}", links.query(false))
        };
        write!(nav, r#"<a href="{target}"{selected}>{label}</a>"#).unwrap();
    }
    let home = links.query(false);
    let scope = source.map_or_else(String::new, |s| {
        format!(
            r#"<span class="scope">個体 <b>{}</b><span> / </span>ブランチ <b>{}</b></span>"#,
            escape(&s.agent),
            escape(&s.branch)
        )
    });
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} · 個体観測</title><link rel="stylesheet" href="/style.css"></head><body><header><div class="bar"><a class="brand" href="/{home}">個体観測</a>{scope}</div></header><main><nav aria-label="主メニュー">{nav}</nav><h1>{title}</h1>{body}</main></body></html>"#
    )
}

pub fn frame_meta(f: &Frame) -> String {
    format!(
        r#"<dl class="meta"><div><dt>コミット ID</dt><dd>{}</dd></div><div><dt>Writer 世代</dt><dd>{}</dd></div><div><dt>保存サイズ</dt><dd>{} B</dd></div></dl>"#,
        escape(&f.commit),
        f.epoch,
        f.size
    )
}

pub fn object_view(kind: Kind, id: &str, obj: &Object, offset: i32, links: Links) -> String {
    let slug = kind.slug();
    let extra = links.query(true);
    // IDs and revision strings have already passed the storage identifier grammar.
    let mut out = format!(
        r#"<p class="hash"><b>SHA-256</b> <code>{}</code></p><p><a class="export" href="/export/{slug}/{id}" download>元バイト列を保存（{} B）</a></p>"#,
        escape(&obj.hash),
        obj.size
    );
    if obj.size == 0 {
        out.push_str("<p>0 バイトの記録</p>");
        return out;
    }
    let end = offset + obj.bytes.len() as i32;
    let entire = offset == 0 && end == obj.size;
    let utf8 = std::str::from_utf8(&obj.bytes).ok();
    let json =
        entire && utf8.is_some() && serde_json::from_slice::<serde_json::Value>(&obj.bytes).is_ok();
    let label = if json {
        "JSON 原文"
    } else if entire {
        "不透明なバイト列 · 型未確認"
    } else {
        "分割表示 · 全体の型未確認"
    };
    write!(
        out,
        r#"<p class="caption">{label}　{offset}–{end} / {} B</p>"#,
        obj.size
    )
    .unwrap();
    if let Some(s) = utf8.filter(|s| {
        s.chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
    }) {
        // Showing the original JSON keeps duplicate keys, numeric spelling and nested fields.
        write!(out, "<pre>{}</pre>", escape(s)).unwrap();
    } else {
        out.push_str("<pre aria-label=\"16進バイト列\">");
        for (i, line) in obj.bytes.chunks(16).enumerate() {
            write!(out, "{:08x}  ", offset as usize + i * 16).unwrap();
            for b in line {
                write!(out, "{b:02x} ").unwrap();
            }
            out.push('\n');
        }
        out.push_str("</pre>");
    }
    if offset > 0 {
        write!(
            out,
            r#"<a href="/data/{slug}/{id}?offset={}{extra}">前のバイト範囲</a> "#,
            (offset - PREVIEW).max(0)
        )
        .unwrap();
    }
    if end < obj.size {
        write!(
            out,
            r#"<a href="/data/{slug}/{id}?offset={end}{extra}">次のバイト範囲</a>"#
        )
        .unwrap();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_data_and_preserves_nested_json_and_duplicate_members() {
        let bytes = br#"{"n":{"a":[1,2]},"n":"</pre><script>" }"#.to_vec();
        let obj = Object {
            size: bytes.len() as i32,
            hash: "a".repeat(64),
            bytes,
        };
        let html = object_view(Kind::Input, "rec", &obj, 0, Links::default());
        assert!(html.contains("JSON 原文"));
        assert_eq!(html.matches("&quot;n&quot;").count(), 2);
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"));
        assert_eq!(escape("&<>\"'"), "&amp;&lt;&gt;&quot;&#39;");
    }
    #[test]
    fn binary_and_large_previews_keep_the_exact_export() {
        let obj = Object {
            size: PREVIEW + 4,
            hash: "b".repeat(64),
            bytes: vec![0xff, 0],
        };
        let html = object_view(Kind::State, "1", &obj, 0, Links::default());
        assert!(html.contains("ff 00"));
        assert!(html.contains("/export/state/1"));
        assert!(html.contains("offset=2"));
        assert!(html.contains("全体の型未確認"));
    }
}
