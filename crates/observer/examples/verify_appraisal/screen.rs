//! All observations of the UI use WebDriver rendered text or interactable
//! elements and geometry. No source scraping or injected browser scripts.
use super::{oracle::*, originals::*, *};
use std::{cell::RefCell, io::Write};

struct Probe<'a> {
    browser: &'a Browser,
    dir: &'a Path,
    events: RefCell<fs::File>,
    shots: RefCell<Vec<V>>,
}

fn check_clock_layout(rects: &V, scroll_top: f64, viewport_height: f64) -> Result<()> {
    let bounds = |css: &str| -> Result<(f64, f64)> {
        let r = &rects[css];
        let y = r["y"].as_f64().with_context(|| format!("{css} の位置"))?;
        let h = r["height"].as_f64().context("表示の高さ")?;
        ensure!(
            h > 0. && r["width"].as_f64().is_some_and(|w| w > 0.),
            "{css} の表示寸法"
        );
        Ok((y, y + h))
    };
    let feedback = bounds("#feedback")?;
    let forecast = bounds("#forecast")?;
    let clocks = bounds("#clocks")?;
    let heading = bounds("#clocks + h3")?;
    let nutrition = bounds("#nutrition")?;
    let proof = bounds("#proof")?;
    let files = bounds("#save-files")?;
    ensure!(
        feedback.0 <= forecast.0
            && forecast.1 <= clocks.0
            && clocks.1 <= heading.0
            && heading.1 <= nutrition.0
            && nutrition.1 <= feedback.1,
        "発行、両時計、価値誤差、栄養の表示順か位置が不正です"
    );
    ensure!(
        feedback.1 <= proof.0 && proof.1 <= files.0,
        "出典と原本の表示位置"
    );
    ensure!(
        scroll_top <= clocks.0 && clocks.1 <= scroll_top + viewport_height,
        "時計の表が撮影範囲からはみ出しています"
    );
    Ok(())
}

impl Probe<'_> {
    fn record(&self, event: V) -> Result<()> {
        writeln!(&mut self.events.borrow_mut(), "{event}")?;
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
    fn number(&self, name: &str, n: usize) -> Result<()> {
        self.record(json!({"field":name,"number":n}))?;
        let id = self.browser.element(&format!("input[name={name}]"))?;
        self.action(&format!("element/{id}/clear"))?;
        self.browser.cmd(
            "POST",
            &format!("/element/{id}/value"),
            Some(json!({"text":n.to_string()})),
        )?;
        Ok(())
    }
    fn select(&self, case: usize, rev: usize, component: &str, series: &str) -> Result<()> {
        self.choose("condition", CASES[case])?;
        self.number("rev", rev)?;
        self.choose("component", component)?;
        self.choose("series", series)?;
        self.click("#show")?;
        self.position(case, rev)
    }
    fn position(&self, case: usize, rev: usize) -> Result<()> {
        let tick = rev - 1;
        self.exact(
            "#position",
            &format!(
                "{} 版 {rev} tick {tick} AI {} ms 世界 {} ms",
                LABELS[case],
                100 * tick,
                200 * tick
            ),
        )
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
    fn keyboard(&self, label: &str) -> Result<()> {
        let time = self.browser.element("#time")?;
        let target = self.browser.element("#go-13")?;
        let mut focused = false;
        for _ in 0..22 {
            self.key("\u{e004}")?;
            let active = self.browser.cmd("GET", "/element/active", None)?;
            let current = &active["element-6066-11e4-a52e-4f735466cecf"];
            if current.as_str() == Some(time.as_str()) {
                self.record(json!({"focused":"#time","outline":self.property("#time","css/outline-style")?}))?;
                ensure!(
                    self.property("#time", "css/outline-style")? == "solid",
                    "フォーカス表示"
                );
                self.shot(label, &["nav"])?;
                focused = true;
            }
            if current.as_str() == Some(target.as_str()) {
                ensure!(focused, "時間のリンクへのフォーカス");
                self.record(json!({"focused":"#go-13"}))?;
                self.key("\u{e007}")?;
                for _ in 0..40 {
                    let v = self.browser.cmd("GET", "/url", None)?;
                    if v.as_str().is_some_and(|s| s.contains("rev=13&"))
                        && self
                            .browser
                            .text("#position")
                            .is_ok_and(|s| compact(&s).contains("版13tick12"))
                    {
                        return self.position(0, 13);
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                bail!("Enter で版 13 に移動できません");
            }
        }
        bail!("Tab で版のリンクに移動できません")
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
    fn shot(&self, label: &str, areas: &[&str]) -> Result<()> {
        let mut bounds = vec![];
        for css in ["html", "main"].iter().chain(areas) {
            let client = self.width(css, "clientWidth")?;
            let scroll = self.width(css, "scrollWidth")?;
            ensure!(
                client > 0. && scroll <= client + 1.,
                "{label} 内の {css} が横にあふれます {scroll} / {client}"
            );
            bounds.push(json!({"area":css,"client":client,"scroll":scroll}));
        }
        let file = format!("{label}.png");
        let path = self.dir.join(&file);
        ensure!(!path.try_exists()?, "証拠の上書き");
        self.browser.screenshot(&path)?;
        let bytes = fs::read(path)?;
        ensure!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "PNG");
        let data = json!({"file":file,"identity":identify(&bytes),"bounds":bounds,
            "viewport":[self.width("html","clientWidth")?,self.width("html","clientHeight")?]});
        self.record(data.clone())?;
        self.shots.borrow_mut().push(data);
        Ok(())
    }
    fn sides(&self, left: &str, right: &str, wide: bool) -> Result<()> {
        let a = self.property(left, "rect")?;
        let b = self.property(right, "rect")?;
        let num = |v: &V, k: &str| v[k].as_f64().context("表示寸法");
        ensure!(
            if wide {
                num(&a, "x")? + num(&a, "width")? <= num(&b, "x")? + 1.
            } else {
                num(&a, "y")? + num(&a, "height")? <= num(&b, "y")? + 1.
            },
            "比較の表示位置 {left} {right}"
        );
        self.record(json!({"sides":[left,right],"rect":[a,b]}))
    }

    fn clock_layout(&self, label: &str) -> Result<()> {
        self.click(".index a[href='#feedback']")?;
        let block = "#feedback > #forecast + #clocks + h3 + #nutrition";
        let sections = "main > #feedback + #proof + #save-files";
        self.count(block, 1)?;
        self.count(sections, 1)?;
        self.count("#clocks > tbody > tr", 7)?;
        self.exact("#clocks > thead", "段階 AI ms 世界 ms")?;
        self.exact("#clocks + h3", "版 13 の価値誤差")?;
        let areas = [
            "#feedback",
            "#forecast",
            "#clocks",
            "#clocks + h3",
            "#nutrition",
            "#proof",
            "#save-files",
        ];
        let mut rects = json!({});
        for css in areas {
            rects[css] = self.property(css, "rect")?;
        }
        let top = self.width("html", "scrollTop")?;
        let height = self.width("html", "clientHeight")?;
        self.record(
            json!({"clock_layout":label,"dom":[block,sections],"rect":rects,
            "scroll_top":top,"viewport_height":height}),
        )?;
        self.shot(label, &areas)?;
        check_clock_layout(&rects, top, height)
    }

    fn matrix(&self, doc: &V, case: usize, rev: usize, mobile: bool) -> Result<()> {
        self.position(case, rev)?;
        let row = &doc["synthetic"][CASES[case]]["rows"][rev - 2];
        self.count("#matrix tbody tr", 12)?;
        self.count("#matrix tbody td", 48)?;
        if !mobile {
            self.exact(
                "#matrix thead",
                "成分 / 旧値の使用 現在値 current 短期 fast 中期 mid 長期 slow",
            )?;
        }
        for i in 0..12 {
            // This compares every original decimal spelling in the displayed
            // row, a stricter requirement than a round-trip through f32.
            let visible = self.text(&format!("#m-{i}"))?;
            exact(&visible, &matrix_row(doc, row, i, mobile))?;
            numeric_cells(&visible, doc, row, i, mobile)?;
        }
        self.record(json!({"matched":CASES[case],"revision":rev,"values":48,"confidence":48,"missing":48,"stale":12}))
    }

    fn all_points(&self, doc: &V) -> Result<()> {
        for (case, name) in CASES.into_iter().enumerate() {
            self.select(case, 2, "relevance", "current")?;
            for rev in 2..=15 {
                if rev > 2 {
                    self.click("#next")?;
                }
                self.matrix(doc, case, rev, false)
                    .with_context(|| format!("表 {name} 版 {rev}"))?;
            }
            println!("AC3,6 {name} visible matrix 14 x 48");
        }
        Ok(())
    }
    fn chart(&self, seq: &V, key: &str, selected: usize) -> Result<()> {
        self.count("#plot a", 56)?;
        self.count("#plot a[aria-current=true]", 1)?;
        ensure!(
            self.attribute(&format!("#dot-0-{selected}"), "aria-current")? == "true",
            "選択点"
        );
        self.contains("#legend", "● 欠測なし　◆ 一部欠測　× 欠測　○ 欠測でも残存")?;
        self.contains("#legend", "― 持続　＊ 刺激　＋ 両方")?;
        let chart = self.property("#plot", "rect")?;
        let w = chart["width"].as_f64().context("点図の幅")?;
        ensure!(w > 300., "点図が狭すぎます");
        let mut readings = vec![];
        for (i, row) in seq["rows"].as_array().unwrap().iter().enumerate() {
            let rev = i + 2;
            let table = self.text(&format!("#t-{rev}"))?;
            ensure!(
                compact(&table).contains(&compact(&format!("版 {rev} {} ms", (i + 1) * 100))),
                "時点表"
            );
            for (g, series) in SERIES.iter().enumerate() {
                let css = format!("#dot-{g}-{rev}");
                let projection = &row["projection"];
                let value = &projection[*series]["values"][key];
                let (note, class) = mask(projection, series, key);
                self.contains(
                    &format!("#t-{rev} td:nth-of-type({})", g + 1),
                    &format!("{value} {note}"),
                )?;
                let actual = self.attribute(&css, "class")?;
                ensure!(
                    actual == class && compact(&table).contains(&value.to_string()),
                    "点と表の値・欠測 {css}"
                );
                let dot = format!("{css} circle");
                let x = self.attribute(&dot, "cx")?.parse::<f64>()?;
                let y = self.attribute(&dot, "cy")?.parse::<f64>()?;
                let expected_x = 65. + 36. * i as f64;
                let v = value.as_f64().unwrap();
                let expected_y = 102. * g as f64
                    + if key == "relevance" {
                        91. - 64. * v
                    } else {
                        59. - 320. * v
                    };
                ensure!(
                    x == expected_x && (y - expected_y).abs() <= 0.000051,
                    "点の位置 {css}"
                );
                readings.push(json!({"id":css,"x":x,"y":y,"value":value,"mask":note}));
            }
        }
        self.record(json!({"chart":key,"selected":selected,"css_width":w,"viewbox_tolerance":0.000051,"points":readings}))
    }
    fn revisit(&self, action: &str, case: usize, rev: usize) -> Result<()> {
        self.record(json!({"history":action}))?;
        self.action(action)?;
        self.position(case, rev)
    }

    fn pictures(&self, doc: &V, wide: bool) -> Result<()> {
        let width = if wide { "wide" } else { "narrow" };
        let key = "recent_prediction_error";
        self.select(1, 13, key, "current")?;
        self.matrix(doc, 1, 13, !wide)?;
        if !wide {
            self.clock_layout("narrow-forecast-result")?;
        }
        self.click("#to-matrix")?;
        self.shot(&format!("{width}-matrix"), &["#matrix", "#matrix table"])?;
        self.click("#to-history")?;
        self.shot(&format!("{width}-error"), &["#history", ".chart"])?;
        self.chart(&doc["synthetic"][CASES[1]], key, 13)?;
        self.click("#dot-2-14 .hit")?;
        self.position(1, 14)?;
        self.contains("#sample", "中期")?;
        self.contains("#sample", "欠測・残存")?;
        self.click("#to-table")?;
        self.shot(&format!("{width}-timeline"), &["#history", "#times"])?;
        self.click("#part-0")?;
        self.click("#trace-0")?;
        self.chart(&doc["synthetic"][CASES[1]], "relevance", 14)?;
        self.shot(&format!("{width}-relevance"), &[".chart"])?;
        self.click("#to-update")?;
        self.shot(&format!("{width}-stimulus"), &["#update", "#parts"])?;
        self.click("#why")?;
        self.shot(
            &format!("{width}-observations"),
            &["#observations", "#belief"],
        )?;
        self.click(".index a[href='#proof']")?;
        self.shot(&format!("{width}-proof"), &["#proof", "#hashes"])?;
        self.click("#proof details:first-of-type summary")?;
        self.contains("#proof details:first-of-type pre", "payload.offer.13")?;
        self.shot(&format!("{width}-input"), &["#proof", "#proof pre"])?;
        self.click("#save")?;
        self.shot(&format!("{width}-originals"), &["#save-files", ".file"])?;
        Ok(())
    }
}

impl Probe<'_> {
    fn history(&self, doc: &V) -> Result<()> {
        self.select(1, 12, "relevance", "current")?;
        self.click("#next")?;
        self.position(1, 13)?;
        self.click("#previous")?;
        self.position(1, 12)?;
        self.revisit("back", 1, 13)?;
        self.revisit("refresh", 1, 13)?;
        for (j, label) in PARTS.into_iter().enumerate() {
            self.click(&format!("#part-{j}"))?;
            self.exact("#trend", &format!("{label}の推移"))?;
            ensure!(
                self.attribute(&format!("#part-{j}"), "aria-current")? == "true",
                "成分の選択"
            );
        }
        let seq = &doc["synthetic"][CASES[1]];
        let row = &seq["rows"][11];
        for (g, s) in SERIES.iter().enumerate() {
            self.click(&format!("#trace-{g}"))?;
            self.contains("#sample", LABEL[g])?;
            self.exact(
                "#sample b",
                &row["projection"][*s]["values"]["recent_prediction_error"].to_string(),
            )?;
            ensure!(
                self.attribute(&format!("#trace-{g}"), "aria-current")? == "true",
                "系列の選択"
            );
        }
        self.click("#dot-0-2 .hit")?;
        self.position(1, 2)?;
        self.click("#dot-0-12 .hit")?;
        self.position(1, 12)?;
        self.contains(
            "#observations",
            "この版までに受け取った観測や想起はありません",
        )?;
        self.click("#to-seen")?;
        self.position(1, 13)?;
        self.click("#to-origin")?;
        self.position(1, 2)?;
        self.contains("#candidate-1", "payload.offer.1")?;
        self.revisit("back", 1, 13)?;
        self.contains("#trend", "価値の予測誤差")?;
        self.click("#to-recall")?;
        self.position(1, 14)?;
        self.click("#memory-source")?;
        self.position(1, 13)?;
        self.revisit("back", 1, 14)?;
        self.click("#go-15")?;
        self.position(1, 15)?;
        self.click("#first-0")?;
        self.position(1, 13)?;
        self.revisit("back", 1, 15)?;
        self.revisit("refresh", 1, 15)
    }
    fn evidence(&self, doc: &V) -> Result<()> {
        for (case, key) in CASES.into_iter().enumerate() {
            let seq = &doc["synthetic"][key];
            let row = &seq["rows"][11];
            let input = &row["input"];
            let seen = &input["observations"][0];
            let actual = &seen["feedback"];
            let issued = &seq["issued"]["go"];
            let current = &row["projection"]["current"];
            let match_data = &row["audit"]["deliveries"][0]["feedback"];
            self.record(json!({"case":key,"recomputed":calculations(seq)?}))?;
            self.select(case, 13, "recent_prediction_error", "current")?;
            self.contains(
                "#forecast",
                "go 予測 forecast 候補 offer.1 記録 payload.offer.1",
            )?;
            self.contains("#forecast", "Simulated 外部証拠への直接の信用 いいえ")?;
            let mut expected = "段階 AI ms 世界 ms".to_owned();
            for (name, t) in [
                ("発行", &seq["rows"][0]["input"]["at"]["time"]),
                ("受理", &actual["accepted"]),
                ("実行", &actual["executed"]),
                ("結果発生", &seen["occurred"]),
                ("実測", &seen["measured"]),
                ("受領", &seen["received"]),
                ("初回適用", &input["at"]["time"]),
            ] {
                expected.push_str(&format!(" {name} {} {}", t["ai_ms"], t["world_ms"]));
            }
            self.exact("#clocks", &expected)?;
            self.contains(
                "#nutrition",
                &format!("実測 {}", seen["body"]["after"]["nutrition_fraction"]),
            )?;
            self.exact(
                "#value-error",
                &format!(
                    "身体と安全の 2 / 8 軸 Applied 価値誤差 {} 確信度 {} 一部欠測",
                    current["values"]["recent_prediction_error"],
                    current["confidence"]["recent_prediction_error"]
                ),
            )?;
            self.contains(
                "#self-error",
                &format!(
                    "{} 自己誤差の保存値 {} 確信度 {} 入力欠測 {}",
                    match_data["self_status"].as_str().unwrap(),
                    current["values"]["self_discrepancy"],
                    current["confidence"]["self_discrepancy"],
                    yes(&current["input_missing_mask"]["self_discrepancy"])
                ),
            )?;
            self.contains(
                "#features",
                &format!(
                    "平均 {} 実測 {} 確信度 {}",
                    issued["distribution"]["continuous_mean"],
                    actual["continuous"]["value"],
                    actual["continuous"]["confidence"]
                ),
            )?;
            self.contains("#features", "right 確信度 0.25")?;
            for i in 0..8usize {
                let axis = format!("#axis-{i}");
                let c = format!("#contribution-{i}");
                let prior = &row["audit"]["weights"]["previous"][i];
                self.contains(
                    &axis,
                    &format!(
                        "発行時の評価用 {} 発行時の選択用 {} 今回の評価用 {}",
                        issued["evaluation_weights"][i], issued["weights"][i], prior
                    ),
                )?;
                self.contains(
                    &c,
                    &format!(
                        "直前の比重 {prior} 比較可 {} 寄与 {}",
                        yes(&match_data["comparable"][i]),
                        if i < 2 {
                            match_data["terms"][i].to_string()
                        } else {
                            "なし".into()
                        }
                    ),
                )?;
            }
            for (i, anchor) in [
                &seq["resumed_from"][0],
                &seq["resumed_from"][1],
                &seq["final"],
            ]
            .into_iter()
            .enumerate()
            {
                self.contains(
                    &format!("#anchor-{i}"),
                    &format!(
                        "版 {} {} {}",
                        anchor["at"]["revision"],
                        clock(&anchor["at"]["time"]),
                        digest(&anchor["sha256"])
                    ),
                )?;
            }
            self.contains("#proof", "same_bytes = true")?;
            self.contains(
                "#hashes",
                &digest(&seq["profile"]["predictor"]["model_sha256"]),
            )?;
            self.contains(
                "#hashes",
                &digest(&seq["profile"]["predictor"]["input_schema_sha256"]),
            )?;
            self.contains("#event-0", "seen 初回")?;
            self.contains("#event-0", "Negative")?;
            self.contains("#event-0", "observed.seen")?;
            self.contains("#belief", "冒頭 Beta(2.0, 2.0) 証拠量 0.0 0 件")?;
            self.contains("#belief", "周期末 Beta(2.0, 3.0) 証拠量 1.0 1 件")?;
            self.contains("#belief", "期待 0.0 確信度 0.0 入力欠測 いいえ")?;
            self.click("#delay")?;
            let progress = &row["audit"]["progress"][0];
            self.contains(
                "#progress-values",
                &format!(
                    "完了確率 {} → {}",
                    progress["before"]["probability"], progress["after"]["probability"]
                ),
            )?;
            self.contains(
                "#progress-values",
                &format!("事象 delay 阻害 {}", progress["block"]),
            )?;
            self.exact("#delay", "delay を受領した版 13")?;
            self.exact("#after-delay", "delay を受けた翌周期の圧力（版 14）")?;
            self.click("#after-delay")?;
            self.position(case, 14)?;
            let w = &seq["rows"][12]["audit"]["weights"];
            self.contains(
                "#signals",
                &format!(
                    "計画の緊急度 {} 進行の阻害 {}",
                    progress["urgency"], progress["block"]
                ),
            )?;
            self.contains(
                "#project",
                &format!(
                    "今回の圧力 {} 今回の相対比重 {}",
                    w["pressure"][7], w["current"][7]
                ),
            )?;
            self.contains("#belief", "期待 -0.2 確信度 0.2")?;
            self.contains("#event-0", "seen 重複")?;
            self.contains("#recall", "remember 初回")?;
            self.contains(
                "#recall",
                &format!("関連度への刺激 {}", seq["rows"][12]["audit"]["impulse"][0]),
            )?;
            self.click("#next-weight")?;
            self.position(case, 15)?;
            self.contains("#project", &format!("直前の比重 {}", w["current"][7]))?;
            self.contains("#recall", "remember 重複")?;
            self.contains("#recall", "関連度への刺激 0.0")?;
            self.contains("#belief", "証拠量 1.0 1 件")?;
            self.contains("#parts", "刺激合計 0.0")?;
            self.click("#prior-signals")?;
            self.click("#next-candidates")?;
            self.position(case, 15)?;
            for i in 0..3usize {
                let u = &seq["rows"][13]["audit"]["prospects"]["utilities"][i];
                self.contains(
                    &format!("#candidate-{i}"),
                    &format!("U {} σ {}", u["u"], u["sigma"]),
                )?;
            }
            if case == 1 {
                self.shot("candidate-evaluation", &["#candidates", "#candidate-1"])?;
                self.exact("#after-delay", "delay を受けた翌周期の圧力（版 14）")?;
                self.click("#after-delay")?;
                self.position(case, 14)?;
                self.shot("project-pressure", &["#weights", "#signals"])?;
                self.click("#to-seen")?;
                self.shot("arrival", &["#event-0"])?;
                self.clock_layout("forecast-result")?;
            }
        }
        Ok(())
    }

    fn comparison(&self, doc: &V, wide: bool) -> Result<()> {
        self.click("#compare")?;
        let prefix = if wide { "wide" } else { "narrow" };
        for (name, j, a, l, b, r, note) in [
            ("same", 10, 1, 13, 1, 14, "右 − 左"),
            ("calibration", 7, 0, 13, 1, 13, "未校正の自己予測"),
            ("nutrition", 11, 1, 13, 2, 13, "身体・安全の2軸のみ"),
            ("both", 11, 1, 13, 2, 14, "差は保留"),
        ] {
            let key = doc["components"][j].as_str().context("成分")?;
            self.choose("condition", CASES[a])?;
            self.choose("other", CASES[b])?;
            self.number("rev", l)?;
            self.number("at", r)?;
            self.choose("component", key)?;
            self.choose("series", "current")?;
            self.click("#compare-now")?;
            self.contains("#difference", note)?;
            if matches!(name, "nutrition" | "same") {
                let value = |c: usize, rev: usize| {
                    doc["synthetic"][CASES[c]]["rows"][rev - 2]["projection"]["current"]["values"]
                        [key]
                        .as_f64()
                        .unwrap()
                };
                self.contains(
                    "#difference",
                    &format!("右 − 左（無単位） {:+}", value(b, r) - value(a, l)),
                )?;
            }
            for (side, c, rev) in [("left", a, l), ("right", b, r)] {
                let p = &doc["synthetic"][CASES[c]]["rows"][rev - 2]["projection"];
                self.contains(&format!("#{side}"), &format!("{} 版 {rev}", LABELS[c]))?;
                self.exact(
                    &format!("#{side} .number"),
                    &p["current"]["values"][key].to_string(),
                )?;
                self.contains(
                    &format!("#{side}"),
                    &format!(
                        "確信度 {} {}",
                        p["current"]["confidence"][key],
                        mask(p, "current", key).0
                    ),
                )?;
            }
            self.sides("#left", "#right", wide)?;
            if name == "nutrition" || name == "calibration" {
                self.click("#to-results")?;
                self.shot(
                    &format!("{prefix}-{name}"),
                    &["#comparison", "#left", "#right"],
                )?;
            }
        }
        self.click("#reverse")?;
        self.contains("#left", "校正仮定・栄養を変更 版 14")?;
        self.click("#open-left")?;
        self.position(2, 14)?;
        self.revisit("refresh", 2, 14)
    }
}

impl Probe<'_> {
    fn check_read(&self, o: &Originals, side: &str, i: usize) -> Result<()> {
        let view = &o.views[i];
        let row = projection(&o.doc, i);
        let terms = format!("#terms-{side}");
        let action = format!("#decision-{side}");
        let gap = format!("#gap-{side}");
        let sources = format!("#sources-{side}");
        let rev = view["read_revision"].as_u64().unwrap() as usize;
        let version = view["current_terms_revision"].as_u64().unwrap() as usize;
        let known = &view["state"]["versions"][version - 1];
        self.record(json!({"side":side,"recomputed":oracle::promise(o,i)?}))?;
        self.contains(
            &terms,
            &format!(
                "{} ／ 受領版 {rev} 評価版 {} tick {} {}",
                READS[i],
                row["clock"]["revision"],
                row["clock"]["core_step"],
                clock(&view["clock"])
            ),
        )?;
        self.contains(
            &terms,
            &format!(
                "期限 世界 {} ms 条項版 {version}",
                known["terms"]["deadline"]["due_ms"]
            ),
        )?;
        self.contains(&terms, view["current_status"].as_str().unwrap())?;
        self.contains(
            &terms,
            &format!("合意を知った受領版 {}", known["known_at_revision"]),
        )?;
        self.contains(
            &terms,
            "引受人 agent 相手 pat、lee 変更に必要な同意 agent、pat、lee",
        )?;
        let ask = &view["state"]["proposals"]["ask"];
        if rev >= 5 {
            self.contains(
                &terms,
                &format!(
                    "（{}） {} 票",
                    ask["consent"].as_str().unwrap(),
                    ask["replies"].as_array().unwrap().len()
                ),
            )?;
        } else {
            self.contains(&terms, "変更依頼は届いていません")?;
        }
        self.count(&format!("#votes-{side} details"), rev)?;
        for k in 0..rev {
            let r = &o.journal["receipts"][k];
            let e = &r["event"];
            let css = format!("#receipt-{side}-{k} p");
            self.contains(
                &css,
                &format!("受領版 {} {}", r["revision"], e["actor"].as_str().unwrap()),
            )?;
            self.contains(
                &css,
                &format!(
                    "{} {} {} 発生 {} 受領 {}",
                    e["event_id"].as_str().unwrap(),
                    e["evidence_ref"].as_str().unwrap(),
                    e["origin"].as_str().unwrap(),
                    clock(&e["occurred"]),
                    clock(&r["received"])
                ),
            )?;
        }
        if rev >= 6 {
            let d = &view["state"]["decisions"][0];
            self.contains(&action,"選択 detour choice 受領版 6 の記録 判断で参照した受領版 5 条項版 1 当時の期限 世界 1000 ms")?;
            self.contains(
                &action,
                "当時の証拠 5 件 offer、accept、ask、self.assent、pat.assent",
            )?;
            self.count(&format!("{action} tbody tr"), 3)?;
            for (j, c) in d["candidates"].as_array().unwrap().iter().enumerate() {
                self.exact(
                    &format!("{action} tbody tr:nth-child({})", j + 1),
                    &format!(
                        "{} {} {} {}",
                        c["action_id"].as_str().unwrap(),
                        c["forecast_ref"].as_str().unwrap(),
                        yes(&c["feasible"]),
                        c["predicted_completion_ms"]
                    ),
                )?;
            }
        } else {
            self.contains(&action, "判断記録はありません")?;
        }
        if rev == 8 {
            self.contains(&terms, "履行 delivered 条項版 2")?;
        }
        self.contains(
            &gap,
            &format!(
                "隔たり {} 入力欠測 {} {}",
                row["gap"],
                yes(&row["missing"]),
                row["terms"][0]["status"].as_str().unwrap()
            ),
        )?;
        if rev < 8 {
            self.contains(
                &gap,
                &format!("緊急度 {} 計算用の完了確率 0.5", row["terms"][0]["urgency"]),
            )?;
        }
        let w = &row["weights"];
        self.contains(
            &gap,
            &format!(
                "前回の隔たり なし 今回の圧力 {} 直前の相対比重 {} 今回の相対比重 {}",
                w["pressure"][5], w["previous"][5], w["current"][5]
            ),
        )?;
        self.contains(&sources, &o.hash(&format!("replay-{}.json", READS[i])))?;
        self.contains(&sources, row["view_sha256"].as_str().unwrap())
    }
    fn promises(&self, o: &Originals, wide: bool) -> Result<()> {
        self.click("#promise")?;
        let width = if wide { "wide" } else { "narrow" };
        if wide {
            for (i, id) in READS.into_iter().enumerate() {
                self.click(&format!("#read-{id}"))?;
                self.check_read(o, "left", i)
                    .with_context(|| format!("本人の読取 {id}"))?;
            }
        }
        for (l, r) in [(3, 5), (4, 6), (5, 7)] {
            self.choose("left", READS[l])?;
            self.choose("right", READS[r])?;
            self.click("#read-now")?;
            self.check_read(o, "left", l)?;
            self.check_read(o, "right", r)?;
            self.sides("#terms-left", "#terms-right", wide)?;
            if l == 3 {
                self.shot(&format!("{width}-readings"), &[".reads", "#terms"])?;
                self.click("#terms .decision-link")?;
                self.shot(
                    &format!("{width}-choice"),
                    &["#decision", "#decision-right"],
                )?;
            } else if l == 5 {
                self.click("#open-terms")?;
                self.shot(
                    &format!("{width}-overdue"),
                    &["#terms", "#terms-left", "#terms-right"],
                )?;
                self.click("#terms .votes-link")?;
                self.click("#to-late-left")?;
                self.shot(&format!("{width}-late"), &["#votes", "#receipt-left-6"])?;
                self.click("#receipt-left-6 summary")?;
                self.contains("#receipt-left-6 pre", "lee.assent")?;
                self.click("#votes .gap-link")?;
                self.shot(&format!("{width}-gap"), &["#gap", "#gap-left"])?;
                self.click("#gap .source-link")?;
                self.shot(&format!("{width}-sources"), &["#sources", "#sources-left"])?;
                self.click("#sources-left details:first-of-type summary")?;
                self.contains("#sources-left pre", "lee.assent")?;
                self.click("#swap")?;
                self.check_read(o, "left", 7)?;
                self.check_read(o, "right", 5)?;
            }
        }
        Ok(())
    }
    fn save(&self, o: &Originals) -> Result<()> {
        self.click("#save")?;
        for i in 0..10 {
            let name = match i {
                0 => SOURCE.to_owned(),
                1 => "delivery.json".to_owned(),
                _ => format!("replay-{}.json", READS[i - 2]),
            };
            if i < 2 {
                self.click(&format!("#file-{i}"))?;
            } else {
                if i == 2 {
                    self.click("#promise")?;
                }
                let id = READS[i - 2];
                self.click(&format!("#read-{id}"))?;
                self.exact("#sources-left a", &format!("読取 {id} の原本を保存"))?;
                self.click("#sources-left a")?;
            }
            let path = self.dir.join("downloads").join(&name);
            let ready = || {
                fs::symlink_metadata(&path)
                    .is_ok_and(|m| m.is_file() && m.len() as usize == o.length(&name))
            };
            for _ in 0..300 {
                if ready() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            ensure!(ready(), "Firefox の保存が完了しません {name}");
            self.record(json!({"download":name,"identity":identify(&fs::read(path)?)}))?;
        }
        Ok(())
    }
}
pub fn inspect(
    browser: &Browser,
    app: &Server,
    dir: &Path,
    originals: &Originals,
    restart: bool,
) -> Result<V> {
    let events = dir.join("actions.jsonl");
    let p = Probe {
        browser,
        dir,
        events: RefCell::new(fs::File::create_new(&events)?),
        shots: RefCell::new(vec![]),
    };
    let doc = &originals.doc;
    p.resize(1440)?;
    browser.go(&format!("{}?page=promise&left=D&right=invalid", app.url()))?;
    p.contains("body", "条件と版")?;
    browser.go(&app.url())?;
    p.position(0, 15)?;
    p.contains(
        ".status",
        "REFERENCE_ONLY / NOT_QUALIFIED 主観 not_determined",
    )?;
    p.shot("opening", &["header", "form"])?;
    if !restart {
        p.keyboard("wide-focus")?;
        p.click("#current")?;
        p.click("#time")?;
        p.contains("#trend", "関連度の推移")?;
        p.all_points(doc)?;
        p.history(doc)?;
        p.evidence(doc)?;
        p.pictures(doc, true)?;
        p.comparison(doc, true)?;
        p.promises(originals, true)?;
        p.resize(490)?;
        browser.go(&app.url())?;
        p.keyboard("narrow-focus")?;
        p.pictures(doc, false)?;
        p.comparison(doc, false)?;
        p.promises(originals, false)?;
        p.resize(1440)?;
        p.click("#current")?;
    }
    p.select(1, 13, "recent_prediction_error", "current")?;
    p.matrix(doc, 1, 13, false)?;
    p.click("#to-history")?;
    p.shot("representative", &["#history"])?;
    p.save(originals)?;
    let mut report = json!({"images":p.shots.into_inner(),"actions":identify(&fs::read(events)?),
        "point_after_invalid_request":true,"representative":"calibration_assumed 13 current recent_prediction_error",
        "downloads":10});
    if !restart {
        report["matched"] = json!({"points":42,"values":2016,"confidence":2016,"input_missing":2016,"stale":504,
            "conditions":CASES,"revisions":[2,15],"series":SERIES,"components":doc["components"],
            "reads":READS,"read_pairs":["DF","EG","FX","XF"],"keyboard":["Tab","Enter"],"history":["back","refresh"]});
        println!("AC3–6 visible values 2016, confidence 2016, masks 2016, stale 504, 8 reads");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_layout_requires_visible_table_between_forecast_and_error() {
        let rect = |y: usize, height: usize| json!({"y":y, "height":height, "width":400});
        let mut rows = json!({
            "#feedback":rect(100,900), "#forecast":rect(150,100), "#clocks":rect(260,300),
            "#clocks + h3":rect(570,40), "#nutrition":rect(620,80),
            "#proof":rect(1020,500), "#save-files":rect(1540,400)
        });
        assert!(check_clock_layout(&rows, 80., 800.).is_ok());
        assert!(check_clock_layout(&rows, 80., 450.).is_err());
        for invalid in [
            V::Null,
            rect(260, 0),
            rect(240, 300),
            rect(280, 300),
            rect(1950, 300),
        ] {
            rows["#clocks"] = invalid;
            assert!(check_clock_layout(&rows, 80., 2000.).is_err());
        }
    }
}
