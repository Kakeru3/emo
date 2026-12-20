use super::*;

fn names(items: &V) -> Vec<&str> {
    array(items).iter().map(token).collect()
}

fn link_blob(s: &mut String, class: &str, caption: &str, key: &V) {
    let hash = token(key);
    put!(
        s,
        r##"<p>{caption} <a class="{class}" href="#blob-{hash}"><code>{hash}</code></a></p>"##
    );
}
fn back(s: &mut String, screen: &Screen<'_>) {
    put!(
        s,
        r##"<div class="line mini"><a href="#map">早見へ</a><a href="{}">この派生原文</a><a href="#timeline">時間軸へ</a></div>"##,
        screen.derived_url("frame")
    );
}

fn process_links(s: &mut String, p: Point, list: &[&str]) {
    if list.is_empty() {
        s.push_str("なし")
    }
    for (i, &name) in list.iter().enumerate() {
        if i > 0 {
            s.push('、')
        }
        put!(
            s,
            r#"<a href="{}">{name}</a>"#,
            focus_url(p, name, &format!("use-{name}"))
        );
    }
}
fn slot_link(s: &mut String, p: Point, item: &V) {
    let kind = token(&item["kind"]);
    let n = number(&item["id"]);
    put!(
        s,
        r#"<a href="{}">{n} {kind}</a>"#,
        focus_url(p, kind, &format!("slot-{n}"))
    );
}

fn preview(kind: &str, result: &V) -> String {
    match kind {
        "perception" => token(&result["attention"]).into(),
        "memory" if result["episode"].is_null() => "該当なし".into(),
        "memory" => token(&result["episode"]["accepted_result_event"]).into(),
        "prediction" => json(&result["next_energy_if_recalled_effect_repeats"]),
        "action" => token(&result["recommendation"]).into(),
        "self_model" if result.is_array() => "1・5・30 秒後の予測可否".into(),
        "self_model" => format!("受理した変化 {}", result["observed_energy_change"]),
        _ => unreachable!("checked consumer"),
    }
}

pub(super) fn missing(focus: &str, profile: &str, pass: usize) -> &'static str {
    match focus {
        "intent" => "この版に新しい原選択はありません。",
        "receipt" => "この版では原結果を受理していません。",
        "recall" if profile == "BlockRecall" => {
            "想起の共有を遮断した条件です。検索処理の有無は別に見ます。"
        }
        "recall" if pass == 1 => "最初の回には、前の回からの再共有はありません。",
        "recall" => "再共有する検索結果がありません。",
        _ => "実行記録なし。未実行の理由は記録されていません。",
    }
}

impl Screen<'_> {
    pub(super) fn flow(&self, s: &mut String) {
        let p = self.p;
        put!(
            s,
            r#"<section class="panel" id="focus"><h2>注目 · {} {}</h2>"#,
            label(p.focus),
            p.focus
        );
        let Some(pass) = self.pass else {
            s.push_str("<p>OnePass の pass 2 は構成にないため、共有枠も処理も表示できません。版単位の情報は下に続きます。</p></section>");
            return;
        };
        if let Some(item) = slot(pass, p.focus) {
            s.push_str("共有枠 ");
            slot_link(s, p, item);
            s.push_str("　→ 実際に使用した処理 ");
            process_links(s, p, &readers(pass, item));
        } else if let Some(u) = usage(pass, p.focus) {
            s.push_str("入力順 ");
            for i in array(&u["input_slots"]) {
                slot_link(s, p, &pass["slots"][number(i)]);
                s.push(' ');
            }
            put!(
                s,
                r##"→ <a href="#use-{}">{} の処理記録</a> → <a href="#blob-{}">出力</a>"##,
                p.focus,
                p.focus,
                token(&u["output_ref"])
            );
        } else {
            put!(s, "記録なし · {}", missing(p.focus, p.profile, p.pass));
        }
        put!(
            s,
            r#"<p class="note">派生枝の候補状態です。意識された内容や発話は分かりません。<a href="{}#common">この箇所を3条件で比較</a></p></section>"#,
            href(Point { compare: true, ..p })
        );
        let attention = output(self.frame, pass, "perception").unwrap();
        put!(
            s,
            r#"<section id="result" class="panel"><h2>同じ時刻での計算 · pass {}</h2>
<div class="metrics"><div>注意 <b>{}</b></div><div>次回見積り <b>{}</b></div>
<div>推薦 <b>{}</b></div><div>最終推薦 <b>{}</b></div></div>
<p class="note">次回見積りは想起した変化が繰り返された場合の energy（inferred・未校正）です。null は見積りなし。
retain は維持、reconsider は再考、no_intent は意図なし。推薦を世界には送っていません。</p>"#,
            p.pass,
            token(&attention["attention"]),
            estimate(self.frame, pass),
            recommend(self.frame, pass),
            token(&self.frame["recommendation"])
        );
        self.map(s, pass);
        s.push_str("</section>");
        self.slots(s, pass);
        self.uses(s, pass);
    }

    fn map(&self, s: &mut String, pass: &V) {
        let p = self.p;
        put!(
            s,
            r#"<div id="map"><h3>入力順と行き先 · 版 {}　{}　pass {}</h3>
<p class="note">番号は共有枠。→ は実使用、＋ は別経路の局所参照です。枠や処理名で詳細に移動できます。</p>"#,
            p.rev,
            p.profile,
            p.pass
        );
        let slots = &pass["slots"];
        let uses = array(&pass["uses"]);
        let offered: usize = array(slots)
            .iter()
            .map(|item| array(&item["available_to"]).len())
            .sum();
        let inputs: usize = uses.iter().map(|u| array(&u["input_slots"]).len()).sum();
        let locals: usize = uses.iter().map(|u| array(&u["local_refs"]).len()).sum();
        put!(
            s,
            "<p>共有可能 {offered} 組　実入力 {inputs} 組　局所 {locals} 件　出力 {} 件</p>",
            uses.len()
        );
        for consumer in CONSUMERS {
            let selected = consumer == p.focus
                || slot(pass, p.focus).is_some_and(|item| readers(pass, item).contains(&consumer));
            let class = if selected { "route chosen" } else { "route" };
            put!(s, "<div class=\"{class}\"><div>");
            if let Some(u) = usage(pass, consumer) {
                for id in array(&u["input_slots"]) {
                    slot_link(s, p, &slots[number(id)]);
                    s.push(' ');
                }
                if !array(&u["local_refs"]).is_empty() {
                    put!(
                        s,
                        " <small>＋ 局所 {} 件</small>",
                        array(&u["local_refs"]).len()
                    );
                }
                s.push_str("</div><span>→</span><div>");
                process_links(s, p, &[consumer]);
                let key = token(&u["output_ref"]);
                put!(
                    s,
                    r##"・{} <a href="#blob-{key}">{}</a>"##,
                    label(consumer),
                    preview(consumer, &self.frame["blobs"][key])
                );
            } else {
                put!(
                    s,
                    r#"<span class="quiet">実行記録なし</span></div><span>–</span><div>{consumer}"#
                );
            }
            s.push_str("</div></div>");
        }
        s.push_str("</div>");
    }

    fn slots(&self, s: &mut String, pass: &V) {
        let p = self.p;
        put!(
            s,
            r#"<section id="slots"><h2>共有枠 <small>slot · {} / 16</small></h2>
<p>0 始まり。共有できることと、実際に処理の入力になったことを分けて読めます。実使用だけでは、個々の入力の因果効果までは決まりません。</p>
<div class="cards">"#,
            array(&pass["slots"]).len()
        );
        for item in array(&pass["slots"]) {
            let id = number(&item["id"]);
            let kind = token(&item["kind"]);
            let key = token(&item["content_ref"]);
            let allowed = names(&item["available_to"]);
            let actual = readers(pass, item);
            let absent = allowed
                .iter()
                .copied()
                .filter(|n| !actual.contains(n))
                .collect::<Vec<_>>();
            let blocked = CONSUMERS
                .into_iter()
                .filter(|n| !allowed.contains(n))
                .collect::<Vec<_>>();
            let confidence = if item["confidence_milli"].is_null() {
                "未設定".into()
            } else {
                json(&item["confidence_milli"])
            };
            let chosen = if kind == p.focus { " chosen" } else { "" };
            put!(
                s,
                r#"<article class="panel slot{chosen}" id="slot-{id}">
<small>{}　版 {}　pass {}</small>
<h3>枠 {id} · {} {kind}</h3><p>由来 {}　作成 版 {} / {} ms</p>
<p>注目度 {}　確信度（千分率）{confidence}</p>
<dl class="relations"><dt>◇ 共有可能</dt><dd class="allowed">{}</dd>
<dt>→ 実使用</dt><dd class="actual">"#,
                p.profile,
                p.rev,
                p.pass,
                label(kind),
                token(&item["provenance"]),
                item["source_revision"],
                item["source_time_ms"],
                item["salience"],
                allowed.join("、")
            );
            process_links(s, p, &actual);
            s.push_str("</dd>");
            if !absent.is_empty() {
                put!(
                    s,
                    "<dt>△ 未実行</dt><dd>{}（理由は未記録）</dd>",
                    absent.join("、")
                );
            }
            put!(s, "<dt>× 共有不可</dt><dd>{}</dd></dl>", blocked.join("、"));
            link_blob(s, "content-ref", "内容 content_ref", &item["content_ref"]);
            put!(
                s,
                "<pre>{}</pre><h4>枠の記録</h4>",
                json(&self.frame["blobs"][key])
            );
            record(s, item);
            put!(
                s,
                r#"<a href="{}#common">この枠の種類を比較</a>"#,
                href(Point {
                    focus: SLOTS.into_iter().find(|&k| k == kind).unwrap(),
                    compare: true,
                    ..p
                })
            );
            back(s, self);
            s.push_str("</article>");
        }
        s.push_str("</div></section>");
    }

    fn uses(&self, s: &mut String, pass: &V) {
        let p = self.p;
        put!(
            s,
            r#"<section id="uses"><h2>実行した処理 <small>uses · {} 件</small></h2>
<p>入力一式は実装・回・処理名・順序付きの枠と参照・局所参照を含みます。各 SHA-256 から同じ派生版の内容へ進めます。</p>"#,
            array(&pass["uses"]).len()
        );
        for name in CONSUMERS {
            if usage(pass, name).is_none() {
                put!(
                    s,
                    r#"<p class="quiet">{} {name} · 実行記録なし。理由は未記録。</p>"#,
                    label(name)
                );
            }
        }
        for u in array(&pass["uses"]) {
            let k = token(&u["consumer"]);
            let chosen = if p.focus == k { " chosen" } else { "" };
            put!(
                s,
                r#"<article id="use-{k}" class="panel use{chosen}"><small>{}　版 {}　pass {}</small>
<h3>{} · {k}</h3><div class="pair"><div><h4>共有からの入力順</h4><div class="inputs">"#,
                p.profile,
                p.rev,
                p.pass,
                label(k)
            );
            for (i, id) in array(&u["input_slots"]).iter().enumerate() {
                if i > 0 {
                    s.push_str(" → ")
                }
                slot_link(s, p, &pass["slots"][number(id)]);
            }
            s.push_str("</div>");
            let refs = array(&u["local_refs"]);
            if refs.is_empty() {
                s.push_str("<p>局所参照なし</p>");
            }
            for r in refs {
                link_blob(s, "local-ref", "＋ 局所入力 local_refs", r);
            }
            link_blob(
                s,
                "input-digest",
                "入力一式 input_digest",
                &u["input_digest"],
            );
            s.push_str("</div><div><h4>計算結果</h4>");
            link_blob(s, "output-ref", "出力 output_ref", &u["output_ref"]);
            put!(
                s,
                "<pre>{}</pre></div></div><h4>使用記録</h4>",
                json(output(self.frame, pass, k).unwrap())
            );
            record(s, u);
            put!(
                s,
                r#"<a href="{}#common">この処理を比較</a>"#,
                href(Point {
                    focus: CONSUMERS.into_iter().find(|&c| c == k).unwrap(),
                    compare: true,
                    ..p
                })
            );
            back(s, self);
            s.push_str("</article>");
        }
        s.push_str("</section>");
    }

    pub(super) fn blobs(&self, s: &mut String) {
        let p = self.p;
        let all = self.frame["blobs"].as_object().unwrap();
        put!(
            s,
            r#"<section id="blobs"><h2>内容と参照元 · 全 {} blob</h2>
<p>{} の版 {}。H(blob) は派生原文の blobs 内のキーです。同じ内容が複数回使われる場合は、対応する全ての回を示します。</p>"#,
            all.len(),
            p.profile,
            p.rev
        );
        for (key, value) in all {
            put!(
                s,
                r#"<article class="panel blob" id="blob-{key}"><h3>H(blob) <code>{key}</code></h3>
<pre class="content">{}</pre><div class="line">"#,
                json(value)
            );
            let mut used = false;
            for pass in array(&self.frame["passes"]) {
                let n = number(&pass["index"]);
                let q = Point { pass: n, ..p };
                for item in array(&pass["slots"]) {
                    if item["content_ref"] == *key {
                        put!(s, "<span>pass {n} · 枠 ");
                        slot_link(s, q, item);
                        s.push_str("</span>");
                        used = true;
                    }
                }
                for u in array(&pass["uses"]) {
                    let name = token(&u["consumer"]);
                    for (matched, caption) in [
                        (u["input_digest"] == *key, "入力一式"),
                        (u["output_ref"] == *key, "出力"),
                        (array(&u["local_refs"]).iter().any(|r| r == key), "局所入力"),
                    ] {
                        if matched {
                            put!(
                                s,
                                r#"<a href="{}">pass {n} · {name} {caption}</a>"#,
                                focus_url(q, name, &format!("use-{name}"))
                            );
                            used = true;
                        }
                    }
                }
            }
            if !used {
                s.push_str("この版の枠・処理からの参照なし")
            }
            put!(
                s,
                r##"</div><p><a href="{}">{} 版 {} の派生原文 · blobs</a>　<a href="#focus">注目箇所へ</a></p></article>"##,
                self.derived_url("frame"),
                p.profile,
                p.rev
            );
        }
        s.push_str("</section>");
    }
}
