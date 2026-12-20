use super::*;

const AXES: [&str; 8] = [
    "body_balance",
    "safety",
    "mastery",
    "learning_progress",
    "relationship",
    "commitment",
    "agency",
    "project",
];

fn value(v: &V) -> String {
    if v.is_null() {
        "なし".into()
    } else {
        json(v)
    }
}

pub(super) fn episode_rev(a: &Archive, p: Point, episode: &V) -> usize {
    (1..=p.rev)
        .find(|&r| {
            let src = &a.frame(p.profile, r)["source"];
            src["phase"] == "settled"
                && src["frame_sha256"] == episode["receipt_frame"]
                && src["inputs"][0] == episode["accepted_result_event"]
        })
        .expect("episodes checked within this history")
}

impl Screen<'_> {
    pub(super) fn life(&self, s: &mut String) {
        self.memory(s);
        self.scene(s);
        self.choice(s);
        self.effect(s);
        self.forecast(s);
        self.feedback(s);
        self.report(s);
    }

    fn memory(&self, s: &mut String) {
        let p = self.p;
        put!(
            s,
            r#"<section class="panel" id="memory"><h2>想起の経路 · 版 {}　{}　pass {}</h2>"#,
            p.rev,
            p.profile,
            p.pass
        );
        if let Some(pass) = self.pass {
            if let Some(search) = output(self.frame, pass, "memory") {
                put!(
                    s,
                    r##"<p>この選択以前の受理 {} 件から、意図の候補を手掛かりに検索。
<a href="#use-memory">memory の局所入力と検索出力</a> · cue {}</p>"##,
                    array(&self.frame["episodes"]).len(),
                    token(&search["cue"])
                );
                let episode = &search["episode"];
                if episode.is_null() {
                    s.push_str("<p>該当する経験なし。共有する想起はありません。</p>");
                } else {
                    let rev = episode_rev(self.a, p, episode);
                    let old = &self.a.frame(p.profile, rev)["source"];
                    put!(
                        s,
                        r#"<p>検索時刻 {} ms　← <a href="{}">受理 版 {rev}・{} ms・{}</a>
　行為 {}　変化量 {}</p><p>receipt_frame <code>{}</code></p>"#,
                        pass["sim_ms"],
                        jump(p, rev, "effect"),
                        old["sim_ms"],
                        token(&episode["accepted_result_event"]),
                        token(&episode["action"]),
                        episode["delta"],
                        token(&episode["receipt_frame"])
                    );
                    if p.profile == "TwoPass" {
                        let next = &self.frame["passes"][1];
                        let item = slot(next, "recall").unwrap();
                        let q = Point { pass: 2, ..p };
                        put!(
                            s,
                            r#"<p><a href="{}">pass 1・memory の出力</a> → <a href="{}">pass 2・recall 枠 {}</a> → "#,
                            focus_url(Point { pass: 1, ..p }, "memory", "use-memory"),
                            focus_url(q, "recall", &format!("slot-{}", item["id"])),
                            item["id"]
                        );
                        for reader in readers(next, item) {
                            put!(
                                s,
                                r#"<a href="{}">{reader}</a> "#,
                                focus_url(q, reader, &format!("use-{reader}"))
                            );
                        }
                        s.push_str("が使用。self_model は想起を直接読みません。</p>");
                    } else if p.profile == "BlockRecall" {
                        s.push_str("<p>検索結果は残ります。遮断により recall 枠への共有も読み手もありません。</p>");
                    } else {
                        s.push_str("<p>pass 2 は構成にないため、recall 枠への共有も読み手もありません。</p>");
                    }
                }
            } else {
                s.push_str("<p>この版の memory は実行記録なし。理由は未記録です。</p>");
            }
        } else {
            s.push_str("<p>pass 2 は構成にないため、当該回の検索記録はありません。</p>");
        }
        s.push_str("</section>");
    }

    fn scene(&self, s: &mut String) {
        let src = self.source;
        let f = self.frame;
        let origin = self.a.origin(self.p.rev);
        put!(
            s,
            r#"<section class="panel" id="scene"><h2>合成世界と本人の観測 · 版 {}</h2>
<p>AI {} ms　エネルギー {}　連番 {}　身体の世代 {}</p>
<p>身体 body_ref <code>{}</code>　<a href="{}">確定した原状態</a></p>"#,
            self.p.rev,
            src["sim_ms"],
            src["body"]["energy"],
            src["body"]["sequence"],
            f["embodiment_epoch"],
            token(&f["body_ref"]),
            self.origin_url("state")
        );
        if let Some(event) = array(&origin["inputs"]).first() {
            put!(
                s,
                r#"<p>原入力 <a href="{}">{}</a>　適用 版 {}　順番 {}　取込連番 {}</p>
<p>世界 {}　世代 {}　boot {}　生成元 {}　boot {}　連番 {}</p>"#,
                self.origin_url("input"),
                token(&src["inputs"][0]),
                self.p.rev,
                event["position"],
                event["ingest_seq"],
                token(&event["world_id"]),
                event["world_epoch"],
                token(&event["world_boot_id"]),
                token(&event["source_id"]),
                token(&event["source_boot_id"]),
                event["source_seq"]
            );
            if src["phase"] == "settled" {
                put!(
                    s,
                    "<p>行為時の AI 時計 {} ms。結果入力をこの版で受理しました。</p>",
                    src["receipt"]["intent"]["sim_ms"]
                );
            }
        } else {
            s.push_str("<p>参照器の初期値です。外部入力・観測時刻の記録はありません。</p>");
        }
        s.push_str(r##"<p class="note">受理までの実時間や独立した世界時計は未収録です。現在の世界レジスタは参照しません。
経過・原入力・新規信用は<a href="#counts">版ごと</a>に一度だけ数えます。観測間の状態、疲労・潜在時間の更新量は未収録です。</p></section>"##);
    }

    fn choice(&self, s: &mut String) {
        let p = self.p;
        let trace = &self.a.file("target", p.rev, "state").value["trace"];
        put!(
            s,
            r#"<section class="panel" id="choice"><h2>原行為の候補と採否 · 版 {}</h2>"#,
            p.rev
        );
        if trace.is_null() {
            s.push_str("<p>選択版ではないため、今回の候補記録はありません。</p>");
        } else {
            let c = &trace["choice"];
            put!(
                s,
                r#"<p>選択前の Core 版 input_revision {}　AI {} ms　採用 <b>{}</b>。順位は原記録の順です。
個別制約の内訳は未収録です。</p><div class="pair">"#,
                trace["input_revision"],
                trace["sim_ms"],
                token(&c["selected"])
            );
            for (i, row) in array(&c["ranking"]).iter().enumerate() {
                let flag = if row["id"] == c["selected"] {
                    "採用"
                } else {
                    "不採用"
                };
                put!(
                    s,
                    r#"<article class="score"><h3>第{}位 · {}　{flag}</h3><p>許容 admissible {}　評点 score {}</p>
<p>予測の不確実性 {}　中断費用 {}</p><p>効用 q <code>{}</code></p></article>"#,
                    i + 1,
                    token(&row["id"]),
                    row["admissible"],
                    row["score"],
                    row["predicted_uncertainty"],
                    row["interruption_cost"],
                    json(&row["q"])
                );
            }
            s.push_str("</div><h3>八軸の比重と圧力</h3><p>効用 q の添字順です。欠測欄は参照器での入力不足を示します。</p><div class=\"axes\">");
            for (i, name) in AXES.iter().enumerate() {
                let absent = array(&c["pressure"]["missing_terms"][i]);
                let missing = if absent.is_empty() {
                    "なし".into()
                } else {
                    absent.iter().map(token).collect::<Vec<_>>().join("、")
                };
                put!(
                    s,
                    r#"<div><b>{i} · {name}</b><span>前 {} → 選択時 {}</span><span>圧力 {}</span><span>欠測 {missing}</span></div>"#,
                    c["previous_weights"][i],
                    c["current_weights"][i],
                    c["pressure"]["values"][i]
                );
            }
            s.push_str("</div>");
        }
        put!(
            s,
            r#"<h4><a href="{}">原状態</a> の trace</h4>"#,
            self.origin_url("state")
        );
        record(s, trace);
        s.push_str("</section>");
    }

    fn effect(&self, s: &mut String) {
        let p = self.p;
        let src = self.source;
        let intent = &self.frame["pending"]["issued"]["intent"];
        put!(
            s,
            r#"<section class="panel" id="effect"><h2>原意図と結果 · 版 {}</h2>"#,
            p.rev
        );
        if intent.is_null() {
            s.push_str("<p>初期版に原行為はありません。</p>");
        } else {
            let start = number(&intent["revision"]);
            let before = &intent["observation"];
            let sent = self.a.file("target", start, "intent");
            put!(
                s,
                r#"<p><a href="{}">原選択 版 {start}・{} ms</a>　要求 {}　行為 <b>{}</b>　候補 {}</p>
<p>開始 energy {}　連番 {}　<a href="{}">送出原文</a> の SHA-256 <code>{}</code></p>"#,
                jump(p, start, "choice"),
                intent["sim_ms"],
                token(&intent["request"]),
                token(&intent["message_id"]),
                token(&intent["selected"]),
                before["energy"],
                before["sequence"],
                raw_url(p, &sent.name),
                sent.hash
            );
            if src["phase"] == "selected" {
                s.push_str("<p class=\"notice\">この版は結果未確認です。配送の進捗は断定できません。原選択は全条件に共通で、派生の推薦は未送信です。</p>");
            } else {
                let ev = &self.a.origin(p.rev)["settlement"];
                let after = &src["body"];
                let episode = array(&self.frame["episodes"]).last().unwrap();
                put!(
                    s,
                    r#"<p>受理 <a href="{}">{}</a>　energy {} → {}　差 {}　連番 {} → {}</p>
<p>配送取得 epoch {}　確認 epoch {}　世界の連番 {}　<a href="{}">受理の根拠</a>　<a href="{}">世界の根拠</a></p>
<p>結果入力と両根拠は全バイト一致。intent_sha256 は上記の送出原文と照合済みです。受理と行為の成功は別に扱います。</p>
<h4>受理された経験 episode</h4>"#,
                    self.origin_url("input"),
                    token(&src["inputs"][0]),
                    before["energy"],
                    after["energy"],
                    episode["delta"],
                    before["sequence"],
                    after["sequence"],
                    ev["claimed_epoch"],
                    ev["confirmed_epoch"],
                    ev["sequence"],
                    self.origin_url("receipt"),
                    self.origin_url("world")
                );
                record(s, episode);
                if self.pass.is_some() {
                    s.push_str(r##"<p><a href="#use-self_model">self_model の受理出力</a> · extra_evidence_credit=false（追加の経験信用なし）</p>"##);
                }
            }
        }
        if p.rev < self.a.through {
            let (anchor, what) = match token(&src["phase"]) {
                "selected" => ("effect", "受理の根拠"),
                "settled" => ("feedback", "次の観測と誤差"),
                _ => ("choice", "最初の選択"),
            };
            put!(
                s,
                r#"<a id="follow" href="{}">後続の版 {} で{what}を調べる →</a>"#,
                jump(p, p.rev + 1, anchor),
                p.rev + 1
            );
        } else {
            s.push_str("<p>収録範囲の終端です。後続の根拠はありません。</p>");
        }
        s.push_str("</section>");
    }

    fn forecast(&self, s: &mut String) {
        let p = self.p;
        let pending = &self.frame["pending"];
        let issued = &pending["issued"];
        put!(
            s,
            r#"<section id="forecast" class="panel"><h2>行為前の自己予測 · 版 {}　{}</h2>"#,
            p.rev,
            p.profile
        );
        if pending.is_null() {
            s.push_str("<p>発行なし。初期版です。</p>");
        } else {
            let start = number(&issued["intent"]["revision"]);
            put!(
                s,
                r#"<p>版 {start} の最終 pass から保持した発行 · {}　開始 energy {}　AI {} ms</p>
<div class="horizons">"#,
                token(&issued["intent"]["message_id"]),
                issued["intent"]["observation"]["energy"],
                issued["intent"]["sim_ms"]
            );
            for f in array(&issued["forecasts"]) {
                put!(
                    s,
                    "<article><h3>{} 秒後</h3><b>予測 {}</b><p>{}</p></article>",
                    number(&f["horizon_ms"]) / 1000,
                    value(&f["predicted_energy"]),
                    token(&f["status"])
                );
            }
            s.push_str("</div>");
            if pending["receipt"].is_null() {
                s.push_str("<p>受理前です。結果と予測誤差は未確認です。</p>");
            } else {
                put!(
                    s,
                    r#"<p><a href="{}">元の発行</a> に受理が加わりました。次の観測はまだなく、誤差は未確定です。</p>"#,
                    jump(p, start, "forecast")
                );
            }
            if let Some(pass) = self.pass {
                let role = if pending["receipt"].is_null() {
                    "発行候補"
                } else {
                    "以前の発行と受理の照合"
                };
                put!(
                    s,
                    r##"<p>この回の <a href="#use-self_model">self_model 出力</a> · {role}（pass {}）</p>"##,
                    pass["index"]
                );
            }
        }
        self.calibration(s);
        put!(
            s,
            r#"<h4><a href="{}">派生原文</a> の pending · 値とモデル参照</h4>"#,
            self.derived_url("frame")
        );
        record(s, pending);
        s.push_str("</section>");
    }

    pub(super) fn calibration(&self, s: &mut String) {
        let cal = &self.frame["calibration"];
        if cal.is_null() {
            s.push_str("<p>未校正です。unavailable は予測値・モデル参照ともになしです。</p>");
            return;
        }
        for kind in ["fit", "heldout"] {
            let sample = &cal[kind];
            let r = number(&sample["first_revision"]);
            put!(
                s,
                r#"<p><b>{kind}</b> · {} / {}　{}　開始 {}　経過 {} ms　差 {}
　<a href="{}">選択 {r}</a> → <a href="{}">受理 {}</a> → <a href="{}">観測 {}</a></p>"#,
                token(&sample["agent"]),
                token(&sample["branch"]),
                token(&sample["action"]),
                sample["start_energy"],
                sample["elapsed_ms"],
                sample["delta"],
                self.raw(kind, r, "state"),
                self.raw(kind, r + 1, "state"),
                r + 1,
                self.raw(kind, r + 2, "state"),
                r + 2
            );
        }
        s.push_str("<p class=\"note\">heldout_fixture_match は行為・開始値・経過・変化量がそろった合成例との照合です。統計的な校正は未確認です。unavailable は値・モデル参照ともになしです。</p>");
    }

    fn feedback(&self, s: &mut String) {
        let p = self.p;
        let feedback = &self.frame["feedback"];
        put!(
            s,
            r#"<section id="feedback" class="panel"><h2>前回発行と今回の観測 · 版 {}　{}</h2>"#,
            p.rev,
            p.profile
        );
        if let Some(first) = array(feedback).first() {
            let start = number(&first["forecast_revision"]);
            let issued = &self.a.frame(p.profile, start)["pending"]["issued"];
            put!(
                s,
                r#"<p>{}　<a href="{}">発行 版 {start}</a> → <a href="{}">受理 版 {}</a> → 今回　経過 {} ms</p>
<div class="horizons">"#,
                token(&first["action_id"]),
                jump(p, start, "forecast"),
                jump(p, start + 1, "effect"),
                start + 1,
                first["elapsed_ms"]
            );
            for (f, row) in array(&issued["forecasts"]).iter().zip(array(feedback)) {
                let note = if row["observation_energy"].is_null() {
                    "該当時刻の観測なし"
                } else if row["error"].is_null() {
                    "観測あり・予測なし"
                } else {
                    "実測 − 予測"
                };
                put!(
                    s,
                    "<article><h3>{} 秒後</h3><p>予測 {}　実測 {}</p><b>誤差 {}</b><p>{note}</p><small>{}</small></article>",
                    number(&row["horizon_ms"]) / 1000,
                    value(&f["predicted_energy"]),
                    value(&row["observation_energy"]),
                    value(&row["error"]),
                    token(&row["status"])
                );
            }
            s.push_str("</div><p>発行からの経過と、受理後の身体・連番が一致した観測だけを使います。誤差 0 は実測と予測の一致です。</p>");
        } else {
            s.push_str("<p>この版で照合できる前回発行はありません。誤差は未確定です。</p>");
        }
        put!(
            s,
            r#"<h4><a href="{}">派生原文</a> の feedback · 発行元と受理・観測の参照</h4>"#,
            self.derived_url("frame")
        );
        record(s, feedback);
        s.push_str("</section>");
    }

    fn report(&self, s: &mut String) {
        let p = self.p;
        let report = &self.a.file(p.profile, p.rev, "report").value;
        let last = array(&self.frame["passes"]).len();
        put!(
            s,
            r#"<section id="report" class="panel"><h2>本人の自己推定 · 最終 pass {last} の限定投影</h2>
<p>管理情報のうち、最終回の self_model が使った観測から読める項目を取り出したものです。本人の発話は未収録です。
全ての候補状態や主観の真値は示しません。</p>
<p>項目 {} / 8　記憶の根拠 {} / 2　AI {} ms</p>"#,
            array(&report["items"]).len(),
            array(&report["selected_memory_evidence_ids"]).len(),
            report["created_sim_time_ms"]
        );
        if report["source_self_model_id"].is_null() {
            s.push_str(
                "<p>自己モデルの実行記録がないため、self_model ID は null、項目はありません。</p>",
            );
        } else {
            put!(
                s,
                r#"<a href="{}">最終回の入力と出力へ</a>"#,
                focus_url(Point { pass: last, ..p }, "self_model", "use-self_model")
            );
            for item in array(&report["items"]) {
                let explanation = if item["feature_id"] == "own_energy" {
                    "自分のエネルギー"
                } else {
                    "行為後のエネルギー変化"
                };
                put!(
                    s,
                    "<p><b>{explanation} {}</b> · {}　観測 {} ms　確信度 {}　根拠 {}</p>",
                    item["estimate"],
                    token(&item["feature_id"]),
                    item["observed_at_sim_time_ms"],
                    item["confidence"],
                    json(&item["memory_evidence_ids"])
                );
            }
        }
        put!(
            s,
            r#"<h4><a href="{}">読出し時に再構成した report-view</a> · 通常の言語用投影</h4>"#,
            self.derived_url("report")
        );
        record(s, report);
        s.push_str("</section>");
    }
}
