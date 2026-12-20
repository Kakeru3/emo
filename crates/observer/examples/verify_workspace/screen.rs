//! All observations of the UI use WebDriver rendered text or interactable
//! elements and geometry. No source scraping or injected browser scripts.
use super::{
    browser::Browser,
    controls::Server,
    oracle::{Counts, output, value},
    *,
};
use std::{cell::RefCell, io::Write};

struct Probe<'a> {
    ctx: &'a Run,
    doc: &'a V,
    browser: &'a Browser,
    dir: &'a Path,
    events: RefCell<fs::File>,
    shots: RefCell<Vec<V>>,
}
impl Probe<'_> {
    fn record(&self, event: V) -> Result<()> {
        self.ctx.time_check()?;
        let msg = event.to_string();
        ensure!(
            !msg.contains("://") && !msg.contains("/desk/"),
            "認証経路の表示"
        );
        writeln!(&mut self.events.borrow_mut(), "{msg}")?;
        Ok(())
    }
    fn click(&self, css: &str) -> Result<()> {
        self.record(json!({"click":css}))?;
        let id = self
            .browser
            .element(css)
            .with_context(|| format!("要素 {css}"))?;
        self.action(&format!("element/{id}/click"))
            .with_context(|| format!("クリック {css}"))
    }
    fn text(&self, css: &str) -> Result<String> {
        let value = self
            .browser
            .text(css)
            .with_context(|| format!("可視テキスト {css}"))?;
        self.record(json!({"visible":css,"text":value}))?;
        Ok(value)
    }
    fn contains(&self, css: &str, expected: &str) -> Result<()> {
        let actual = self.text(css)?;
        ensure!(
            compact(&actual).contains(&compact(expected)),
            "{css} 期待 {expected}　観測 {actual}"
        );
        Ok(())
    }
    fn exact(&self, css: &str, expected: &str) -> Result<()> {
        exact(&self.text(css)?, expected).with_context(|| css.to_owned())
    }
    fn choose(&self, name: &str, value: &str) -> Result<()> {
        self.click(&format!("select[name={name}] option[value='{value}']"))
    }
    fn action(&self, path: &str) -> Result<()> {
        self.browser
            .cmd("POST", &format!("/{path}"), Some(json!({})))?;
        Ok(())
    }
    fn property(&self, css: &str, kind: &str) -> Result<V> {
        let id = self.browser.element(css)?;
        self.browser
            .cmd("GET", &format!("/element/{id}/{kind}"), None)
    }
    fn count(&self, css: &str, n: usize) -> Result<()> {
        let elements = self.browser.cmd(
            "POST",
            "/elements",
            Some(json!({"using":"css selector","value":css})),
        )?;
        ensure!(
            elements.as_array().is_some_and(|a| a.len() == n),
            "{css} の件数が {n} と異なります"
        );
        Ok(())
    }
    fn link_texts(&self, css: &str, expected: &[String]) -> Result<()> {
        let items = self.browser.cmd(
            "POST",
            "/elements",
            Some(json!({"using":"css selector","value":css})),
        )?;
        let mut values = vec![];
        for item in arr(&items)? {
            let id = strv(&item["element-6066-11e4-a52e-4f735466cecf"])?;
            let text = self
                .browser
                .cmd("GET", &format!("/element/{id}/text"), None)?;
            values.push(compact(strv(&text)?));
        }
        self.record(json!({"link_texts":css,"labels":values}))?;
        ensure!(values == expected, "可視の入力順と行き先 {css}");
        Ok(())
    }
    fn qualification(&self) -> Result<()> {
        let header = self.text("header")?;
        for label in ["REFERENCE_ONLY", "NOT_QUALIFIED", "not_determined"] {
            ensure!(header.contains(label), "資格・主観の表示");
        }
        Ok(())
    }
    fn attribute(&self, css: &str, k: &str) -> Result<String> {
        let attr = self.property(css, &format!("attribute/{k}"))?;
        Ok(attr.as_str().context("属性")?.to_owned())
    }
    fn key(&self, key: &str) -> Result<()> {
        self.record(json!({"key":key}))?;
        self.browser.cmd(
            "POST",
            "/actions",
            Some(json!({"actions":[{"type":"key","id":"keyboard","actions":[
            {"type":"keyDown","value":key},{"type":"keyUp","value":key}]}]})),
        )?;
        Ok(())
    }
    fn resize(&self, width: usize) -> Result<()> {
        self.browser.cmd(
            "POST",
            "/window/rect",
            Some(json!({"width":width,"height":1100})),
        )?;
        let viewport = self.width("html", "clientWidth")?;
        ensure!(
            if width < 600 {
                viewport < 600.
            } else {
                viewport > 1100.
            },
            "広幅と狭幅の切替"
        );
        Ok(())
    }
    fn width(&self, css: &str, name: &str) -> Result<f64> {
        self.property(css, &format!("property/{name}"))?
            .as_f64()
            .with_context(|| format!("{css} {name}"))
    }
    fn json(&self, css: &str, expected: &V) -> Result<()> {
        let visible = self.text(css)?;
        let got = parse(visible.as_bytes()).with_context(|| format!("{css} JSON の可視部分"))?;
        ensure!(&got == expected, "可視 JSON と独立原本が不一致 {css}");
        Ok(())
    }
    fn shot(&self, label: &str, primary: &str, related: &[&str]) -> Result<()> {
        self.ctx.check()?;
        let top = self.width("html", "scrollTop")?;
        let width = self.width("html", "clientWidth")?;
        let height = self.width("html", "clientHeight")?;
        let mut layout = json!({});
        for selector in ["html", "main", primary]
            .into_iter()
            .chain(related.iter().copied())
        {
            let client = self.width(selector, "clientWidth")?;
            let scroll = self.width(selector, "scrollWidth")?;
            let rect = self.property(selector, "rect")?;
            layout[selector] = json!({"client":client,"scroll":scroll,"rect":rect});
        }
        let file = format!("{label}.png");
        let path = self.dir.join(&file);
        ensure!(!path.try_exists()?, "画像の上書き");
        self.browser.screenshot(&path)?;
        let bytes = fs::read(path)?;
        ensure!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "PNG");
        let event = json!({"file":file,"identity":identify(&bytes),"layout":layout,"viewport":[width,height],"scroll_top":top,"primary":primary});
        self.record(event.clone())?;
        self.shots.borrow_mut().push(event);
        visible(&layout, primary, width, height, top).with_context(|| format!("撮影 {label}"))
    }
    fn anchor(&self, id: &str) -> Result<()> {
        self.click(&format!("a[href='#{id}']"))
    }
    // Navigate only to an anchor on the already selected document. Retain
    // the authenticated URL in memory only, just as the browser does.
    fn fragment(&self, id: &str) -> Result<()> {
        let current = self.browser.cmd("GET", "/url", None)?;
        let base = strv(&current)?.split('#').next().context("選択中の資料")?;
        self.record(json!({"fragment":id}))?;
        self.browser.go(&format!("{base}#{id}"))
    }
    fn keyboard(&self, label: &str) -> Result<()> {
        let wanted = self.browser.element("#time")?;
        for _ in 0..12 {
            self.key("\u{e004}")?;
            let active = self.browser.cmd("GET", "/element/active", None)?;
            if active["element-6066-11e4-a52e-4f735466cecf"] == wanted {
                let outline = self.property("#time", "css/outline-style")?;
                self.record(json!({"focused":"#time","outline":outline}))?;
                ensure!(outline == "solid", "キーボードフォーカス");
                self.shot(label, "#time", &["nav"])?;
                self.key("\u{e007}")?;
                for _ in 0..50 {
                    if self
                        .browser
                        .cmd("GET", "/url", None)?
                        .as_str()
                        .is_some_and(|s| s.contains("page=time"))
                        && self.browser.text("#slots").is_ok()
                    {
                        return self.contains("#position", "OnePass");
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                bail!("Enter による移動");
            }
        }
        bail!("Tab による時間へのフォーカス")
    }
    fn position(&self, pt: Point) -> Result<()> {
        let Point {
            rev,
            p,
            pass,
            focus,
        } = pt;
        let origin = &self.doc["histories"][0]["frames"][rev - 1];
        let snap = value(&origin["state"])?;
        let profile = PROFILES[p];
        self.exact(
            "#position",
            &format!(
                "版 {rev} {profile} pass {pass} AI {} ms {} 注目 {focus}",
                snap["sim_ms"],
                strv(&snap["phase"])?
            ),
        )
    }
    fn select(&self, pt: Point) -> Result<()> {
        self.ctx.check()?;
        self.record(json!({"select":pt}))?;
        self.choose("rev", &pt.rev.to_string())?;
        self.choose("profile", PROFILES[pt.p])?;
        self.choose("pass", &pt.pass.to_string())?;
        self.choose("focus", pt.focus)?;
        self.click("#show")?;
        self.position(pt)
    }
    fn scope(&self, pt: Point, frame: &V) -> Result<()> {
        let Point { rev, p, .. } = pt;
        let hist = &self.doc["histories"][0];
        let origin = &hist["frames"][rev - 1];
        let profile = &self.doc["profiles"][p];
        let row = &profile["frames"][rev - 1];
        let scope = self.text("#scope")?;
        ensure!(
            compact(&scope).contains(&format!(
                "原{}派生{}",
                origin["writer_epoch"], row["writer_epoch"]
            )),
            "writer 表示"
        );
        for field in [
            &hist["agent"],
            &hist["branch"],
            &profile["derived_branch"],
            &origin["state"]["sha256"],
            &row["state"]["sha256"],
            &row["verify"]["final_digest"],
            &row["report"]["sha256"],
        ] {
            ensure!(
                compact(&scope).contains(strv(field)?),
                "表示中の scope と確認値"
            );
        }
        self.exact(
            "#counts",
            &format!(
                "経過 {} ms 原入力 {} 新規信用 {} 累積信用 {}",
                frame["dt_ms"],
                frame["source_input_count"],
                frame["new_source_credits"],
                frame["source"]["credits"]
            ),
        )
    }
    fn details(&self, pt: Point, counts: &mut Counts) -> Result<()> {
        self.qualification()?;
        self.position(pt)?;
        let Point { rev, p, pass, .. } = pt;
        let doc = self.doc;
        let row = &doc["profiles"][p]["frames"][rev - 1];
        let origin = &doc["histories"][0]["frames"][rev - 1];
        let frame = value(&row["state"])?;
        let snapshot = value(&origin["state"])?;
        self.scope(pt, &frame)?;
        let current = &frame["passes"][pass - 1];
        ensure!(current["index"] == pass, "pass 選択");
        let slots = arr(&current["slots"])?;
        let uses = arr(&current["uses"])?;
        self.count("#slots .slot", slots.len())?;
        self.count("#uses .use", uses.len())?;
        for slot in slots {
            let id = &slot["id"];
            let selector = format!("#slot-{id}");
            self.json(&format!("{selector} pre.record"), slot)?;
            let allowed = arr(&slot["available_to"])?;
            let actual = uses
                .iter()
                .filter(|u| {
                    u["input_slots"]
                        .as_array()
                        .is_some_and(|ids| ids.contains(id))
                })
                .map(|u| u["consumer"].clone())
                .collect::<Vec<_>>();
            for (key, expected) in [("allowed", allowed), ("actual", actual.as_slice())] {
                let names = self.text(&format!("{selector} .{key}"))?;
                readers(&names, expected).with_context(|| format!("{selector} .{key}"))?;
            }
            let names = actual
                .iter()
                .map(|s| strv(s).map(str::to_owned))
                .collect::<Result<Vec<_>>>()?;
            self.link_texts(&format!("{selector} .actual a"), &names)?;
            self.blob_link(
                &format!("{selector} .content-ref"),
                strv(&slot["content_ref"])?,
            )?;
        }
        for use_ in uses {
            let consumer = strv(&use_["consumer"])?;
            let selector = format!("#use-{consumer}");
            self.json(&format!("{selector} pre.record"), use_)?;
            let mut inputs = vec![];
            for id in arr(&use_["input_slots"])? {
                let index = id.as_u64().context("入力 slot")? as usize;
                inputs.push(format!("{id}{}", strv(&slots[index]["kind"])?));
            }
            self.link_texts(&format!("{selector} .inputs a"), &inputs)?;
            self.blob_link(
                &format!("{selector} .input-digest"),
                strv(&use_["input_digest"])?,
            )?;
            self.blob_link(
                &format!("{selector} .output-ref"),
                strv(&use_["output_ref"])?,
            )?;
            let local = arr(&use_["local_refs"])?;
            self.count(&format!("{selector} .local-ref"), local.len())?;
            for key in local {
                self.blob_link(&format!("{selector} .local-ref"), strv(key)?)?;
            }
        }
        let blobs = frame["blobs"].as_object().context("blobs")?;
        self.count("#blobs .blob", blobs.len())?;
        for (key, val) in blobs {
            self.json(&format!("#blob-{key} pre.content"), val)?;
        }
        self.json("#choice pre.record", &snapshot["trace"])?;
        self.json("#forecast pre.record", &frame["pending"])?;
        self.json("#feedback pre.record", &frame["feedback"])?;
        self.horizons(pt, &frame)?;
        self.json("#report pre.record", &value(&row["report"])?)?;
        self.results("#result", &frame, current)?;
        self.contains(
            "#result",
            &format!("最終推薦 {}", strv(&frame["recommendation"])?),
        )?;
        self.contains(
            "#result",
            &format!(
                "注意 {}",
                strv(&output(&frame, current, "perception")?["attention"])?
            ),
        )?;
        if rev > 1 {
            self.contains("#scene", strv(&snapshot["input_ids"][0])?)?;
            self.contains("#scene", "reference-world")?;
            self.contains("#scene", &snapshot["observation"]["energy"].to_string())?;
            let intent = &frame["pending"]["issued"]["intent"];
            self.contains("#effect", strv(&intent["message_id"])?)?;
            self.contains("#effect", strv(&intent["selected"])?)?;
            if snapshot["phase"] == "selected" {
                self.contains("#effect", "結果未確認")?;
                let memory = output(&frame, current, "memory")?;
                if let Some(name) = memory["episode"]["accepted_result_event"].as_str() {
                    self.contains("#memory", name)?;
                }
            } else {
                let before = &intent["observation"];
                let after = &snapshot["observation"];
                self.contains(
                    "#effect",
                    &format!(
                        "受理 {} energy {} → {} 差 -1 連番 {} → {}",
                        strv(&snapshot["input_ids"][0])?,
                        before["energy"],
                        after["energy"],
                        before["sequence"],
                        after["sequence"]
                    ),
                )?;
            }
        }
        counts.add(current)?;
        self.record(json!({"matched":pt,"totals":counts,"blobs":blobs.len()}))
    }
    fn horizons(&self, pt: Point, frame: &V) -> Result<()> {
        let pending = &frame["pending"];
        let issued = &pending["issued"];
        let intent = &issued["intent"];
        let forecast = "#forecast > .horizons > article";
        let feedback = "#feedback > .horizons > article";
        let at = format!("版 {} {}", pt.rev, PROFILES[pt.p]);
        self.exact("#forecast > h2", &format!("行為前の自己予測 · {at}"))?;
        self.exact("#feedback > h2", &format!("前回発行と今回の観測 · {at}"))?;
        if pending.is_null() {
            self.count(forecast, 0)?;
            self.exact("#forecast > p:first-of-type", "発行なし。初期版です。")?;
        } else {
            self.exact(
                "#forecast > p:first-of-type",
                &format!(
                    "版 {} の最終 pass から保持した発行 · {} 開始 energy {} AI {} ms",
                    intent["revision"],
                    strv(&intent["message_id"])?,
                    intent["observation"]["energy"],
                    intent["sim_ms"]
                ),
            )?;
            self.cards(forecast, &issued["forecasts"], None)?;
            self.exact(
                "#forecast > .horizons + p",
                if pending["receipt"].is_null() {
                    "受理前です。結果と予測誤差は未確認です。"
                } else {
                    "元の発行 に受理が加わりました。次の観測はまだなく、誤差は未確定です。"
                },
            )?;
        }
        let rows = arr(&frame["feedback"])?;
        if let Some(first) = rows.first() {
            // The new pending belongs to another action. Read the original
            // issue in this profile, before the intervening receipt.
            let start = pt.rev.checked_sub(2).filter(|&r| r > 0).context("発行版")?;
            let prior = value(&self.doc["profiles"][pt.p]["frames"][start - 1]["state"])?;
            let old = &prior["pending"]["issued"];
            let action = strv(&old["intent"]["message_id"])?;
            ensure!(
                rows.iter().all(|row| row["forecast_revision"] == start
                    && row["action_id"] == action
                    && row["forecast_source"] == old["source_frame"]),
                "前回発行の出典"
            );
            self.exact(
                "#feedback > p:first-of-type",
                &format!(
                    "{action} 発行 版 {start} → 受理 版 {} → 今回 経過 {} ms",
                    start + 1,
                    first["elapsed_ms"]
                ),
            )?;
            self.cards(feedback, &old["forecasts"], Some(rows))?;
        } else {
            self.count(feedback, 0)?;
            self.exact(
                "#feedback > p:first-of-type",
                "この版で照合できる前回発行はありません。誤差は未確定です。",
            )?;
        }
        self.record(json!({"horizons":pt,"issued":intent["revision"],
            "compared_issue":frame["feedback"][0]["forecast_revision"]}))
    }
    fn cards(&self, css: &str, forecasts: &V, feedback: Option<&[V]>) -> Result<()> {
        let forecasts = arr(forecasts)?;
        let seconds = [1, 5, 30];
        ensure!(
            forecasts.len() == seconds.len() && feedback.is_none_or(|v| v.len() == seconds.len()),
            "時間幅別の原文の件数"
        );
        self.count(css, seconds.len())?;
        for (i, sec) in seconds.into_iter().enumerate() {
            let expected = card_text(sec, &forecasts[i], feedback.map(|rows| &rows[i]))?;
            // Match only this card, never the legend (which also says 誤差 0)
            // or the raw JSON below the cards.
            self.exact(&format!("{css}:nth-child({})", i + 1), &expected)?;
        }
        Ok(())
    }
    fn blob_link(&self, css: &str, digest: &str) -> Result<()> {
        let href = self.attribute(css, "href")?;
        ensure!(
            href.ends_with(&format!("#blob-{digest}")),
            "blob への導線 {css}"
        );
        Ok(())
    }
    fn results(&self, css: &str, frame: &V, pass: &V) -> Result<()> {
        let prediction = output(frame, pass, "prediction")?;
        let action = if frame["source"]["phase"] == "selected" {
            strv(&output(frame, pass, "action")?["recommendation"])?
        } else {
            "no_intent"
        };
        let text = compact(&self.text(css)?);
        let next = &prediction["next_energy_if_recalled_effect_repeats"];
        ensure!(
            text.contains(&format!("次回見積り{next}"))
                && text
                    .replace("最終推薦", "")
                    .contains(&format!("推薦{action}")),
            "{css} 推薦と見積り"
        );
        Ok(())
    }
    fn comparison(&self, pt: Point) -> Result<()> {
        self.qualification()?;
        self.position(pt)?;
        let i = pt.rev - 1;
        let target = &self.doc["histories"][0]["frames"][i];
        self.contains("#common", strv(&target["state"]["sha256"])?)?;
        for (p, profile) in PROFILES.iter().enumerate() {
            let group = &self.doc["profiles"][p];
            let col = format!("#col-{profile}");
            let frame = value(&group["frames"][i]["state"])?;
            self.contains(&col, strv(&group["derived_branch"])?)?;
            if i > 0 {
                let intent = &frame["pending"]["issued"]["intent"];
                self.contains(&col, strv(&intent["message_id"])?)?;
                self.contains(&col, strv(&intent["selected"])?)?;
            }
            for pass in arr(&frame["passes"])? {
                let selector = format!("#{profile}-{}", pass["index"]);
                self.results(&selector, &frame, pass)?;
                if frame["source"]["phase"] == "selected" {
                    let memory = output(&frame, pass, "memory")?;
                    if let Some(id) = memory["episode"]["accepted_result_event"].as_str() {
                        self.contains(&selector, id)?;
                    }
                }
            }
        }
        self.contains("#OnePass-2", "構成にない")?;
        self.record(json!({"compared":pt}))
    }
    fn all_passes(&self, counts: &mut Counts) -> Result<()> {
        for rev in 1..=5 {
            for (p, pass) in [(0, 1), (1, 1), (1, 2), (2, 1), (2, 2)] {
                let focus = match rev {
                    1 => "body",
                    2 => "intent",
                    3 => "receipt",
                    4 => "recall",
                    _ => "self_model",
                };
                let pt = Point {
                    rev,
                    p,
                    pass,
                    focus,
                };
                self.select(pt)?;
                self.details(pt, counts)
                    .with_context(|| format!("版 {rev} {} pass {pass}", PROFILES[p]))?;
            }
            println!("AC4–6 all visible pass records for A rev {rev}");
        }
        counts.full()?;
        self.select(Point {
            rev: 1,
            p: 0,
            pass: 1,
            focus: "self_model",
        })?;
        self.contains("#focus", "実行記録なし")?;
        self.select(Point { p: 0, ..RECALL })?;
        self.contains("#focus", "構成にない")?;
        self.select(RECALL)?;
        self.click("#compare")?;
        for rev in 1..=5 {
            self.click(&format!("#go-{rev}"))?;
            self.comparison(Point { rev, ..RECALL })?;
        }
        self.click("#go-4")?;
        self.click("#open-TwoPass-2")?;
        self.position(RECALL)
    }
    fn history(&self) -> Result<()> {
        let issued = Point {
            rev: 2,
            p: 0,
            pass: 1,
            focus: "self_model",
        };
        self.select(issued)?;
        for rev in [2, 3, 4] {
            if rev > 2 {
                self.click("#follow")?;
            }
            self.position(Point { rev, ..issued })?;
            let frame = value(&self.doc["profiles"][0]["frames"][rev - 1]["state"])?;
            self.json("#forecast pre.record", &frame["pending"])?;
            self.json("#feedback pre.record", &frame["feedback"])?;
            self.horizons(Point { rev, ..issued }, &frame)?;
        }
        self.select(RECALL)?;
        let later = Point { rev: 5, ..RECALL };
        self.click("#next")?;
        self.position(later)?;
        for (command, expected) in [("back", RECALL), ("forward", later), ("refresh", later)] {
            self.record(json!({"history":command}))?;
            self.action(command)?;
            self.position(expected)?;
        }
        self.click("#prev")?;
        self.position(RECALL)?;
        self.click("#profile-BlockRecall")?;
        self.position(Point { p: 2, ..RECALL })?;
        self.click("#profile-TwoPass")?;
        self.click("#pass-1")?;
        self.position(Point { pass: 1, ..RECALL })?;
        self.click("#pass-2")?;
        self.position(RECALL)?;
        let frame = value(&self.doc["profiles"][1]["frames"][3]["state"])?;
        self.contains("#focus", "実際に使用した処理 prediction、action")?;
        self.click("#slot-2 .actual a[href*='focus=prediction']")?;
        self.position(Point {
            focus: "prediction",
            ..RECALL
        })?;
        self.contains("#focus", "入力順 0 body 2 recall")?;
        self.click("#use-prediction .output-ref")?;
        let pass = &frame["passes"][1];
        let output = output(&frame, pass, "prediction")?;
        self.json(&format!("#blob-{} pre.content", oracle::h(output)), output)?;
        self.click("#use-prediction .inputs a[href*='focus=recall']")?;
        self.position(RECALL)?;
        self.click("#slot-2 .content-ref")?;
        let key = strv(&pass["slots"][2]["content_ref"])?;
        self.json(&format!("#blob-{key} pre.content"), &frame["blobs"][key])?;
        self.click("#read-TwoPass-4-frame")?;
        self.position(RECALL)?;
        self.json("#raw pre", &frame)?;
        self.fragment("raw")?;
        self.shot("visible-raw", "#raw", &["#raw pre"])?;
        self.click("#back")?;
        self.position(RECALL)?;
        self.click("#follow")?;
        self.position(later)?;
        self.contains("#effect", "result.b")
    }
    fn search(&self, needle: &str, revision: usize) -> Result<()> {
        self.record(json!({"search":needle}))?;
        let id = self.browser.element("input[name=find]")?;
        self.action(&format!("element/{id}/clear"))?;
        self.browser.cmd(
            "POST",
            &format!("/element/{id}/value"),
            Some(json!({"text":needle})),
        )?;
        self.click("#search")?;
        self.text("#matches")?;
        self.click("#matches a")?;
        self.contains("#position", &format!("版 {revision} "))?;
        self.contains(
            "#scope",
            strv(&self.doc["histories"][0]["frames"][revision - 1]["state"]["sha256"])?,
        )
    }
    fn photos(&self, wide: bool, point: Point) -> Result<()> {
        let size = if wide { "wide" } else { "narrow" };
        self.resize(if wide { 1440 } else { 490 })?;
        self.click("#time")?;
        self.select(point)?;
        let frame = value(&self.doc["profiles"][point.p]["frames"][point.rev - 1]["state"])?;
        self.horizons(point, &frame)?;
        let order = ["#effect", "#forecast", "#feedback", "#report", "#blobs"];
        let mut bounds = json!({});
        for area in order {
            bounds[area] = self.property(area, "rect")?;
        }
        self.record(json!({"forecast_layout":size,"rect":bounds}))?;
        for pair in order.windows(2) {
            separated(&bounds[pair[0]], &bounds[pair[1]], false)?;
        }
        self.fragment("position")?;
        self.shot(
            &format!("{size}-position"),
            "#position",
            &["#counts", "#controls"],
        )?;
        for (anchor, areas) in [
            ("timeline", &["#position", "#counts"][..]),
            ("map", &["#result"][..]),
            ("slots", &["#slot-0", "#slot-1"][..]),
            ("uses", &["#use-perception", "#use-memory"][..]),
            (
                "forecast",
                &[
                    "#forecast .horizons",
                    "#forecast .horizons > article:nth-child(1)",
                    "#forecast .horizons > article:nth-child(2)",
                    "#forecast .horizons > article:nth-child(3)",
                ][..],
            ),
            (
                "feedback",
                &[
                    "#feedback .horizons",
                    "#feedback .horizons > article:nth-child(1)",
                    "#feedback .horizons > article:nth-child(2)",
                    "#feedback .horizons > article:nth-child(3)",
                ][..],
            ),
        ] {
            self.anchor(anchor)?;
            self.shot(&format!("{size}-{anchor}"), &format!("#{anchor}"), areas)?;
        }
        self.fragment("scope")?;
        self.shot(
            &format!("{size}-scope"),
            "#scope",
            &["#position", "#controls"],
        )?;
        self.click("#index")?;
        self.shot(&format!("{size}-save"), "#files", &["#file-target-2-state"])?;
        self.click("#compare")?;
        self.comparison(point)?;
        self.anchor("columns")?;
        let cols = ["#col-OnePass", "#col-TwoPass", "#col-BlockRecall"];
        self.shot(&format!("{size}-compare"), "#columns", &cols)?;
        for pair in cols.windows(2) {
            let a = self.property(pair[0], "rect")?;
            let b = self.property(pair[1], "rect")?;
            separated(&a, &b, wide)?;
        }
        if !wide {
            self.narrow_columns(point)?;
        }
        self.click("#open-TwoPass-2")?;
        self.position(point)
    }
    fn narrow_columns(&self, point: Point) -> Result<()> {
        // The #columns overview starts at OnePass. Bring each remaining
        // column into the viewport without changing the selection.
        let rev = point.rev;
        for (p, profile) in PROFILES.iter().enumerate().skip(1) {
            let id = format!("col-{profile}");
            let col = format!("#{id}");
            let title = format!("{col} h2");
            let [first, second] = [1, 2].map(|n| format!("#{profile}-{n}"));
            self.fragment(&id)?;
            self.position(point)?;
            self.exact(&title, profile)?;
            let group = &self.doc["profiles"][p];
            self.contains(&col, strv(&group["derived_branch"])?)?;
            let frame = value(&group["frames"][rev - 1]["state"])?;
            for (i, cell) in [&first, &second].into_iter().enumerate() {
                self.contains(
                    &format!("{cell} h3"),
                    &format!("pass {} {profile} · 版 {rev}", i + 1),
                )?;
                self.results(cell, &frame, &frame["passes"][i])?;
            }
            self.shot(
                &format!("narrow-r{rev}-{profile}-compare"),
                &col,
                &[&title, &first, &second, &format!("{col} .last")],
            )?;
            separated(
                &self.property(&first, "rect")?,
                &self.property(&second, "rect")?,
                false,
            )?;
        }
        Ok(())
    }
    fn representative(&self, id: &str, counts: &mut Counts) -> Result<()> {
        match id {
            "B" => {
                for rev in [2, 4, 6] {
                    let pt = Point { rev, ..RECALL };
                    self.select(pt)?;
                    self.details(pt, counts)?;
                    self.click("#compare")?;
                    self.comparison(pt)?;
                    self.click("#open-TwoPass-2")?;
                }
                self.search("action.z", 6)?;
                self.search("scene.y", 4)?;
                let pt = Point { rev: 6, ..RECALL };
                self.photos(true, pt)?;
                self.photos(false, pt)?;
                self.contains("#effect", "結果未確認")?;
                self.count("#read-target-7-state", 0)?;
            }
            "C" => {
                let pt = Point {
                    rev: 2,
                    focus: "intent",
                    ..RECALL
                };
                self.select(pt)?;
                self.details(pt, counts)?;
                for css in ["#effect", "#scene", "#forecast", "#feedback", "#report"] {
                    ensure!(
                        !self.text(css)?.contains("result.a"),
                        "C の選択に未来の結果 {css}"
                    );
                }
                self.count("#read-target-3-receipt", 0)?;
                self.count("#go-3", 0)?;
                self.click("#compare")?;
                self.comparison(pt)?;
                self.click("#open-TwoPass-2")?;
                self.position(pt)?;
                self.fragment("effect")?;
                self.shot("prefix-end", "#effect", &["#forecast"])?;
            }
            "restart" => {
                self.select(RECALL)?;
                self.details(RECALL, counts)?;
                self.click("#compare")?;
                self.comparison(RECALL)?;
                self.anchor("columns")?;
                self.shot(
                    "reopened-compare",
                    "#columns",
                    &["#col-OnePass", "#col-TwoPass", "#col-BlockRecall"],
                )?;
                self.click("#open-TwoPass-2")?;
                self.position(RECALL)?;
            }
            _ => bail!("未知の資料"),
        }
        Ok(())
    }

    fn files(&self, id: &str, files: &BTreeMap<String, &[u8]>) -> Result<V> {
        self.click("#index")?;
        for name in files.keys() {
            let stem = name.strip_suffix(".json").context("保存名")?;
            let save = format!("#save-{stem}");
            ensure!(
                self.attribute(&save, "href")? == *name && !self.text(&save)?.is_empty(),
                "保存導線 {name}"
            );
            if stem != "session" {
                self.count(&format!("#read-{stem}"), 1)?;
            }
        }
        let list: &[&str] = match id {
            "A" => &[
                "session",
                "target-2-state",
                "target-3-state",
                "target-2-input",
                "target-2-intent",
                "target-3-input",
                "target-3-receipt",
                "target-3-world",
                "fit-2-state",
                "heldout-2-state",
                "OnePass-4-frame",
                "TwoPass-4-frame",
                "BlockRecall-4-frame",
                "TwoPass-4-report",
            ],
            "B" => &["target-6-intent"],
            "C" => &["target-2-state"],
            "restart" => &[
                "session",
                "TwoPass-4-frame",
                "target-3-world",
                "TwoPass-4-report",
            ],
            _ => bail!("未知の保存先"),
        };
        let dir = self.dir.join("downloads");
        let mut checked = json!({});
        for (i, stem) in list.iter().enumerate() {
            self.ctx.check()?;
            let name = format!("{stem}.json");
            let expected = files.get(&name).context("原本名")?;
            let path = dir.join(&name);
            ensure!(!path.try_exists()?, "保存先重複");
            self.click(&format!("#save-{stem}"))?;
            for _ in 0..300 {
                if fs::symlink_metadata(&path)
                    .is_ok_and(|m| m.is_file() && m.len() as usize == expected.len())
                    && fs::read_dir(&dir)?.count() == i + 1
                {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let got = owned(&path, false).with_context(|| format!("保存 {name}"))?;
            ensure!(
                got == *expected && identify(&got) == identify(expected),
                "保存した原本の差異 {name}"
            );
            checked[&name] = identify(&got);
            self.record(json!({"download":name,"identity":identify(&got)}))?;
        }
        ensure!(
            fs::read_dir(dir)?.count() == list.len(),
            "ダウンロード残存または余分なファイル"
        );
        Ok(checked)
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct Point {
    rev: usize,
    p: usize,
    pass: usize,
    focus: &'static str,
}
const RECALL: Point = Point {
    rev: 4,
    p: 1,
    pass: 2,
    focus: "recall",
};
pub fn inspect(
    ctx: &Run,
    browser: &Browser,
    server: &Server,
    dir: &Path,
    id: &str,
    doc: &V,
    files: &BTreeMap<String, &[u8]>,
) -> Result<V> {
    let actions = dir.join("actions.jsonl");
    let p = Probe {
        ctx,
        browser,
        doc,
        dir,
        events: RefCell::new(create(&actions)?),
        shots: RefCell::new(vec![]),
    };
    let mut counts = Counts::default();
    p.resize(1440)?;
    browser.go(&server.url())?;
    let latest = Point {
        rev: doc["through"].as_u64().context("上限")? as usize,
        p: 0,
        pass: 1,
        focus: "prediction",
    };
    p.position(latest)?;
    p.qualification()?;
    p.shot("opening", "header", &["nav"])?;
    if id == "A" {
        p.keyboard("wide-focus")?;
        p.all_passes(&mut counts)?;
        p.history()?;
        p.search("action.b", 4)?;
        p.search("result.a", 3)?;
        p.search(
            strv(&doc["histories"][0]["frames"][1]["state"]["sha256"])?,
            2,
        )?;
        p.select(RECALL)?;
        p.click("#current")?;
        p.position(Point { rev: 5, ..RECALL })?;
        p.photos(true, RECALL)?;
        p.resize(490)?;
        browser.go(&server.url())?;
        p.keyboard("narrow-focus")?;
        p.photos(false, RECALL)?;
    } else {
        p.click("#time")?;
        p.representative(id, &mut counts)?;
    }
    p.resize(1440)?;
    let downloads = p.files(id, files)?;
    Ok(
        json!({"actions":identify(&fs::read(actions)?),"images":p.shots.into_inner(),"downloads":downloads,"matched":counts}),
    )
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}
fn exact(actual: &str, expected: &str) -> Result<()> {
    ensure!(
        compact(actual) == compact(expected),
        "期待 {expected} 観測 {actual}"
    );
    Ok(())
}
fn card_text(seconds: usize, forecast: &V, feedback: Option<&V>) -> Result<String> {
    ensure!(forecast["horizon_ms"] == seconds * 1000, "発行の時間幅");
    let label = |n: &V| {
        if n.is_null() {
            "なし".to_owned()
        } else {
            n.to_string()
        }
    };
    let predicted = &forecast["predicted_energy"];
    let title = format!("{seconds} 秒後 予測 {}", label(predicted));
    let Some(row) = feedback else {
        return Ok(format!("{title} {}", strv(&forecast["status"])?));
    };
    ensure!(row["horizon_ms"] == forecast["horizon_ms"], "照合の時間幅");
    let observed = &row["observation_energy"];
    let error = observed
        .as_i64()
        .zip(predicted.as_i64())
        .map(|(m, p)| m - p);
    ensure!(row["error"] == json!(error), "実測と発行値の差");
    let note = match (observed.is_null(), predicted.is_null()) {
        (true, _) => "該当時刻の観測なし",
        (false, true) => "観測あり・予測なし",
        (false, false) => "実測 − 予測",
    };
    Ok(format!(
        "{title} 実測 {} 誤差 {} {note} {}",
        label(observed),
        label(&row["error"]),
        strv(&row["status"])?
    ))
}
fn readers(actual: &str, expected: &[V]) -> Result<()> {
    let names = expected.iter().map(strv).collect::<Result<Vec<_>>>()?;
    exact(actual, &names.join("、"))
}
fn coord(rect: &V, field: &str) -> Result<f64> {
    rect[field].as_f64().context("表示寸法")
}
fn visible(layout: &V, primary: &str, width: f64, height: f64, top: f64) -> Result<()> {
    for key in ["html", "main", primary] {
        let item = &layout[key];
        let rect = &item["rect"];
        let client = coord(item, "client")?;
        let scroll = coord(item, "scroll")?;
        ensure!(
            coord(rect, "width")? > 0. && coord(rect, "height")? > 0.,
            "空の表示領域 {key}"
        );
        ensure!(
            scroll <= client + 1.,
            "横にはみ出した領域 {key} {scroll}/{client}"
        );
    }
    let rect = &layout[primary]["rect"];
    let x = coord(rect, "x")?;
    let y = coord(rect, "y")?;
    let bottom = y + coord(rect, "height")?;
    ensure!(
        x >= -1. && x + coord(rect, "width")? <= width + 1. && y < top + height && bottom > top,
        "主要部が撮影範囲外"
    );
    Ok(())
}
fn separated(a: &V, b: &V, wide: bool) -> Result<()> {
    let (pos, len) = if wide {
        ("x", "width")
    } else {
        ("y", "height")
    };
    ensure!(
        coord(a, pos)? + coord(a, len)? <= coord(b, pos)? + 1.,
        "比較の列の重なり"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn horizon_cards_separate_missing_measurement_missing_prediction_and_zero() -> Result<()> {
        let known =
            json!({"horizon_ms":30000,"predicted_energy":899,"status":"heldout_fixture_match"});
        let measured =
            json!({"horizon_ms":30000,"observation_energy":899,"error":0,"status":"observed"});
        exact(
            "30 秒後 予測 899 heldout_fixture_match",
            &card_text(30, &known, None)?,
        )?;
        let matched = card_text(30, &known, Some(&measured))?;
        exact(
            "30 秒後 予測 899 実測 899 誤差 0 実測 − 予測 observed",
            &matched,
        )?;
        let missing = json!({"horizon_ms":30000,"predicted_energy":null,"status":"unavailable"});
        assert!(card_text(30, &missing, Some(&measured)).is_err());
        let only =
            json!({"horizon_ms":30000,"observation_energy":898,"error":null,"status":"observed"});
        let uncalibrated = card_text(30, &missing, Some(&only))?;
        exact(
            "30 秒後 予測 なし 実測 898 誤差 なし 観測あり・予測なし observed",
            &uncalibrated,
        )?;
        assert!(exact(&uncalibrated.replace("誤差 なし", "誤差 0"), &uncalibrated).is_err());
        assert!(
            exact(
                &format!("{uncalibrated} 誤差 0 は実測と予測の一致です。"),
                &matched
            )
            .is_err()
        );
        let early = json!({"horizon_ms":1000,"predicted_energy":null,"status":"unavailable"});
        let absent = json!({"horizon_ms":1000,"observation_energy":null,"error":null,"status":"no_observation_at_horizon"});
        exact(
            "1 秒後 予測 なし 実測 なし 誤差 なし 該当時刻の観測なし no_observation_at_horizon",
            &card_text(1, &early, Some(&absent))?,
        )?;
        assert!(card_text(5, &early, Some(&absent)).is_err());
        assert!(card_text(30, &known, Some(&absent)).is_err());
        Ok(())
    }
    #[test]
    fn recorded_use_is_distinct_from_available_and_ordered() -> Result<()> {
        let used = json!(["perception", "prediction"]);
        let names = arr(&used)?;
        readers("perception、 prediction", names)?;
        assert!(readers("prediction、perception", names).is_err());
        assert!(readers("perception、prediction、self_model", names).is_err());
        assert!(readers("perception", names).is_err());
        Ok(())
    }
    #[test]
    fn reject_clipped_offscreen_and_overlapping_panels() -> Result<()> {
        let rect = |x: usize, y: usize| json!({"x":x,"y":y,"width":250,"height":200});
        let a = rect(0, 150);
        let item = json!({"rect":a,"client":250,"scroll":250});
        let mut layout = json!({"html":item,"main":item,"#panel":item});
        visible(&layout, "#panel", 490., 900., 100.)?;
        assert!(visible(&layout, "#panel", 200., 900., 100.).is_err());
        assert!(visible(&layout, "#panel", 490., 900., 400.).is_err());
        layout["#panel"]["scroll"] = json!(300);
        assert!(visible(&layout, "#panel", 490., 900., 100.).is_err());
        separated(&a, &rect(276, 150), true)?;
        separated(&a, &rect(0, 376), false)?;
        assert!(separated(&a, &rect(230, 150), true).is_err());
        assert!(separated(&a, &rect(0, 300), false).is_err());
        Ok(())
    }
}
