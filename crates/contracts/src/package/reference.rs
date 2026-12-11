//! Small, synthetic C-057 scenarios. The two ledgers live only for these checks.
use std::collections::BTreeSet;

use super::{Report, Result};
use serde_json::{Value, json};
use value_formation::{AXES, UNIFORM_WEIGHTS, update_axis_salience, update_weights};

struct Credit {
    history: [f64; 8],
    axes: BTreeSet<(String, usize)>,
    outcomes: BTreeSet<String>,
}

impl Credit {
    fn apply(&mut self, record: &Value) -> Result<bool> {
        let credit = &record["learning_credit"];
        if record["new_evidence_credit"] != true
            || record["status"] != "confirmed"
            || record["provenance"]["kind"] != "observed"
            || credit["eligibility"] != "grounded_observed"
        {
            return Ok(false);
        }
        let outcome = record["outcome_id"].as_str().ok_or("missing outcome_id")?;
        let mut applied = false;
        for (i, axis) in AXES.iter().enumerate() {
            if credit["eligible_axis_mask"][axis] == true
                && record["observed_axis_mask"][axis] == true
                && self.axes.insert((outcome.to_owned(), i))
            {
                let measurement = record["value_outcome"][axis]
                    .as_f64()
                    .ok_or("missing outcome value")?;
                let confidence = credit["confidence_by_axis"][axis]
                    .as_f64()
                    .ok_or("missing confidence")?;
                self.history[i] =
                    update_axis_salience(self.history[i], Some((measurement, confidence)))?;
                applied = true;
            }
        }
        Ok(applied && self.outcomes.insert(outcome.to_owned()))
    }
}

pub(super) fn check(report: &mut Report, cfg: &Value, outcome: &Value) -> Result<()> {
    // T01 implements this specific v2 rule. Ensure the supplied config selects it.
    let rule = &cfg["values"]["weight_learning"];
    let profile = [
        ("min_new_confirmed_outcomes", 20.0),
        ("min_update_interval_sim_ms", 600_000.0),
        ("history_gain", 2.0),
        ("min_weight", 0.02),
        ("max_weight", 0.35),
        ("max_l1_change", 0.02),
        ("history_salience_ema_alpha", 0.05),
    ];
    for (name, expected) in profile {
        if !jsonschema_value::cmp::equal(&rule[name], &json!(expected)) {
            return Err(
                format!("reference_math: {name} differs from the T01 reference profile").into(),
            );
        }
    }
    let history = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let update =
        |history, count, elapsed| update_weights(UNIFORM_WEIGHTS, history, count, 0, elapsed);
    report.check(
        "reference_math",
        "件数が足りないと時間だけでは重みを更新しない",
        update(history, 19, 600_000)?.is_none(),
    )?;
    report.check(
        "reference_math",
        "時間が足りないと件数だけでは重みを更新しない",
        update(history, 20, 599_900)?.is_none(),
    )?;
    let updated = update(history, 20, 600_000)?.ok_or("missing weight update")?;
    // Historical reference arithmetic checks the f64 step before binary32 storage.
    let ideal = updated
        .target
        .map(|target| 0.125 + updated.step_fraction * (target - 0.125));
    let distance: f64 = ideal.iter().map(|v| (v - 0.125).abs()).sum();
    report.check(
        "reference_math",
        "重み更新の総和・境界・L1上限と履歴の方向",
        (ideal.iter().sum::<f64>() - 1.0).abs() < 1e-12
            && ideal.iter().all(|v| (0.02..=0.35).contains(v))
            && distance <= 0.020000000001
            && ideal[0] > 0.125,
    )?;
    report.check(
        "reference_math",
        "有界simplex射影の上限と総和",
        (updated.target[0] - 0.35).abs() < 1e-12
            && (updated.target.iter().sum::<f64>() - 1.0).abs() < 1e-12,
    )?;
    // Equal costs and uncertainty isolate the previous weights' contribution to C-050.
    // Candidate A predicts +0.96 on body_balance, B predicts +1 on project.
    let score_difference = |weights: [f32; 8]| 0.96 * f64::from(weights[0]) - f64::from(weights[7]);
    report.check(
        "package",
        "同じ候補・予測で更新前と次の重みの順位を比較",
        score_difference(updated.before) < 0.0 && score_difference(updated.after) > 0.0,
    )?;
    let symmetric = update([0.3; 8], 20, 600_000)?.ok_or("missing symmetric update")?;
    report.check(
        "reference_math",
        "対称履歴で恣意的な軸優先を生まない",
        symmetric.after == UNIFORM_WEIGHTS,
    )?;
    let mut credit = Credit {
        history: [0.0; 8],
        axes: BTreeSet::new(),
        outcomes: BTreeSet::new(),
    };
    let mut record = outcome.clone();
    record["value_outcome"]["body_balance"] = json!(0.8);
    let first = credit.apply(&record)?;
    let history = credit.history;
    let repeat = credit.apply(&record)?;
    report.check(
        "reference_math",
        "同一outcome軸の再受信はEMAも件数も増やさない",
        first && !repeat && credit.history == history && (history[0] - 0.04).abs() < 1e-12,
    )?;
    record["observed_axis_mask"]["project"] = json!(true);
    record["learning_credit"]["eligible_axis_mask"]["project"] = json!(true);
    record["learning_credit"]["confidence_by_axis"]["project"] = json!(0.5);
    record["value_outcome"]["project"] = json!(0.6);
    let extra = credit.apply(&record)?;
    report.check(
        "reference_math",
        "部分結果の追補は新規軸だけ更新しoutcome件数を再加算しない",
        !extra
            && (credit.history[7] - 0.015).abs() < 1e-12
            && (credit.history[0] - 0.04).abs() < 1e-12
            && credit.history[4] == 0.0,
    )?;
    record["outcome_id"] = json!("synthetic.unobserved");
    record["provenance"]["kind"] = json!("simulated");
    let history = credit.history;
    report.check(
        "reference_math",
        "想像は経験由来の重み信用にならない",
        !credit.apply(&record)? && credit.history == history,
    )
}
