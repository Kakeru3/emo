//! Server-rendered views. URL parameters are enumerated selections only.
use super::{
    archive::{self, Archive},
    html::escape,
    selection::*,
};
use serde_json::Value as V;
use std::fmt::Write;

macro_rules! put {
    ($out:expr,$($args:tt)*) => { write!($out,$($args)*).expect("String") };
}
#[path = "evidence.rs"]
mod evidence;
#[path = "history.rs"]
mod history;
#[path = "promise.rs"]
mod promise;

const CONDITIONS_JA: [&str; 3] = ["通常・未校正", "合成校正を仮定", "校正仮定・栄養を変更"];
const TITLES: [&str; 12] = [
    "関連度",
    "予想される利得",
    "予想される損失",
    "制御可能性",
    "不確実性",
    "進行の阻害",
    "約束の隔たり",
    "自己予測の誤差",
    "接近への傾き",
    "回避への傾き",
    "相手への期待",
    "価値の予測誤差",
];
const AXIS_JA: [&str; 8] = [
    "身体",
    "安全",
    "習熟",
    "学習進捗",
    "関係",
    "約束",
    "主体性",
    "計画",
];
const GROUPS: [&str; 4] = ["現在値", "短期", "中期", "長期"];
const SCALE: [&str; 2] = ["0 〜 1", "−1 〜 1"];

fn text(v: &V) -> String {
    match v {
        V::Null => "なし".into(),
        V::String(s) => escape(s),
        V::Bool(b) => if *b { "はい" } else { "いいえ" }.into(),
        V::Array(a) => {
            if a.is_empty() {
                "なし".into()
            } else {
                a.iter().map(text).collect::<Vec<_>>().join("、")
            }
        }
        _ => escape(&v.to_string()),
    }
}
fn digest(v: &V) -> String {
    let bytes: [u8; 32] = serde_json::from_value(v.clone()).expect("validated SHA-256");
    archive::digest_hex(&bytes)
}
fn flag(on: bool) -> &'static str {
    if on { " aria-current=\"true\"" } else { "" }
}
fn at(page: Page) -> String {
    escape(&page.query())
}
fn clock(v: &V) -> String {
    format!("AI {} ms　世界 {} ms", v["ai_ms"], v["world_ms"])
}
fn raw(label: &str, value: &V) -> String {
    format!(
        "<details><summary>{label}</summary><pre>{}</pre></details>",
        escape(&serde_json::to_string_pretty(value).expect("JSON"))
    )
}
fn select(name: &str, label: &str, keys: &[&str], choices: &[&str], index: usize) -> String {
    let mut form = format!("<label>{label}<select name={name}>");
    for (i, value) in keys.iter().enumerate() {
        put!(
            form,
            "<option value=\"{value}\"{}>{}</option>",
            if i == index { " selected" } else { "" },
            choices[i]
        );
    }
    form + "</select></label>"
}
fn point_fields(p: Point, other: bool) -> String {
    let (condition, rev) = if other {
        ("other", "at")
    } else {
        ("condition", "rev")
    };
    format!(
        "{}<label>版<input name={rev} type=number min=2 max=15 required value={}></label>",
        select(condition, "条件", &CONDITIONS, &CONDITIONS_JA, p.condition),
        p.rev
    )
}
fn measure_fields(p: Point) -> String {
    select("component", "成分", &COMPONENTS, &TITLES, p.component)
        + &select("series", "系列", &SERIES, &GROUPS, p.series)
}
impl Point {
    fn href(self) -> String {
        at(Page::Point(self))
    }
    fn version(self, rev: usize) -> Self {
        Self { rev, ..self }
    }
    fn row(self, seq: &V) -> &V {
        &seq["rows"][self.rev - 2]
    }
    fn label(self) -> String {
        format!("{}　版 {}", CONDITIONS_JA[self.condition], self.rev)
    }
}

fn header(out: &mut String, chosen: Page) {
    let p = match chosen {
        Page::Point(p) | Page::Compare(p, _, _) => p,
        _ => LAST,
    };
    let active = match chosen {
        Page::Point(p) => usize::from(p.rev != 15),
        Page::Compare(..) => 2,
        Page::Promise(..) => 3,
    };
    put!(
        out,
        r#"<!doctype html><html lang=ja><head><meta charset=utf-8>
<meta name=viewport content="width=device-width, initial-scale=1">
<title>{} ｜ 対象評価</title><link rel=stylesheet href=screen.css></head>
<body id=top><header><div class=brand><strong><i aria-hidden=true></i> emo</strong>対象評価の記録</div>
<div class=status>合成例・記録停止中　REFERENCE_ONLY / NOT_QUALIFIED　主観 not_determined</div></header>
<nav aria-label="主な画面">"#,
        ["現在", "時間をたどる", "比較実験", "本人の約束"][active]
    );
    for (i, (id, name, link)) in [
        ("current", "現在", p.version(15).href()),
        ("time", "時間をたどる", format!("{}#history", p.href())),
        (
            "compare",
            "比較実験",
            at(Page::Compare(p, (p.condition + 1) % 3, p.rev)),
        ),
        ("promise", "本人の約束", at(Page::Promise(3, 5))),
        ("save", "原本を保存", "#save-files".into()),
    ]
    .into_iter()
    .enumerate()
    {
        put!(
            out,
            "<a id={id} href=\"{link}\"{}>{name}</a>",
            flag(i == active)
        );
    }
    out.push_str("</nav><main>");
}

fn downloads(out: &mut String, archive: &Archive) {
    let s = &archive.files[0].value["scope"];
    put!(
        out,
        r#"<section id=save-files><h2>管理者用の原本</h2>
<p>選択中の版より後の情報も含みます。保存したファイルは非公開で保管してください。</p>
<p id=identity>個体 {}　分岐 {}　起動系列 {}<br>世界 {}　世代 {}　起動 {}<br>身体 {}　接続世代 {}　対象 {}（{}）</p>
<p>以下の SHA-256 は保存する全バイトから求めました。各読取の照合用の値は「本人の約束」で確認できます。</p>"#,
        text(&s["agent_id"]),
        text(&s["branch_id"]),
        text(&s["run_id"]),
        text(&s["world_id"]),
        s["world_epoch"],
        text(&s["world_boot_id"]),
        text(&s["body_ref"]),
        s["embodiment_epoch"],
        text(&s["target_ref"]),
        text(&s["target_kind"])
    );
    for (i, f) in archive.files.iter().enumerate() {
        let desc = match i {
            0 => "全条件と約束の投影".into(),
            1 => "約束の受領記録全件".into(),
            _ => {
                format!(
                    "{}　受領版 {}　{}",
                    READS[i - 2],
                    f.value["read_revision"],
                    clock(&f.value["clock"])
                )
            }
        };
        put!(
            out,
            r#"<div class=file><div><a id=file-{i} href="{}" download>↓ {}</a>　{} bytes</div><div>{desc}<code>{}</code></div></div>"#,
            f.name,
            f.name,
            f.bytes.len(),
            f.hash
        );
    }
    out.push_str("</section></main><footer><a href=#top>ページの先頭へ ↑</a>　合成の参照記録　資格・主観の判定は未実施</footer></body></html>");
}

pub fn page(archive: &Archive, page: Page) -> String {
    let doc = &archive.files[0].value;
    let mut out = String::new();
    header(&mut out, page);
    match page {
        Page::Point(p) => {
            let seq = &doc["synthetic"][CONDITIONS[p.condition]];
            intro(&mut out, p, seq);
            history::matrix(&mut out, p, seq);
            history::timeline(&mut out, p, seq);
            evidence::show(&mut out, p, seq, doc);
        }
        Page::Compare(p, c, r) => history::compare(
            &mut out,
            doc,
            p,
            Point {
                condition: c,
                rev: r,
                ..p
            },
        ),
        Page::Promise(a, b) => promise::show(&mut out, archive, a, b),
    }
    downloads(&mut out, archive);
    out
}

fn intro(out: &mut String, p: Point, seq: &V) {
    let input = &p.row(seq)["input"];
    let target = &input["scope"];
    let (title, note) = match p.rev {
        2 => ("予測を発行", "go の結果を 1 秒先まで予測しました。"),
        3..=12 => (
            "結果の受領を待つ",
            "この時点で本人に届いた結果はありません。",
        ),
        13 => (
            "結果と遅れを受領",
            "seen で否定の応答を確認。delay の前後で目標の完了確率が下がりました。",
        ),
        14 => (
            "前の応答が期待に反映",
            "seen は再提示。記憶 memory.seen を今回初めて想起しました。",
        ),
        _ => (
            "新しい刺激はなし",
            "観測も想起も再提示です。前の版で受けた刺激の跡が三群に残っています。",
        ),
    };
    put!(
        out,
        r#"<div class=lead><div>
<div class=kicker>個体 {}　／　文脈 {}　／　応答 {}</div>
<h1>{} への評価</h1>
<div class=position id=position>{}　tick {}　{}</div></div>
<aside><strong>{title}</strong><p>{note}</p><a id=why href=#observations>根拠を読む ↓</a>　<a href=#identity>個体と世界</a></aside></div>
<form method=get><input type=hidden name=page value=point>{}{}<button id=show>表示する</button></form>
<div class=steps>"#,
        text(&target["agent_id"]),
        text(&input["context"]),
        text(&input["response_kind"]),
        text(&target["target_ref"]),
        p.label(),
        input["at"]["core_step"],
        clock(&input["at"]["time"]),
        point_fields(p, false),
        measure_fields(p)
    );
    if p.rev > 2 {
        put!(
            out,
            r#"<a id=previous href="{}">← 前の版</a>"#,
            p.version(p.rev - 1).href()
        );
    }
    for (rev, tag) in [(2, "発行"), (13, "受領"), (14, "想起"), (15, "終端")] {
        put!(
            out,
            r#"<a id=go-{rev} href="{}"{}>版 {rev}　{tag}</a>"#,
            p.version(rev).href(),
            flag(rev == p.rev)
        );
    }
    if p.rev < 15 {
        put!(
            out,
            r#"<a id=next href="{}">次の版 →</a>"#,
            p.version(p.rev + 1).href()
        );
    }
    out.push_str(r##"</div><div class=index>
<a id=to-matrix href="#matrix">12成分</a><a id=to-history href="#history">点図と推移</a><a href="#update">刺激と持続</a>
<a href="#candidates">予測と候補</a><a href="#weights">八軸の比重</a><a href="#feedback">実測と誤差</a>
<a href="#proof">出典と再開点</a></div>"##);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifiers_and_json_are_html_text() {
        let v = serde_json::json!("<script>'&");
        assert_eq!(text(&v), "&lt;script&gt;&#39;&amp;");
        assert!(!raw("入力", &v).contains("<script>"));
    }
}
