use super::*;
use chrono::{DateTime, SecondsFormat};

impl Browser {
    fn svg(&self, css: &str, attribute: &str) -> Result<f64> {
        let id = self.element(css)?;
        let response = self.cmd("GET", &format!("/element/{id}/attribute/{attribute}"), None)?;
        Ok(response.as_str().context("SVG coordinate")?.parse()?)
    }
    fn reveal(&self, css: &str) -> Result<()> {
        if self.property(css, "open")? != true {
            self.click(&format!("{css} summary"))?;
        }
        Ok(())
    }
    pub(super) fn resize(&self, width: usize, height: usize) -> Result<()> {
        self.cmd(
            "POST",
            "/window/rect",
            Some(json!({"width":width,"height":height})),
        )?;
        Ok(())
    }
    pub(super) fn action(&self, action: &str) -> Result<()> {
        self.cmd("POST", &format!("/{action}"), Some(json!({})))?;
        Ok(())
    }
    fn click(&self, css: &str) -> Result<()> {
        let id = self.element(css).with_context(|| format!("find {css}"))?;
        self.action(&format!("element/{id}/click"))
            .with_context(|| format!("click {css}"))
    }
    fn property(&self, css: &str, key: &str) -> Result<Value> {
        let id = self.element(css)?;
        self.cmd("GET", &format!("/element/{id}/property/{key}"), None)
    }
    fn fill(&self, name: &str, v: usize) -> Result<()> {
        let id = self.element(&format!("input[type=number][name={name}]"))?;
        self.action(&format!("element/{id}/clear"))?;
        self.cmd(
            "POST",
            &format!("/element/{id}/value"),
            Some(json!({"text":v.to_string()})),
        )?;
        Ok(())
    }
    pub(super) fn choose(&self, d: usize, r: usize) -> Result<()> {
        self.fill("d", d)?;
        self.fill("rev", r)?;
        self.click("#select")
    }
    pub(super) fn download(&self, dir: &Path) -> Result<Vec<u8>> {
        self.click("#download")?;
        for _ in 0..200 {
            if let Ok(bytes) = fs::read(dir.join("hud-history.json"))
                && bytes.last() == Some(&b'}')
            {
                return Ok(bytes);
            }
            thread::sleep(Duration::from_millis(100));
        }
        bail!("missing Firefox download")
    }
    fn matches(&self, css: &str, want: &str) -> Result<()> {
        let actual = self.text(css)?;
        let normalized = |s: &str| s.split_whitespace().collect::<String>();
        ensure!(
            normalized(&actual).contains(&normalized(want)),
            "{css} wanted {want}, got {actual}"
        );
        Ok(())
    }
    fn fits(&self) -> Result<()> {
        for css in ["html", "#hashes", "#pin"] {
            let width = |prop: &str| self.property(css, prop)?.as_u64().context("element width");
            ensure!(
                width("scrollWidth")? <= width("clientWidth")? + 1,
                "overflow: {css}"
            );
        }
        Ok(())
    }
}
fn word(value: &Value) -> u32 {
    value.as_u64().unwrap() as u32
}
fn group(d: usize) -> (usize, usize, &'static str) {
    match d {
        0..=511 => (0, d, "Fast"),
        512..=1535 => (1, d - 512, "Mid"),
        _ => (2, d - 1536, "Slow"),
    }
}
fn mode(t: usize, p: usize) -> &'static str {
    if t.is_multiple_of(p) {
        "更新"
    } else if t < p {
        "初期値を保持"
    } else {
        "保持"
    }
}
pub(super) fn selected(b: &Browser, doc: &Value, d: usize, t: usize) -> Result<()> {
    let (g, local, name) = group(d);
    let step = &doc["steps"][t - 1];
    let p = [1, 10, 600][g];
    let v = word(&step["latent_bits"][g][local]);
    let n = t / p;
    let clock = if n == 0 {
        "未更新（論理 0 ms）".to_owned()
    } else {
        format!("最終更新は論理 {} ms", n * p * 100)
    };
    b.matches("#coordinate", &format!("{name} {local} 全体 {d}"))?;
    b.matches(
        "#position",
        &format!("版 {} / tick {t} / 論理 {} ms", t + 1, t * 100),
    )?;
    b.matches(
        "#update",
        &format!("{} · 更新計 {n} 回 · {clock}", mode(t, p)),
    )?;
    ensure!(
        b.text("#value")?.parse::<f32>()?.to_bits() == v
            && b.text("#bits")? == format!("0x{v:08x}")
    );
    ensure!(b.property(".maps [aria-current=true]", "id")? == format!("c{d}"));
    let cols = if g == 1 { 64 } else { 32 };
    let cell = ".maps [aria-current=true] rect";
    ensure!(
        b.svg(cell, "x")? == ((local % cols) * 10) as f64
            && b.svg(cell, "y")? == ((local / cols) * 10) as f64,
        "selected cell position"
    );
    let rows = doc["steps"].as_array().context("rows")?;
    let peak = rows
        .iter()
        .map(|row| f32::from_bits(word(&row["latent_bits"][g][local])).abs() as f64)
        .fold(0., f64::max);
    let x = 10. + 980. * (t as f64 - 0.5) / rows.len() as f64;
    let y = if peak == 0. {
        75.
    } else {
        75. - 65. * f32::from_bits(v) as f64 / peak
    };
    ensure!(
        (b.svg(".selected", "cx")? - x).abs() < 0.001
            && (b.svg(".selected", "cy")? - y).abs() < 0.001,
        "cursor must indicate selected sample"
    );
    if n > 0 {
        b.matches("#window", &format!("tick {}〜{}", (n - 1) * p + 1, n * p))?;
        b.matches("#updated", &format!("tick {}（版 {}）", n * p, n * p + 1))?;
    } else {
        b.matches("#window", "更新入力なし")?;
    }
    Ok(())
}
fn series(b: &Browser, doc: &Value, d: usize) -> Result<()> {
    let (g, local, _) = group(d);
    let all = b.property("#series", "textContent")?;
    let expected = doc["steps"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(j, s)| {
            let v = f32::from_bits(word(&s["latent_bits"][g][local]));
            format!(
                "tick {} / 版 {} / {v} / {}",
                j + 1,
                j + 2,
                mode(j + 1, [1, 10, 600][g])
            )
        })
        .collect::<String>();
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    ensure!(
        compact(all.as_str().context("SVG labels")?) == compact(&expected),
        "series for {d}"
    );
    b.matches("#axis", "論理 tick（100 ms 刻み）")
}
fn inspect(b: &Browser, doc: &Value, t: usize) -> Result<()> {
    let s = &doc["steps"][t - 1];
    b.matches("#input-title", &format!("入力 tick {t} / 版 {}", t + 1))?;
    b.reveal("#provenance")?;
    for key in [
        "state_sha256",
        "source_sha256",
        "snapshot_sha256",
        "source_chain",
        "input_sha256",
    ] {
        b.matches("#hashes", s[key].as_str().unwrap())?;
    }
    let us = s["received_unix_us"].as_i64().unwrap();
    let utc = DateTime::from_timestamp_micros(us)
        .unwrap()
        .to_rfc3339_opts(SecondsFormat::Micros, true);
    b.matches("#utc", &format!("{utc} / Unix {us} µs"))?;
    for (key, label) in [
        ("wake_ms", "起床"),
        ("ecs_acquired_ms", "ECS 取得"),
        ("capture_ms", "採取"),
        ("commit_ack_ms", "確定応答"),
    ] {
        let ms = if s[key].is_null() {
            "不明".into()
        } else {
            s[key].to_string()
        };
        b.matches("#clock", &format!("{label} {ms}"))?;
    }
    let count = s["new_carriers"].as_array().unwrap().len();
    let state = if count == 0 { "保持" } else { "新着" };
    b.matches(
        "#body",
        &format!(
            "{state}（新着 {count} 件） 食料 {} / 20 観測経過 {} ms",
            s["carrier"][3], s["slot_reads"]["body"]["age_ms"]
        ),
    )?;
    b.matches(
        "#events",
        &format!(
            "{} 件",
            s["slot_reads"]["event_ids"].as_array().unwrap().len()
        ),
    )?;
    Ok(())
}
fn words(b: &Browser, s: &Value) -> Result<()> {
    b.click("#words summary")?;
    let all = b.text(".words")?;
    let mut fields = all.split_whitespace();
    for (j, v) in s["input_bits"].as_array().unwrap().iter().enumerate() {
        ensure!(
            fields.next() == Some(j.to_string().as_str())
                && fields.next().context("word")?.parse::<f32>()?.to_bits() == word(v)
                && fields.next() == Some(format!("0x{:08x}", word(v)).as_str()),
            "input word {j}"
        );
    }
    ensure!(fields.next().is_none());
    b.click("#words summary")
}

pub(super) fn check(b: &Browser, out: &Path, case: &str, doc: &Value) -> Result<Value> {
    let n = doc["samples"].as_u64().unwrap() as usize;
    b.matches(
        "#status",
        match case {
            "complete" => "完走",
            "open" => "終端未記録",
            _ => "不完了",
        },
    )?;
    b.matches("#model", doc["identity"]["architecture"].as_str().unwrap())?;
    b.screenshot(&out.join("last.png"))?;
    b.reveal("#model-hashes")?;
    b.reveal("#provenance")?;
    b.matches("#pin", doc["source_manifest_sha256"].as_str().unwrap())?;
    b.fits()?;
    selected(b, doc, 0, n)?;
    inspect(b, doc, n)?;
    b.click("#current")?;
    b.reveal("#provenance")?;
    b.screenshot(&out.join("clock.png"))?;
    b.click("#back")?;
    for d in [511, 512, 1535, 1536, 2047, 0] {
        b.click(&format!("#c{d} rect"))?;
        selected(b, doc, d, n)?;
        series(b, doc, d)?;
    }
    b.choose(512, 10)?;
    selected(b, doc, 512, 9)?;
    b.click("#next")?;
    selected(b, doc, 512, 10)?;
    inspect(b, doc, 10)?;
    b.action("back")?;
    selected(b, doc, 512, 9)?;
    b.action("refresh")?;
    selected(b, doc, 512, 9)?;
    b.choose(512, 20)?;
    selected(b, doc, 512, 19)?;
    b.click("#updated")?;
    selected(b, doc, 512, 10)?;
    b.click("#first-input")?;
    inspect(b, doc, 1)?;
    b.matches(
        ".event",
        doc["steps"][0]["slot_reads"]["event_ids"][0]
            .as_str()
            .unwrap_or_default()
            .rsplit('.')
            .next()
            .unwrap(),
    )?;
    b.screenshot(&out.join("receipt.png"))?;
    words(b, &doc["steps"][0])?;
    b.click(".event")?;
    selected(b, doc, 512, 1)?;
    inspect(b, doc, 1)?;
    let mut result = json!({"checked_map_and_series":[0,511,512,1535,1536,2047],
        "mid_ticks":[9,10,19],"verified_screen_words":512,"last_tick":n});
    if case == "complete" {
        b.choose(1536, 600)?;
        selected(b, doc, 1536, 599)?;
        b.click("#next")?;
        selected(b, doc, 1536, 600)?;
        b.click("#next")?;
        selected(b, doc, 1536, 601)?;
        b.screenshot(&out.join("held.png"))?;
        b.resize(490, 1100)?;
        b.screenshot(&out.join("narrow.png"))?;
        b.reveal("#model-hashes")?;
        b.reveal("#provenance")?;
        b.fits()?;
        b.screenshot(&out.join("narrow-hashes.png"))?;
        b.resize(1480, 1480)?;
        b.fill("at", 317)?;
        b.click("#inspect")?;
        inspect(b, doc, 317)?;
        b.action("refresh")?;
        inspect(b, doc, 317)?;
        b.click("#back")?;
        selected(b, doc, 1536, 601)?;
        inspect(b, doc, 601)?;
        let packet = &doc["steps"][600]["carrier"][0];
        let first = doc["steps"]
            .as_array()
            .unwrap()
            .iter()
            .position(|r| {
                r["new_carriers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| &p[0] == packet)
            })
            .context("receipt")?
            + 1;
        b.click("#receipt")?;
        inspect(b, doc, first)?;
        b.action("back")?;
        selected(b, doc, 1536, 601)?;
        b.click("#updated")?;
        selected(b, doc, 1536, 600)?;
        inspect(b, doc, 600)?;
        b.click("#prior")?;
        selected(b, doc, 1536, 599)?;
        b.click("#t600 .hit")?;
        selected(b, doc, 1536, 600)?;
        b.click("#last-input")?;
        inspect(b, doc, 600)?;
        result["slow_ticks"] = json!([599, 600, 601]);
        result["slow_window"] = json!([1, 600]);
        result["inspected_from_held"] = json!(317);
    }
    Ok(result)
}
