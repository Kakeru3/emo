//! Preload the fixed checkpoint, read one exact physical input line, then exit.
#[path = "../audit/baseline.rs"]
pub mod baseline;
use emo_training_model::bounded::observed_hud::{Candidate, FIT, REGISTRATION};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::Path,
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let [ckpt, fit] = args.as_slice() else {
        return Err("usage: observed-hud-forecast CHECKPOINT TRAIN_ONLY_JSON".into());
    };
    let model = Candidate::load(Path::new(ckpt))?;
    let data = fs::read(fit)?;
    if cycle_encoder::sha(&data) != FIT {
        return Err("wrong frozen train-only comparator".into());
    }
    let fit: Value = serde_json::from_slice(&data)?;
    let stats: baseline::Fits = serde_json::from_value(fit["stats"].clone())?;
    println!(
        "{}",
        json!({"profile":"hud-transfer-ready.v1","identity":model.identity,"registration":std::str::from_utf8(REGISTRATION)?})
    );
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let bytes = line
        .strip_suffix('\n')
        .ok_or("expected complete input line")?
        .as_bytes();
    let request: Value = serde_json::from_slice(bytes)?;
    let pre = &request["pre"];
    let points = pre["hud"][2]
        .as_u64()
        .filter(|n| *n <= 20)
        .ok_or("missing measured absolute nutrition")? as u16;
    if request["profile"] != "hud-transfer-origin.v1"
        || pre["actor"] != "HudResident"
        || request["scope"]
            .as_str()
            .is_none_or(|s| !s.starts_with("hudmeal-"))
        || pre["session"]
            .as_str()
            .is_none_or(|s| !s.starts_with("azalea."))
        || pre["stamp_ms"].as_u64().is_none()
        || !pre["normal"].as_bool().unwrap_or(false)
        || pre["hud"][0]
            .as_u64()
            .is_none_or(|p| p == 0 || p > pre["watermark"].as_u64().unwrap_or(0))
    {
        return Err("invalid ordinary HUD origin".into());
    }
    let fraction = f64::from(points) / 20.;
    let factual = model.forward(Some(points))?;
    let result = json!({"profile":"observed-hud-forecast.v1","origin_sha256":cycle_encoder::sha(bytes),"identity":model.identity,
        "scope":request["scope"],"session":pre["session"],"origin_monotonic_ms":pre["stamp_ms"],"conditional_action":"eat","points":points,"horizon_ms":30000,
        "factual":factual,"without_current_body":model.forward(None)?,"without_recall":factual,"recall_slots_observed":0,
        "persistence":fraction,"train_eat_ols":stats[4][12].predict(Some(fraction)),"qualification":"NOT_QUALIFIED","credit":false});
    println!("{result}");
    Ok(())
}
