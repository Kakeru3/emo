use super::*;
use crate::navigation::Links;
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(Error::Missing)
}
fn field(v: &Value) -> String {
    match v {
        Value::String(s) => escape(s),
        v => escape(&v.to_string()),
    }
}
fn raw(html: &mut String, title: &str, bytes: &[u8]) -> Result<()> {
    let original = std::str::from_utf8(bytes).map_err(|_| Error::Missing)?;
    write!(
        html,
        "<details><summary>{title}の原文</summary><p class=\"hash\">{}</p><pre>{}</pre></details>",
        sha256(bytes),
        escape(original)
    )
    .unwrap();
    Ok(())
}
pub(super) fn pager(html: &mut String, base: &str, p: u32, n: u32, reviews: bool, more: bool) {
    let page = if reviews { p } else { n };
    for (index, label) in [
        (page.checked_sub(1), "前へ"),
        (page.checked_add(1).filter(|_| more), "次へ"),
    ] {
        if let Some(i) = index {
            let (p, n, anchor) = if reviews {
                (i, n, "reviews")
            } else {
                (p, i, "notes")
            };
            write!(
                html,
                r#"<a class="page-link" href="{base}&amp;p={p}&amp;n={n}#{anchor}">{label}</a> "#
            )
            .unwrap();
        }
    }
}
async fn original_link(
    html: &mut String,
    source: &Reader,
    kind: Kind,
    id: &str,
    hash: &Value,
    label: &str,
    links: Links<'_>,
) -> Result<()> {
    let point = links.query(false);
    if !valid_id(id) || source.object(kind, id, 0).await?.hash != text(hash)? {
        return Err(Error::Missing);
    }
    write!(
        html,
        r#"<li><a href="/data/{}/{id}{point}">{label} {id}</a> <code title="{}">{}</code></li>"#,
        kind.slug(),
        field(hash),
        &text(hash)?[..12]
    )
    .unwrap();
    Ok(())
}
pub(super) async fn detail(
    html: &mut String,
    core: &Source,
    source: &Reader,
    run: &str,
    job: &str,
    row: &Row,
    links: Links<'_>,
) -> Result<()> {
    let observed: &[u8] = row.get(4);
    let view_bytes: &[u8] = row.get(5);
    let later: &[u8] = row.get(6);
    let event: Value = serde_json::from_slice(observed).map_err(|_| Error::Missing)?;
    let view = contracts()?
        .validate_verbal_report_view(view_bytes)
        .map_err(|_| Error::Missing)?;
    let report = contracts()?
        .validate_record(RECORD, later)
        .map_err(|_| Error::Missing)?;
    let src_rev: i64 = row.get(0);
    let review: i64 = row.get(1);
    let event_id: &str = row.get(2);
    let op: &str = row.get(3);
    if sha256(observed) != format!("sha256:{job}")
        || event["original_view_sha256"] != sha256(view_bytes)
        || event["agent"] != core.agent
        || event["branch"] != core.branch
        || event["run"] != run
        || event["source_revision"] != src_rev
        || event["review_revision"] != review
        || event["event_id"] != event_id
        || event["outbound_message_id"] != op
        || view["source_state"]["agent_id"] != core.agent
        || view["source_state"]["branch_id"] != event["workspace_branch"]
        || view["source_state"]["state_revision"] != src_rev
        || report["based_on"] != view["source_state"]
        || view["created_sim_time_ms"] != event["original_sim_ms"]
        || report["provenance"]["created_sim_time_ms"] != event["review_sim_ms"]
        || report["task_id"] != format!("reflect.{job}")
    {
        return Err(Error::Missing);
    }
    let selection = event["selection_revision"].as_i64().ok_or(Error::Missing)?;
    let command = source.object(Kind::Command, op, 0).await?;
    let intent: Value = serde_json::from_slice(&command.bytes).map_err(|_| Error::Missing)?;
    if intent["selected"] != event["action"]
        || intent["revision"] != selection
        || intent["observation"] != event["before"]
        || command.hash != text(&event["intent_sha256"])?
    {
        return Err(Error::Missing);
    }
    let selected_ms = intent["sim_ms"].as_u64().ok_or(Error::Missing)?;
    write!(html,r#"<section id="experience"><h2>元の行為と観測結果</h2><p>{} · 結果の時刻 {} ms</p><p>版 {selection}（{selected_ms} ms）で選んだ <strong>{}</strong> の後、版 {src_rev} で {} を観測。エネルギーは {} → {}（差 {}）。</p><ul class="source-links">"#,
        field(&event["origin_profile"]),field(&event["original_sim_ms"]),field(&event["action"]),escape(event_id),field(&event["before"]["energy"]),field(&event["after"]["energy"]),field(&event["episode"]["delta"])).unwrap();
    for (kind, id, hash, label) in [
        (
            Kind::State,
            selection.to_string(),
            "selection_frame_sha256",
            "選択時の状態",
        ),
        (Kind::Command, op.into(), "intent_sha256", "操作の原文"),
        (Kind::Receipt, op.into(), "receipt_sha256", "受領した結果"),
        (Kind::Input, event_id.into(), "event_sha256", "適用入力"),
        (
            Kind::State,
            src_rev.to_string(),
            "source_frame_sha256",
            "結果を記録した状態",
        ),
        (
            Kind::State,
            review.to_string(),
            "review_frame_sha256",
            "振り返った版の状態",
        ),
    ] {
        original_link(html, source, kind, &id, &event[hash], label, links).await?;
    }
    html.push_str("</ul>");
    raw(html, "照合済み原資料", observed)?;
    html.push_str("</section>");
    write!(html,r#"<section id="limited"><h2>当時の限定報告</h2><p>派生ブランチ {} · 版 {src_rev} · {} ms</p><ul>"#,field(&event["workspace_branch"]),field(&view["created_sim_time_ms"])).unwrap();
    for item in view["items"].as_array().ok_or(Error::Missing)? {
        write!(
            html,
            "<li>{}　{}　{} · 記憶根拠 {}</li>",
            field(&item["feature_id"]),
            field(&item["estimate"]),
            field(&item["epistemic_status"]),
            field(&item["memory_evidence_ids"])
        )
        .unwrap();
    }
    html.push_str("</ul>");
    raw(html, "限定報告", view_bytes)?;
    html.push_str("</section>");
    write!(html,r#"<section id="interpretation"><h2>後日の解釈</h2><p>振り返った版 {review} · 個体の時刻 {} ms · DB記録 <time>{}</time> · 作成者 {}</p>"#,field(&event["review_sim_ms"]),escape(row.get(8)),escape(row.get(7))).unwrap();
    for hypothesis in report["interpretations"].as_array().ok_or(Error::Missing)? {
        write!(
            html,
            "<h3>仮説</h3><p>{}</p><p>確信度 {}（参照テンプレート、未校正）</p>",
            field(&hypothesis["interpretation"]),
            field(&hypothesis["confidence"])
        )
        .unwrap();
        for alt in hypothesis["alternative_interpretations"]
            .as_array()
            .ok_or(Error::Missing)?
        {
            write!(html, "<p>別の説明　{}</p>", field(alt)).unwrap();
        }
    }
    html.push_str("<h3>次回の観察で確かめること</h3>");
    for q in report["questions_for_future_observation"]
        .as_array()
        .ok_or(Error::Missing)?
    {
        write!(html, "<p>{}</p>", field(q)).unwrap();
    }
    raw(html, "振り返り", later)?;
    html.push_str("</section>");
    Ok(())
}
pub(super) async fn note(
    html: &mut String,
    source: &Reader,
    prefix: &str,
    bytes: &str,
    links: Links<'_>,
) -> Result<()> {
    let point = links.query(false);
    let v = contracts()?
        .validate_record(NOTE, bytes.as_bytes())
        .map_err(|_| Error::Missing)?;
    let rev = v["revision_start"].as_i64().ok_or(Error::Missing)?;
    let frame = source.frame(rev).await?;
    if v["evidence_refs"][0] != format!("sha256:{}", frame.digest) || v["revision_end"] != rev {
        return Err(Error::Missing);
    }
    write!(html,r#"<article class="annotation" id="note-{}"><h3>{}</h3><p>{}</p><p>記録者 {} · 発行 <time>{}</time> · 確信度 {}</p><p><a href="/data/state/{rev}{point}">元の状態 {rev}</a> · 注釈ID <code>{}</code></p>"#,field(&v["record_id"]),field(&v["label_text"]),field(&v["explanation"]),field(&v["author_id"]),field(&v["created_at"]),field(&v["confidence"]),field(&v["record_id"])).unwrap();
    if let Some(prior) = v["supersedes"].as_str() {
        let prior = uuid::Uuid::try_parse(prior)
            .map_err(|_| Error::Missing)?
            .hyphenated()
            .to_string();
        write!(
            html,
            r#"<p><a href="{prefix}&amp;note={prior}#notes">訂正元の注釈 <code>{}</code></a></p>"#,
            escape(&prior)
        )
        .unwrap();
    }
    html.push_str("</article>");
    Ok(())
}
