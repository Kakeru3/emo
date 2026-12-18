use super::*;

struct Reading<'a> {
    value: &'a V,
    confidence: &'a V,
    missing: bool,
    class: &'static str,
    note: &'static str,
}
fn reading(row: &V, j: usize, g: usize) -> Reading<'_> {
    let part = COMPONENTS[j];
    let group = &row["projection"][SERIES[g]];
    let value = &group["values"][part];
    let confidence = &group["confidence"][part];
    let missing = group["input_missing_mask"][part] == true;
    let (class, note) = if !missing {
        ("known", "欠測なし")
    } else if row["projection"]["current"]["confidence"][part]
        .as_f64()
        .unwrap()
        > 0.
    {
        ("partial", "一部欠測")
    } else if g > 0 && confidence.as_f64().unwrap() > 0. {
        ("held", "欠測・残存")
    } else {
        ("absent", "欠測")
    };
    Reading {
        value,
        confidence,
        missing,
        class,
        note,
    }
}

pub(super) fn matrix(out: &mut String, p: Point, seq: &V) {
    let row = p.row(seq);
    let projection = &row["projection"];
    let current = &projection["current"];
    out.push_str(r#"<section id=matrix><h2>12成分の評価</h2>
<p>上段は保存値、下段は確信度と入力の状態です。成分か値を選ぶと推移を開きます。末尾の2成分は −1 〜 1、ほかは 0 〜 1 の無単位です。</p>
<table class=matrix><thead><tr><th scope=col>成分 / 旧値の使用</th>"#);
    for g in 0..4 {
        put!(
            out,
            "<th scope=col>{} <small>{}</small></th>",
            GROUPS[g],
            SERIES[g]
        );
    }
    out.push_str("</tr></thead><tbody>");
    for (j, key) in COMPONENTS.into_iter().enumerate() {
        let q = Point { component: j, ..p };
        put!(
            out,
            r#"<tr id=m-{j} class="{}"><th scope=row><a id=part-{j} href="{}#history"{}>{}</a><small>{key}</small><small>旧値の使用 {}</small></th>"#,
            if j == p.component { "picked" } else { "other" },
            q.href(),
            flag(j == p.component),
            TITLES[j],
            text(&current["stale_mask"][key])
        );
        for (g, name) in GROUPS.into_iter().enumerate() {
            let r = reading(row, j, g);
            let dest = Point { series: g, ..q };
            put!(
                out,
                r#"<td><a class="entry {}" href="{}#history"{}><span class=mobile>{name}</span><b>{}</b><small>確信度 {}　{}</small></a></td>"#,
                r.class,
                dest.href(),
                flag(dest == p),
                r.value,
                r.confidence,
                r.note
            );
        }
        out.push_str("</tr>");
    }
    put!(
        out,
        r#"</tbody></table>
<p>現在値の計算は AI {} ms。対象の最終アクセスは AI {} ms。最終根拠は {}。</p>
<p>使用した予測　{}<br>使用したイベント　{}</p></section>"#,
        current["calculated_sim_time_ms"],
        projection["last_accessed_sim_time_ms"],
        text(&projection["last_evidence_event_ids"]),
        text(&current["source_forecast_payload_ids"]),
        text(&current["source_event_ids"])
    );
}

fn activity(row: &V, j: usize) -> (&'static str, &'static str) {
    let a = &row["audit"];
    let nonzero = |name: &str| a[name][j].as_f64() != Some(0.);
    match (
        nonzero("continuous") || nonzero("continuous_confidence"),
        nonzero("impulse") || nonzero("confidence_impulse"),
    ) {
        (true, true) => ("＋", "持続と刺激"),
        (true, false) => ("―", "持続"),
        (false, true) => ("＊", "刺激"),
        (false, false) => ("", "持続・刺激とも 0"),
    }
}
fn plot(out: &mut String, p: Point, seq: &V) {
    let j = p.component;
    let signed = j >= 10;
    // Same scale for all four rows, with a closer view for small signed errors.
    let peak = if j == 11 {
        0.1
    } else if j == 10 {
        0.25
    } else {
        1.
    };
    let x = |rev: usize| 65 + 36 * (rev - 2);
    put!(
        out,
        r#"<svg id=plot viewBox="0 0 566 446" aria-labelledby=plot-title>
<title id=plot-title>{}　4系列の全14時点。対応する値は下の時点表にあります。</title>
<rect class=cursor x="{}" y="2" width="32" height="439" rx="4"/>"#,
        TITLES[j],
        x(p.rev) - 16
    );
    for (g, name) in GROUPS.into_iter().enumerate() {
        let top = 27 + g * 102;
        let low = top + 64;
        let zero = if signed { top + 32 } else { low };
        let bottom = if signed { -peak } else { 0. };
        put!(
            out,
            r#"<g id=strip-{g} class="{}"><text x="4" y="{}" class=group>{name}</text>
<path d="M46 {top}H553 M46 {low}H553" class="grid"/>
<path d="M46 {zero}H553" class="zero"/>
<text x="44" y="{}" text-anchor="end">{peak}</text>
<text x="44" y="{}" text-anchor="end">{bottom}</text>"#,
            if p.series == g { "focus" } else { "line" },
            top - 12,
            top + 6,
            low + 5
        );
        if signed {
            put!(
                out,
                r#"<text x="44" y="{}" text-anchor="end">0</text>"#,
                zero + 5
            );
        }
        for rev in 2..=15 {
            let q = Point {
                series: g,
                rev,
                ..p
            };
            let row = q.row(seq);
            let r = reading(row, j, g);
            let value = r.value.as_f64().unwrap();
            let (symbol, state) = activity(row, j);
            let x = x(rev);
            let y = zero as f64 - value * (zero - top) as f64 / peak;
            let title = format!(
                "{name}　版 {rev}　AI {} ms　保存値 {}　{}　{state}",
                row["input"]["at"]["time"]["ai_ms"], r.value, r.note
            );
            put!(
                out,
                r#"<a id="dot-{g}-{rev}" href="{}#history" class="{}" aria-label="{title}"{}><title>{title}</title>
<circle cx="{x}" cy="{y:.4}" r="4.8"/>"#,
                q.href(),
                r.class,
                flag(q == p)
            );
            match r.class {
                "absent" => put!(
                    out,
                    r#"<path class=cross d="M{} {:.4}l8 8m0 -8l-8 8"/>"#,
                    x - 4,
                    y - 4.
                ),
                "partial" => put!(
                    out,
                    r#"<path class=diamond d="M{x} {:.4}l6 6l-6 6l-6 -6Z"/>"#,
                    y - 6.
                ),
                _ => {}
            }
            if !symbol.is_empty() {
                put!(
                    out,
                    r#"<text x="{x}" y="{}" text-anchor="middle" class=activity>{symbol}</text>"#,
                    top - 10
                );
            }
            put!(
                out,
                r#"<rect class=hit x="{}" y="{}" width="34" height="98" rx="4"/></a>"#,
                x - 17,
                top - 24
            );
        }
        out.push_str("</g>");
    }
    out.push_str(r#"<text x="15" y="432">版</text>"#);
    for rev in 2..=15 {
        put!(
            out,
            r#"<text x="{}" y="432" text-anchor="middle">{rev}</text>"#,
            x(rev)
        );
    }
    out.push_str("</svg>");
}

pub(super) fn timeline(out: &mut String, p: Point, seq: &V) {
    let j = p.component;
    let active = reading(p.row(seq), j, p.series);
    put!(
        out,
        r#"<section id=history><div class=kicker>{}　／　{}　／　無単位 {}</div>
<h2 id=trend>{}の推移</h2><div class=steps>"#,
        p.label(),
        COMPONENTS[j],
        SCALE[usize::from(j >= 10)],
        TITLES[j]
    );
    for (g, name) in GROUPS.into_iter().enumerate() {
        let q = Point { series: g, ..p };
        put!(
            out,
            r#"<a id=trace-{g} href="{}#history"{}>{name}　{}</a>"#,
            q.href(),
            flag(q == p),
            SERIES[g]
        );
    }
    put!(
        out,
        r#"</div><p class=highlight id=sample>選択中　{}　{}　保存値 <b>{}</b>　確信度 {}　{}　<a href=#update id=to-update>更新を読む</a></p>
<div class=chart><div class=legend id=legend>● 欠測なし　◆ 一部欠測　× 欠測　○ 欠測でも残存<br>― 持続　＊ 刺激　＋ 両方　空欄は両方 0<br>縦帯は選択版。横軸は版、縦軸は保存値です。点を選ぶと版と系列が切り替わります。<br><strong>{}</strong></div>"#,
        GROUPS[p.series],
        clock(&p.row(seq)["input"]["at"]["time"]),
        active.value,
        active.confidence,
        active.note,
        reason(p, &active)
    );
    plot(out, p, seq);
    out.push_str(r#"</div><div class=index><a href=#matrix>成分を変える</a><a id=to-table href=#times>時点表へ</a><a href=#observations>根拠へ</a></div>
<h3 id=times>時点表</h3><p>版 1 は初期状態です。版 2 からの標本を 100 論理 ms ごとに並べています。値の下は入力の状態です。</p>
<table class=matrix><thead><tr><th scope=col>版 / AI ms</th>"#);
    for g in GROUPS {
        put!(out, "<th scope=col>{g}</th>");
    }
    out.push_str("</tr></thead><tbody>");
    for rev in 2..=15 {
        let q = p.version(rev);
        let row = q.row(seq);
        put!(
            out,
            r#"<tr id=t-{rev} class="{}"><th scope=row><a href="{}#history"{}>版 {rev}　{} ms</a><small>{}</small></th>"#,
            if rev == p.rev { "picked" } else { "other" },
            q.href(),
            flag(rev == p.rev),
            row["input"]["at"]["time"]["ai_ms"],
            activity(row, j).1
        );
        for (g, name) in GROUPS.into_iter().enumerate() {
            let r = reading(row, j, g);
            put!(
                out,
                r#"<td><span class=mobile>{name}</span><b>{}</b><small class={}>{}</small></td>"#,
                r.value,
                r.class,
                r.note
            );
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></section>");
}

fn reason(p: Point, r: &Reading<'_>) -> &'static str {
    if !r.missing {
        return "入力がそろっています。";
    }
    if p.component == 7 && p.condition == 0 {
        return "未校正のため自己誤差の適用を保留しました。";
    }
    match r.class {
        "partial" => "身体と安全の2軸で計算。他の6軸に実測がありません。",
        "held" => "新しい入力がなく、前の群の値が減衰しています。",
        _ if p.component == 5 => "阻害を計算する新しい事象がありません。",
        _ => "新しく比較できた実測がありません。保存された 0 は欠測を表します。",
    }
}
fn difference(p: Point, q: Point, a: &V, b: &V) -> String {
    let x = reading(p.row(a), p.component, p.series);
    let y = reading(q.row(b), q.component, q.series);
    if p.component == 7 && (p.condition == 0 || q.condition == 0) {
        return "差は保留　未校正の自己予測を含みます。".into();
    }
    if a["profile"] != b["profile"] || a["final"]["scope"] != b["final"]["scope"] {
        return "差は保留　校正条件、対象、モデルまたは測定構成がそろいません。".into();
    }
    let partial = p.series == 0
        && p.component == 11
        && x.class == "partial"
        && y.class == "partial"
        && p.row(a)["audit"]["deliveries"][0]["feedback"]["comparable"]
            == q.row(b)["audit"]["deliveries"][0]["feedback"]["comparable"];
    if (x.missing || y.missing) && !partial {
        return "差は保留　入力欠測または比較軸の不一致があります。".into();
    }
    let delta = y.value.as_f64().unwrap() - x.value.as_f64().unwrap();
    format!(
        "右 − 左（無単位）　{delta:+}　{}",
        if partial {
            "身体・安全の2軸のみ"
        } else {
            TITLES[p.component]
        }
    )
}

pub(super) fn compare(out: &mut String, doc: &V, p: Point, q: Point) {
    let a = &doc["synthetic"][CONDITIONS[p.condition]];
    let b = &doc["synthetic"][CONDITIONS[q.condition]];
    put!(
        out,
        r#"<h1>比較実験</h1><p>対象 {}　分岐 {} の保存済み合成列です。条件と時点を同時に変えた差から因果効果は推定できません。</p>
<form method=get><input type=hidden name=page value=compare><div class=pair>
<fieldset><legend>左の基準</legend>{}</fieldset><fieldset><legend>右の比較先</legend>{}</fieldset></div>
{}<button id=compare-now>並べて見る</button><a id=reverse href="{}">左右を交換</a><a id=to-results href=#comparison>表示中の結果へ</a></form>
<section id=comparison><h2>{}　{}</h2><p id=difference class=highlight>{}</p><div class=pair>"#,
        text(&doc["scope"]["target_ref"]),
        text(&doc["scope"]["branch_id"]),
        point_fields(p, false),
        point_fields(q, true),
        measure_fields(p),
        at(Page::Compare(q, p.condition, p.rev)),
        TITLES[p.component],
        GROUPS[p.series],
        difference(p, q, a, b)
    );
    for (side, label, chosen, seq) in [("left", "左", p, a), ("right", "右", q, b)] {
        let row = chosen.row(seq);
        let input = &row["input"];
        let r = reading(row, chosen.component, chosen.series);
        put!(
            out,
            r#"<article id={side}><div class=kicker>{label}　／　{}</div><h3>{}</h3><p>tick {}　{}</p>
<strong class=number>{}</strong><p>確信度 {}　{}<br>{}</p>
<p>目標の完了確率 {}<br>今回提示された観測　{}<br>価値誤差の比較　{}</p>
<p>終端で照合した栄養の実測　{}<br>自己予測の校正　{}</p>
<a id=open-{side} href="{}#matrix">12成分へ</a>　<a href="{}#observations">入力と根拠へ</a></article>"#,
            CONDITIONS[chosen.condition],
            chosen.label(),
            input["at"]["core_step"],
            clock(&input["at"]["time"]),
            r.value,
            r.confidence,
            r.note,
            reason(chosen, &r),
            input["goals"][0]["prediction"]["probability"],
            input["observations"].as_array().unwrap().len(),
            if chosen.rev == 13 {
                "身体と安全"
            } else {
                "新規比較なし"
            },
            seq["nutrition_after"],
            if chosen.condition == 0 {
                "未校正"
            } else {
                "合成仮定"
            },
            chosen.href(),
            chosen.href()
        );
    }
    out.push_str("</div></section>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn incomplete_inputs_are_distinct_from_known_zero() {
        let row = json!({"projection":{
            "current":{"values":{"recent_prediction_error":0.0,"expected_reciprocity":0.0},
                "input_missing_mask":{"recent_prediction_error":true,"expected_reciprocity":false},
                "confidence":{"recent_prediction_error":0.0,"expected_reciprocity":0.0}},
            "slow":{"values":{"recent_prediction_error":-0.000515195},
                "input_missing_mask":{"recent_prediction_error":true},"confidence":{"recent_prediction_error":0.0025}}}});
        assert_eq!(reading(&row, 11, 0).class, "absent");
        assert_eq!(reading(&row, 10, 0).class, "known");
        assert_eq!(reading(&row, 11, 3).class, "held");
    }

    #[test]
    fn signed_subset_requires_common_axes_and_compatible_profiles() {
        let a = json!({"profile":{"version":1},"rows":[{"projection":{"current":{
            "values":{"recent_prediction_error":-0.05},"confidence":{"recent_prediction_error":0.25},
            "input_missing_mask":{"recent_prediction_error":true}}},
            "audit":{"deliveries":[{"feedback":{"comparable":[true,true,false,false,false,false,false,false]}}]}}]});
        let mut b = a.clone();
        let p = Point {
            component: 11,
            rev: 2,
            ..LAST
        };
        assert!(difference(p, p, &a, &b).contains("2軸のみ"));
        b["profile"]["version"] = json!(2);
        assert!(difference(p, p, &a, &b).contains("保留"));
        b["profile"] = a["profile"].clone();
        b["rows"][0]["audit"]["deliveries"][0]["feedback"]["comparable"][1] = json!(false);
        assert!(difference(p, p, &a, &b).contains("保留"));
    }
}
