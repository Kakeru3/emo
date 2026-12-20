use super::*;

fn role(group: &str) -> &str {
    match group {
        "target" => "原履歴 target",
        "fit" => "校正用 fit",
        "heldout" => "校正用 heldout",
        _ => group,
    }
}
fn title(kind: &str) -> &str {
    match kind {
        "session" => "資料全体",
        "source" => "原状態",
        "input" => "原入力",
        "outbound" => "送出意図",
        "dispatch" => "受理の根拠",
        "world" => "世界の根拠",
        "workspace" => "派生状態",
        "report" => "限定投影 · 読出し時に再構成",
        _ => unreachable!(),
    }
}

fn description(file: &Original) -> String {
    format!(
        "{}　版 {}　{}　{}",
        role(file.group),
        file.rev,
        title(file.kind),
        escape(&file.id)
    )
}
fn stem(file: &Original) -> &str {
    file.name.strip_suffix(".json").unwrap()
}

// A digest may match several records. List each in its original scope,
// without promoting a calibration row to a position in the target history.
fn relevant(a: &Archive, file: &Original, term: &str) -> bool {
    if file.id == term || file.hash == term {
        return true;
    }
    let v = &file.value;
    match file.kind {
        "source" => v["core_sha256"] == term || v["request"] == term,
        "workspace" => {
            a.profile(file.group)["frames"][file.rev - 1]["verify"]["final_digest"] == term
                || v["body_ref"] == term
                || v["blobs"].get(term).is_some()
        }
        "report" => {
            v["source_workspace_id"] == term
                || v["source_self_model_id"] == term
                || v["source_state"]["config_digest"] == term
                || token(&v["source_state"]["config_digest"]).strip_prefix("sha256:") == Some(term)
        }
        _ => false,
    }
}

impl Screen<'_> {
    fn related_page(&self, file: &Original) -> Option<Point> {
        let profile = if file.group == "target" {
            self.p.profile
        } else {
            PROFILES.into_iter().find(|&k| k == file.group)?
        };
        Some(Point {
            rev: file.rev,
            profile,
            compare: false,
            ..self.p
        })
    }

    pub(super) fn search(&self, s: &mut String, term: &str) -> Option<()> {
        let mut hits = self
            .a
            .files
            .values()
            .filter(|f| relevant(self.a, f, term))
            .collect::<Vec<_>>();
        if hits.is_empty() {
            return None;
        }
        hits.sort_by_key(|f| (f.group != "target", f.rev, f.group));
        put!(
            s,
            r#"<section id="matches" class="panel"><h2>全資料の検索 · {} 件</h2><p><code>{}</code> と完全一致。後続版や校正用の別履歴も区別して表示します。</p><ul>"#,
            hits.len(),
            escape(term)
        );
        for f in hits {
            let desc = description(f);
            s.push_str("<li>");
            if let Some(p) = self.related_page(f) {
                let anchor = match f.kind {
                    "input" => "scene".into(),
                    "outbound" | "dispatch" | "world" => "effect".into(),
                    "report" => "report".into(),
                    "workspace" if f.value["blobs"].get(term).is_some() => format!("blob-{term}"),
                    _ => "position".into(),
                };
                put!(s, r#"<a href="{}#{anchor}">{desc}</a>　"#, href(p));
            } else {
                put!(s, "{desc}　");
            }
            put!(
                s,
                r#"<a href="{}">原文へ</a></li>"#,
                raw_url(self.p, &f.name)
            );
        }
        s.push_str("</ul></section>");
        Some(())
    }

    fn scope_name(&self, group: &str) -> String {
        if group == "session" {
            return "全履歴・全条件".into();
        }
        let histories = array(&self.a.doc()["histories"]);
        let (agent, branch) = if let Some(h) = histories.iter().find(|h| h["role"] == group) {
            (&h["agent"], &h["branch"])
        } else {
            (
                &histories[0]["agent"],
                &self.a.profile(group)["derived_branch"],
            )
        };
        format!(
            "個体 {}　枝 {}",
            escape(token(agent)),
            escape(token(branch))
        )
    }

    pub(super) fn raw_view(&self, s: &mut String, file: &Original) {
        put!(
            s,
            r#"<section class="panel" id="raw"><h2>全文 · {}</h2><p>{}</p>
<p>種類 {}　{} bytes　SHA-256 <code>{}</code></p>
<div class="line"><a id="back" href="{}#position">元の選択へ戻る</a>
<a class="download" href="{}" download>原文を保存</a>"#,
            description(file),
            self.scope_name(file.group),
            file.kind,
            file.bytes.len(),
            file.hash,
            href(self.p),
            file.name
        );
        if let Some(p) = self.related_page(file) {
            put!(
                s,
                r#"<a href="{}#position">この原文の版へ移動</a>"#,
                href(p)
            );
        }
        let raw = std::str::from_utf8(&file.bytes).unwrap();
        put!(
            s,
            r##"</div><p>見やすいように表示だけを折り返しています。保存すると元の全バイトが得られます。</p>
<pre>{}</pre><a href="#raw">原文の先頭へ</a></section>"##,
            escape(raw)
        );
    }

    fn file_row(&self, s: &mut String, f: &Original) {
        let stem = stem(f);
        put!(
            s,
            r#"<article class="file" id="file-{stem}">
<div><strong>{}</strong><small>{}　·　{}</small></div>
<div>{} bytes　SHA-256 <code>{}</code></div>
<div class="line"><a id="read-{stem}" href="{}">全文</a>
<a class="download" id="save-{stem}" href="{}" download>保存</a></div></article>"#,
            description(f),
            f.kind,
            f.name,
            f.bytes.len(),
            f.hash,
            raw_url(self.p, &f.name),
            f.name
        );
    }

    pub(super) fn files(&self, s: &mut String) {
        put!(
            s,
            r#"<section id="files" class="panel"><h2>全期間の原本一覧 · {} 件と資料全体</h2>
<div class="status"><b>合成 REFERENCE_ONLY</b><span>NOT_QUALIFIED</span><span>主観的経験 not_determined</span></div>
<p>選択より後の版を含む管理者用索引です。校正元は別の履歴です。限定投影は通常の report-view の読出し（整形 JSON と末尾改行）です。
原状態・入力・派生状態などの保存は収録した全バイトを返します。長さと SHA-256 を別保管の確認値と照合してください。</p>"#,
            self.a.files.len() - 1
        );
        self.file_row(s, &self.a.files[SESSION]);
        let mut groups = Vec::new();
        for g in ["target", "fit", "heldout"].into_iter().chain(PROFILES) {
            if self.a.files.values().any(|f| f.group == g) {
                groups.push(g)
            }
        }
        s.push_str("<div class=\"line jumps\">");
        for g in &groups {
            put!(s, r##"<a href="#files-{g}">{}</a>"##, role(g));
        }
        s.push_str("</div>");
        for g in groups {
            put!(
                s,
                r##"<h3 id="files-{g}">{}　<a href="#files">索引へ ↑</a></h3><p>{}</p>"##,
                role(g),
                self.scope_name(g)
            );
            let mut files = self
                .a
                .files
                .values()
                .filter(|f| f.group == g)
                .collect::<Vec<_>>();
            files.sort_by_key(|f| {
                (
                    f.rev,
                    match f.kind {
                        "source" | "workspace" => 0,
                        "input" => 1,
                        "world" => 3,
                        _ => 2,
                    },
                )
            });
            for f in files {
                self.file_row(s, f);
            }
        }
        s.push_str("</section>");
    }
}
