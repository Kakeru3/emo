#[path = "../audit/baseline.rs"]
mod baseline;
#[path = "../audit/metrics.rs"]
mod metrics;

use baseline::{current, fit_train_only};
use emo_training_model::{action_index, resident, training};
use metrics::{Binary, Continuous};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::Instant,
};
const PLAN: &[u8] = include_bytes!("../../profiles/long38-audit-plan.md");
const PLAN_SHA: &str = "eafb66b4121056806a1e0e75d20e0583f636b95ccca7286267a3676afc4194f4";
const CONT: [&str; 3] = ["nutrition", "fatigue", "goal_progress"];
const BIN: [&str; 3] = [
    "task_succeeded",
    "promise_kept_vs_missed",
    "partner_observed_response",
];

fn save(path: &Path, v: &Value) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(&bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}
fn execute(artifact: &Path, out: &Path) -> Result<(), String> {
    if cycle_encoder::sha(PLAN) != PLAN_SHA {
        return Err("changed registered analysis plan".into());
    }
    let started = Instant::now();
    fs::create_dir(out).map_err(|e| e.to_string())?;
    let fits = fit_train_only()?;
    let fit = save(
        &out.join("train-only.json"),
        &json!({"profile":"action-stratified history-free least squares and class prevalence v1","history":7,"ticks":216000,"seed":713,"action_order":["work","cooperate","ask","explore","eat","rest"],"inner_order":"horizon-major, nutrition/fatigue/goal_progress/task/promise/partner","sufficient_statistics":fits}),
    )?;
    let fit_hash = cycle_encoder::sha(&fit);
    let mut cont = [[Continuous::default(); 3]; 5];
    let mut binary = [[Binary::default(); 3]; 5];
    let mut logits = Sha256::new();
    let mut teachers = Sha256::new();
    let mut seen = 0u64;
    let mut mid = 0;
    let mut slow = 0;
    let manifest = resident::audit_history38(artifact, |row, raw| {
        seen += 1;
        mid += u32::from(row.mid_update);
        slow += u32::from(row.slow_update);
        let observed = training::targets(row);
        teachers.update(serde_json::to_vec(&row.future).map_err(|e| e.to_string())?);
        for (j, (&z, label)) in raw.iter().zip(observed).enumerate() {
            logits.update(z.to_le_bytes());
            let c = j % 6;
            let h = j / 6;
            let y = label.map(f64::from);
            let x = current(row, c);
            let base = fits[action_index(row.input.action)][j].predict(x);
            if c < 3 {
                cont[h][c].add(y, [Some(f64::from(z)), x, base])?;
            } else {
                binary[h][c - 3].add(y, f64::from(z), base)?;
            }
        }
        Ok(())
    })?;
    if (seen, mid, slow) != (12000, 1200, 20) {
        return Err("group cadence mismatch".into());
    }
    let horizons:Vec<_>=emo_training_data::HORIZONS.iter().copied().enumerate().map(|(h,ticks)|{
        let mut physical=serde_json::Map::new();for (j,name) in CONT[..2].iter().enumerate(){physical.insert((*name).into(),cont[h][j].report());}
        let mut probabilities=serde_json::Map::new();for (j,name) in BIN.iter().enumerate(){probabilities.insert((*name).into(),binary[h][j].report());}
        json!({"horizon_seconds":ticks/10,"body":physical,"goal_progress":cont[h][2].report(),"binary":probabilities})
    }).collect();
    let report = json!({"audit":"emo.resident.forecast-audit.v1","analysis_plan_sha256":PLAN_SHA,"birth_admissibility":"NOT_QUALIFIED","registry_status":manifest.status,"promoted":false,
        "registered_checkpoint_manifest":manifest,"checkpoint_manifest_file_sha256":cycle_encoder::sha(&fs::read(artifact.join("manifest.json")).map_err(|e|e.to_string())?),"snapshot_encoder":"MaskCurrentReceipt before pooling and all resident heads","input_width":512,"group_updates":[seen,mid,slow],"backend":"Burn Flex f32 inference",
        "generator":emo_training_data::FORMAT,"train_baseline_sha256":fit_hash,"validation":{"kind":"long","history":38,"dataset_seed":713,"forecast_origins":seen,"first_tick":1,"last_tick":12000,"source_lifetime_ticks":216000,"test_read":false},
        "physical_reference_scale":[0,1],"output_adjustment":"none; raw continuous forecasts; sigmoid only on binary logits","forecast_f32_le_sha256":format!("{:x}",logits.finalize()),"future_teacher_json_sequence_sha256":format!("{:x}",teachers.finalize()),
        "horizons":horizons,"unavailable_body_channels":["health","satiety","air","alive","grounded","hurt_recently","position"],"wall_seconds":started.elapsed().as_secs_f64(),
        "open_evidence":["multiple independent held-out life histories and reserved test under a frozen decision protocol","full six-hour joined replay with history/order disruptions, nonconstant/saturation and uncertain-context checks","calibration conditional on evidenced accepted actions versus matched exogenous events, self-model and workspace interventions","one-pass birth manifest, operational timing and independent GR-D07/08 bias exclusion"]});
    save(&out.join("report.json"), &report)?;
    Ok(())
}
fn main() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err(
            "usage: resident-forecast-audit REGISTERED_SLOW_CHECKPOINT NEW_RESULT_DIR".into(),
        );
    }
    execute(Path::new(&args[0]), Path::new(&args[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrong_model_manifest_is_rejected_before_any_evaluation() {
        let p = tempfile::tempdir().unwrap();
        fs::write(p.path().join("manifest.json"), b"{}").unwrap();
        assert_eq!(
            resident::audit_history38(p.path(), |_, _| panic!("unexpected stream access"))
                .unwrap_err(),
            "registered checkpoint manifest digest mismatch"
        );
    }
    #[test]
    fn ols_uses_pairs_and_falls_back_to_observed_train_mean() {
        let mut f = baseline::Fit::default();
        assert_eq!(f.predict(None), None);
        f.add(Some(0.), 0.1);
        f.add(Some(1.), 0.7);
        f.add(None, 0.1);
        assert!((f.predict(Some(0.5)).unwrap() - 0.4).abs() < 1e-12);
        assert!((f.predict(None).unwrap() - 0.3).abs() < 1e-12);
        let mut constant = baseline::Fit::default();
        constant.add(Some(1.), 0.1);
        constant.add(Some(1.), 0.7);
        assert!((constant.predict(Some(0.)).unwrap() - 0.4).abs() < 1e-12);
    }
    #[test]
    fn matched_errors_preserve_out_of_range_and_nonfinite_denominators() {
        let mut c = Continuous::default();
        c.add(Some(1.), [Some(2.), Some(1.), Some(0.)]).unwrap();
        c.add(None, [Some(-1.), Some(0.), Some(1.)]).unwrap();
        c.add(Some(0.), [Some(f64::NAN), Some(0.), Some(0.)])
            .unwrap();
        c.add(Some(1.), [Some(1.), None, Some(1.)]).unwrap();
        let v = c.report();
        assert_eq!(v["target_missing"], 1);
        assert_eq!(v["current_missing"], 1);
        let r = &v["range_all_origins"][0];
        assert_eq!(r["n_above_one"], 1);
        assert_eq!(r["n_below_zero"], 1);
        assert_eq!(r["n_nonfinite"], 1);
        assert_eq!(v["same_pairs"][0]["n"], 1);
        assert_eq!(v["same_pairs"][0]["mae"], 1.);
        assert_eq!(v["each_available"][0]["n"], 2);
        assert_eq!(v["each_available"][1]["n"], 2);
    }
    #[test]
    fn binary_masks_do_not_become_failures_and_empty_bins_are_null() {
        let mut b = Binary::default();
        b.add(None, 0., Some(0.)).unwrap();
        b.add(Some(1.), 0., Some(0.5)).unwrap();
        b.add(Some(0.), f64::INFINITY, None).unwrap();
        b.add(Some(0.), 1000., None).unwrap();
        let v = b.report();
        assert_eq!(v["missing"], 1);
        assert_eq!(v["negative"], 2);
        assert_eq!(v["positive"], 1);
        assert_eq!(v["same_pairs"][0]["brier"], 0.25);
        let bins = &v["each_available"][0]["bins"];
        assert_eq!(bins[2]["positive"], 1);
        assert_eq!(bins[4]["n"], 1);
        assert!(bins[0]["mean_probability"].is_null());
    }
}
