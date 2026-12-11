//! Read-only independent arithmetic and provenance check of a fresh CLI run.
use serde_json::{Value, json};
use std::{env, fs, path::Path};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn load(p: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(p.join(name))?)?)
}
fn number(v: &Value) -> Result<f64> {
    v.as_f64().ok_or_else(|| "expected a finite number".into())
}
fn deficit(energy: f64) -> f64 {
    0.6 * ((0.8 - energy / 1000.).max(0.) / 0.8).powi(2)
}
fn check(ok: bool, why: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}
fn rankings<'a>(v: &'a Value, id: &str) -> Result<&'a Value> {
    v["ranking"]
        .as_array()
        .and_then(|a| a.iter().find(|r| r["id"] == id))
        .ok_or_else(|| "missing ranked candidate".into())
}
fn run(p: &Path) -> Result<Value> {
    let adopted = load(p, "adoption.json")?;
    let old = load(p, "prior-artifact.json")?;
    let new = load(p, "adopted-artifact.json")?;
    check(
        adopted["last_decision"]["applied_in_research"] == true
            && new["optimizer"]["step"] == 1
            && old["optimizer"]["step"] == 0,
        "requires a separately trained and adopted head",
    )?;
    let pre_effect = fs::read_to_string(p.join("pre-effect.txt"))?;
    check(
        pre_effect.lines().count() == 6,
        "expected one pre-effect physical read per request",
    )?;
    let pending = load(p, "pending-observation.json")?;
    check(
        pending["snapshot"]["phase"] == "selected"
            && pending["snapshot"]["research"]["status"] == "issued_before_effect"
            && pending["snapshot"]["state_summary"]["value_state"]["total_unique_credited_outcomes"]
                == 1
            && pending["dispatch_at_read_time"]["status"] == "UNKNOWN"
            && pending["dispatch_at_read_time"]["confirmed_evidence_sha256"].is_null(),
        "unconfirmed observation credited too soon",
    )?;
    let mut measurements = Vec::new();
    for (scene, initial) in [("standard", 900), ("half-deficit", 400)] {
        let genesis = load(p, &format!("{scene}-1.json"))?;
        let pin = &genesis["snapshot"]["research"]["pin"];
        check(
            pin["training_revision"] == 14
                && pin["adoption_revision"] == 14
                && pin["adopted"] == adopted["active"]
                && pin["prior"] == adopted["last_decision"]["prior"],
            "wrong adopted prefix",
        )?;
        let mut before = initial;
        for step in 1..=3 {
            let rev = step * 2;
            let sel = load(p, &format!("{scene}-{rev}.json"))?;
            let sha = sel["frame_sha256"]
                .as_str()
                .ok_or("missing selected digest")?;
            check(
                pre_effect.lines().any(|line| {
                    line == format!("{scene}|{}|{before}|{sha}|action.life{step}", step - 1)
                }),
                "pre-effect observed world or immutable action differs",
            )?;
            let obs = load(p, &format!("{scene}-{}.json", rev + 1))?;
            let parent = load(p, &format!("{scene}-{}.json", rev - 1))?;
            let t = &sel["snapshot"]["research"];
            let result = &obs["snapshot"]["research"];
            let after = number(&obs["inputs"][0]["value"]["after"]["energy"])? as i64;
            let action = sel["snapshot"]["open"]["selected"]
                .as_str()
                .ok_or("missing actual accepted intent")?;
            let old_choice = &t["prior_choice"];
            let active_choice = &sel["snapshot"]["trace"]["choice"];
            let issued = &t["adopted_forecasts"];
            let actual = &obs["snapshot"]["state_summary"]["value_state"];
            check(
                sel["inputs"][0]["value"]["energy"] == before
                    && t["read_set"]["decision_parent_sha256"] == parent["frame_sha256"]
                    && t["read_set"]["observation_sha256"] == sel["inputs"][0]["sha256"],
                "wrong input read set",
            )?;
            let mut scores = Vec::new();
            for (i, id) in ["recover", "avoid-loss"].into_iter().enumerate() {
                let f = &issued[i];
                let g = &t["prior_forecasts"][i];
                check(
                    f["action"] == id
                        && f["feasible"] == true
                        && g["head_sha256"] == pin["prior"]
                        && f["head_sha256"] == pin["adopted"],
                    "wrong issuer or non-feasible candidate",
                )?;
                let pred = number(&new["weights"][i])?;
                check(
                    f["predicted_energy_delta"] == pred
                        && g["predicted_energy_delta"] == old["weights"][i]
                        && pred.abs() > 0.
                        && f["predicted_fatigue_after"].is_null(),
                    "wrong raw output or fatigue mask",
                )?;
                let q = deficit(before as f64) - deficit(before as f64 + pred);
                let obs_q = f["predicted_body_q"].as_array().ok_or("missing mask")?;
                let base_q = g["predicted_body_q"]
                    .as_array()
                    .ok_or("missing prior mask")?;
                check(
                    obs_q.len() == 8
                        && obs_q[1..].iter().all(Value::is_null)
                        && base_q[0] == 0.
                        && obs_q[0] == q,
                    "body conversion or missing-axis error",
                )?;
                let row = rankings(active_choice, id)?;
                let prior = rankings(old_choice, id)?;
                let score = number(&row["score"])?;
                let expected = number(&active_choice["current_weights"][0])? * q;
                check(
                    (score - expected).abs() < 1e-18 && prior["score"] == 0. && row["q"][0] == q,
                    "scorer used a different forecast",
                )?;
                scores.push(json!({"action":id,"predicted_energy_delta":pred,"prior_body_q":0.0,"adopted_body_q":q,"prior_score":prior["score"],"adopted_score":score}));
            }
            check(
                t["pending_action"] == action
                    && result["action"] == action
                    && result["selection_frame"] == sel["frame_sha256"]
                    && obs["snapshot"]["previous_frame_sha256"] == sel["frame_sha256"]
                    && obs["inputs"][0]["value"]["intent"] == sel["snapshot"]["open"]
                    && result["receipt_input"] == obs["inputs"][0]["id"]
                    && result["observed_energy_delta"] == after - before
                    && result["observed_body_balance"]
                        == (deficit(before as f64) - deficit(after as f64))
                    && result["other_candidates"][0]["measurement"].is_null()
                    && result["other_candidates"][0]["status"] == "unchosen_counterfactual"
                    && actual["total_unique_credited_outcomes"] == step
                    && actual["axis_evidence_counts"] == json!([step, 0, 0, 0, 0, 0, 0, 0]),
                "settlement not bound to issued action or duplicate/non-body credit",
            )?;
            check(
                sel["snapshot"]["state_summary"]["value_state"]["total_unique_credited_outcomes"]
                    == step - 1,
                "prediction minted credit",
            )?;
            for (rev, frame) in [(rev, &sel), (rev + 1, &obs)] {
                let replay = load(p, &format!("{scene}-cold-{rev}.json"))?;
                check(
                    replay["matches"] == true
                        && replay["recomputed_sha256"] == frame["frame_sha256"],
                    "restart replay digest differs",
                )?;
            }
            measurements.push(json!({"scene":scene,"step":step,"before":before,"after":after,"old_choice":old_choice["selected"],
                "adopted_choice":action,"old_ranking":old_choice["ranking"].as_array().unwrap().iter().map(|r|r["id"].clone()).collect::<Vec<_>>(),
                "adopted_ranking":active_choice["ranking"].as_array().unwrap().iter().map(|r|r["id"].clone()).collect::<Vec<_>>(),
                "scores":scores,"observed_body_q":result["observed_body_balance"],"credits":step}));
            before = after;
        }
    }
    let world = fs::read_to_string(p.join("world.txt"))?;
    for scene in ["standard", "half-deficit"] {
        let end = load(p, &format!("{scene}-7.json"))?;
        let e = end["snapshot"]["observation"]["energy"]
            .as_i64()
            .ok_or("missing measured body")?;
        check(
            world
                .lines()
                .any(|v| v == format!("resident|{scene}|3|{e}")),
            "world does not match settled Core",
        )?;
    }
    Ok(
        json!({"profile":"RESEARCH_ONLY","adopted":adopted["active"],"evaluation":load(p,"candidate.json")?["evaluation"],"steps":measurements}),
    )
}
fn main() -> Result<()> {
    let p = env::args_os()
        .nth(1)
        .ok_or("usage: learned-life-proof EVIDENCE_DIR")?;
    println!("{}", serde_json::to_string_pretty(&run(Path::new(&p))?)?);
    Ok(())
}
