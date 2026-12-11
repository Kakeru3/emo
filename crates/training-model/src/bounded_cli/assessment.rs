use crate::{
    baseline::{Fits, current},
    metrics::{BinarySet, ContinuousSet, probability},
};
use emo_training_data::{HORIZONS, Kind, Spec, Split, Stream};
use emo_training_model::{action_index, bounded::evaluation::heldout, training::targets};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};
fn save(path: &Path, v: &Value) -> Result<String, String> {
    let bytes = serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(cycle_encoder::sha(&bytes))
}
fn fit(out: &Path) -> Result<(Fits, String), String> {
    let mut f = Fits::default();
    let mut positive = [[0u64; 30]; 6];
    let mut counts = [[0u64; 30]; 6];
    for (kind, id, n) in [
        (Kind::Short, 11, 400),
        (Kind::Short, 12, 400),
        (Kind::Short, 23, 400),
        (Kind::Long, 3, 6000),
        (Kind::Long, 16, 216000),
    ] {
        let spec = Spec::standard(kind, id, 420771);
        assert_eq!(spec.split(), Split::Train);
        for row in Stream::new(spec)?.take(n) {
            let a = action_index(row.input.action);
            for (j, y) in targets(&row).into_iter().enumerate() {
                if let Some(y) = y {
                    f[a][j].add(current(&row, j % 6), f64::from(y));
                    counts[a][j] += 1;
                    positive[a][j] += u64::from(j % 6 >= 3 && y == 1.);
                }
            }
        }
    }
    let hash = save(
        &out.join("train-only.json"),
        &json!({"format":"bounded-study.trainfit.v1","seed":420771,"unique_origins":223200,"action_order":["work","cooperate","ask","explore","eat","rest"],"channels_horizon_major":["nutrition","fatigue","goal_progress","task","promise","partner"],"counts":counts,"binary_positive":positive,"stats":f}),
    )?;
    Ok((f, hash))
}
pub fn run(checkpoint: &Path, out: &Path) -> Result<Value, String> {
    fs::create_dir(out).map_err(|e| e.to_string())?;
    let manifest_bytes = fs::read(checkpoint.join("manifest.json")).map_err(|e| e.to_string())?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes).map_err(|e| e.to_string())?;
    if manifest["architecture"] != "emo.resident512.bounded-anchor-v1"
        || manifest["completed"] != 11
    {
        return Err("fixed final budget required".into());
    }
    let freeze = save(
        &out.join("freeze.json"),
        &json!({"architecture":manifest["architecture"],"study_sha256":manifest["plan_sha256"],"candidate_weights_sha256":manifest["weights_sha256"],"manifest_sha256":cycle_encoder::sha(&manifest_bytes),"completed_updates":manifest["updates"],"validation":[],"note":"fixed before opening either validation stream"}),
    )?;
    let (fits, fit_hash) = fit(out)?;
    let mut reports = Vec::new();
    for history in [18, 28] {
        let mut cont = [[ContinuousSet::<4>::default(); 3]; 5];
        let mut binary = [[BinarySet::<3>::default(); 3]; 5];
        let mut sha = [Sha256::new(), Sha256::new()];
        let mut observed = Sha256::new();
        let (weights, changed) = heldout(checkpoint, history, |row, full, ablated| {
            observed.update(serde_json::to_vec(row).map_err(|e| e.to_string())?);
            for (out, h) in [full, ablated].into_iter().zip(sha.iter_mut()) {
                for z in out {
                    h.update(z.to_le_bytes());
                }
            }
            for (j, y) in targets(row).into_iter().enumerate() {
                let ch = j % 6;
                let x = current(row, ch);
                let y = y.map(f64::from);
                let ordinary = fits[action_index(row.input.action)][j].predict(x);
                let (p, a) = (f64::from(full[j]), f64::from(ablated[j]));
                if ch < 3 {
                    cont[j / 6][ch].add(y, [Some(p), x, ordinary, Some(a)])?
                } else {
                    binary[j / 6][ch - 3]
                        .record(y, [Some(probability(p)), ordinary, Some(probability(a))])?
                }
            }
            Ok(())
        })?;
        if manifest["weights_sha256"] != weights
            || fs::read(checkpoint.join("manifest.json")).map_err(|e| e.to_string())?
                != manifest_bytes
        {
            return Err("frozen candidate changed".into());
        }
        let horizons:Vec<_>=HORIZONS.into_iter().enumerate().map(|(i,t)|{
        let c=cont[i].map(|v|v.named(&["bounded_resident","persistence","train_ols","without_recall"]));
        let b=binary[i].map(|v|v.named(&["bounded_resident","train_action_prevalence","without_recall"]));
        json!({"seconds":t/10,"nutrition":c[0],"fatigue":c[1],"goal_progress":c[2],"task":b[0],"promise":b[1],"partner":b[2]})
    }).collect();
        reports.push(json!({"history":history,"dataset_seed":420771,"origins":12000,"group_updates_each_arm":[12000,1200,20],"nonzero_recall_erased_origins":changed,"weights_sha256":weights,"row_sha256":format!("{:x}",observed.finalize()),"output_sha256_full_and_ablated":sha.map(|h|format!("{:x}",h.finalize())),"horizons":horizons}));
    }
    let report = json!({"candidate":"emo.resident512.bounded-anchor-v1","qualification":"NOT_QUALIFIED","split":"validation","test_access":false,"plan_sha256":cycle_encoder::sha(include_bytes!("../../profiles/bounded-resident-study.md")),"freeze_sha256":freeze,"train_fit_sha256":fit_hash,"histories":reports});
    save(&out.join("report.json"), &report)?;
    Ok(json!({"wrote":out.join("report.json"),"qualification":"NOT_QUALIFIED"}))
}
