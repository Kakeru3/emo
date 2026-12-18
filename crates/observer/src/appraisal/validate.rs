//! Bind the identities, clocks, series and evidence used by the reader.
//! The entire record is also matched byte-for-byte to the trusted producer,
//! including nested fields not needed for the visible summaries.
use super::{CLOCKS, JOURNAL_SHA, delivery, sha};
use crate::selection::{AXES, COMPONENTS, CONDITIONS, SERIES};
use anyhow::{Context, Result, ensure};
use serde_json::{Value as V, json};

fn keys(v: &V, expected: &str) -> Result<()> {
    let o = v.as_object().context("項目がありません")?;
    ensure!(
        o.len() == expected.split_whitespace().count()
            && expected.split_whitespace().all(|name| o.contains_key(name)),
        "項目の過不足"
    );
    Ok(())
}
fn items(v: &V, n: usize) -> Result<&[V]> {
    let a = v.as_array().context("配列がありません")?;
    ensure!(a.len() == n, "要素数の不一致");
    Ok(a)
}
fn range(v: &V, low: f64, high: f64) -> Result<()> {
    ensure!(
        v.as_f64().is_some_and(|x| (low..=high).contains(&x)),
        "範囲外の値"
    );
    Ok(())
}
fn stamp(t: usize, world: usize) -> V {
    json!({"revision":t+1,"core_step":t,"time":{"ai_ms":100*t,"world_ms":world}})
}
const FORMAT: &str = "emo.target-appraisal-reference.v1";

pub(super) fn header(v: &V) -> Result<()> {
    keys(
        v,
        "format status qualification subjective_experience scope axes components synthetic delivery",
    )?;
    ensure!(
        v["format"] == FORMAT
            && v["status"] == "REFERENCE_ONLY"
            && v["qualification"] == "NOT_QUALIFIED"
            && v["subjective_experience"] == "not_determined",
        "合成参照例の形式と資格を確認してください"
    );
    ensure!(
        v["components"] == json!(COMPONENTS) && v["axes"] == json!(AXES),
        "尺度の順序"
    );
    ensure!(
        v["scope"]
            == json!({"agent_id":"agent","branch_id":"main","run_id":"run","world_id":"home",
        "world_epoch":2,"world_boot_id":"boot","body_ref":"synthetic-body","embodiment_epoch":1,
        "target_ref":"pat","target_kind":"entity"}),
        "個体・分岐・世界・身体・対象の不一致"
    );
    keys(
        &v["synthetic"],
        "signed_errors uncalibrated calibration_assumed different_nutrition",
    )?;
    let d = &v["delivery"];
    keys(
        d,
        "added_inputs interpretation rows separate_overdue_read source_sha256",
    )?;
    ensure!(
        d["source_sha256"] == JOURNAL_SHA
            && d["interpretation"] == "D-T04p-02"
            && d["added_inputs"]
                == json!({"expected_duration_ms":1000,"importance":1,"probability":null}),
        "約束の出典"
    );
    items(&d["rows"], 7)?;
    Ok(())
}

fn weights(w: &V, at: &V, previous: &V) -> Result<()> {
    keys(
        w,
        "previous_at previous signals pressure missing_terms learned current",
    )?;
    ensure!(
        w["previous_at"] == *at
            && w["previous"] == *previous
            && w["learned"] == json!(vec![0.125; 8]),
        "比重の参照時点"
    );
    for name in ["previous", "current", "pressure", "missing_terms"] {
        for v in items(&w[name], 8)? {
            match name {
                "pressure" => range(v, -0.5, 1.)?,
                "missing_terms" => ensure!(
                    v.as_array().is_some_and(|a| a.iter().all(V::is_string)),
                    "欠測項"
                ),
                _ => range(v, 0., 1.)?,
            }
        }
    }
    keys(
        &w["signals"],
        "approach_pull commitment_urgency obligation_gap project_urgency project_block",
    )
}

fn projection(p: &V, t: usize, calibrated: bool) -> Result<()> {
    keys(
        p,
        "target_ref target_kind current fast mid slow last_accessed_sim_time_ms last_evidence_event_ids",
    )?;
    let c = &p["current"];
    ensure!(
        p["target_ref"] == "pat"
            && p["target_kind"] == "entity"
            && p["last_accessed_sim_time_ms"] == 100 * t
            && c["calculated_sim_time_ms"] == 100 * t
            && p["last_evidence_event_ids"] == c["source_event_ids"],
        "対象または更新時刻"
    );
    let mut forecasts = vec![
        format!("payload.base.{t}"),
        format!("payload.far.{t}"),
        format!("payload.offer.{t}"),
    ];
    if t == 12 {
        forecasts.extend(["payload.offer.1", "project.11", "project.12"].map(str::to_owned));
        forecasts.sort();
    }
    ensure!(
        c["source_forecast_payload_ids"] == json!(forecasts)
            && c["source_event_ids"]
                == match t {
                    12 => json!(["delay", "seen"]),
                    13 | 14 => json!(["seen"]),
                    _ => json!([]),
                },
        "根拠の参照"
    );
    keys(
        c,
        "values confidence input_missing_mask stale_mask calculated_sim_time_ms source_forecast_payload_ids source_event_ids",
    )?;
    keys(&c["stale_mask"], &COMPONENTS.join(" "))?;
    for (g, group) in SERIES.into_iter().enumerate() {
        let entry = &p[group];
        if g > 0 {
            keys(
                entry,
                "values confidence input_missing_mask last_update_sim_time_ms tau_ms last_impulse_event_id",
            )?;
            ensure!(
                entry["tau_ms"] == [0, 2000, 120000, 7200000][g]
                    && entry["last_update_sim_time_ms"] == 100 * t
                    && entry["last_impulse_event_id"]
                        == match t {
                            1..=11 => V::Null,
                            12 => json!("delay"),
                            _ => json!("seen"),
                        },
                "三群の時刻か刺激元"
            );
        }
        for field in ["values", "confidence", "input_missing_mask"] {
            keys(&entry[field], &COMPONENTS.join(" "))?;
        }
        for (j, key) in COMPONENTS.into_iter().enumerate() {
            range(&entry["values"][key], if j < 10 { 0. } else { -1. }, 1.)?;
            range(&entry["confidence"][key], 0., 1.)?;
            let missing = match j {
                5 => t != 12,
                7 => !calibrated || t != 12,
                11 => true,
                _ => false,
            };
            ensure!(
                c["stale_mask"][key] == false && entry["input_missing_mask"][key] == missing,
                "欠測または旧値の印"
            );
        }
    }
    Ok(())
}

fn candidates(input: &V, audit: &V, profile: &V, t: usize) -> Result<()> {
    let alt = &input["alternatives"];
    let origin = &alt["origin"];
    let prospects = &audit["prospects"];
    ensure!(
        origin["scope"] == input["scope"]
            && origin["at"] == input["at"]
            && origin["predictor"] == profile["predictor"]
            && origin["horizon"] == "Second"
            && origin["context"] == input["context"]
            && alt["issue"].is_object() == (t == 1)
            && prospects["base_id"] == format!("base.{t}")
            && alt["incumbent"] == format!("offer.{t}")
            && prospects["reference_id"] == alt["incumbent"],
        "候補と文脈"
    );
    let candidates = items(&alt["candidates"], 3)?;
    let utilities = items(&prospects["utilities"], 3)?;
    for (i, (id, role)) in [("base", "Base"), ("offer", "Engage"), ("far", "Distance")]
        .into_iter()
        .enumerate()
    {
        let c = &candidates[i];
        let u = &utilities[i];
        ensure!(
            c["id"] == format!("{id}.{t}")
                && c["payload_id"] == format!("payload.{id}.{t}")
                && c["role"] == role
                && ["id", "payload_id", "role"].iter().all(|k| c[*k] == u[*k])
                && c["feasible"] == true
                && c["permitted"] == true
                && c["emergency_allowed"] == true
                && u["admissible"] == true
                && u["comparable"] == true
                && u["predicted"] == json!(vec![true; 8]),
            "予測と候補評価"
        );
        for axis in items(&c["axes"], 8)? {
            let v = &axis["SyntheticControl"];
            range(&v["mean"], -1., 1.)?;
            range(&v["uncertainty"], 0., 1.)?;
        }
        range(&u["u"], -1., 1.)?;
        for k in ["gain", "loss", "sigma"] {
            range(&u[k], 0., 1.)?;
        }
    }
    Ok(())
}

fn observations(rows: &[V], scope: &V, profile: &V) -> Result<()> {
    let first = &rows[11];
    let seen = &first["input"]["observations"][0];
    let delay = &first["input"]["observations"][1];
    let recall = &rows[12]["input"]["recalls"][0];
    for (i, o) in [seen, delay].into_iter().enumerate() {
        let id = ["seen", "delay"][i];
        ensure!(
            o["scope"] == *scope
                && o["provenance"] == "Observed"
                && o["event_id"] == id
                && o["episode"] == format!("memory.{id}")
                && o["evidence_ref"] == format!("observed.{id}")
                && o["occurred"] == o["measured"]
                && o["measured"] == rows[10 + i]["input"]["at"]["time"]
                && o["received"] == first["input"]["at"]["time"]
                && o["stream"]["source_seq"] == i + 1,
            "観測と時計"
        );
    }
    let f = &seen["feedback"];
    let matched = &first["audit"]["deliveries"][0]["feedback"];
    ensure!(
        seen["response"]["answer"] == "Negative"
            && seen["response"]["evidence_event"] == "seen"
            && seen["response"]["key"] == first["audit"]["beta_before"]["key"]
            && f["record_id"] == "arrival.1"
            && f["evidence_event"] == "seen"
            && f["attribution"] == "OwnConfirmed"
            && f["accepted"] == rows[1]["input"]["at"]["time"]
            && f["executed"] == rows[2]["input"]["at"]["time"]
            && f["prediction"] == matched["prediction"]
            && f["outcome_id"] == matched["outcome_id"]
            && matched["value_status"] == "Applied"
            && matched["self_status"]
                == if profile["calibration"] == "Uncalibrated" {
                    "Uncalibrated"
                } else {
                    "Applied"
                },
        "発行と結果"
    );
    for (i, reading) in items(&f["axes"], 8)?.iter().enumerate() {
        ensure!(
            matched["predicted"][i] == true
                && matched["observed"][i] == (i < 2)
                && matched["comparable"][i] == (i < 2)
                && matched["terms"][i].is_number() == (i < 2),
            "比較軸"
        );
        if i < 2 {
            ensure!(reading["measure"] == profile["axes"][i], "測定法");
            range(&reading["value"], -1., 1.)?;
        } else {
            ensure!(reading.is_null(), "未観測の軸");
        }
    }
    ensure!(
        recall["scope"] == *scope
            && recall["episode"] == seen["episode"]
            && recall["key"] == "remember"
            && recall["event_id"] == "seen"
            && recall["at"] == rows[12]["input"]["at"],
        "想起の由来"
    );
    for (i, row) in rows.iter().enumerate() {
        let obs = items(
            &row["input"]["observations"],
            match i {
                0..=10 => 0,
                11 => 2,
                _ => 1,
            },
        )?;
        let recalls = items(&row["input"]["recalls"], usize::from(i >= 12))?;
        let deliveries = items(&row["audit"]["deliveries"], obs.len() + recalls.len())?;
        ensure!(
            obs.first().is_none_or(|o| o == seen) && recalls.first().is_none_or(|r| r == recall),
            "再提示の内容"
        );
        for (j, d) in deliveries.iter().enumerate() {
            let is_recall = j >= obs.len();
            let source = if is_recall { 12 } else { 11 };
            ensure!(
                &d["event_id"]
                    == if is_recall {
                        &recall["event_id"]
                    } else {
                        &obs[j]["event_id"]
                    }
                    && d["first_at"] == rows[source]["input"]["at"]
                    && d["duplicate"] == (i > source)
                    && d["recall_key"].is_string() == is_recall,
                "初回の適用"
            );
            items(&d["impulse"], 12)?;
            items(&d["confidence_impulse"], 12)?;
        }
    }
    Ok(())
}

fn profile(v: &V, calibrated: bool) -> Result<()> {
    keys(v, "predictor axes features calibration")?;
    ensure!(
        v["calibration"]
            == if calibrated {
                json!({"SyntheticControl":{"assumption_id":"synthetic-only"}})
            } else {
                json!("Uncalibrated")
            }
            && v["features"]
                == json!({"categories":["left","right"],"category_id":"step","continuous_id":"distance","min":0.0,"max":20.0}),
        "自己予測の尺度"
    );
    for (k, b) in [
        ("model_sha256", b"synthetic model".as_slice()),
        (
            "input_schema_sha256",
            b"reference features: distance 0..20, step left/right",
        ),
    ] {
        let bytes: [u8; 32] = serde_json::from_value(v["predictor"][k].clone())?;
        ensure!(hex(&bytes) == sha(b), "予測器の版");
    }
    for (i, m) in items(&v["axes"], 8)?.iter().enumerate() {
        ensure!(
            *m == json!({"method":AXES[i],"normalization":"synthetic.v1","composition":if i==0{"nutrition.fatigue"}else{"scalar"}}),
            "軸の尺度"
        );
    }
    Ok(())
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn synthetic(doc: &V) -> Result<()> {
    let root = &doc["synthetic"];
    let errors = items(&root["signed_errors"], 3)?;
    for (index, key) in CONDITIONS.into_iter().enumerate() {
        let seq = &root[key];
        keys(
            seq,
            "profile nutrition_before nutrition_after predicted_nutrition fatigue_before fatigue_after predicted_body measured_body rows resumed_from same_bytes final issued",
        )?;
        let calibrated = index != 0;
        profile(&seq["profile"], calibrated)?;
        let rows = items(&seq["rows"], 14)?;
        for (i, row) in rows.iter().enumerate() {
            keys(row, "input projection audit")?;
            let t = i + 1;
            let input = &row["input"];
            let audit = &row["audit"];
            keys(
                input,
                "scope at context response_kind alternatives goals commitments observations recalls",
            )?;
            keys(
                audit,
                "weights prospects progress obligations beta_before beta_after deliveries continuous continuous_confidence impulse confidence_impulse next",
            )?;
            ensure!(
                input["scope"] == doc["scope"]
                    && input["at"] == stamp(t, t * 200)
                    && input["context"] == "delivery"
                    && input["response_kind"] == "help"
                    && input["commitments"] == json!([])
                    && audit["obligations"] == json!([]),
                "時点と対象"
            );
            let w = &audit["weights"];
            let previous = if i == 0 {
                json!(vec![0.125; 8])
            } else {
                let prior = &rows[i - 1]["audit"];
                ensure!(
                    prior["next"] == w["signals"] && prior["beta_after"] == audit["beta_before"],
                    "周期間の対応"
                );
                prior["weights"]["current"].clone()
            };
            weights(w, &stamp(i, i * 200), &previous)?;
            projection(&row["projection"], t, calibrated)?;
            candidates(input, audit, &seq["profile"], t)?;
            for field in [
                "continuous",
                "continuous_confidence",
                "impulse",
                "confidence_impulse",
            ] {
                for x in items(&audit[field], 12)? {
                    range(x, -1., 1.)?;
                }
            }
            let goal = &items(&input["goals"], 1)?[0];
            let progress = &items(&audit["progress"], 1)?[0];
            ensure!(
                goal["target"] == doc["scope"]["target_ref"]
                    && goal["terms"] == goal["prediction"]["terms"]
                    && goal["prediction"]["at"] == input["at"]
                    && goal["prediction"]["predictor"] == seq["profile"]["predictor"]
                    && progress["after"] == goal["prediction"]
                    && progress["event_id"] == goal["cause_event"]
                    && (i != 11
                        || progress["before"] == rows[10]["input"]["goals"][0]["prediction"]),
                "目標と事象"
            );
            for k in ["beta_before", "beta_after"] {
                let b = &audit[k];
                ensure!(
                    b["key"] == json!({"person":"pat","context":"delivery","kind":"help"})
                        && b["count"] == usize::from(i >= if k == "beta_after" { 11 } else { 12 }),
                    "応答の参照"
                );
            }
        }
        observations(rows, &doc["scope"], &seq["profile"])?;
        let issue = &rows[0]["input"]["alternatives"]["issue"];
        let issued = &seq["issued"]["go"];
        let predicted = &issued["prediction"];
        let weights = &rows[0]["audit"]["weights"];
        let feedback = &rows[11]["input"]["observations"][0]["feedback"];
        ensure!(
            issued["provenance"] == "Simulated"
                && issued["direct_external_evidence_credit"] == false
                && ["action_id", "prediction_id", "candidate_id", "milestone"]
                    .into_iter()
                    .all(|k| issue[k] == predicted[k])
                && issued["axes"] == rows[0]["input"]["alternatives"]["candidates"][1]["axes"]
                && issued["distribution"] == issue["distribution"]
                && issued["evaluation_weights"] == weights["previous"]
                && issued["weights"] == weights["current"]
                && issued["weights"]
                    == rows[11]["audit"]["deliveries"][0]["feedback"]["issued_weights"]
                && *predicted == feedback["prediction"]
                && issued["acceptance"] == feedback["accepted"]
                && issued["execution"] == feedback["executed"]
                && issued["comparison_time"] == rows[10]["input"]["at"]["time"]
                && issued["self_event"].is_string() == calibrated
                && issued["value_event"] == "seen",
            "発行記録"
        );
        let current = &rows[11]["projection"]["current"];
        ensure!(
            errors[[2, 0, 1][index]] == current["values"]["recent_prediction_error"]
                && seq["nutrition_after"]
                    == rows[11]["input"]["observations"][0]["body"]["after"]["nutrition_fraction"]
                && seq["predicted_body"] == issued["axes"][0]["SyntheticControl"]["mean"]
                && seq["measured_body"] == feedback["axes"][0]["value"]
                && seq["same_bytes"] == true,
            "条件と終点の対応"
        );
        let resumed = items(&seq["resumed_from"], 2)?;
        for (anchor, i) in [(&resumed[0], 0), (&resumed[1], 12), (&seq["final"], 13)] {
            keys(anchor, "at format scope sha256")?;
            ensure!(
                anchor["at"] == rows[i]["input"]["at"]
                    && anchor["format"] == FORMAT
                    && anchor["scope"] == doc["scope"],
                "保存点"
            );
            let _: [u8; 32] = serde_json::from_value(anchor["sha256"].clone())?;
        }
    }
    Ok(())
}

// Decisions can interleave with votes. Only receipts in the read prefix count.
fn vote_receipt(vote: &V, prefix: &[V]) -> Result<V> {
    let r = prefix
        .iter()
        .find(|r| r["revision"] == vote[0]["received_revision"])
        .context("票の受領範囲")?;
    ensure!(
        vote[1] == "assent" && vote[1] == r["event"]["action"]["vote"],
        "票の対応"
    );
    receipt(&vote[0], r)
}

fn receipt(mark: &V, r: &V) -> Result<V> {
    let e = &r["event"];
    ensure!(
        mark["received_revision"] == r["revision"]
            && mark["received"] == r["received"]
            && ["event_id", "actor", "origin", "evidence_ref", "occurred"]
                .iter()
                .all(|k| mark[*k] == e[*k]),
        "票と受領の参照"
    );
    Ok(
        json!({"revision":r["revision"],"event_id":e["event_id"],"occurred":e["occurred"],"received":r["received"]}),
    )
}

pub(super) fn promise(doc: &V, journal: &V, view: &V, i: usize) -> Result<()> {
    let (rev, world, ai) = CLOCKS[i];
    let row = delivery(doc, i);
    let c = &row["input"];
    let state = &view["state"];
    let receipts = items(&journal["receipts"], 8)?;
    keys(
        row,
        "clock input status view_sha256 decisions proposal_consent gap missing terms weights",
    )?;
    ensure!(
        view["scope"] == journal["scope"]
            && view["scope"]["commitment_id"] == "delivery"
            && [
                "agent_id",
                "branch_id",
                "run_id",
                "world_id",
                "world_epoch",
                "world_boot_id"
            ]
            .iter()
            .all(|k| view["scope"][*k] == doc["scope"][*k])
            && view["interpretation_version"] == "D-T04p-02"
            && view["read_revision"] == rev
            && view["clock"] == json!({"world_ms":world,"ai_ms":ai})
            && row["clock"] == stamp(ai / 100, world)
            && row["status"] == view["current_status"]
            && c["scope"] == doc["scope"]
            && c["read_at"] == view["clock"]
            && c["read_revision"] == rev
            && row["view_sha256"] == sha(&serde_json::to_vec(view)?),
        "読取の版・時計・照合値"
    );
    let request = &state["request"];
    let ask = &state["proposals"]["ask"];
    ensure!(
        request["offer"] == receipts[0]["event"]["action"]["offer"]
            && ["promisor", "counterparties", "required_authorizers"]
                .iter()
                .all(|k| c[*k] == request["offer"][*k])
            && row["proposal_consent"] == ask["consent"]
            && ask.is_object() == (rev >= 5),
        "当事者・変更依頼"
    );
    let ver = if rev >= 7 { 2 } else { 1 };
    let version = &items(&state["versions"], ver)?[ver - 1];
    let terms = &c["terms"];
    let agreement = &c["agreement"];
    ensure!(
        view["current_terms_revision"] == ver
            && version["revision"] == ver
            && version["supported_lineage"] == true
            && version["known_at_revision"] == if ver == 1 { 2 } else { 7 }
            && terms["revision"] == ver
            && terms["deadline"] == version["terms"]["deadline"]
            && terms["success"] == version["terms"]["success"]["milestone_id"]
            && agreement["terms"] == *terms,
        "合意と期限"
    );
    let mut evidence = vec![];
    for (k, record) in [request, ask]
        .into_iter()
        .take(1 + usize::from(rev >= 5))
        .enumerate()
    {
        let start = 2 * k;
        let mark = &record[if k == 0 { "offered" } else { "proposed" }];
        let proposal = receipt(mark, &receipts[start])?;
        let effective = k + 1 == ver;
        if effective {
            ensure!(
                agreement["proposal"] == proposal
                    && agreement["proposed_by"] == mark["actor"]
                    && version["proposal_event"] == mark["event_id"],
                "合意の提案"
            );
            evidence.push(mark["event_id"].clone());
        }
        let n = if k == 0 { 1 } else { 2 + usize::from(rev >= 7) };
        for (j, vote) in items(&record["replies"], n)?.iter().enumerate() {
            let a = vote_receipt(vote, &receipts[..rev])?;
            if effective {
                ensure!(
                    agreement["assents"][j] == json!({"by":vote[0]["actor"],"receipt":a}),
                    "同意の投影"
                );
                evidence.push(vote[0]["event_id"].clone());
            }
        }
    }
    let ids = items(&version["agreement_event_ids"], evidence.len())?;
    ensure!(evidence.iter().all(|id| ids.contains(id)), "成立の根拠");
    if rev == 8 {
        let finding = &version["findings"][0];
        ensure!(
            c["standing"]["Fulfilled"] == receipt(&finding[0], &receipts[7])?
                && finding[1]["milestone_id"] == terms["success"]
                && finding[1]["on_time"] == true,
            "履行の根拠"
        );
        evidence.push(finding[0]["event_id"].clone());
    }
    ensure!(row["decisions"] == state["decisions"], "判断記録");
    for decision in items(&state["decisions"], usize::from(rev >= 6))? {
        receipt(&decision["trace"], &receipts[5])?;
        let action = &receipts[5]["event"]["action"];
        let ids: Vec<_> = receipts[..5]
            .iter()
            .map(|v| &v["event"]["event_id"])
            .collect();
        ensure!(
            [
                "read_revision",
                "terms_revision",
                "selected_action",
                "candidates"
            ]
            .iter()
            .all(|k| decision[*k] == action[*k])
                && decision["read_event_ids"] == json!(ids)
                && decision["terms"] == request["offer"]["terms"],
            "選択時の根拠"
        );
    }
    let g = &items(&row["terms"], 1)?[0];
    ensure!(
        g["terms"] == *terms
            && g["read_revision"] == rev
            && g["standing"] == c["standing"]
            && g["evidence"] == json!(evidence)
            && row["missing"] == (rev != 8)
            && g["status"] == if rev == 8 { "Excluded" } else { "Fallback" }
            && c["prediction"].is_null()
            && c["expected_duration_ms"] == 1000
            && c["importance"].as_f64() == Some(1.),
        "義務の根拠"
    );
    range(&row["gap"], 0., 1.)?;
    let prior = if i == 0 {
        None
    } else {
        Some(delivery(doc, if i == 7 { 4 } else { i - 1 }))
    };
    let (at, weights_before, urgency) = match prior {
        None => (stamp(0, 0), json!(vec![0.125; 8]), V::Null),
        Some(p) => (
            p["clock"].clone(),
            p["weights"]["current"].clone(),
            p["terms"][0]["urgency"].clone(),
        ),
    };
    let w = &row["weights"];
    weights(w, &at, &weights_before)?;
    ensure!(
        w["signals"]["commitment_urgency"] == urgency && w["signals"]["obligation_gap"].is_null(),
        "約束から圧力への参照"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_vote_is_visible_only_after_its_receipt() {
        let journal: V = serde_json::from_slice(include_bytes!(
            "../../../commitments/examples/delivery.json"
        ))
        .unwrap();
        let records = journal["receipts"].as_array().unwrap();
        assert_eq!(records[5]["event"]["event_id"], "choice");
        let mut mark = records[6]["event"].clone();
        mark["received_revision"] = records[6]["revision"].clone();
        mark["received"] = records[6]["received"].clone();
        let vote = json!([mark, "assent"]);
        assert!(vote_receipt(&vote, &records[..6]).is_err());
        let known = vote_receipt(&vote, &records[..7]).unwrap();
        assert_eq!(known["event_id"], "lee.assent");
        assert_eq!(known["occurred"]["world_ms"], 850);
        assert_eq!(known["received"]["world_ms"], 1050);
    }
    #[test]
    fn reject_invalid_shape_scale_and_receipt() {
        assert!(keys(&json!({"a":1,"b":2}), "a").is_err());
        assert!(items(&json!([1, 2]), 1).is_err());
        assert!(range(&json!(-0.01), 0., 1.).is_err());
        assert!(range(&json!("1"), 0., 1.).is_err());
        let r = json!({"revision":7,"event":{"event_id":"lee.assent","occurred":{"world_ms":850}},"received":{"world_ms":1050}});
        let mut mark = json!({"received_revision":7,"event_id":"lee.assent","occurred":{"world_ms":850},"received":{"world_ms":1050}});
        assert_eq!(receipt(&mark, &r).unwrap()["revision"], 7);
        mark["received"]["world_ms"] = json!(850);
        assert!(receipt(&mark, &r).is_err());
    }
}
