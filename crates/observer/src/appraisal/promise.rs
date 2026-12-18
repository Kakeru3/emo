//! T04p is an independent sequence. Do not index synthetic by its clocks.
use super::*;

pub(super) fn show(out: &mut String, archive: &Archive, left: usize, right: usize) {
    let doc = &archive.files[0].value;
    out.push_str(r#"<h1>本人の約束</h1><p>配達の記録　／　合意と判断の時点をたどります。対象評価の3条件とは別の系列です。</p>
<h2>本人が読めた範囲</h2><p>左に開く時点を選んでください。世界と AI の時刻はミリ秒です。</p><div class=reads>"#);
    for (i, id) in READS.into_iter().enumerate() {
        let view = &archive.files[i + 2].value;
        if i == 7 {
            out.push_str("</div><p class=branch>E からの別読取　同じ直前状態から F と異なる世界時刻で読みました。</p><div class=reads>");
        }
        put!(
            out,
            r#"<a id=read-{id} href="{}"{}><strong>{id}</strong>　受領版 {}<small>世界 {}　AI {}</small></a>"#,
            at(Page::Promise(i, right)),
            flag(i == left),
            view["read_revision"],
            view["clock"]["world_ms"],
            view["clock"]["ai_ms"]
        );
    }
    put!(
        out,
        r#"</div><form method=get><input type=hidden name=page value=promise>{}{}
<button id=read-now>二点を開く</button><a id=swap href="{}">左右を交換</a></form>
<div class=index><a id=open-terms href=#terms>合意と期限</a><a href=#decision>選択時の判断</a><a href=#votes>票と証拠</a><a href=#gap>隔たりと比重</a><a href=#sources>読取の原本</a></div><p>各読取の版と時計を保ったまま並べます。条項や証拠が異なるため、状態の数値差は出しません。</p>"#,
        select("left", "左の読取", &READS, &READS, left),
        select("right", "右の読取", &READS, &READS, right),
        at(Page::Promise(right, left))
    );
    for (id, title) in [
        ("terms", "当時の合意と期限"),
        ("decision", "選択時の判断記録"),
        ("votes", "本人に届いた票と証拠"),
        ("gap", "約束の隔たりと比重"),
        ("sources", "読取ごとの出典"),
    ] {
        put!(out, r#"<section id={id}><h2>{title}</h2><div class=pair>"#);
        for (side, j) in [("left", left), ("right", right)] {
            let file = &archive.files[j + 2];
            let row = archive::delivery(doc, j);
            let view = &file.value;
            put!(
                out,
                r#"<article id="{id}-{side}"><div class=kicker>{}　{}　／　受領版 {}</div><h3>評価版 {}　tick {}</h3><p>{}</p>"#,
                if side == "left" { "左" } else { "右" },
                READS[j],
                view["read_revision"],
                row["clock"]["revision"],
                row["clock"]["core_step"],
                clock(&view["clock"])
            );
            match id {
                "terms" => terms(out, view, row),
                "decision" => decision(out, view),
                "votes" => votes(out, archive, view, side),
                "gap" => gap(out, row),
                _ => {
                    put!(
                        out,
                        r#"<p>解釈 {}　保存する標準出力の SHA-256<code>{}</code>
再直列化した読取の view_sha256<code>{}</code></p>
<a href="{}" download>読取 {} の原本を保存</a>{}{}</article>"#,
                        text(&view["interpretation_version"]),
                        file.hash,
                        text(&row["view_sha256"]),
                        file.name,
                        READS[j],
                        raw("読取の全文", view),
                        raw("対象評価で使用した投影と比重", row)
                    );
                    continue;
                }
            }
            out.push_str("</article>");
        }
        out.push_str("</div><div class=index><a href=#top>読取を選ぶ ↑</a><a class=decision-link href=#decision>判断</a><a class=votes-link href=#votes>票と証拠</a><a class=gap-link href=#gap>隔たり</a><a class=source-link href=#sources>出典</a></div></section>");
    }
    out.push_str("<section><h2>管理者用の全受領記録</h2><p>選択中の時点では未着の票や後日の判断も含みます。</p>");
    out.push_str(&raw("全8件の受領記録", &archive.files[1].value));
    out.push_str("</section>");
}
fn terms(out: &mut String, view: &V, row: &V) {
    let c = &row["input"];
    let t = &c["terms"];
    let rev = t["revision"].as_u64().unwrap() as usize;
    let state = &view["state"];
    let v = &state["versions"][rev - 1];
    let ask = &state["proposals"]["ask"];
    let status = match row["status"].as_str().unwrap() {
        "active" => "履行を待つ",
        "unknown" => "期限を過ぎ、履行の確認を保留",
        _ => "履行を確認",
    };
    put!(
        out,
        r#"<strong class=number>期限　世界 {} ms</strong><p>条項版 {}　{}（{}）<br>合意を知った受領版 {}<br>成立の証拠　{}</p>
<p>約束 {}　成功条件 {}<br>引受人 {}　相手 {}<br>変更に必要な同意　{}</p>"#,
        t["deadline"]["due_ms"],
        rev,
        status,
        text(&row["status"]),
        v["known_at_revision"],
        text(&v["agreement_event_ids"]),
        text(&t["id"]),
        text(&t["success"]),
        text(&c["promisor"]),
        text(&c["counterparties"]),
        text(&c["required_authorizers"])
    );
    if !ask.is_null() {
        put!(
            out,
            r#"<p>変更の提案 {}　世界 {} ms へ<br>{}（{}）　{} 票</p>"#,
            text(&ask["proposed"]["event_id"]),
            ask["change"]["terms"]["deadline"]["due_ms"],
            if ask["consent"] == "agreed" {
                "全員が同意"
            } else {
                "回答待ちで旧期限を維持"
            },
            text(&ask["consent"]),
            ask["replies"].as_array().unwrap().len()
        );
    } else {
        out.push_str("<p>変更依頼は届いていません。</p>");
    }
    if row["status"] == "fulfilled" {
        let mark = &v["findings"][0][0];
        put!(
            out,
            "<p>履行 {}　条項版 {}<br>発生 {}<br>受領 {}</p>",
            text(&mark["event_id"]),
            rev,
            clock(&mark["occurred"]),
            clock(&mark["received"])
        );
    }
}
fn decision(out: &mut String, view: &V) {
    let d = &view["state"]["decisions"][0];
    if d.is_null() {
        out.push_str("<p>この時点の受領範囲に判断記録はありません。</p>");
        return;
    }
    put!(
        out,
        r#"<strong class=number>選択　{}</strong>
<p>{}　受領版 {} の記録<br>判断で参照した受領版 {}　条項版 {}<br>当時の期限　世界 {} ms<br>
当時の証拠 {} 件　{}</p>
<table><thead><tr><th scope=col>候補と予測 ID</th><th scope=col>実行可</th><th scope=col>完了見込<br>世界 ms</th></tr></thead><tbody>"#,
        text(&d["selected_action"]),
        text(&d["trace"]["event_id"]),
        d["trace"]["received_revision"],
        d["read_revision"],
        d["terms_revision"],
        d["terms"]["deadline"]["due_ms"],
        d["read_event_ids"].as_array().unwrap().len(),
        text(&d["read_event_ids"])
    );
    for candidate in d["candidates"].as_array().unwrap() {
        put!(
            out,
            r#"<tr class="{}"><th scope=row>{}<small>{}</small></th><td>{}</td><td>{}</td></tr>"#,
            if candidate["action_id"] == d["selected_action"] {
                "picked"
            } else {
                "other"
            },
            text(&candidate["action_id"]),
            text(&candidate["forecast_ref"]),
            text(&candidate["feasible"]),
            candidate["predicted_completion_ms"]
        );
    }
    out.push_str(
        "</tbody></table><p>判断時の期限と証拠は、その時に参照した受領版のまま残ります。</p>",
    );
}
fn votes(out: &mut String, archive: &Archive, view: &V, side: &str) {
    let count = view["read_revision"].as_u64().unwrap() as usize;
    if count >= 7 {
        put!(
            out,
            "<a id=to-late-{side} href=#receipt-{side}-6>後から届いた lee の票へ</a>"
        );
    }
    for (i, r) in archive.files[1].value["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .take(count)
        .enumerate()
    {
        let e = &r["event"];
        let action = match e["action"]["type"].as_str() {
            Some("offer") => "提案",
            Some("respond_to_offer") => "受諾",
            Some("propose") => "変更依頼",
            Some("respond") => "変更に同意",
            Some("decide") => "判断",
            _ => "履行の観測",
        };
        put!(
            out,
            r#"<div id=receipt-{side}-{i}><p><strong>受領版 {}　{}　{action}</strong><br>
{}　{}　{}<br>発生 {}<br>受領 {}</p>{}</div>"#,
            r["revision"],
            text(&e["actor"]),
            text(&e["event_id"]),
            text(&e["evidence_ref"]),
            text(&e["origin"]),
            clock(&e["occurred"]),
            clock(&r["received"]),
            raw("この原票を開く", r)
        );
    }
}
fn gap(out: &mut String, row: &V) {
    let t = &row["terms"][0];
    let w = &row["weights"];
    let input = &row["input"];
    put!(
        out,
        r#"<strong class=number>隔たり　{}</strong><p>入力欠測 {}　{}<br>根拠　{}</p>
<p>例で補った所要 {} ms　重要度 {}<br>緊急度 {}　計算用の完了確率 {}</p>
<p>{}</p>
<p>約束軸　直前の版 {}<br>圧力に入る前回の緊急度 {}<br>前回の隔たり {}<br>今回の圧力 {}<br>直前の相対比重 {}<br>今回の相対比重 {}</p>"#,
        row["gap"],
        text(&row["missing"]),
        text(&t["status"]),
        text(&t["evidence"]),
        input["expected_duration_ms"],
        input["importance"],
        text(&t["urgency"]),
        text(&t["probability"]),
        if row["missing"] == true {
            "完了確率が不明のため代替値を使いました。完了見込時刻から確率を推定していません。代替値で求めた隔たりは次の圧力から外れます。"
        } else {
            "履行済みのため計算対象から除外。残る約束はなく、既知の 0 です。"
        },
        w["previous_at"]["revision"],
        text(&w["signals"]["commitment_urgency"]),
        text(&w["signals"]["obligation_gap"]),
        w["pressure"][5],
        w["previous"][5],
        w["current"][5]
    );
    out.push_str("<p>緊急度は 1 − 期限までの残り時間 ÷ 所要時間を 0 〜 1 に収めた値です。隔たりは緊急度 ×（1 − 完了確率）です。</p>");
    out.push_str(&raw("八軸の前後比重と欠測項", w));
}
