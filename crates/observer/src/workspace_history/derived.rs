//! Check v1 Workspace provenance, membership and use. Work within one
//! (scope, revision, profile) at a time, including for identical blob IDs.
use super::archive::{FORMAT, Files, PROFILES, counter, fields, hash, list, name, original, text};
use anyhow::{Context, Result, ensure};
use emo_contracts::Contracts;
use serde_json::{Map, Value as V, json};
use std::collections::BTreeSet;

struct Blobs<'a> {
    values: &'a Map<String, V>,
    checked: BTreeSet<String>,
}

impl Blobs<'_> {
    fn resolve(&mut self, value: &V) -> Result<String> {
        let key = hash(value);
        ensure!(
            self.values.get(&key) == Some(value),
            "同版の blob の内容と H が一致しません"
        );
        self.checked.insert(key.clone());
        Ok(key)
    }
}

fn forecasts(intent: &V, cal: &V) -> V {
    let fit = &cal["fit"];
    let start = intent["observation"]["energy"].as_i64().unwrap();
    V::Array(
        [1000, 5000, 30000]
            .map(|horizon| {
                let matched = !cal.is_null()
                    && fit["elapsed_ms"] == horizon
                    && fit["start_energy"] == start
                    && fit["action"] == intent["selected"]
                    && fit["delta"] == cal["heldout"]["delta"];
                json!({"horizon_ms":horizon,
                    "predicted_energy":matched.then(||start+fit["delta"].as_i64().unwrap()),
                    "model_ref":matched.then(||hash(cal)),
                    "status":if matched {"heldout_fixture_match"} else {"unavailable"}
                })
            })
            .into(),
    )
}

fn feedback(pending: &V, src: &V) -> V {
    if pending.is_null() {
        return json!([]);
    }
    let issued = &pending["issued"];
    let intent = &issued["intent"];
    let elapsed = src["sim_ms"].as_u64().unwrap() - intent["sim_ms"].as_u64().unwrap();
    let rows = issued["forecasts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|forecast| {
            let observed =
                forecast["horizon_ms"] == elapsed && src["body"] == pending["receipt"]["after"];
            let measured = observed.then(|| src["body"]["energy"].as_i64().unwrap());
            json!({"action_id":intent["message_id"],"forecast_revision":intent["revision"],
                "forecast_source":issued["source_frame"],"horizon_ms":forecast["horizon_ms"],
                "elapsed_ms":elapsed,"observation_energy":measured,
                "observation_frame":observed.then_some(&src["frame_sha256"]),
                "receipt_frame":pending["receipt_frame"],
                "error":measured.zip(forecast["predicted_energy"].as_i64()).map(|(o,p)|o-p),
                "status":if observed {"observed"} else {"no_observation_at_horizon"}
            })
        });
    V::Array(rows.collect())
}

// The previous frame here is already checked, including its pending state.
fn history(frame: &V, previous: &V, src: &V, body_ref: &str, cal: &V) -> Result<()> {
    let receipt = &src["receipt"];
    let prior = &previous["pending"];
    let mut episodes = previous["episodes"].as_array().cloned().unwrap_or_default();
    let (pending, results) = if !src["open"].is_null() {
        ensure!(
            prior.is_null() || !prior["receipt"].is_null(),
            "前回の受理がありません"
        );
        (
            json!({"issued":{"body_ref":body_ref,"embodiment_epoch":0,"intent":src["open"],
            "source_frame":src["frame_sha256"],"forecasts":forecasts(&src["open"],cal)},
            "receipt":null,"receipt_frame":null}),
            feedback(prior, src),
        )
    } else if !receipt.is_null() {
        let intent = &receipt["intent"];
        ensure!(
            prior["issued"]["intent"] == *intent && prior["receipt"].is_null(),
            "原発行と受理が一致しません"
        );
        episodes.push(
            json!({"action":intent["selected"],"accepted_result_event":src["inputs"][0],
            "receipt_frame":src["frame_sha256"],"delta":delta(receipt)}),
        );
        (
            json!({"issued":prior["issued"],"receipt":receipt,"receipt_frame":src["frame_sha256"]}),
            json!([]),
        )
    } else {
        (V::Null, json!([]))
    };
    ensure!(
        frame["pending"] == pending
            && frame["feedback"] == results
            && frame["episodes"] == V::Array(episodes),
        "発行・受理・次の観測・想起履歴が異なります"
    );
    Ok(())
}

fn delta(receipt: &V) -> i64 {
    receipt["after"]["energy"].as_i64().unwrap()
        - receipt["intent"]["observation"]["energy"].as_i64().unwrap()
}

fn passes(frame: &V, src: &V, profile: &str, cal: &V) -> Result<()> {
    let mut blobs = Blobs {
        values: frame["blobs"]
            .as_object()
            .context("blob の索引がありません")?,
        checked: BTreeSet::new(),
    };
    let memory = blobs.resolve(&frame["episodes"])?;
    let calibration = if cal.is_null() {
        vec![]
    } else {
        vec![blobs.resolve(cal)?]
    };
    let intent = &src["open"];
    let receipt = &src["receipt"];
    let energy = src["body"]["energy"].as_i64().unwrap();
    let result = frame["episodes"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["action"] == intent["selected"]);
    let search = json!({"episode":result,"cue":intent["selected"]});
    let mut recommendation = "no_intent";
    for (i, pass) in list(&frame["passes"], if profile == "OnePass" { 1 } else { 2 })?
        .iter()
        .enumerate()
    {
        let index = i + 1;
        let recalled = result.filter(|_| index == 2 && profile == "TwoPass");
        fields(pass, "index sim_ms slots uses")?;
        ensure!(
            pass["index"] == index && pass["sim_ms"] == src["sim_ms"],
            "pass の順序か論理時計が異なります"
        );
        let mut slots = Vec::<V>::new();
        let mut slot = |kind: &str,
                        provenance: &str,
                        salience: u8,
                        allowed: &[&str],
                        value: &V|
         -> Result<()> {
            let id = slots.len();
            let key = blobs.resolve(value)?;
            slots.push(json!({"id":id,"kind":kind,"provenance":provenance,"source_revision":src["revision"],
                "source_time_ms":src["sim_ms"],"salience":salience,
                "confidence_milli":(provenance=="observed").then_some(1000),
                "available_to":allowed,"content_ref":key}));
            Ok(())
        };
        let source = &src["frame_sha256"];
        let provenance = if src["phase"] == "initial" {
            "reference_initialization"
        } else {
            "observed"
        };
        slot(
            "body",
            provenance,
            100,
            &["perception", "prediction", "self_model"],
            &json!({"body":src["body"],"source":source}),
        )?;
        if !intent.is_null() {
            slot(
                "intent",
                "inferred",
                90,
                &["memory", "action", "self_model"],
                &json!({"intent":intent,"source":source}),
            )?;
        }
        if !receipt.is_null() {
            slot(
                "receipt",
                "observed",
                90,
                &["self_model"],
                &json!({"receipt":receipt,"source":source}),
            )?;
        }
        if recalled.is_some() {
            slot("recall", "recalled", 85, &["prediction", "action"], &search)?;
        }
        ensure!(
            slots.len() <= 16 && list(&pass["slots"], slots.len())? == slots,
            "slot の由来・共有先が不正です"
        );

        // Uses in this implementation consume all offered slots *if run*.
        // In particular, a body slot alone does not run self_model.
        let mut uses = Vec::new();
        let mut check = |consumer: &str, local: &[String], output: V| -> Result<()> {
            let taken = slots.iter().filter(|s| {
                s["available_to"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c == consumer)
            });
            let ids = taken.clone().map(|s| &s["id"]).collect::<Vec<_>>();
            let pairs = taken
                .map(|s| (&s["id"], &s["content_ref"]))
                .collect::<Vec<_>>();
            let input = blobs.resolve(&json!({"implementation":FORMAT,"pass":index,
                "consumer":consumer,"slots":pairs,"local_refs":local}))?;
            let out = blobs.resolve(&output)?;
            uses.push(
                json!({"consumer":consumer,"input_slots":ids,"local_refs":local,
                "input_digest":input,"output_ref":out}),
            );
            Ok(())
        };
        check(
            "perception",
            &[],
            json!({"attention":if energy<900 {"energy_gap"} else {"current_scene"}}),
        )?;
        if !intent.is_null() {
            check("memory", std::slice::from_ref(&memory), search.clone())?;
        }
        let change = recalled.and_then(|e| e["delta"].as_i64());
        check(
            "prediction",
            &[],
            json!({"provenance":"inferred","calibrated":false,
            "next_energy_if_recalled_effect_repeats":change.map(|d|energy+d)}),
        )?;
        if !intent.is_null() {
            recommendation = if change.is_some_and(|d| d < 0) {
                "reconsider"
            } else {
                "retain"
            };
            check(
                "action",
                &[],
                json!({"candidate":intent["selected"],"recommendation":recommendation,
                "world_dispatched":false}),
            )?;
            check(
                "self_model",
                &calibration,
                frame["pending"]["issued"]["forecasts"].clone(),
            )?;
        }
        if !receipt.is_null() {
            let issued = &frame["pending"]["issued"];
            let output = json!({"accepted_action":receipt["intent"]["message_id"],
                "observed_sequence":src["body"]["sequence"],"observed_energy_change":delta(receipt),
                "selection_frame":issued["source_frame"],"receipt_frame":source,"extra_evidence_credit":false});
            let key = hash(issued);
            check("self_model", &[key], output)?;
            blobs.resolve(issued)?;
        }
        ensure!(
            pass["uses"] == V::Array(uses),
            "消費記録と順序付き入力・局所参照・出力が異なります"
        );
    }
    ensure!(
        frame["recommendation"] == recommendation && blobs.values.len() == blobs.checked.len(),
        "最終推薦か blob の総数が異なります"
    );
    Ok(())
}

fn report(frame: &V, branch: &str, writer: u64) -> V {
    let src = &frame["source"];
    let pass = frame["passes"].as_array().unwrap().last().unwrap();
    let ws = format!(
        "workspace.{}",
        hash(&json!([src["frame_sha256"], branch, pass]))
    );
    let usage = pass["uses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["consumer"] == "self_model");
    let self_id = usage.map(|u| format!("self.{}", hash(&json!([src["frame_sha256"], u]))));
    let config = hash(&json!([FORMAT, frame["profile"], frame["calibration"]]));
    let state = json!({"agent_id":src["agent"],"branch_id":branch,"state_revision":src["revision"],
        "writer_epoch":writer,"model_bundle_id":"reference.workspace.numeric.v1",
        "config_digest":format!("sha256:{config}")});
    let mut items = Vec::new();
    let mut evidence = Vec::new();
    if let Some(u) = usage {
        for slot in pass["slots"].as_array().unwrap() {
            if slot["provenance"] != "observed"
                || !u["input_slots"].as_array().unwrap().contains(&slot["id"])
            {
                continue;
            }
            let (feature, estimate, kind) = if slot["kind"] == "body" {
                (
                    "own_energy",
                    src["body"]["energy"].as_i64().unwrap(),
                    "body",
                )
            } else {
                evidence.push(&src["inputs"][0]);
                (
                    "own_action_energy_change",
                    delta(&src["receipt"]),
                    "action_feedback",
                )
            };
            items.push(
                json!({"feature_id":feature,"estimate":estimate,"confidence":1.0,
                "observed_at_sim_time_ms":slot["source_time_ms"],"source_kind":kind,
                "memory_evidence_ids":evidence,"epistemic_status":"self_estimate"}),
            );
        }
    }
    let view_id = format!(
        "view.{}",
        hash(&json!([state, ws, self_id, items, evidence]))
    );
    json!({"verbal_report_view_id":view_id,"source_state":state,"created_sim_time_ms":src["sim_ms"],
        "items":items,"selected_memory_evidence_ids":evidence,"full_internal_log_access":false,
        "observer_annotation_access":false,"source_workspace_id":ws,"source_self_model_id":self_id,
        "report_scope":"limited_language_summary","subjective_truth_access":false})
}

pub fn profiles(doc: &V, sources: &[V], files: &mut Files) -> Result<()> {
    let contracts = Contracts::new().map_err(|_| anyhow::anyhow!("投影契約を読み込めません"))?;
    let cal = &doc["calibration"];
    let agent = &sources[0]["agent"];
    let branch = &sources[0]["branch"];
    let body_ref = hash(&json!(["reference-run.v1.synthetic-energy", agent, branch]));
    for (p, profile) in list(&doc["profiles"], 3)?.iter().zip(PROFILES) {
        fields(p, "profile derived_branch frames")?;
        let dest = format!("ws.{}", hash(&json!([FORMAT, agent, branch, profile, cal])));
        ensure!(
            p["profile"] == profile && p["derived_branch"] == dest && *branch != dest,
            "派生枝と校正・元の枝・条件が一致しません"
        );
        let mut previous = V::Null;
        let mut parent = None::<String>;
        let mut writer = 0;
        let mut time = 0;
        let mut credits = 0;
        for (i, (row, src)) in list(&p["frames"], sources.len())?
            .iter()
            .zip(sources)
            .enumerate()
        {
            let rev = i + 1;
            let commit = format!("workspace.{rev}");
            fields(row, "revision writer_epoch commit_id state report verify")?;
            let epoch = counter(&row["writer_epoch"])?;
            ensure!(
                row["commit_id"] == commit && row["revision"] == rev && epoch >= writer,
                "派生 commit・版・writer が不正です"
            );
            let frame = original(files, &row["state"], profile, rev, "workspace", &commit)?;
            fields(
                &frame,
                "body_ref embodiment_epoch format profile source parent calibration dt_ms source_input_count new_source_credits episodes pending passes blobs feedback recommendation",
            )?;
            let now = src["sim_ms"].as_u64().unwrap();
            let total = src["credits"].as_u64().unwrap();
            ensure!(
                frame["format"] == FORMAT
                    && frame["profile"] == profile
                    && frame["body_ref"] == body_ref
                    && frame["embodiment_epoch"] == 0
                    && frame["parent"] == json!(parent)
                    && frame["source"] == *src
                    && frame["calibration"] == *cal
                    && frame["dt_ms"] == now - time
                    && frame["new_source_credits"] == total - credits
                    && frame["source_input_count"] == src["inputs"].as_array().unwrap().len(),
                "派生の親・元資料・身体・時刻・原入力・信用が不整合です"
            );
            history(&frame, &previous, src, &body_ref, cal)?;
            passes(&frame, src, profile, cal)?;
            let h = hash(&frame);
            ensure!(
                row["verify"]
                    == json!({"matches":true,"derived_branch":dest,
                "verified_revisions":rev,"final_digest":h}),
                "派生の検証記録が不一致です"
            );
            let expected = report(&frame, &dest, epoch);
            let id = text(&expected["verbal_report_view_id"])?;
            let actual = original(files, &row["report"], profile, rev, "report", id)?;
            let bytes = &files[&name(profile, rev, "report")].bytes;
            let mut pretty = serde_json::to_vec_pretty(&expected)?;
            pretty.push(b'\n');
            ensure!(
                contracts.validate_verbal_report_view(bytes).is_ok()
                    && expected == actual
                    && bytes.as_ref() == pretty,
                "限定投影と最終 pass・原状態の対応が不正です"
            );
            previous = frame;
            parent = Some(h);
            writer = epoch;
            time = now;
            credits = total;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prior_observation_is_not_an_error_without_a_prediction() {
        let mut pending = json!({"issued":{"source_frame":"then","intent":{"revision":2,"sim_ms":30000,"message_id":"action.x"},
            "forecasts":[{"horizon_ms":30000,"predicted_energy":null}]},"receipt_frame":"accepted",
            "receipt":{"after":{"energy":899,"sequence":1}}});
        let mut scene =
            json!({"body":{"energy":899,"sequence":1},"sim_ms":60000,"frame_sha256":"now"});
        let no_prediction = feedback(&pending, &scene);
        assert_eq!(no_prediction[0]["status"], "observed");
        assert_eq!(no_prediction[0]["observation_energy"], 899);
        assert!(no_prediction[0]["error"].is_null());
        pending["issued"]["forecasts"][0]["predicted_energy"] = json!(899);
        assert_eq!(feedback(&pending, &scene)[0]["error"], 0);
        pending["issued"]["forecasts"][0]["predicted_energy"] = json!(900);
        assert_eq!(feedback(&pending, &scene)[0]["error"], -1);
        scene["body"]["sequence"] = json!(2);
        assert!(feedback(&pending, &scene)[0]["error"].is_null());
        scene["body"]["sequence"] = json!(1);
        scene["sim_ms"] = json!(59000);
        assert_eq!(
            feedback(&pending, &scene)[0]["status"],
            "no_observation_at_horizon"
        );
    }

    #[test]
    fn limited_projection_binds_the_last_pass_and_derived_writer() {
        let mut frame = json!({
            "profile":"TwoPass","calibration":null,
            "source":{"agent":"a","revision":2,"frame_sha256":"source","sim_ms":30000,
                "body":{"energy":900},"receipt":null,"inputs":["scene.x"]},
            "passes":[{"index":1},{"index":2,
                "slots":[
                    {"id":0,"kind":"body","provenance":"observed","source_time_ms":30000},
                    {"id":1,"kind":"intent","provenance":"inferred","source_time_ms":30000}],
                "uses":[{"consumer":"self_model","input_slots":[0,1]}]}]
        });
        let view = report(&frame, "ws.b", 1);
        let items = view["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["feature_id"], "own_energy");
        assert_eq!(items[0]["estimate"], 900);
        assert_eq!(view["selected_memory_evidence_ids"], json!([]));
        assert_ne!(
            report(&frame, "ws.b", 2)["verbal_report_view_id"],
            view["verbal_report_view_id"]
        );
        frame["passes"][0]["index"] = json!(99);
        assert_eq!(report(&frame, "ws.b", 1), view);
        frame["passes"][1]["uses"] = json!([]);
        let absent = report(&frame, "ws.b", 1);
        assert!(absent["source_self_model_id"].is_null());
        assert_eq!(absent["items"], json!([]));
        assert_ne!(absent["source_workspace_id"], view["source_workspace_id"]);
    }

    #[test]
    fn forecast_ties_both_calibration_scopes_to_the_issued_conditions() {
        let mut i = json!({"selected":"recover","observation":{"energy":950}});
        let mut cal = json!({"fit":{"action":"recover","start_energy":950,"elapsed_ms":5000,"delta":1},"heldout":{"delta":1}});
        let result = forecasts(&i, &cal);
        assert_eq!(result[1]["predicted_energy"], 951);
        assert_eq!(result[1]["model_ref"], hash(&cal));
        assert!(result[2]["predicted_energy"].is_null());
        cal["heldout"]["delta"] = json!(0);
        assert_eq!(forecasts(&i, &cal)[1]["status"], "unavailable");
        cal["heldout"]["delta"] = json!(1);
        i["observation"]["energy"] = json!(949);
        assert!(forecasts(&i, &cal)[1]["model_ref"].is_null());
    }

    #[test]
    fn missing_or_unused_content_is_checked_and_offering_is_not_use() {
        let src = json!({"phase":"initial","revision":1,"sim_ms":0,"frame_sha256":"s","body":{"energy":900,"sequence":0}});
        let content = json!({"body":src["body"],"source":"s"});
        let id = hash(&content);
        let mut f = json!({"episodes":[],"blobs":{},"recommendation":"no_intent","passes":[{"index":1,"sim_ms":0,
            "slots":[{"id":0,"kind":"body","content_ref":id,"provenance":"reference_initialization",
                "source_revision":1,"source_time_ms":0,"salience":100,"confidence_milli":null,
                "available_to":["perception","prediction","self_model"]}],"uses":[]}]});
        f["blobs"][&id] = content;
        f["blobs"][hash(&json!([]))] = json!([]);
        for (consumer, out) in [
            ("perception", json!({"attention":"current_scene"})),
            (
                "prediction",
                json!({"next_energy_if_recalled_effect_repeats":null,"provenance":"inferred","calibrated":false}),
            ),
        ] {
            let input = json!({"consumer":consumer,"implementation":FORMAT,"pass":1,"slots":[[0,id]],"local_refs":[]});
            let a = hash(&input);
            let b = hash(&out);
            f["blobs"][&a] = input;
            f["blobs"][&b] = out;
            f["passes"][0]["uses"].as_array_mut().unwrap().push(json!({
                "consumer":consumer,"input_slots":[0],"local_refs":[],"input_digest":a,"output_ref":b}));
        }
        let validate = |v: &V| passes(v, &src, "OnePass", &V::Null);
        validate(&f).unwrap();
        for (ptr, bad) in [
            ("/passes/0/slots/0/available_to/2", json!("memory")),
            ("/passes/0/slots/0/confidence_milli", json!(0)),
            ("/passes/0/uses/1/consumer", json!("self_model")),
            ("/passes/0/uses/1/input_slots", json!([])),
            ("/passes/0/uses/1/local_refs", json!([id])),
            ("/passes/0/uses/1/output_ref", json!(id)),
            ("/passes/0/uses/1/input_digest", json!(id)),
            ("/passes/0/sim_ms", json!(1)),
        ] {
            let mut v = f.clone();
            *v.pointer_mut(ptr).unwrap() = bad;
            assert!(validate(&v).is_err(), "{ptr}");
        }
        let mut extra = f.clone();
        extra["blobs"][hash(&json!(1))] = json!(1);
        assert!(validate(&extra).is_err());
        f["blobs"]
            .as_object_mut()
            .unwrap()
            .remove(&hash(&json!([])));
        assert!(validate(&f).is_err());
    }
}
