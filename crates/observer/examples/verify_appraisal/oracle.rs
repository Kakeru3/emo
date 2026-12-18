//! Independent expectations from the prepared stdout and journal.
use super::*;
pub const CASES: [&str; 3] = ["uncalibrated", "calibration_assumed", "different_nutrition"];
pub const LABELS: [&str; 3] = ["通常・未校正", "合成校正を仮定", "校正仮定・栄養を変更"];
pub const SERIES: [&str; 4] = ["current", "fast", "mid", "slow"];
pub const LABEL: [&str; 4] = ["現在値", "短期", "中期", "長期"];
pub const PARTS: [&str; 12] = [
    "関連度",
    "予想される利得",
    "予想される損失",
    "制御可能性",
    "不確実性",
    "進行の阻害",
    "約束の隔たり",
    "自己予測の誤差",
    "接近への傾き",
    "回避への傾き",
    "相手への期待",
    "価値の予測誤差",
];
pub fn compact(value: &str) -> String {
    value.split_whitespace().collect()
}
pub fn exact(observed: &str, expected: &str) -> Result<()> {
    ensure!(
        compact(observed) == compact(expected),
        "画面の表記が異なります。期待 {expected}　観測 {observed}"
    );
    Ok(())
}
pub fn yes(v: &V) -> &'static str {
    if v == true { "はい" } else { "いいえ" }
}
pub fn mask(projection: &V, series: &str, key: &str) -> (&'static str, &'static str) {
    let g = &projection[series];
    if g["input_missing_mask"][key] == false {
        return ("欠測なし", "known");
    }
    if projection["current"]["confidence"][key].as_f64().unwrap() > 0. {
        return ("一部欠測", "partial");
    }
    if g["confidence"][key].as_f64().unwrap() > 0. {
        return ("欠測・残存", "held");
    }
    ("欠測", "absent")
}
pub fn matrix_row(doc: &V, row: &V, part: usize, mobile: bool) -> String {
    let key = doc["components"][part].as_str().unwrap();
    let p = &row["projection"];
    let mut expected = format!(
        "{} {key} 旧値の使用 {}",
        PARTS[part],
        yes(&p["current"]["stale_mask"][key])
    );
    for (g, s) in SERIES.into_iter().enumerate() {
        let field = &p[s];
        let title = if mobile { LABEL[g] } else { "" };
        expected.push_str(&format!(
            "{title} {} 確信度 {} {}",
            field["values"][key],
            field["confidence"][key],
            mask(p, s, key).0
        ));
    }
    expected
}
pub fn clock(t: &V) -> String {
    format!("AI {} ms 世界 {} ms", t["ai_ms"], t["world_ms"])
}
pub fn numeric_cells(display: &str, doc: &V, row: &V, part: usize, mobile: bool) -> Result<()> {
    let projection = &row["projection"];
    let key = doc["components"][part].as_str().context("成分名")?;
    let stale = yes(&projection["current"]["stale_mask"][key]);
    let line = compact(display);
    let mut rest = line
        .split_once(&format!("旧値の使用{stale}"))
        .context("旧値の印")?
        .1;
    for (index, series) in SERIES.into_iter().enumerate() {
        if mobile {
            rest = rest.strip_prefix(LABEL[index]).context("系列見出し")?;
        }
        let (v, next) = rest.split_once("確信度").context("値")?;
        let (q, next) = next
            .split_once(mask(projection, series, key).0)
            .context("欠測の印")?;
        for (field, lexeme) in [("values", v), ("confidence", q)] {
            let expected = projection[series][field][key].to_string().parse::<f32>()?;
            ensure!(
                expected.to_bits() == lexeme.parse::<f32>()?.to_bits(),
                "精度 {key} {field} {series}"
            );
        }
        rest = next;
    }
    ensure!(rest.is_empty(), "余分な列");
    Ok(())
}
pub fn digest(v: &V) -> String {
    v.as_array()
        .unwrap()
        .iter()
        .map(|n| format!("{:02x}", n.as_u64().unwrap()))
        .collect()
}
fn n(v: &V) -> f64 {
    v.as_f64()
        .expect("number in independently generated record")
}
pub fn close(actual: f64, expected: f64) -> Result<()> {
    ensure!(
        (actual - expected).abs() <= 0.000005,
        "独立検算の差 {actual} / {expected}"
    );
    Ok(())
}
fn progression(row: &V, previous: &V) -> (f64, f64) {
    let goal = &row["input"]["goals"][0];
    let before = n(&previous["input"]["goals"][0]["prediction"]["probability"]);
    let after = n(&goal["prediction"]["probability"]);
    let block = n(&goal["priority"]) * (before - after).max(0.);
    let remaining =
        n(&goal["terms"]["deadline"]["due_ms"]) - n(&row["input"]["at"]["time"]["ai_ms"]);
    let urgency = (1. - remaining / n(&goal["expected_duration_ms"]).max(1000.)).clamp(0., 1.);
    (block, urgency)
}

pub fn calculations(seq: &V) -> Result<V> {
    let rows = &seq["rows"];
    let now = &rows[11];
    let after = &rows[12];
    let audit = &now["audit"];
    let input = &now["input"];
    let values = &now["projection"]["current"]["values"];
    let weights = &after["audit"]["weights"];
    let prev = &rows[10]["audit"]["weights"]["current"];
    let (block, urgency) = progression(now, &rows[10]);
    close(n(&values["progress_block"]), block)?;
    close(n(&weights["signals"]["project_block"]), block)?;
    close(n(&weights["signals"]["project_urgency"]), urgency)?;
    let utility = |candidate: &V| {
        (0..8usize)
            .map(|i| n(&candidate["axes"][i]["SyntheticControl"]["mean"]) * n(&prev[i]))
            .sum::<f64>()
    };
    let candidates = &input["alternatives"]["candidates"];
    let approach = (utility(&candidates[1]) - utility(&candidates[0])).max(0.) / 2.;
    let pressures: [f64; 8] = [
        -0.2,
        -0.2,
        -0.25,
        0.,
        approach - 0.25,
        -0.25,
        -0.25,
        (block + urgency - 0.25).clamp(-0.5, 1.),
    ];
    let weighted = pressures.map(|p| 0.125 * p.exp());
    let sum = weighted.iter().sum::<f64>();
    for i in 0..8 {
        close(n(&weights["pressure"][i]), pressures[i])?;
        close(n(&weights["current"][i]), weighted[i] / sum)?;
    }
    ensure!(
        weights["current"] == rows[13]["audit"]["weights"]["previous"],
        "次周期の評価への参照"
    );

    let observation = &input["observations"][0];
    let feedback = &observation["feedback"];
    let applied = &audit["deliveries"][0]["feedback"];
    let issue = &rows[0]["input"]["alternatives"];
    let terms = [0usize, 1].map(|i| {
        let observed = n(&feedback["axes"][i]["value"]);
        let predicted = n(&issue["candidates"][1]["axes"][i]["SyntheticControl"]["mean"]);
        (observed - predicted) * n(&prev[i]) / 2.
    });
    for (i, t) in terms.iter().enumerate() {
        close(n(&applied["terms"][i]), *t)?;
    }
    close(n(&values["recent_prediction_error"]), terms.iter().sum())?;
    close(
        n(&now["projection"]["current"]["confidence"]["recent_prediction_error"]),
        n(&observation["confidence"]) * 2. / 8.,
    )?;

    let spec = &seq["profile"]["features"];
    let dist = &issue["issue"]["distribution"];
    let x = &feedback["continuous"];
    let y = &feedback["category"];
    let category = spec["categories"]
        .as_array()
        .unwrap()
        .iter()
        .position(|k| *k == y["value"])
        .context("観測カテゴリ")?;
    let distance = ((n(&x["value"]) - n(&dist["continuous_mean"])).abs()
        / (n(&spec["max"]) - n(&spec["min"])))
    .min(1.);
    let surprise = 1. - n(&dist["probabilities"][category]);
    let a = n(&x["confidence"]);
    let b = n(&y["confidence"]);
    let discrepancy = (distance * a + surprise * b) / (a + b);
    let calibrated = seq["profile"]["calibration"] != "Uncalibrated";
    if calibrated {
        close(n(&values["self_discrepancy"]), discrepancy)?;
        close(
            n(&now["projection"]["current"]["confidence"]["self_discrepancy"]),
            n(&observation["confidence"]) * (a + b) / 2.,
        )?;
    } else {
        ensure!(
            applied["self_status"] == "Uncalibrated"
                && n(&values["self_discrepancy"]) == 0.
                && now["projection"]["current"]["input_missing_mask"]["self_discrepancy"] == true,
            "未校正の保留"
        );
    }
    ensure!(observation["response"]["answer"] == "Negative", "応答");
    let evidence = n(&observation["confidence"]);
    let expectation = 4. / (4. + evidence) - 1.;
    close(
        n(&after["projection"]["current"]["values"]["expected_reciprocity"]),
        expectation,
    )?;
    close(
        n(&after["projection"]["current"]["confidence"]["expected_reciprocity"]),
        evidence / (4. + evidence),
    )?;
    let body = &observation["body"];
    let delta = |k: &str| (n(&body["before"][k]) - n(&body["after"][k])).abs();
    let recall = 0.2
        * (delta("health_fraction") + delta("nutrition_fraction")).min(1.)
        * evidence
        * n(&observation["importance"]);
    close(n(&after["audit"]["impulse"][0]), recall)?;
    ensure!(
        rows[13]["audit"]["impulse"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| n(x) == 0.),
        "重複の加算"
    );
    Ok(
        json!({"goal_block":block,"urgency":urgency,"pressures":pressures,"project_weight":weighted[7]/sum,
        "signed_contributions":terms,"self_applied":calibrated,"self_discrepancy":calibrated.then_some(discrepancy),
        "next_reciprocity":expectation,"recall_impulse":recall,"tolerance":0.000005}),
    )
}

pub fn projection(doc: &V, i: usize) -> &V {
    if i < 7 {
        &doc["delivery"]["rows"][i]
    } else {
        &doc["delivery"]["separate_overdue_read"]
    }
}

pub fn promise(o: &Originals, i: usize) -> Result<V> {
    let view = &o.views[i];
    let row = projection(&o.doc, i);
    let [rev, world, ai] = originals::CLOCKS[i];
    let terms = view["current_terms_revision"].as_u64().unwrap() as usize;
    let current = &view["state"]["versions"][terms - 1];
    let deadline = n(&current["terms"]["deadline"]["due_ms"]);
    let done = view["current_status"] == "fulfilled";
    let duration = n(&o.doc["delivery"]["added_inputs"]["expected_duration_ms"]);
    let urgency = (1. - (deadline - world as f64) / duration.max(1000.)).clamp(0., 1.);
    let gap = if done { 0. } else { urgency * (1. - 0.5) };
    ensure!(
        view["clock"] == json!({"ai_ms":ai,"world_ms":world})
            && view["read_revision"] == rev
            && view["current_status"] == row["status"]
            && view["clock"] == row["clock"]["time"]
            && sha(&serde_json::to_vec(view)?) == row["view_sha256"]
            && row["missing"] == !done,
        "約束の読取条件と欠測"
    );
    close(n(&row["gap"]), gap)?;
    let term = &row["terms"][0];
    if done {
        ensure!(
            term["status"] == "Excluded" && term["probability"].is_null(),
            "除外"
        );
    } else {
        ensure!(
            term["status"] == "Fallback" && n(&term["probability"]) == 0.5,
            "代替"
        );
        close(n(&term["urgency"]), urgency)?;
    }
    let w = &row["weights"];
    ensure!(w["signals"]["obligation_gap"].is_null(), "代替値の再利用");
    let from = match i {
        0 => None,
        7 => Some(4),
        _ => Some(i - 1),
    };
    let pressure = if let Some(prior) = from {
        let p = projection(&o.doc, prior);
        ensure!(
            w["previous"] == p["weights"]["current"]
                && w["signals"]["commitment_urgency"] == p["terms"][0]["urgency"],
            "前の読取"
        );
        n(&p["terms"][0]["urgency"]) - 0.25
    } else {
        -0.25
    };
    close(n(&w["pressure"][5]), pressure)?;
    if rev >= 6 {
        let d = &view["state"]["decisions"][0];
        let receipts = &o.journal["receipts"];
        let record = &receipts[5]["event"]["action"];
        ensure!(
            d["read_revision"] == 5
                && d["candidates"] == record["candidates"]
                && d["selected_action"] == record["selected_action"]
                && d["terms"] == receipts[0]["event"]["action"]["offer"]["terms"]
                && d["read_event_ids"].as_array().unwrap().len() == 5,
            "過去の選択"
        );
        for k in 0..5usize {
            ensure!(
                d["read_event_ids"][k] == receipts[k]["event"]["event_id"],
                "判断以前の受領範囲"
            );
        }
        ensure!(
            receipts[6]["event"]["occurred"]["world_ms"] == 850
                && receipts[6]["received"]["world_ms"] == 1050
                && view["state"]["proposals"]["ask"]["replies"]
                    .as_array()
                    .unwrap()
                    .len()
                    == if rev == 6 { 2 } else { 3 },
            "後着の同意と記録の順"
        );
    }
    Ok(
        json!({"id":originals::READS[i],"read":rev,"world_ms":world,"ai_ms":ai,"deadline":deadline,
        "urgency":(!done).then_some(urgency),"gap":gap,"pressure":pressure}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_four_visible_pairs_with_and_without_mobile_captions() -> Result<()> {
        let doc = json!({"components":["relevance"]});
        let mut row = json!({"projection":{}});
        for (i, series) in SERIES.iter().enumerate() {
            let value = [0.75, 0.123, 0.001, 0.0000001][i];
            row["projection"][*series] = json!({"values":{"relevance":value},
                "confidence":{"relevance":0.25},"stale_mask":{"relevance":false},
                "input_missing_mask":{"relevance":false}});
        }
        for mobile in [true, false] {
            let line = matrix_row(&doc, &row, 0, mobile);
            numeric_cells(&line, &doc, &row, 0, mobile)?;
            assert!(numeric_cells(&line.replace("0.123", "0.12"), &doc, &row, 0, mobile).is_err());
        }
        Ok(())
    }
    #[test]
    fn display_equality_does_not_round_or_drop_mask() {
        assert!(exact(" 0.00412　 欠測", "0.00412 欠測").is_ok());
        assert!(exact("0.0041 欠測", "0.00412 欠測").is_err());
        assert!(exact("0.00412 欠測なし", "0.00412 欠測").is_err());
        assert!(exact("-0.00412 欠測", "0.00412 欠測").is_err());
        assert!(close(0.5, 0.500006).is_err());
    }
    #[test]
    fn preserve_distinct_overdue_branch() {
        let doc = json!({"delivery":{"rows":[0,1,2,3,4,"accepted","fulfilled"],"separate_overdue_read":"unknown"}});
        assert_eq!(projection(&doc, 7), "unknown");
        assert_eq!(projection(&doc, 5), "accepted");
        assert_ne!(originals::CLOCKS[5], originals::CLOCKS[7]);
    }
}
