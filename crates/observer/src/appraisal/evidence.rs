use super::*;

pub(super) fn show(out: &mut String, p: Point, seq: &V, doc: &V) {
    let row = p.row(seq);
    update(out, p, seq);
    candidates(out, p, row);
    progress(out, p, row);
    weights(out, p, seq);
    observations(out, p, row);
    feedback(out, p, seq);
    provenance(out, p, seq, doc);
}

fn update(out: &mut String, p: Point, seq: &V) {
    let row = p.row(seq);
    let audit = &row["audit"];
    let k = p.component;
    let key = COMPONENTS[k];
    put!(
        out,
        r#"<section id=update><div class=kicker>{}　／　{key}</div><h2>{}の更新</h2>
<p>三群は毎周期更新します。前値に「持続項と前値の差 × α」と「刺激の合計 × 刺激係数」を足し、範囲内に収めます。α は 1 − exp(−0.1 秒 / 時定数) です。確信度も別々に更新します。</p>
<p class=highlight id=parts>持続項 {}　確信度項 {}<br>刺激合計 {}　確信度の刺激合計 {}</p>"#,
        p.label(),
        TITLES[k],
        audit["continuous"][k],
        audit["continuous_confidence"][k],
        audit["impulse"][k],
        audit["confidence_impulse"][k]
    );
    if audit["deliveries"] == serde_json::json!([]) {
        out.push_str("<p>今回の観測・想起はありません。</p>");
    }
    for (i, d) in audit["deliveries"].as_array().unwrap().iter().enumerate() {
        let recall = d["recall_key"].is_string();
        let observation = if recall {
            &seq["rows"][11]["input"]["observations"][0]
        } else {
            &row["input"]["observations"][i]
        };
        put!(
            out,
            r#"<p id=stimulus-{i}><strong>{}　{}</strong>　{}　重要度 {}　観測の確信度 {}<br>刺激 {}　確信度の刺激 {}　<a href=#observations>初回と重複を確認</a></p>"#,
            text(&d["event_id"]),
            if recall {
                "想起・元の刺激の 0.2 倍"
            } else {
                "観測"
            },
            if d["duplicate"] == true {
                "重複のため加算なし"
            } else {
                "初回"
            },
            observation["importance"],
            observation["confidence"],
            d["impulse"][k],
            d["confidence_impulse"][k]
        );
    }
    out.push_str("<p>観測の刺激は値 × 重要度 × 観測の確信度。確信度への刺激は成分の確信度 × 重要度です。最後の刺激元は群全体の記録です。</p><div class=three>");
    for g in 1..4 {
        let group = &row["projection"][SERIES[g]];
        let (v, c) = if p.rev > 2 {
            let prior = &p.version(p.rev - 1).row(seq)["projection"][SERIES[g]];
            (text(&prior["values"][key]), text(&prior["confidence"][key]))
        } else {
            ("初期値 0".into(), "初期値 0".into())
        };
        put!(
            out,
            r#"<article id=update-{g}><h3>{}　{} 秒</h3>
<p>刺激係数 {}　更新 AI {} ms<br>群の最終刺激元　{}</p>
<p>値　{v} → <b>{}</b><br>確信度　{c} → <b>{}</b></p></article>"#,
            GROUPS[g],
            group["tau_ms"].as_u64().unwrap() / 1000,
            [0., 0.2, 0.05, 0.01][g],
            group["last_update_sim_time_ms"],
            text(&group["last_impulse_event_id"]),
            group["values"][key],
            group["confidence"][key]
        );
    }
    out.push_str("</div><a href=#history>点図に戻る ↑</a></section>");
}

fn candidates(out: &mut String, p: Point, row: &V) {
    let a = &row["input"]["alternatives"];
    let pr = &row["audit"]["prospects"];
    let c = &row["projection"]["current"]["values"];
    put!(
        out,
        r#"<section id=candidates><div class=kicker>{}　／　予測幅 1 秒</div><h2>候補の見通し</h2>
<p>各候補の効用 U は、直前の相対比重と予測平均 μ の積を八軸で合計した値です。選択中の {} には利得 {} と損失 {} が共に見込まれます。正の寄与と負の寄与の大きさを分けて集計しています。</p>
<div class=three>"#,
        p.label(),
        text(&pr["reference_id"]),
        c["anticipated_gain"],
        c["anticipated_loss"]
    );
    for i in 0..3 {
        let candidate = &a["candidates"][i];
        let u = &pr["utilities"][i];
        put!(
            out,
            r#"<article id=candidate-{i}><div class=kicker>{}　／　{}</div><h3>{}</h3><code>{}</code>
<p>実行可 {}　許可 {}　緊急時も可 {}<br>比較可 {}　発行 {}</p>
<p>U <b>{}</b>　σ {}<br>利得 {}　損失 {}</p>
<table><thead><tr><th>軸</th><th>μ</th><th>不確かさ</th><th>利用</th></tr></thead><tbody>"#,
            ["基準", "接近・選択中", "回避"][i],
            text(&candidate["role"]),
            text(&candidate["id"]),
            text(&candidate["payload_id"]),
            text(&candidate["feasible"]),
            text(&candidate["permitted"]),
            text(&candidate["emergency_allowed"]),
            text(&u["comparable"]),
            if a["issue"]["candidate_id"] == candidate["id"] {
                "あり"
            } else {
                "なし"
            },
            u["u"],
            u["sigma"],
            u["gain"],
            u["loss"]
        );
        for (j, axis) in AXIS_JA.into_iter().enumerate() {
            let estimate = &candidate["axes"][j]["SyntheticControl"];
            put!(
                out,
                "<tr><th scope=row>{axis}</th><td>{}</td><td>{}</td><td>{}</td></tr>",
                estimate["mean"],
                estimate["uncertainty"],
                text(&u["predicted"][j])
            );
        }
        out.push_str("</tbody></table></article>");
    }
    put!(
        out,
        r#"</div><h3>候補間で比べた結果</h3>
<p>U の範囲 {} 〜 {}。選択中の予測の最大の不確かさ σ は {}、欠測は 0 / 8 軸です。σ ÷ 0.25 に欠測率を足した不確実性は {}。制御可能性 {} は U の幅の半分に 1 − 不確実性を掛けた値です。</p>
<p>接近の最大 U は {}、回避は {}。それぞれ基準 {} の U を上回る分の半分が接近 {} と回避 {} への傾きです。</p>
<p>関連度は対象一致率 {} と候補の最大影響 {} の平均を持続項とし、新しい身体変化の信号が上回るときはその信号を現在値に使います。目標の対象が不明な件数は {} 件です。</p>
<p><a id=issued-link href="{}#candidates">発行時の候補へ</a>　<a href=#weights>比重を確認</a>　<a href=#proof>測定構成とモデル</a></p>{}</section>"#,
        pr["extrema"][0],
        pr["extrema"][1],
        pr["sigma"],
        c["uncertainty"],
        c["controllability"],
        pr["engage_max"],
        pr["avoidance_max"],
        text(&pr["base_id"]),
        c["approach_pull"],
        c["avoidance_pull"],
        pr["overlap"],
        pr["impact"],
        pr["unknown_goals"],
        p.version(2).href(),
        raw("今回の予測入力と由来", a)
    );
}

fn progress(out: &mut String, p: Point, row: &V) {
    let goal = &row["input"]["goals"][0];
    let terms = &goal["terms"];
    let progress = &row["audit"]["progress"][0];
    put!(
        out,
        r#"<section id=progress><div class=kicker>{}　／　目標 {}</div>
<h2>目標の期限と進行</h2><p>対象 {}　優先度 {}　成功条件 {}　条項版 {}<br>
期限 AI {} ms　予想所要 {} ms　緊急度 {}</p>
<p id=progress-values>完了確率　{} → {}<br>予測の記録　{} → {}<br>
事象 {}　阻害 {}　{}</p>
<p>同じ目標と期限で、事象前後の完了確率の下がり幅に優先度を掛けます。緊急度は期限までの残り時間から求めます。</p>
<p>この合成列の約束は 0 件です。配達の合意と選択は <a href="{}">別の約束記録</a> で読めます。</p>
<a id=delay href="{}#progress">delay を受領した版 13</a>　<a id=after-delay href="{}#weights">delay を受けた翌周期の圧力（版 14）</a>
{}</section>"#,
        p.label(),
        text(&terms["id"]),
        text(&goal["target"]),
        goal["priority"],
        text(&terms["success"]),
        terms["revision"],
        terms["deadline"]["due_ms"],
        goal["expected_duration_ms"],
        progress["urgency"],
        text(&progress["before"]["probability"]),
        progress["after"]["probability"],
        text(&progress["before"]["payload_id"]),
        text(&progress["after"]["payload_id"]),
        text(&progress["event_id"]),
        text(&progress["block"]),
        text(&progress["status"]),
        at(Page::Promise(3, 5)),
        p.version(13).href(),
        p.version(14).href(),
        raw("目標と事象前後の比較", progress)
    );
}

fn signals(v: &V) -> String {
    format!(
        "接近 {}　約束の隔たり {}　約束の緊急度 {}　計画の緊急度 {}　進行の阻害 {}",
        text(&v["approach_pull"]),
        text(&v["obligation_gap"]),
        text(&v["commitment_urgency"]),
        text(&v["project_urgency"]),
        text(&v["project_block"])
    )
}

fn weights(out: &mut String, p: Point, seq: &V) {
    let row = p.row(seq);
    let issue = &seq["issued"]["go"];
    let w = &row["audit"]["weights"];
    let next = &row["audit"]["next"];
    put!(
        out,
        r#"<section id=weights><div class=kicker>{}　／　八軸</div><h2>直前の信号から次の評価へ</h2>
<p id=signals>版 {} から今回に届いた信号<br>{}</p>
<p class=highlight id=project>計画 project　直前の比重 {}　今回の圧力 {}　今回の相対比重 {}</p>
<p>圧力は前の確定状態から作ります。計画は緊急度 ＋ 阻害 − 0.25。欠測した項の加点はありません。長期比重 × exp(圧力) を八軸で正規化した値が今回の相対比重です。今回の候補評価には直前の比重を使いました。</p>
<div class=axis-table>"#,
        p.label(),
        w["previous_at"]["revision"],
        signals(&w["signals"]),
        w["previous"][7],
        w["pressure"][7],
        w["current"][7]
    );
    for (i, axis) in AXES.into_iter().enumerate() {
        put!(
            out,
            r#"<div id=axis-{i}><h3>{}　<small>{axis}</small></h3>
<dl><dt>発行時の評価用</dt><dd>{}</dd><dt>発行時の選択用</dt><dd>{}</dd><dt>今回の評価用</dt><dd>{}</dd>
<dt>長期の固定比重</dt><dd>{}</dd><dt>圧力の基準値</dt><dd>{}</dd><dt>今回の圧力</dt><dd>{}</dd><dt>今回の相対比重</dt><dd>{}</dd>
<dt>欠測項</dt><dd>{}</dd></dl></div>"#,
            AXIS_JA[i],
            issue["evaluation_weights"][i],
            issue["weights"][i],
            w["previous"][i],
            w["learned"][i],
            [-0.2, -0.2, -0.25, 0., -0.25, -0.25, -0.25, -0.25][i],
            w["pressure"][i],
            w["current"][i],
            text(&w["missing_terms"][i])
        );
    }
    put!(
        out,
        r#"</div><p id=signals-next>次の周期に渡す信号<br>{}</p><div class=steps>"#,
        signals(next)
    );
    if p.rev > 2 {
        put!(
            out,
            r#"<a id=prior-signals href="{}#signals-next">前の版の信号</a>"#,
            p.version(p.rev - 1).href()
        );
    } else {
        out.push_str("版 1 は初期状態です。");
    }
    if p.rev < 15 {
        let following = p.version(p.rev + 1).href();
        put!(
            out,
            r#"<a id=next-weight href="{following}#weights">次の評価用比重</a><a id=next-candidates href="{following}#candidates">次の候補</a>"#
        );
    } else {
        out.push_str("終端より先は未収録です。");
    }
    out.push_str(
        "</div><p>記録に残る参照関係を示しています。介入による効果は調べていません。</p></section>",
    );
}

fn beta(b: &V) -> String {
    format!(
        "Beta({}, {})　証拠量 {}　{} 件　最終根拠 {}",
        b["a"],
        b["b"],
        b["effective"],
        b["count"],
        text(&b["last_event"])
    )
}
fn observations(out: &mut String, p: Point, row: &V) {
    let input = &row["input"];
    let audit = &row["audit"];
    let current = &row["projection"]["current"];
    let key = &audit["beta_before"]["key"];
    put!(
        out,
        r#"<section id=observations><div class=kicker>{}　／　本人に届いた範囲</div><h2>応答と記憶の根拠</h2>
<p id=belief>相手 {}　文脈 {}　応答 {}<br>冒頭　{}<br>周期末　{}<br>
期待 {}　確信度 {}　入力欠測 {}</p>
<p>明確な応答を初めて受けた周期の末に分布を更新し、翌周期から期待に使います。人物の評点や関係軸の予測には換算しません。</p>"#,
        p.label(),
        text(&key["person"]),
        text(&key["context"]),
        text(&key["kind"]),
        beta(&audit["beta_before"]),
        beta(&audit["beta_after"]),
        current["values"]["expected_reciprocity"],
        current["confidence"]["expected_reciprocity"],
        text(&current["input_missing_mask"]["expected_reciprocity"])
    );
    if p.rev < 13 {
        out.push_str("<p>この版までに受け取った観測や想起はありません。</p>");
    }
    for (i, d) in audit["deliveries"].as_array().unwrap().iter().enumerate() {
        let again = d["duplicate"] == true;
        let first = &d["first_at"];
        let when = first["revision"].as_u64().unwrap() as usize;
        if d["recall_key"].is_string() {
            let recall = &input["recalls"][0];
            put!(
                out,
                r#"<article id=recall><h3>想起　{}　{}</h3><p>記憶 {}　元の事象 {}<br>
初回は版 {}　{}<br>関連度への刺激 {}</p><a id=memory-source href="{}#event-0">最初に届いた観測へ</a></article>"#,
                text(&recall["key"]),
                if again { "重複" } else { "初回" },
                text(&recall["episode"]),
                text(&recall["event_id"]),
                when,
                clock(&first["time"]),
                d["impulse"][0],
                p.version(13).href()
            );
        } else {
            let o = &input["observations"][i];
            let source = &o["stream"];
            put!(
                out,
                r#"<article id=event-{i}><h3>観測　{}　{}</h3>
<p>{}　記憶 {}　証拠 {}<br>観測源 {}　起動 {}　連番 {}　重要度 {}　確信度 {}</p>
<p>発生　{}<br>実測　{}<br>受領　{}<br><a id=first-{i} href="{}#event-{i}">初回適用　版 {when}　{}</a></p>"#,
                text(&o["event_id"]),
                if again { "重複" } else { "初回" },
                text(&o["provenance"]),
                text(&o["episode"]),
                text(&o["evidence_ref"]),
                text(&source["source_id"]),
                text(&source["source_boot_id"]),
                source["source_seq"],
                o["importance"],
                o["confidence"],
                clock(&o["occurred"]),
                clock(&o["measured"]),
                clock(&o["received"]),
                p.version(when).href(),
                clock(&first["time"])
            );
            if let Some(body) = o["body"].as_object() {
                put!(
                    out,
                    r#"<p>応答 {}（明示的な否定）　結果 {}<br>
健康 {} → {}　栄養 {} → {}<br>今回採用した身体変化の信号 {}　関連度への刺激 {}</p>"#,
                    text(&o["response"]["answer"]),
                    text(&o["response"]["outcome_id"]),
                    body["before"]["health_fraction"],
                    body["after"]["health_fraction"],
                    body["before"]["nutrition_fraction"],
                    body["after"]["nutrition_fraction"],
                    text(&d["bodily_signal"]),
                    d["impulse"][0]
                );
            }
            put!(out, "{}</article>", raw("観測の全項目", o));
        }
    }
    put!(
        out,
        r#"<div class=steps><a id=to-origin href="{}#candidates">予測の発行へ</a>
<a id=to-seen href="{}#event-0">seen の受領へ</a><a id=to-recall href="{}#recall">最初の想起へ</a>
<a href=#history>選択点に戻る ↑</a></div></section>"#,
        p.version(2).href(),
        p.version(13).href(),
        p.version(14).href()
    );
}

fn feedback(out: &mut String, p: Point, seq: &V) {
    let received = &seq["rows"][11];
    let seen = &received["input"]["observations"][0];
    let result = &seen["feedback"];
    let applied = &received["audit"]["deliveries"][0];
    let matched = &applied["feedback"];
    let issue = &seq["issued"]["go"];
    let prediction = &issue["prediction"];
    let current = &received["projection"]["current"];
    put!(
        out,
        r#"<section id=feedback><div class=kicker>管理者用　／　{} の終端で照合</div>
<h2>発行から実測、受領まで</h2><p>ここからは後続の記録も使います。下の実測を本人が知るのは版 {} です。</p>
<p id=forecast>行為 {}　予測 {}　候補 {}　記録 {}　到達点 {}<br>由来 {}　外部証拠への直接の信用 {}<br>
結果 {}　記録 {}　確認 {}　根拠 {}</p>
<table id=clocks><thead><tr><th scope=col>段階</th><th scope=col>AI ms</th><th scope=col>世界 ms</th></tr></thead><tbody>"#,
        CONDITIONS_JA[p.condition],
        applied["first_at"]["revision"],
        text(&prediction["action_id"]),
        text(&prediction["prediction_id"]),
        text(&prediction["candidate_id"]),
        text(&prediction["payload_id"]),
        text(&prediction["milestone"]),
        text(&issue["provenance"]),
        text(&issue["direct_external_evidence_credit"]),
        text(&result["outcome_id"]),
        text(&result["record_id"]),
        text(&result["attribution"]),
        text(&result["evidence_event"])
    );
    for (stage, when) in [
        ("発行", &prediction["origin"]["at"]["time"]),
        ("受理", &issue["acceptance"]),
        ("実行", &issue["execution"]),
        ("結果発生", &seen["occurred"]),
        ("実測", &seen["measured"]),
        ("受領", &seen["received"]),
        ("初回適用", &applied["first_at"]["time"]),
    ] {
        put!(
            out,
            "<tr><th scope=row>{stage}</th><td>{}</td><td>{}</td></tr>",
            when["ai_ms"],
            when["world_ms"]
        );
    }
    put!(
        out,
        r#"</tbody></table>
<h3>版 13 の価値誤差</h3>
<p id=nutrition>栄養 {} → 予測 {} ／ 実測 {}　疲労 {} → {}<br>身体項の予測 {}　実測 {}</p>
<p>各寄与は適用直前の比重 ×（実測 − 発行時の予測）÷ 2 です。測定法と構成が一致する軸を使い、他の軸の比重を再配分しません。</p>
<div class=axis-table>"#,
        seq["nutrition_before"],
        seq["predicted_nutrition"],
        seq["nutrition_after"],
        seq["fatigue_before"],
        seq["fatigue_after"],
        seq["predicted_body"],
        seq["measured_body"]
    );
    for (i, label) in AXIS_JA.into_iter().enumerate() {
        let measure = &seq["profile"]["axes"][i];
        put!(
            out,
            r#"<div id=contribution-{i}><strong>{label}　{}</strong><p>{}　{}<br>予測 {}　実測 {}<br>直前の比重 {}<br>比較可 {}　寄与 {}</p></div>"#,
            text(&measure["method"]),
            text(&measure["normalization"]),
            text(&measure["composition"]),
            issue["axes"][i]["SyntheticControl"]["mean"],
            text(&result["axes"][i]["value"]),
            received["audit"]["weights"]["previous"][i],
            text(&matched["comparable"][i]),
            text(&matched["terms"][i])
        );
    }
    let features = &seq["profile"]["features"];
    let dist = &issue["distribution"];
    put!(
        out,
        r#"</div><p class=highlight id=value-error>身体と安全の 2 / 8 軸　{}　価値誤差 {}　確信度 {}　一部欠測</p>
<h3>版 13 の自己予測</h3><p>発行時の分布と本人に帰属した実測を突き合わせます。連続値では幅で割った絶対差、カテゴリでは 1 − 実測カテゴリの予測確率を使い、特徴の確信度で加重平均します。</p>
<p id=features>{}（{} 〜 {}）　平均 {}　実測 {}　確信度 {}　誤差 {}<br>
{}（{}）　確率 {}　実測 {}　確信度 {}　誤差 {}</p>
<p class=highlight id=self-error>{}　{}　自己誤差の保存値 {}　確信度 {}　入力欠測 {}</p>
<p>自己推定と実測の差を示しています。この記録から発話や主観的経験は判定できません。</p>
<a id=apply-source href="{}#observations">受領時の根拠へ</a>　<a id=error-compare href="{}">栄養の条件を比較</a>
{}</section>"#,
        text(&matched["value_status"]),
        current["values"]["recent_prediction_error"],
        current["confidence"]["recent_prediction_error"],
        text(&features["continuous_id"]),
        features["min"],
        features["max"],
        dist["continuous_mean"],
        result["continuous"]["value"],
        result["continuous"]["confidence"],
        text(&matched["feature_errors"][0]),
        text(&features["category_id"]),
        text(&features["categories"]),
        text(&dist["probabilities"]),
        text(&result["category"]["value"]),
        result["category"]["confidence"],
        text(&matched["feature_errors"][1]),
        if p.condition == 0 {
            "未校正のため保留"
        } else {
            "合成校正を仮定"
        },
        text(&matched["self_status"]),
        current["values"]["self_discrepancy"],
        current["confidence"]["self_discrepancy"],
        text(&current["input_missing_mask"]["self_discrepancy"]),
        p.version(13).href(),
        at(Page::Compare(
            Point {
                condition: 1,
                rev: 13,
                component: 11,
                series: 0
            },
            2,
            13
        )),
        raw("終端の発行記録", &seq["issued"])
    );
}

fn provenance(out: &mut String, p: Point, seq: &V, doc: &V) {
    let model = &seq["profile"]["predictor"];
    put!(
        out,
        r#"<section id=proof><div class=kicker>{}　／　{}</div>
<h2>出典と再開点</h2><div id=hashes>モデル SHA-256<code>{}</code>入力仕様 SHA-256<code>{}</code></div>
<p>再開した列と連続した列の終端は同一です。same_bytes = {}。以下は保存点の SHA-256 で、保存状態の本体はこの例に含まれません。</p>"#,
        p.label(),
        text(&doc["format"]),
        digest(&model["model_sha256"]),
        digest(&model["input_schema_sha256"]),
        seq["same_bytes"]
    );
    for (i, a) in [
        &seq["resumed_from"][0],
        &seq["resumed_from"][1],
        &seq["final"],
    ]
    .into_iter()
    .enumerate()
    {
        let stamp = &a["at"];
        let rev = stamp["revision"].as_u64().unwrap() as usize;
        put!(
            out,
            r#"<p id=anchor-{i}><a href="{}">{}　版 {rev}</a>　{}<code>{}</code></p>"#,
            p.version(rev).href(),
            if i == 2 { "終端" } else { "再開点" },
            clock(&stamp["time"]),
            digest(&a["sha256"])
        );
    }
    let row = p.row(seq);
    for (label, v) in [
        ("この版の全入力", &row["input"]),
        ("12成分と三群の投影", &row["projection"]),
        ("この版の監査記録", &row["audit"]),
        ("条件と測定仕様", &seq["profile"]),
        ("再開点の全項目", &seq["resumed_from"]),
        ("終端の全項目", &seq["final"]),
        (
            "3条件の符号付き誤差（仮定、栄養変更、未校正の順）",
            &doc["synthetic"]["signed_errors"],
        ),
    ] {
        out.push_str(&raw(label, v));
    }
    out.push_str("<a href=#history>選択点に戻る ↑</a></section>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_closes_the_seven_stage_clock_before_value_error() {
        let mut page = String::new();
        feedback(&mut page, LAST, &V::Null);
        let (_, forecast) = page.split_once("<p id=forecast>").unwrap();
        let (_, clocks) = forecast.split_once("<table id=clocks>").unwrap();
        let (_, body) = clocks.split_once("<tbody>").unwrap();
        let (rows, after) = body.split_once("</tbody></table>").unwrap();
        assert_eq!(rows.matches("<tr>").count(), 7);
        assert_eq!(rows.matches("</tr>").count(), 7);
        assert!(!rows.contains("<h3>"));
        assert!(
            after
                .trim_start()
                .starts_with("<h3>版 13 の価値誤差</h3>\n<p id=nutrition>")
        );
    }
}
