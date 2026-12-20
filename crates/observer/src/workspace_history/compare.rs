use super::*;

// Distinguish a pass-index change (which changes input_digest) from a
// difference in slot values, local evidence or results.
fn contrast(base: &V, pass: &V, k: &str) -> &'static str {
    if SLOTS.contains(&k) {
        return match (slot(base, k), slot(pass, k)) {
            (None, None) => "両方とも枠なし",
            (Some(a), Some(b)) if a == b && readers(base, a) == readers(pass, b) => {
                "共有内容・実使用とも同じ"
            }
            (Some(_), Some(_)) => "共有内容または実使用が異なる",
            (None, Some(_)) => "共有が加わった",
            (Some(_), None) => "共有がなくなった",
        };
    }
    let Some(now) = usage(pass, k) else {
        return "実行記録なし";
    };
    let Some(prior) = usage(base, k) else {
        return "比較元には実行記録なし";
    };
    let pairs = |p: &V, u: &V| {
        array(&u["input_slots"])
            .iter()
            .map(|id| {
                let index = number(id);
                (index, p["slots"][index]["content_ref"].clone())
            })
            .collect::<Vec<_>>()
    };
    let same_inputs =
        pairs(base, prior) == pairs(pass, now) && prior["local_refs"] == now["local_refs"];
    let same_output = prior["output_ref"] == now["output_ref"];
    match (same_inputs, same_output) {
        (true, true) if prior["input_digest"] != now["input_digest"] => {
            "入力参照・出力は同じ。回番号だけ異なる"
        }
        (true, true) => "入力・出力とも同じ",
        (false, true) => "入力だけ異なり、出力は同じ",
        (false, false) => "入力・出力とも異なる",
        (true, false) => "同じ入力参照から異なる出力",
    }
}

impl Screen<'_> {
    pub(super) fn compare(&self, s: &mut String) {
        let p = self.p;
        let src = self.source;
        put!(
            s,
            r#"<section class="panel" id="common"><h2>同版の比較実験 · 版 {}　AI {} ms　{}</h2>
<p>共通の原状態 · {} / {}　energy {}　連番 {}　入力順 {}</p>
<p>身体 <code>{}</code>　世代 {}　<a href="{}">原状態 SHA-256</a> <code>{}</code></p>"#,
            p.rev,
            src["sim_ms"],
            token(&src["phase"]),
            token(&src["agent"]),
            token(&src["branch"]),
            src["body"]["energy"],
            src["body"]["sequence"],
            json(&src["inputs"]),
            token(&self.frame["body_ref"]),
            self.frame["embodiment_epoch"],
            self.origin_url("state"),
            token(&src["frame_sha256"])
        );
        self.calibration(s);
        put!(
            s,
            r#"<p class="note">原行為を選んだ後、同じ原版を3条件で再生しました。原意図は一つです。各列の推薦は未送信です。
各回は OnePass の pass 1 と比較します。入力一式の照合値には回番号も含みます。null は推定なし、no_intent は新しい意図なしです。</p>
<div class="line"><strong>注目を変更</strong>"#
        );
        for k in SLOTS.into_iter().chain(CONSUMERS) {
            put!(
                s,
                r#"<a href="{}#columns"{}>{k}</a>"#,
                href(Point { focus: k, ..p }),
                current(p.focus == k)
            );
        }
        s.push_str("</div></section><div id=\"columns\">");
        for profile in PROFILES {
            self.column(s, profile);
        }
        s.push_str("</div>");
        if p.rev < self.a.through {
            put!(
                s,
                r#"<p><a id="follow" href="{}">後続の版 {} の根拠を比較する →</a></p>"#,
                jump(p, p.rev + 1, "common"),
                p.rev + 1
            );
        }
        put!(
            s,
            r#"<p><a href="{}#focus">選択した条件と回の詳細へ</a></p>"#,
            href(Point {
                compare: false,
                ..p
            })
        );
    }

    fn column(&self, s: &mut String, profile: &'static str) {
        let p = Point { profile, ..self.p };
        let f = self.a.frame(profile, p.rev);
        let info = self.a.profile(profile);
        let intent = &f["pending"]["issued"]["intent"];
        let base = &self.a.frame("OnePass", p.rev)["passes"][0];
        put!(
            s,
            r#"<section class="column {profile}" id="col-{profile}"><div>
<h2>{profile}</h2><strong>{}</strong>　版 {}　writer {}<br>
<code>{}</code></div>"#,
            label(profile),
            p.rev,
            info["frames"][p.rev - 1]["writer_epoch"],
            token(&info["derived_branch"])
        );
        for n in 1..=2 {
            let open = Point {
                compare: false,
                pass: n,
                ..p
            };
            let chosen = if profile == self.p.profile && n == p.pass {
                " chosen"
            } else {
                ""
            };
            put!(
                s,
                r#"<article class="cell{chosen}" id="{profile}-{n}"><h3>pass {n} <small>{profile} · 版 {}</small></h3>"#,
                p.rev
            );
            let Some(pass) = array(&f["passes"]).get(n - 1) else {
                s.push_str("<p>構成にない</p></article>");
                continue;
            };
            let search = output(f, pass, "memory");
            if let Some(out) = search {
                let e = &out["episode"];
                if e.is_null() {
                    s.push_str("<p>記憶検索 · 該当なし</p>");
                } else {
                    let rev = life::episode_rev(self.a, p, e);
                    let old = self.a.frame(profile, rev);
                    put!(
                        s,
                        r#"<p>検索 <a href="{}">{}</a> · 版 {rev} / {} ms</p>"#,
                        jump(open, rev, "effect"),
                        token(&e["accepted_result_event"]),
                        old["source"]["sim_ms"]
                    );
                }
            } else {
                s.push_str("<p>記憶検索 · 実行記録なし</p>");
            }
            if let Some(r) = slot(pass, "recall") {
                put!(
                    s,
                    r#"<p class="change">recall → {}</p>"#,
                    readers(pass, r).join("、")
                );
            } else {
                s.push_str("<p>recall の共有なし</p>");
            }
            put!(
                s,
                r#"<p>次回見積り <b>{}</b>　推薦 <b>{}</b></p>
<div class="difference"><b>注目 {}</b> · {}"#,
                estimate(f, pass),
                recommend(f, pass),
                p.focus,
                contrast(base, pass, p.focus)
            );
            if let Some(u) = usage(pass, p.focus) {
                let kinds = array(&u["input_slots"])
                    .iter()
                    .map(|id| token(&pass["slots"][number(id)]["kind"]))
                    .collect::<Vec<_>>();
                put!(
                    s,
                    "<p>入力 {}　＋ 局所 {} 件</p>",
                    kinds.join("、"),
                    array(&u["local_refs"]).len()
                );
            } else if let Some(item) = slot(pass, p.focus) {
                put!(
                    s,
                    "<p>枠 {}　→ {}</p>",
                    item["id"],
                    readers(pass, item).join("、")
                );
            } else {
                put!(s, "<p>{}</p>", flow::missing(p.focus, profile, n));
            }
            put!(
                s,
                r#"</div><a id="open-{profile}-{n}" href="{}#focus">この回の詳細と根拠 →</a></article>"#,
                href(open)
            );
        }
        put!(
            s,
            r#"<div class="last"><b>最終推薦 {}</b>"#,
            token(&f["recommendation"])
        );
        if intent.is_null() {
            s.push_str("<p>原意図なし</p>");
        } else {
            let outcome = if self.source["phase"] == "selected" {
                "結果未確認"
            } else {
                "受理済み"
            };
            put!(
                s,
                "<p>原選択 {} · {}　{outcome}</p>",
                token(&intent["message_id"]),
                token(&intent["selected"])
            );
        }
        put!(
            s,
            r#"<a href="{}">派生原文</a>　<a href="{}">限定投影</a></div></section>"#,
            self.raw(profile, p.rev, "frame"),
            self.raw(profile, p.rev, "report")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn different_index_alone_is_not_new_shared_content() {
        let first = json!({"slots":[{"kind":"body","content_ref":"b"}],
            "uses":[{"consumer":"prediction","input_slots":[0],"local_refs":[],"input_digest":"1","output_ref":"o"}]});
        let mut second = first.clone();
        second["uses"][0]["input_digest"] = json!("2");
        assert!(contrast(&first, &second, "prediction").contains("回番号だけ"));
        second["slots"][0]["content_ref"] = json!("c");
        assert!(contrast(&first, &second, "prediction").contains("入力だけ"));
        second["uses"][0]["output_ref"] = json!("n");
        assert_eq!(
            contrast(&first, &second, "prediction"),
            "入力・出力とも異なる"
        );
        assert_eq!(contrast(&first, &second, "memory"), "実行記録なし");
    }
}
