//! Verify the archive's joins to the exact v2 reference wires. The full
//! postcard restoration and recomputation belong to workspace_snapshot.
use super::archive::{Files, counter, fields, list, original, sha, text};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::collections::BTreeSet;

fn identifier(v: &V) -> Result<&str> {
    let s = text(v)?;
    ensure!(
        s.len() <= 100
            && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b)),
        "個体・枝・要求の識別子が不正です"
    );
    Ok(s)
}

fn core(snapshot: &V) -> Result<()> {
    let s = text(&snapshot["core_postcard_hex"])?;
    ensure!(
        !s.is_empty()
            && s.len().is_multiple_of(2)
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Core の16進表記が不正です"
    );
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        snapshot["core_sha256"] == sha(&bytes),
        "Core の確認値が一致しません"
    );
    Ok(())
}

fn axes(v: &V, low: f64, high: f64) -> Result<()> {
    ensure!(
        list(v, 8)?
            .iter()
            .all(|x| x.as_f64().is_some_and(|f| (low..=high).contains(&f))),
        "八軸の値が範囲外です"
    );
    Ok(())
}

fn choice(snapshot: &V, rev: usize, previous: &V) -> Result<()> {
    let trace = &snapshot["trace"];
    fields(trace, "input_revision sim_ms choice")?;
    ensure!(
        trace["input_revision"] == rev - 2 && trace["sim_ms"] == snapshot["sim_ms"],
        "候補の版または時刻が不一致です"
    );
    let c = &trace["choice"];
    fields(
        c,
        "previous_weights current_weights pressure ranking selected",
    )?;
    fields(&c["pressure"], "values missing_terms")?;
    axes(&c["pressure"]["values"], -0.5, 1.)?;
    ensure!(
        c["pressure"]["missing_terms"]
            == json!([
                [],
                [],
                ["skill_goal_priority", "mastery_opportunity"],
                ["heldout_improvement", "load"],
                [
                    "relationship_prediction",
                    "interaction_opportunity",
                    "approach_pull"
                ],
                ["obligation_gap", "commitment_urgency"],
                ["goal_disruption", "lost_options"],
                ["project_urgency", "project_block"]
            ]),
        "欠測項目と参照器の入力が一致しません"
    );
    ensure!(
        c["previous_weights"] == previous["state_summary"]["value_state"]["learned_weights"]
            && c["selected"] == snapshot["open"]["selected"],
        "選択と事前比重の参照が不一致です"
    );
    let w = &c["current_weights"];
    axes(w, 0., 1.)?;
    ensure!(
        (list(w, 8)?.iter().filter_map(V::as_f64).sum::<f64>() - 1.).abs() <= 1e-12,
        "比重の総和が不正です"
    );
    let ranking = list(&c["ranking"], 2)?;
    let mut seen = BTreeSet::new();
    let mut higher = 1.0;
    for row in ranking {
        fields(
            row,
            "q predicted_uncertainty interruption_cost id score admissible",
        )?;
        let id = text(&row["id"])?;
        let (axis, val) = match id {
            "recover" => (0, 0.98),
            "avoid-loss" => (1, 1.0),
            _ => anyhow::bail!("参照器にない候補です"),
        };
        let score = row["score"].as_f64().context("評点がありません")?;
        // Both candidates are feasible throughout this bounded synthetic prefix.
        ensure!(
            seen.insert(id)
                && row["admissible"] == true
                && row["predicted_uncertainty"].as_f64() == Some(0.)
                && row["interruption_cost"].as_f64() == Some(0.)
                && list(&row["q"], 8)?
                    .iter()
                    .enumerate()
                    .all(|(i, x)| x.as_f64() == Some(if i == axis { val } else { 0. }))
                && (w[axis].as_f64().unwrap() * val - score).abs() <= 1e-12
                && score <= higher,
            "候補の評点か順位が不正です"
        );
        higher = score;
    }
    ensure!(
        ranking[0]["id"] == c["selected"],
        "選択と第一候補が一致しません"
    );
    Ok(())
}

fn summary(v: &V, credits: usize, now: usize, past: &[V], receipt: &V) -> Result<()> {
    fields(v, "shelter_recovery_v1 value_state")?;
    let state = &v["value_state"];
    fields(
        state,
        "history_salience axis_evidence_counts total_unique_credited_outcomes confirmed_outcome_count_since_update last_update_sim_ms last_commit_sim_ms weight_update_count learned_weights",
    )?;
    axes(&state["history_salience"], 0., 1.)?;
    axes(&state["learned_weights"], 0.02, 0.35)?;
    // At most seven confirmed outcomes here. The 20-outcome update gate
    // cannot yet have changed the uniform prior.
    ensure!(
        state["total_unique_credited_outcomes"] == credits
            && state["confirmed_outcome_count_since_update"] == credits
            && state["weight_update_count"] == 0
            && state["last_commit_sim_ms"] == now
            && state["last_update_sim_ms"] == 0
            && state["axis_evidence_counts"] == json!([credits, 0, 0, 0, 0, 0, 0, 0])
            && list(&state["learned_weights"], 8)?
                .iter()
                .all(|x| x.as_f64() == Some(0.125)),
        "原版の時刻、信用または事前比重が不正です"
    );
    let meaning = &v["shelter_recovery_v1"];
    if credits == 0 {
        ensure!(meaning.is_null(), "受理前に結果の意味が付与されています");
        return Ok(());
    }
    fields(
        meaning,
        "predicted_outcome confidence_by_axis observed_axis_mask evidence_count_by_axis grounding future_predictions last_update_sim_ms",
    )?;
    axes(&meaning["predicted_outcome"], -1., 1.)?;
    axes(&meaning["confidence_by_axis"], 0., 1.)?;
    ensure!(
        meaning["observed_axis_mask"]
            == json!([true, false, false, false, false, false, false, false])
            && meaning["evidence_count_by_axis"] == state["axis_evidence_counts"]
            && meaning["future_predictions"] == json!({})
            && meaning["last_update_sim_ms"] == credits * 30000,
        "意味の根拠件数か時刻が不正です"
    );
    let receipts = past
        .iter()
        .map(|s| &s["receipt"])
        .chain(std::iter::once(receipt))
        .filter(|r| !r.is_null());
    for (g, r) in list(&meaning["grounding"], credits)?.iter().zip(receipts) {
        let req = text(&r["intent"]["request"])?;
        let delta = energy(&r["after"]) - energy(&r["intent"]["observation"]);
        ensure!(
            *g == json!({"canonical":format!("outcome.{req}"),"record_id":format!("result.{req}"),
            "axis":0, "source_events":[format!("result.{req}")], "measurement_ref":format!("world.{req}"),
            "contract_ref":"unit-energy", "episode_refs":[format!("episode.{req}")],
            "received_sim_ms":r["intent"]["sim_ms"],"value":delta as f64,"confidence":1.0}),
            "意味の根拠と原受理が一致しません"
        );
    }
    Ok(())
}

// The fixture's wire order differs from workspace-core::source::Intent.
// These structs are used solely to check the byte-level input contract.
#[derive(Serialize, Deserialize)]
struct Body {
    sequence: u64,
    energy: i32,
}
#[derive(Serialize, Deserialize)]
struct Intent {
    agent: String,
    branch: String,
    request: String,
    message_id: String,
    revision: i64,
    sim_ms: u64,
    observation: Body,
    selected: String,
}
#[derive(Serialize, Deserialize)]
struct Receipt {
    intent: Intent,
    intent_sha256: String,
    after: Body,
}

fn wire<T: serde::de::DeserializeOwned + Serialize>(raw: &V) -> Result<()> {
    let s = text(&raw["text"])?;
    let record: T =
        serde_json::from_str(s).map_err(|_| anyhow::anyhow!("入力・送出の型が不正です"))?;
    ensure!(
        serde_json::to_string(&record)? == s,
        "入力・送出の保存形式が異なります"
    );
    Ok(())
}

fn energy(body: &V) -> i64 {
    body["energy"].as_i64().expect("validated reference body")
}

struct History<'a> {
    role: &'static str,
    agent: &'a str,
    branch: &'a str,
    rows: &'a [V],
}

impl History<'_> {
    fn frames(&self, files: &mut Files, ingests: &mut BTreeSet<u64>) -> Result<Vec<V>> {
        let mut sources = Vec::<V>::new();
        let mut requests = BTreeSet::new();
        let mut last_ingest = 0;
        let mut writer = 0;
        let mut previous = V::Null;
        for (idx, row) in self.rows.iter().enumerate() {
            let rev = idx + 1;
            let selected = rev.is_multiple_of(2);
            let settled = !selected && rev > 1;
            let phase = if selected {
                "selected"
            } else if settled {
                "settled"
            } else {
                "initial"
            };
            let credits = idx / 2;
            let now = (rev / 2) * 30000;
            fields(
                row,
                "revision writer_epoch commit_id state inputs outbox settlement recompute",
            )?;
            let epoch = counter(&row["writer_epoch"])?;
            ensure!(
                row["revision"] == rev && epoch >= writer && (!selected || epoch > writer),
                "原版または writer の順序が不正です"
            );
            let commit = text(&row["commit_id"])?;
            let snap = original(files, &row["state"], self.role, rev, "source", commit)?;
            fields(
                &snap,
                "format mode agent branch revision sim_ms phase request input_ids previous_frame_sha256 trace state_summary observation open core_sha256 core_postcard_hex",
            )?;
            core(&snap)?;
            let digest = &row["state"]["sha256"];
            let parent = if rev == 1 {
                &V::Null
            } else {
                &self.rows[idx - 1]["state"]["sha256"]
            };
            ensure!(
                snap["format"] == "emo.reference-run.v2"
                    && snap["mode"] == "REFERENCE_ONLY"
                    && snap["agent"] == self.agent
                    && snap["branch"] == self.branch
                    && snap["revision"] == rev
                    && snap["sim_ms"] == now
                    && snap["phase"] == phase
                    && snap["previous_frame_sha256"] == *parent
                    && row["recompute"]
                        == json!({"revision":rev,"recomputed_sha256":digest,"matches":true}),
                "原状態と対象・親・検証記録が不一致です"
            );
            let body = &snap["observation"];
            fields(body, "sequence energy")?;
            ensure!(
                body["sequence"] == credits
                    && body["energy"]
                        .as_i64()
                        .is_some_and(|e| (0..=1000).contains(&e)),
                "身体の連番または energy が不正です"
            );
            let inputs = list(&row["inputs"], usize::from(rev > 1))?;
            let outbox = list(&row["outbox"], usize::from(selected))?;
            ensure!(
                (selected || (snap["trace"].is_null() && snap["open"].is_null()))
                    && (settled || row["settlement"].is_null()),
                "原状態に時点外の内容があります"
            );
            let mut receipt = V::Null;
            if rev == 1 {
                ensure!(
                    commit == "reference.init"
                        && snap["request"].is_null()
                        && snap["input_ids"] == json!([])
                        && energy(body) == 900,
                    "初期状態が異なります"
                );
            } else {
                let request = identifier(&snap["request"])?;
                let action = format!("action.{request}");
                let stream = if selected { "scene" } else { "result" };
                let input_id = format!("{stream}.{request}");
                let event = &inputs[0];
                fields(
                    event,
                    "position world_id world_epoch world_boot_id source_id source_boot_id source_seq ingest_seq payload",
                )?;
                let ingest = counter(&event["ingest_seq"])?;
                ensure!(
                    snap["input_ids"] == json!([input_id])
                        && event["position"] == 0
                        && event["world_id"] == "reference-world"
                        && event["world_epoch"] == 1
                        && event["world_boot_id"] == "fixture-v1"
                        && event["source_id"] == stream
                        && event["source_boot_id"] == "stream-v1"
                        && event["source_seq"] == credits
                        && ingest > last_ingest
                        && ingests.insert(ingest),
                    "原入力の来歴か順序が不正です"
                );
                last_ingest = ingest;
                let raw = &event["payload"];
                let payload = original(files, raw, self.role, rev, "input", &input_id)?;
                if selected {
                    wire::<Body>(raw)?;
                    let sent = original(files, &outbox[0], self.role, rev, "outbound", &action)?;
                    wire::<Intent>(&outbox[0])?;
                    choice(&snap, rev, &previous)?;
                    ensure!(
                        requests.insert(request.to_owned())
                            && commit == format!("select.{request}")
                            && payload == *body
                            && payload == previous["observation"]
                            && snap["open"] == sent
                            && sent
                                == json!({
                                    "agent":self.agent,"branch":self.branch,"request":request,"message_id":action,
                                    "revision":rev,"sim_ms":now,"observation":body,"selected":snap["trace"]["choice"]["selected"]
                                }),
                        "選択・送出と身体が不一致です"
                    );
                } else {
                    wire::<Receipt>(raw)?;
                    let ev = &row["settlement"];
                    fields(ev, "claimed_epoch confirmed_epoch sequence dispatch world")?;
                    let confirmed = counter(&ev["confirmed_epoch"])?;
                    let prior = &previous["open"];
                    let delta = if prior["selected"] == "recover" {
                        1
                    } else {
                        -1
                    };
                    ensure!(
                        commit == format!("settle.{request}")
                            && prior["request"] == request
                            && ev["sequence"] == credits
                            && ev["claimed_epoch"] == writer
                            && (writer..=epoch).contains(&confirmed)
                            && energy(body) == energy(&prior["observation"]) + delta
                            && payload
                                == json!({"intent":prior,"after":body,"intent_sha256":self.rows[idx-1]["outbox"][0]["sha256"]}),
                        "受理した結果が先の要求または送出と一致しません"
                    );
                    for kind in ["dispatch", "world"] {
                        original(files, &ev[kind], self.role, rev, kind, &action)?;
                        ensure!(
                            ev[kind]["text"] == raw["text"],
                            "受理・世界・結果入力の原文が異なります"
                        );
                    }
                    receipt = payload;
                }
            }
            summary(&snap["state_summary"], credits, now, &sources, &receipt)?;
            sources.push(json!({"agent":self.agent,"branch":self.branch,"revision":rev,"sim_ms":now,
                "phase":phase,"body":body,"open":snap["open"],"previous_frame_sha256":parent,
                "frame_sha256":digest,"inputs":snap["input_ids"],"receipt":receipt,"credits":credits}));
            writer = epoch;
            previous = snap;
        }
        Ok(sources)
    }
}

pub fn histories(doc: &V, through: usize, files: &mut Files) -> Result<Vec<V>> {
    let cal = &doc["calibration"];
    let count = if cal.is_null() {
        1
    } else {
        fields(cal, "fit heldout")?;
        3
    };
    let histories = list(&doc["histories"], count)?;
    let mut scopes = BTreeSet::new();
    let mut ingests = BTreeSet::new();
    let mut target = Vec::new();
    for (history, role) in histories.iter().zip(["target", "fit", "heldout"]) {
        fields(history, "role agent branch frames")?;
        let agent = identifier(&history["agent"])?;
        let branch = identifier(&history["branch"])?;
        ensure!(
            history["role"] == role && scopes.insert((agent, branch)),
            "原版と校正には別の履歴が必要です"
        );
        let end = if role == "target" {
            through
        } else {
            let first = counter(&cal[role]["first_revision"])?;
            ensure!(
                first <= 14 && first.is_multiple_of(2),
                "校正の先頭は範囲内の選択版に限ります"
            );
            first as usize + 2
        };
        let rows = list(&history["frames"], end)?;
        let frames = History {
            role,
            agent,
            branch,
            rows,
        }
        .frames(files, &mut ingests)?;
        if role == "target" {
            target = frames;
            continue;
        }
        let start = &frames[end - 3];
        let result = &frames[end - 2];
        let next = &frames[end - 1];
        ensure!(
            cal[role]
                == json!({
                    "first_revision":end-2,"agent":agent,"branch":branch,"action":start["open"]["selected"],
                    "start_energy":start["body"]["energy"],"delta":energy(&next["body"])-energy(&start["body"]),
                    "elapsed_ms":30000, "selection":start["frame_sha256"], "receipt":result["frame_sha256"],
                    "observation":next["frame_sha256"]
                }),
            "校正値と3版の根拠が一致しません"
        );
    }
    if !cal.is_null() {
        for k in ["action", "start_energy", "elapsed_ms"] {
            ensure!(
                cal["fit"][k] == cal["heldout"][k],
                "校正条件がそろっていません"
            );
        }
        ensure!(
            cal["fit"]["observation"] != cal["heldout"]["observation"],
            "校正観測が重複しています"
        );
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_hex_checks_bytes_not_characters() {
        let digest = sha(&[0, 255]);
        core(&json!({"core_postcard_hex":"00ff","core_sha256":digest})).unwrap();
        for s in ["", "00f", "00fe", "00FF", "00あ"] {
            assert!(core(&json!({"core_postcard_hex":s,"core_sha256":digest})).is_err());
        }
    }

    #[test]
    fn wire_field_order_and_scope_are_exact() {
        wire::<Body>(&json!({"text":r#"{"sequence":0,"energy":900}"#})).unwrap();
        for s in [
            r#"{"energy":900,"sequence":0}"#,
            r#"{"sequence":0,"energy":900,"other":1}"#,
        ] {
            assert!(wire::<Body>(&json!({"text":s})).is_err());
        }
        assert!(identifier(&json!("x:1._-")).is_ok());
        for id in ["", ".x", "x/1", &"a".repeat(101)] {
            assert!(identifier(&json!(id)).is_err());
        }
    }
}
