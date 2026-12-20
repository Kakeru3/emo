//! Render from a fully checked, immutable snapshot. Links carry the chosen
//! revision, condition, pass and focus. No client-side state is required.
use super::{
    archive::{Archive, Original, PROFILES, SESSION, name},
    html::escape,
    selection::{CONSUMERS, Page, Point, SLOTS},
};
use serde_json::Value as V;

macro_rules! put {
    ($s:expr, $($args:tt)*) => {{
        use std::fmt::Write as _;
        write!($s,$($args)*).expect("write to HTML string");
    }};
}

#[path = "compare.rs"]
mod compare;
#[path = "evidence.rs"]
mod evidence;
#[path = "flow.rs"]
mod flow;
#[path = "life.rs"]
mod life;

// Only read values whose shape and ASCII spelling were checked at admission.
// Free text and all JSON records are escaped at the HTML boundary.
fn token(v: &V) -> &str {
    v.as_str().expect("checked token")
}
fn number(v: &V) -> usize {
    v.as_u64().expect("checked number") as usize
}
fn array(v: &V) -> &[V] {
    v.as_array().expect("checked array")
}
fn json(v: &V) -> String {
    escape(&v.to_string())
}
fn record(s: &mut String, v: &V) {
    put!(s, "<pre class=\"record\">{}</pre>", json(v));
}
fn facts(s: &mut String, items: &[(&str, String)]) {
    s.push_str("<dl class=\"facts\">");
    for (label, value) in items {
        put!(s, "<div><dt>{label}</dt><dd>{value}</dd></div>");
    }
    s.push_str("</dl>");
}
fn current(active: bool) -> &'static str {
    if active { " aria-current=\"true\"" } else { "" }
}
fn label(k: &str) -> &'static str {
    match k {
        "body" => "身体",
        "intent" => "意図",
        "receipt" => "受理",
        "recall" => "想起",
        "perception" => "注意",
        "memory" => "記憶検索",
        "prediction" => "次回見積り",
        "action" => "推薦",
        "self_model" => "自己モデル",
        "OnePass" => "1パス",
        "TwoPass" => "2パス・研究専用",
        "BlockRecall" => "想起遮断・研究専用",
        "initial" => "初期",
        "selected" => "選択",
        "settled" => "受理",
        _ => unreachable!("checked vocabulary"),
    }
}

fn usage<'a>(pass: &'a V, consumer: &str) -> Option<&'a V> {
    array(&pass["uses"])
        .iter()
        .find(|u| u["consumer"] == consumer)
}
fn slot<'a>(pass: &'a V, kind: &str) -> Option<&'a V> {
    array(&pass["slots"]).iter().find(|x| x["kind"] == kind)
}
fn readers<'a>(pass: &'a V, s: &V) -> Vec<&'a str> {
    array(&pass["uses"])
        .iter()
        .filter(|u| array(&u["input_slots"]).contains(&s["id"]))
        .map(|u| token(&u["consumer"]))
        .collect()
}
fn output<'a>(frame: &'a V, pass: &V, consumer: &str) -> Option<&'a V> {
    usage(pass, consumer).map(|u| &frame["blobs"][token(&u["output_ref"])])
}
fn recommend<'a>(frame: &'a V, pass: &V) -> &'a str {
    output(frame, pass, "action").map_or("no_intent", |v| token(&v["recommendation"]))
}
fn estimate(frame: &V, pass: &V) -> String {
    let p = output(frame, pass, "prediction").unwrap();
    json(&p["next_energy_if_recalled_effect_repeats"])
}
fn href(point: Point) -> String {
    escape(&point.query())
}
fn focus_url(p: Point, focus: &str, id: &str) -> String {
    let focus = SLOTS
        .into_iter()
        .chain(CONSUMERS)
        .find(|&f| f == focus)
        .unwrap();
    format!(
        "{}#{id}",
        href(Point {
            focus,
            compare: false,
            ..p
        })
    )
}
fn jump(p: Point, rev: usize, anchor: &str) -> String {
    format!("{}#{anchor}", href(Point { rev, ..p }))
}
fn raw_url(point: Point, name: &str) -> String {
    format!("{}&amp;raw={name}#raw", href(point))
}

struct Screen<'a> {
    a: &'a Archive,
    p: Point,
    frame: &'a V,
    source: &'a V,
    pass: Option<&'a V>,
}
impl Screen<'_> {
    fn raw(&self, group: &str, rev: usize, kind: &str) -> String {
        raw_url(self.p, &name(group, rev, kind))
    }
    fn origin_url(&self, kind: &str) -> String {
        self.raw("target", self.p.rev, kind)
    }
    fn derived_url(&self, kind: &str) -> String {
        self.raw(self.p.profile, self.p.rev, kind)
    }

    fn heading(&self, s: &mut String) {
        let p = self.p;
        let last = self.a.through;
        let latest = Point {
            rev: last,
            compare: false,
            ..p
        };
        let time = Point {
            compare: false,
            ..p
        };
        let compare = Point { compare: true, ..p };
        put!(
            s,
            r##"<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>版 {} · {} · Workspace 観察記録</title><link rel="stylesheet" href="screen.css"></head>
<body><header><div class="bar wrap"><h1><span>emo</span> Workspace 観察記録</h1>
<nav aria-label="主な操作"><a id="current" href="{}"{}>現在</a>
<a id="time" href="{}#timeline"{}>時間をたどる</a>
<a id="compare" href="{}#common"{}>比較実験</a>
<a id="index" href="#files">原本一覧</a></nav></div>
<div class="wrap status"><b>合成 REFERENCE_ONLY</b>
<span>NOT_QUALIFIED</span><span>主観的経験 not_determined</span></div></header><main class="wrap">
<p class="note">「現在」は収録上限の版 {last} です。稼働中の最新状態は取得しません。派生計算は原行為を選択した後の再生です。本人に新しい観測を与えません。</p>"##,
            p.rev,
            p.profile,
            href(latest),
            current(!p.compare && p.rev == last),
            href(time),
            current(!p.compare && p.rev != last),
            href(compare),
            current(p.compare)
        );
        self.timeline(s);
        put!(
            s,
            r#"<div class="position"><h2 id="position">版 {}　{}　pass {}　AI {} ms　{}　注目 {}</h2>
<p id="counts">経過 {} ms　原入力 {}　新規信用 {}　累積信用 {}</p></div>"#,
            p.rev,
            p.profile,
            p.pass,
            self.source["sim_ms"],
            token(&self.source["phase"]),
            p.focus,
            self.frame["dt_ms"],
            self.frame["source_input_count"],
            self.frame["new_source_credits"],
            self.source["credits"]
        );
        self.controls(s);
        self.scope(s);
    }

    fn timeline(&self, s: &mut String) {
        let p = self.p;
        put!(
            s,
            r#"<section id="timeline" aria-label="時間軸">
<div class="line"><strong>原版の時間軸</strong><span>同じ AI 時刻でも選択と受理は別の版です</span>"#
        );
        if p.rev > 1 {
            put!(
                s,
                "<a id=\"prev\" href=\"{}\">← 前の版</a>",
                jump(p, p.rev - 1, "timeline")
            );
        }
        if p.rev < self.a.through {
            put!(
                s,
                "<a id=\"next\" href=\"{}\">次の版 →</a>",
                jump(p, p.rev + 1, "timeline")
            );
        }
        s.push_str("</div><ol>");
        for rev in 1..=self.a.through {
            let src = &self.a.frame(p.profile, rev)["source"];
            let phase = token(&src["phase"]);
            let prefix = if p.rev == rev { "選択中 · " } else { "" };
            put!(
                s,
                r#"<li><a id="go-{rev}" class="{phase}" href="{}"{}><b>{prefix}版 {rev}</b><span>{} ms</span><span>{} {phase}</span></a></li>"#,
                jump(p, rev, if p.compare { "common" } else { "timeline" }),
                current(p.rev == rev),
                src["sim_ms"],
                label(phase)
            );
        }
        s.push_str("</ol></section>");
    }

    fn controls(&self, s: &mut String) {
        let p = self.p;
        let end = self.a.through;
        let mode = if p.compare { "compare" } else { "time" };
        put!(
            s,
            r#"<div id="controls"><form method="get" action="./" class="line" aria-label="表示する箇所">
<input type="hidden" name="page" value="{mode}"><label>原版<select name="rev">"#
        );
        for n in 1..=end {
            option(s, &n.to_string(), &format!("版 {n}"), n == p.rev);
        }
        s.push_str("</select></label><label>条件<select name=\"profile\">");
        for k in PROFILES {
            option(s, k, k, k == p.profile);
        }
        s.push_str("</select></label><label>回<select name=\"pass\">");
        for n in 1..=2 {
            option(s, &n.to_string(), &format!("pass {n}"), n == p.pass);
        }
        s.push_str("</select></label><label>注目する枠・処理<select name=\"focus\">");
        for k in SLOTS.into_iter().chain(CONSUMERS) {
            option(s, k, &format!("{} · {k}", label(k)), p.focus == k);
        }
        put!(
            s,
            r##"</select></label><button id="show">表示する</button></form>
<form method="get" action="./#matches" class="line" role="search">
<input type="hidden" name="page" value="time"><input type="hidden" name="rev" value="{}">
<input type="hidden" name="profile" value="{}"><input type="hidden" name="pass" value="{}">
<input type="hidden" name="focus" value="{}"><label>全期間で完全一致<input type="search" name="find" required maxlength="128" autocomplete="off" placeholder="入力・行為 ID / SHA-256"></label>
<button id="search">探す</button></form></div><div class="line selectbar">"##,
            p.rev,
            p.profile,
            p.pass,
            p.focus
        );
        for k in PROFILES {
            put!(
                s,
                r#"<a id="profile-{k}" href="{}#position"{}>{k} · {}</a>"#,
                href(Point { profile: k, ..p }),
                current(k == p.profile),
                label(k)
            );
        }
        for n in 1..=2 {
            put!(
                s,
                r#"<a id="pass-{n}" href="{}#position"{}>pass {n}</a>"#,
                href(Point { pass: n, ..p }),
                current(n == p.pass)
            );
        }
        s.push_str(
            "</div><div class=\"line jumps\"><strong>移動</strong><a href=\"#timeline\">時間軸</a>",
        );
        if p.compare {
            s.push_str("<a href=\"#columns\">3条件の比較</a>");
        } else {
            if self.pass.is_some() {
                s.push_str(r##"<a href="#map">入力と使い道</a><a href="#slots">共有枠</a><a href="#uses">処理</a>"##);
            }
            s.push_str(r##"<a href="#memory">想起</a><a href="#scene">観測</a><a href="#choice">候補</a><a href="#effect">行為と結果</a>
<a href="#forecast">発行</a><a href="#feedback">予測の照合</a><a href="#report">自己推定</a><a href="#blobs">blob</a>"##);
        }
        s.push_str("</div>");
    }

    fn scope(&self, s: &mut String) {
        let p = self.p;
        let profile = self.a.profile(p.profile);
        let saved = &profile["frames"][p.rev - 1];
        let origin = self.a.origin(p.rev);
        put!(
            s,
            r#"<section class="panel scope" id="scope"><div class="line">
<h3>版 {} の照合先</h3><a href="{}">原状態</a><a href="{}">派生状態</a><a href="{}">限定投影</a></div>"#,
            p.rev,
            self.origin_url("state"),
            self.derived_url("frame"),
            self.derived_url("report")
        );
        facts(
            s,
            &[
                ("個体", escape(token(&self.source["agent"]))),
                ("原枝", escape(token(&self.source["branch"]))),
                ("派生枝", token(&profile["derived_branch"]).into()),
                (
                    "writer_epoch",
                    format!(
                        "原 {}　派生 {}",
                        origin["writer_epoch"], saved["writer_epoch"]
                    ),
                ),
                (
                    "原状態の保存 SHA-256",
                    token(&self.source["frame_sha256"]).into(),
                ),
                (
                    "派生状態の保存 SHA-256",
                    token(&saved["state"]["sha256"]).into(),
                ),
                (
                    "H(frame) · 版1から照合済み",
                    token(&saved["verify"]["final_digest"]).into(),
                ),
                (
                    "限定投影の読出し SHA-256",
                    token(&saved["report"]["sha256"]).into(),
                ),
            ],
        );
        s.push_str("<p class=\"note\">保存の SHA-256 は元の全バイトを対象とします。派生の親には H(frame) を使います。H は JSON の値を再出力したバイト列の SHA-256 です。</p></section>");
    }
}

fn option(s: &mut String, value: &str, label: &str, selected: bool) {
    put!(
        s,
        r#"<option value="{value}"{}>{label}</option>"#,
        if selected { " selected" } else { "" }
    );
}

pub fn render(a: &Archive, page: Page) -> Option<String> {
    let p = page.point;
    let frame = a.frame(p.profile, p.rev);
    let screen = Screen {
        a,
        p,
        frame,
        source: &frame["source"],
        pass: array(&frame["passes"]).get(p.pass - 1),
    };
    let mut s = String::new();
    screen.heading(&mut s);
    if let Some(raw) = page.raw {
        screen.raw_view(&mut s, a.files.get(&raw)?);
    }
    if let Some(term) = page.find {
        screen.search(&mut s, &term)?;
    }
    if p.compare {
        screen.compare(&mut s);
    } else {
        screen.flow(&mut s);
        screen.life(&mut s);
        screen.blobs(&mut s);
    }
    screen.files(&mut s);
    s.push_str(r##"<footer><a href="#timeline">時間軸へ戻る ↑</a>
<p>後からの解釈 · この資料の対象外　／　観察者の注釈 · この資料の対象外。発生の有無は分かりません。</p>
<p>発話は未収録です。意識や個々の入力の因果効果は判定できません。2パスと想起遮断は研究専用で、状態・信用・学習を合流しません。
初回 LIVE には別に資格を確認した1パスの TRAINED_CORE が必要です。</p></footer></main></body></html>"##);
    Some(s)
}
