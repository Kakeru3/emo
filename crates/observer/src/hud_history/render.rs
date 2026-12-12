use crate::{data::*, html::escape};
use chrono::{DateTime, SecondsFormat};
use serde_json::Value;
use std::fmt::Write;
fn update_clock(s: &Step, g: usize) -> String {
    let count = s.group_updates[g];
    let time = s.logical_last_update_ms[g];
    if count == 0 {
        format!("更新計 0 回　·　未更新（論理 {time} ms）")
    } else {
        format!("更新計 {count} 回　·　最終更新は論理 {time} ms")
    }
}

fn text(v: &Value) -> String {
    escape(v.as_str().unwrap_or("不明"))
}
fn ms(v: Option<u64>) -> String {
    v.map_or_else(|| "不明".into(), |t| t.to_string())
}
fn mode(s: &Step, g: usize) -> &'static str {
    if s.updated[g] {
        "更新"
    } else if s.group_updates[g] == 0 {
        "初期値を保持"
    } else {
        "保持"
    }
}
fn link(d: usize, t: usize) -> String {
    format!("?d={d}&amp;rev={}", t + 1)
}
fn at(sel: Selection, t: usize) -> String {
    format!("{}&amp;at={t}#input", link(sel.dim, sel.tick))
}

pub fn page(h: &History, sel: Selection) -> String {
    let (d, t, n, g) = (sel.dim, sel.tick, h.samples, sel.group());
    let s = &h.steps[t - 1];
    let (r, last, local) = (s.revision, n + 1, d - START[g]);
    let bits = s.latent_bits[g][local];
    let value = f32::from_bits(bits);
    let status = match h.status.as_str() {
        "complete" => "完走",
        "open_prefix" => "終端未記録",
        _ => "不完了",
    };
    let mut out = format!(
        r#"<!doctype html><html lang="ja"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>版 {r} ・ 次元 {d} ｜ 本人 HUD の履歴</title>
<link rel="stylesheet" href="screen.css">
<header><div><strong>本人 HUD</strong>　/　時間をたどる</div>
<a id="download" href="history.json" download>全標本を保存 ↓ JSON</a></header>
<main><div class="line"><p><b id="status">{status}</b>　{n} 標本　·　モデル <span id="model">{}</span></p>
<span>研究用・未資格　1 パス</span></div>
<section><div class="line"><div><div class="sub" id="position">版 {r}　/　tick {t}　/　論理 {} ms</div>
<h1 id="coordinate">{} {local} <span>全体 {d}</span></h1></div>
<div><strong id="value">{value}</strong>　<code id="bits">0x{bits:08x}</code>
<div id="update">{}　·　{}</div></div>
<form method="get" autocomplete="off"><label>全体番号<input required type="number" name="d" min="0" max="2047" value="{d}"></label>
<label>版 2〜{last}<input required type="number" name="rev" min="2" max="{last}" value="{r}"></label>
<button id="select">表示</button></form></div>
<nav><a href="{}">最初</a>"#,
        text(&h.identity["architecture"]),
        t * 100,
        NAME[g],
        mode(s, g),
        update_clock(s, g),
        link(d, 1)
    );
    if t > 1 {
        write!(
            out,
            r#"<a id="prev" href="{}">← 前の版</a>"#,
            link(d, t - 1)
        )
        .unwrap();
    }
    if t < n {
        write!(
            out,
            r#"<a id="next" href="{}">次の版 →</a>"#,
            link(d, t + 1)
        )
        .unwrap();
    }
    write!(
        out,
        r##"<a id="last" href="{}">最後</a><a href="#basis">更新の根拠</a>
<a id="current" href="{}">この版の入力</a><a href="#origin">履歴とモデル</a></nav>"##,
        link(d, n),
        at(sel, t)
    )
    .unwrap();
    chart(&mut out, h, sel);
    out.push_str("</section>");
    maps(&mut out, s, d);
    basis(&mut out, sel);
    input(&mut out, h, sel);
    write!(out,r#"<section id="origin"><h2>履歴とモデル</h2>
<p>本人 HUD の実測と、当時のモデルの保存値を表示。再推論はしていません。感情・主観性や資格の判定には使えません。</p>
<p>REFERENCE_ONLY　/　NOT_QUALIFIED　/　出生は版 1。終端・未適用の試行は標本に含みません。</p>
<details id="model-hashes"><summary>元履歴・モデル・投影・入力仕様の SHA-256</summary><dl><dt>元 manifest SHA-256</dt><dd id="pin">{}</dd>"#,escape(&h.source_manifest_sha256)).unwrap();
    for (label, key) in [
        ("モデルの manifest", "manifest"),
        ("重み", "weights"),
        ("事象投影", "projection"),
        ("入力仕様", "input_schema"),
        ("モデルファイル", "model_file"),
        ("登録", "registration"),
    ] {
        write!(
            out,
            "<dt>{label} SHA-256</dt><dd>{}</dd>",
            text(&h.identity[key])
        )
        .unwrap();
    }
    out.push_str("</dl></details>");
    details(
        &mut out,
        "登録・モデル・出生・終端の詳細（null は記録なし）",
        &[
            &h.source,
            &h.identity,
            &h.birth,
            h.end.as_ref().unwrap_or(&Value::Null),
        ],
    );
    out.push_str("</section></main></html>");
    out
}

fn chart(out: &mut String, h: &History, sel: Selection) {
    let (d, g) = (sel.dim, sel.group());
    let value = |s: &Step| f32::from_bits(s.latent_bits[g][d - START[g]]);
    let n = h.samples;
    let peak = h.steps.iter().map(|s| value(s).abs()).fold(0.0, f32::max);
    let x = |t: usize| 10. + (t as f32 - 0.5) * 980. / n as f32;
    let y = |v: f32| {
        if peak == 0. {
            75.
        } else {
            75. - v / peak * 65.
        }
    };
    let cx = x(sel.tick);
    let cy = y(value(&h.steps[sel.tick - 1]));
    write!(out,r#"<div class="line"><h2>全体 {d} の推移</h2>
<span id="axis">縦軸　無次元 {}　/　横軸　論理 tick（100 ms 刻み）</span></div>
<div class="plot"><div class="ordinates" aria-hidden="true"><span>＋</span><span>0</span><span>−</span></div><svg id="series" preserveAspectRatio="none" viewBox="0 0 1000 150" role="group" aria-label="全標本の保存値">
<path d="M10 10H990 M10 75H990 M10 140H990" class="grid"/>
<path d="M{cx} 0V150" class="cursor"/>"#, if peak==0. {"全点 0".into()} else {format!("−{peak} 〜 +{peak}")}).unwrap();
    for s in &h.steps {
        let (t, v) = (s.tick, value(s));
        let (xx, yy) = (x(t), y(v));
        let w = 980. / n as f32;
        let shape = if s.updated[g] {
            format!(r#"<circle cy="{yy}" r="2"/>"#)
        } else {
            format!(r#"<rect x="-1" y="{}" width="2" height="2"/>"#, yy - 1.)
        };
        write!(out,r#"<a tabindex="-1" id="t{t}" href="{}" transform="translate({xx},0)">
<title>tick {t} / 版 {} / {v} / {}</title>{shape}<rect class="hit" x="{}" width="{w}" height="150"/></a>"#,link(d,t),t+1,mode(s,g),-w/2.).unwrap();
    }
    write!(out,r#"<circle class="selected" cx="{cx}" cy="{cy}" r="5"/></svg>
<div class="line"><span>1</span><span>● 更新　▪ 保持　◎ 選択 tick {}</span><span>{n}</span></div></div>"#,sel.tick).unwrap();
}

fn maps(out: &mut String, s: &Step, d: usize) {
    write!(out,r#"<section><div class="line"><h2>版 {} の全 2,048 次元</h2>
<span>群ごとに最大絶対値で着色　<i class="neg"></i> 負　<i></i> 0　<i class="pos"></i> 正　□ 選択</span></div>
<div class="maps">"#,s.revision).unwrap();
    for (g, group) in s.latent_bits.iter().enumerate() {
        let cols = WIDTH[g] / 16;
        let peak = group
            .iter()
            .map(|b| f32::from_bits(*b).abs())
            .fold(0., f32::max);
        write!(out,r#"<div><b>{}　{}–{}</b>　{}<svg viewBox="0 0 {} 160" role="group" aria-label="{} の全次元">"#,
            NAME[g],START[g],START[g]+WIDTH[g]-1,mode(s,g),cols*10,NAME[g]).unwrap();
        for (j, b) in group.iter().enumerate() {
            let i = j + START[g];
            let v = f32::from_bits(*b);
            let opacity = if peak == 0. { 0. } else { v.abs() / peak };
            let class = if v < 0. { "neg" } else { "pos" };
            let selected = if d == i { " aria-current=\"true\"" } else { "" };
            write!(out,r#"<a tabindex="-1" id="c{i}" href="{}"{selected}><title>全体 {i} / {} {j} / {v}</title><rect class="{class}" fill-opacity="{opacity:.4}" x="{}" y="{}" width="9" height="9"/></a>"#,
                link(i,s.tick),NAME[g],j%cols*10,j/cols*10).unwrap();
        }
        write!(
            out,
            r#"</svg><small>最大 |値| {peak}<br>{}</small></div>"#,
            update_clock(s, g)
        )
        .unwrap();
    }
    out.push_str("</div><small>左上から右へ行順。セルや上の点を選択できます。キーボードでは全体番号と版を入力してください。</small></section>");
}

fn basis(out: &mut String, sel: Selection) {
    let (d, g) = (sel.dim, sel.group());
    write!(
        out,
        r#"<section id="basis"><h2>{} {} の更新の根拠</h2><p>周期 {} tick　"#,
        NAME[g],
        d - START[g],
        PERIODS[g]
    )
    .unwrap();
    if let Some((a, b)) = sel.window() {
        write!(
            out,
            r#"<a id="updated" href="{}">最終更新 tick {b}（版 {}）</a>　"#,
            link(d, b),
            b + 1
        )
        .unwrap();
        if b == 1 {
            out.push_str("直前は出生時の版 1（全群 0）");
        } else {
            write!(
                out,
                r#"<a id="prior" href="{}">直前の状態・版 {b}</a>"#,
                link(d, b - 1)
            )
            .unwrap();
        }
        write!(out,r##"</p><p id="window">更新に使われ得た入力　tick {a}〜{b}</p>
<form method="get" action="#input" autocomplete="off">
<input type="hidden" name="d" value="{d}"><input type="hidden" name="rev" value="{}">
<label>窓内の tick<input type="number" required name="at" min="{a}" max="{b}" value="{}"></label>
<button id="inspect">入力を見る</button><a id="first-input" href="{}">窓の先頭</a>
<a id="last-input" href="{}">窓の末尾</a></form>
<p>Fast は当該入力、Mid と Slow は窓内の入力の集約を使用。更新前の自群・他群の状態も参照します。個別の語の効果は判定できません。</p>"##,
            sel.tick+1,sel.input.clamp(a,b),at(sel,a),at(sel,b)).unwrap();
    } else {
        out.push_str("<span id=\"window\">出生時の初期値 0 を保持。更新入力なし。</span></p>");
    }
    out.push_str("</section>");
}

fn details(out: &mut String, label: &str, values: &[&Value]) {
    write!(out, "<details><summary>{label}</summary>").unwrap();
    for v in values {
        write!(out, "<pre>{}</pre>", escape(&format!("{v:#}"))).unwrap();
    }
    out.push_str("</details>");
}
fn input(out: &mut String, h: &History, sel: Selection) {
    let (d, t, i) = (sel.dim, sel.tick, sel.input);
    let s = &h.steps[i - 1];
    let (packet, time, hp, food, sat) = s.carrier;
    let receipt = h.receipts[&packet];
    let age = s.capture_ms - time;
    let utc = DateTime::from_timestamp_micros(s.received_unix_us).map_or_else(
        || "範囲外".into(),
        |v| v.to_rfc3339_opts(SecondsFormat::Micros, true),
    );
    let count = s.new_carriers.len();
    let received = if count == 0 { "保持" } else { "新着" };
    write!(out,r##"<section id="input"><div class="line"><h2 id="input-title">入力 tick {i}　/　版 {}</h2>
<a id="back" href="{}">全体 {d}・選択版 {} に戻る ↑</a></div>
<p id="relation">{}　<a href="{}">この入力時の状態へ</a>　<a href="{}">選択版の入力へ</a></p>
<h3>本人 HUD の実測</h3><p id="body">{received}（新着 {count} 件）　食料 {food} / 20　観測経過 {age} ms　HP {hp}　隠し満腹度 {sat}</p>
<p>SetHealth　<a id="receipt" href="{}#input">packet {packet}・受信を記録した tick {receipt}</a>　受信 {time} ms　受信済みの最大 packet 番号 {}</p>"##,
        i+1,link(d,t),t+1,if i==t {"選択版で観測"}else {"最終更新の窓内"},link(d,i),at(sel,t),link(d,receipt),s.watermark).unwrap();
    for (p, when, hp, food, sat) in &s.new_carriers {
        write!(out,"<div class=\"packet\">新着 packet {p}　{when} ms　食料 {food}　HP {hp}　隠し満腹度 {sat}</div>").unwrap();
    }
    let events = s.events().unwrap();
    write!(out,"<h3>実入力の内訳</h3><p id=\"events\">0–255　採用事象の投影（{} 件）。受信と採用の tick は異なる場合があります。</p>",events.len()).unwrap();
    for id in events {
        let p = packet_id(id).unwrap();
        let tick = h.receipts[&p];
        write!(out,r#"<p><a class="event" href="{}#input">元受信 tick {tick}・packet {p}</a>　<code>{}</code></p>"#,link(d,tick),text(id)).unwrap();
    }
    let v = |j: usize| f32::from_bits(s.input_bits[j]);
    write!(out,r#"<p id="nutrition">256 / 257　栄養割合 {}・マスク {}　　286 / 287　経過時間 {}・マスク {}</p>
<p>経過時間は 3,600,000 ms で 1 に達します。残る語は未使用の 0。教師 0 件・新規信用 0・他ブロック参照なし。記憶参照と行動候補は記録なし。</p>
<details id="words"><summary>実入力 512 語・番号と値、binary32</summary><div class="words">"#,v(256),v(257),v(286),v(287)).unwrap();
    for (j, b) in s.input_bits.iter().enumerate() {
        write!(out, r#"<code id="w{j}">{j}　{}　0x{b:08x}</code>"#, v(j)).unwrap();
    }
    write!(out,r#"</div></details><h3>この入力の時計</h3>
<p id="clock">単調時計（ms）　起点 {}　起床 {}　ECS 取得 {}　採取 {}　読取 {}　計算開始 {}　終了 {}　確定応答 {}</p>
<p id="utc">journal 受領 UTC　{utc}　/　Unix {} µs</p>
<details id="provenance"><summary>標本 {}　/　{} の SHA-256</summary><dl id="hashes">"#,s.origin_ms,ms(s.wake_ms),ms(s.ecs_acquired_ms),s.capture_ms,s.read_ms,s.model_started_ms,
        s.model_finished_ms,ms(s.commit_ack_ms),s.received_unix_us,escape(&s.sample_id),escape(&s.commit_id)).unwrap();
    for (label, hash) in [
        ("状態", &s.state_sha256),
        ("snapshot", &s.snapshot_sha256),
        ("実入力", &s.input_sha256),
        ("標本", &s.source_sha256),
        ("source_chain", &s.source_chain),
    ] {
        write!(out, "<dt>{label} SHA-256</dt><dd>{}</dd>", escape(hash)).unwrap();
    }
    out.push_str("</dl></details>");
    details(
        out,
        "適用した参照と読み取り記録（slot_reads）",
        &[&s.applied, &s.slot_reads],
    );
    out.push_str("</section>");
}
