//! No Minecraft or live database authority in the numeric worker.
use emo_training_data::Action;
use emo_training_model::bounded::continuous::{Resident, Sample, Snapshot};
use persistence::{Scope, Store};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const PLAN: &str = include_str!("../../profiles/continuous-decision-v1.md");
fn emit(v: Value) -> Result<()> {
    let mut w = std::io::stdout().lock();
    serde_json::to_writer(&mut w, &v)?;
    w.write_all(b"\n")?;
    w.flush()?;
    Ok(())
}
fn worker(path: &Path) -> Result<()> {
    let mut resident = Resident::decision_run(path)?;
    if cycle_encoder::sha(PLAN.as_bytes())
        != "7e6be7d3bc6cc1e5d402b3ec0aee3f16adf6a977ec6f4411c9cd4134026258b0"
    {
        return Err("registration changed".into());
    }
    emit(
        json!({"ready":"physical-decision.worker.v1","identity":resident.identity,"registration":cycle_encoder::sha(PLAN.as_bytes()),"zero":resident.zero()?}),
    )?;
    let mut started = false;
    for line in std::io::stdin().lock().lines() {
        let q: Value = serde_json::from_str(&line?)?;
        if let Some(raw) = q["restore"].as_str() {
            if started {
                return Err("restore requires fresh process".into());
            }
            let tick = q["tick"].as_u64().ok_or("no saved tick")?;
            resident.restore(raw, tick)?;
            started = true;
            emit(json!({"restored":tick,"snapshot_sha256":cycle_encoder::sha(raw.as_bytes())}))?;
            continue;
        }
        let raw = q["source"].as_str().ok_or("missing immutable origin")?;
        let row: Value = serde_json::from_str(raw)?;
        let sample: Sample = serde_json::from_value(row["cycle"].clone())?;
        let scope = q["scope"].as_str().ok_or("missing branch")?;
        if !scope.starts_with("decision-")
            || sample.epoch != 1
            || row["format"] != "decision.ordinary.v1"
        {
            return Err("different physical profile".into());
        }
        let tick = sample.tick;
        let state = resident.advance(sample, scope, 1, raw.as_bytes())?;
        let actions: Vec<Action> = serde_json::from_value(q["actions"].clone())?;
        if !actions.is_empty() && ![605, 655].contains(&tick) {
            return Err("unexpected forecast tick".into());
        }
        let forecasts = if [605, 655].contains(&tick) {
            resident.branches(&actions)?
        } else {
            Value::Null
        };
        emit(
            json!({"tick":tick,"snapshot_sha256":cycle_encoder::sha(state.as_bytes()),"snapshot":state,"forecasts":forecasts}),
        )?;
        started = true
    }
    Ok(())
}
fn previous(path: &Path, branch: &str, tick: u64) -> Result<()> {
    if ![307, 605].contains(&tick) || !branch.starts_with("continuous-hud-") {
        return Err("unregistered recorded diagnostic".into());
    }
    let scope = Scope {
        agent_id: "HudResident",
        branch_id: branch,
    };
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    let origin = db
        .frame(scope, Some(tick as i64 + 1))?
        .ok_or("missing old frame")?;
    let v: Value = serde_json::from_slice(&origin.state)?;
    let raw = v["snapshot"].as_str().ok_or("missing old h")?;
    if origin.commit_id != format!("step.{tick}")
        || !origin.message_ids.is_empty()
        || origin.inputs != [format!("hud.{tick}")]
        || v["snapshot_sha256"] != cycle_encoder::sha(raw.as_bytes())
    {
        return Err("old origin not recorded".into());
    }
    let next = tick + 1;
    let input = db
        .input(scope, &format!("hud.{next}"))?
        .ok_or("missing following old observation")?;
    let future: Value = serde_json::from_slice(
        &db.frame(scope, Some(next as i64 + 1))?
            .ok_or("missing old future")?
            .state,
    )?;
    let birth: Value = serde_json::from_slice(
        &db.frame(scope, Some(1))?
            .ok_or("missing registered birth")?
            .state,
    )?;
    let mut m = Resident::load(path)?;
    if birth["identity"] != m.identity {
        return Err("old model differs".into());
    }
    m.restore(raw, tick)?;
    let a = m.branches(&[Action::Eat, Action::Rest])?;
    let b = m.branches(&[Action::Rest, Action::Eat])?;
    if a["rows"][0] != b["rows"][1]
        || a["rows"][1] != b["rows"][0]
        || a["rows"][0]["readout"].as_array().unwrap()[18..]
            != a["rows"][1]["readout"].as_array().unwrap()[18..]
    {
        return Err("branch state changed with order".into());
    }
    let next_raw = m.advance(serde_json::from_slice(&input)?, branch, 1, &input)?;
    if future["snapshot"] != next_raw {
        return Err("additional R update or corrupt next frame".into());
    }
    let s: Snapshot = serde_json::from_str(raw)?;
    emit(
        json!({"source_scope":branch,"tick":tick,"group_updates":s.group_updates,"snapshot":v["snapshot_sha256"],"forecasts":a,"next_snapshot":cycle_encoder::sha(next_raw.as_bytes()),"reversed_equal":true,"new_physical_observations":0}),
    )
}
fn main() -> Result<()> {
    let a: Vec<_> = std::env::args().skip(1).collect();
    match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["worker", path] => worker(Path::new(path)),
        ["previous", path, scope, tick] => previous(Path::new(path), scope, tick.parse()?),
        _ => Err(
            "continuous-decision worker CHECKPOINT | previous CHECKPOINT LEGACY_SCOPE 307|605"
                .into(),
        ),
    }
}
