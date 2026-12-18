use crate::{
    baseline::{Fits, current},
    metrics::{BinarySet, ContinuousSet, probability},
};
use emo_training_data::{HORIZONS, Kind, Row, Split, Stream};
use emo_training_model::{
    action_index,
    campaign::{self, Plan},
    training::targets,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write, path::Path};

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) fn record(dir: &Path, name: &str, value: &Value) -> Result<String, String> {
    let data = serde_json::to_vec_pretty(value).map_err(err)?;
    let path = dir.join(name);
    let mut t = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    t.write_all(&data)
        .and_then(|_| t.as_file().sync_all())
        .map_err(err)?;
    match t.persist_noclobber(&path) {
        Ok(_) => (),
        Err(e)
            if e.error.kind() == std::io::ErrorKind::AlreadyExists
                && fs::read(&path).map_err(err)? == data => {}
        Err(e) => return Err(e.to_string()),
    }
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(err)?;
    Ok(cycle_encoder::sha(&data))
}
// Keep the simulator's integer units through observation matching: identical readings
// should give persistence exactly zero error. Training itself retains its f32 tensors.
fn labels(row: &Row) -> [Option<f64>; 30] {
    let mut y = targets(row).map(|v| v.map(f64::from));
    for (i, f) in row.future.iter().enumerate() {
        if let Some(o) = &f.observed {
            for (j, value) in [o.nutrition, o.fatigue, o.goal_progress]
                .into_iter()
                .enumerate()
            {
                y[6 * i + j] = value.map(|v| f64::from(v) / 1000.);
            }
        }
    }
    y
}
type TrainingPrefixes = BTreeMap<(bool, u32), (emo_training_data::Spec, u64)>;
pub(crate) fn unique_histories(plan: &Plan) -> Result<TrainingPrefixes, String> {
    // Different stages can revisit the same prefix. Fit each distinct origin once.
    let mut ends = BTreeMap::new();
    for w in plan.windows()? {
        let key = (w.source.kind == Kind::Long, w.source.history);
        let entry = ends.entry(key).or_insert((w.source, 0));
        entry.1 = entry.1.max(w.end);
    }
    Ok(ends)
}
fn fit(plan: &Plan) -> Result<(Fits, Value), String> {
    let ends = unique_histories(plan)?;
    let mut f = Fits::default();
    let mut history_rows = vec![];
    let mut unique = 0;
    let mut counts = [[0u64; 30]; 6];
    let mut positive = [[0u64; 30]; 6];
    for (_, (spec, end)) in ends {
        if spec.split() != Split::Train {
            return Err("comparator received held-out history".into());
        }
        let mut digest = Sha256::new();
        let mut seen = 0;
        for row in Stream::new(spec)?.take(end as usize) {
            let a = action_index(row.input.action);
            digest.update(serde_json::to_vec(&row).map_err(err)?);
            for (j, y) in labels(&row).into_iter().enumerate() {
                if let Some(y) = y {
                    f[a][j].add(current(&row, j % 6), y);
                    counts[a][j] += 1;
                    positive[a][j] += u64::from(j % 6 >= 3 && y == 1.);
                }
            }
            seen += 1;
        }
        if seen != end {
            return Err("truncated train comparator source".into());
        }
        unique += seen;
        history_rows.push(
            json!({"spec":spec,"origins":seen,"sha256_rows":format!("{:x}",digest.finalize())}),
        );
    }
    if unique != 480800 {
        return Err("unexpected unique count".into());
    }
    let v = json!({"format":"emo.c040.campaign-trainfit.v1","registration_sha256":campaign::PLAN_HASH,
        "action_order":["work","cooperate","ask","explore","eat","rest"],"horizon_seconds":[1,5,30,600,3600],
        "channels":["nutrition","fatigue","goal_progress","task","promise","partner"],
        "history_rows":history_rows,"unique_origins":unique,"counts":counts,"binary_positive":positive,"fits":f});
    Ok((f, v))
}
pub fn score(root: &Path, dir: &Path) -> Result<Value, String> {
    if !dir.is_dir() {
        return Err("create a separate directory for the frozen assessment".into());
    }
    let (plan, freeze) = campaign::frozen(root)?;
    let freeze_hash = record(dir, "freeze.json", &freeze)?;
    let (fits, fit_values) = fit(&plan)?;
    let fit_hash = record(dir, "train-only.json", &fit_values)?;
    let mut cont = [[ContinuousSet::<4>::default(); 3]; 5];
    let mut binary = [[BinarySet::<3>::default(); 3]; 5];
    let mut row_hash = Sha256::new();
    let mut predictions = [Sha256::new(), Sha256::new()];
    let changed = campaign::heldout(root, &freeze, |row, full, ablated| {
        row_hash.update(serde_json::to_vec(row).map_err(err)?);
        for (h, v) in predictions.iter_mut().zip([full, ablated]) {
            for p in v {
                h.update(p.to_le_bytes());
            }
        }
        for (j, y) in labels(row).into_iter().enumerate() {
            let ch = j % 6;
            let x = current(row, ch);
            let ordinary = fits[action_index(row.input.action)][j].predict(x);
            let (p, a) = (f64::from(full[j]), f64::from(ablated[j]));
            if ch < 3 {
                cont[j / 6][ch].add(y, [Some(p), x, ordinary, Some(a)])?;
            } else {
                binary[j / 6][ch - 3]
                    .record(y, [Some(probability(p)), ordinary, Some(probability(a))])?;
            }
        }
        Ok(())
    })?;
    let horizons:Vec<_>=HORIZONS.into_iter().enumerate().map(|(i,t)|{
        let c=cont[i].map(|s|s.named(&["campaign","persistence","train_action_ols","without_recall"]));
        let b=binary[i].map(|s|s.named(&["campaign","train_action_prevalence","without_recall"]));
        json!({"seconds":t/10,"nutrition":c[0],"fatigue":c[1],"goal_progress":c[2],"task":b[0],"promise":b[1],"partner":b[2]})
    }).collect();
    let (_, after) = campaign::frozen(root)?;
    if freeze != after {
        return Err("candidate changed during scoring".into());
    }
    let report = json!({"format":"emo.c040.training-campaign-score.v1","freeze_sha256":freeze_hash,
        "trainfit_sha256":fit_hash,"frozen_candidate":freeze,"qualification":"NOT_QUALIFIED","split":"validation","test_access":false,
        "dataset_seed":plan.validation_seed,"family":plan.validation_long,"origins":plan.validation_origins,
        "nonzero_recall_erased":changed,"row_sha256":format!("{:x}",row_hash.finalize()),
        "output_sha256_full_and_ablated":predictions.map(|h|format!("{:x}",h.finalize())),"horizons":horizons});
    let digest = record(dir, "report.json", &report)?;
    Ok(json!({"path":dir.join("report.json"),"sha256":digest,"status":"NOT_QUALIFIED"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publication_preserves_first_evidence_and_refuses_conflict() {
        let out = tempfile::tempdir().unwrap();
        let a = json!({"candidate":"a"});
        let first = record(out.path(), "freeze.json", &a).unwrap();
        assert_eq!(record(out.path(), "freeze.json", &a).unwrap(), first);
        assert!(record(out.path(), "freeze.json", &json!({"candidate":"b"})).is_err());
        assert_eq!(
            cycle_encoder::sha(&fs::read(out.path().join("freeze.json")).unwrap()),
            first
        );
    }
    #[test]
    fn incomplete_budget_cannot_open_assessment() {
        let r = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(score(r.path(), out.path()).is_err());
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    }
}
