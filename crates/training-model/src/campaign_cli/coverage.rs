use super::*;
const PROTOCOL: &[u8] = include_bytes!("../../profiles/campaign-six-hour-v1.md");
const PROTOCOL_SHA: &str = "2ba1bc70ea80c6d86909257d9823c445c9cca199f1191905e70c1c53bdb882bf";
const MANIFEST: &str = "169b487e6608b97fd4c519342ef580456d70fba93f0f73523773e508e0bdf929";
const WEIGHTS: &str = "7ee0191cef38e849cbe319214d9ce15e072d44e98e5b005e45ab23ec2be0ec29";
const PREFIX_REPORT: &str = "0d6481e6c38a405bb8a3177e93d137e3712fc5dbb984d8eec4d4b810fd52d7af";
const PREFIX_FREEZE: &str = "7c61a1525a3e06c3411a23447c746402f526c7fbef99a3e9d496deb13fb04969";
const FIT: &str = "2e39d6913d48292352ad3dba5c62cc0ba5c138d3df45d2e34ef7c03daf025ade";
const EXTERNAL_REPORT: &str = "44d2953e22d87e032d0fee56499f2caf88d13f3a15d329d282c5e71e60e1e65e";
const ORIGINS: u64 = 216000;

fn immutable_json(path: &Path, sha: &str) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(err)?;
    if cycle_encoder::sha(&bytes) != sha {
        return Err(format!(
            "wrong immutable reference digest for {}",
            path.display()
        ));
    }
    serde_json::from_slice(&bytes).map_err(err)
}
pub(crate) fn original(dir: &Path) -> Result<(Value, Value, Value), String> {
    let prefix = immutable_json(&dir.join("report.json"), PREFIX_REPORT)?;
    let freeze = immutable_json(&dir.join("freeze.json"), PREFIX_FREEZE)?;
    let fit = immutable_json(&dir.join("train-only.json"), FIT)?;
    if prefix["format"] != "emo.c040.training-campaign-score.v1"
        || prefix["origins"] != 36000
        || prefix["family"] != 8
        || prefix["dataset_seed"] != 930829
        || prefix["trainfit_sha256"] != FIT
        || prefix["freeze_sha256"] != PREFIX_FREEZE
        || prefix["frozen_candidate"] != freeze
        || freeze["registration_sha256"] != campaign::PLAN_HASH
        || freeze["weights_sha256"] != WEIGHTS
        || freeze["final_manifest_sha256"] != MANIFEST
    {
        return Err("wrong reference score/fit/freeze binding".into());
    }
    Ok((prefix, freeze, fit))
}
fn archive_mode(
    mode: &str,
    selected: &Value,
    reference: &Value,
    root_training_id: Option<&str>,
) -> Result<(), String> {
    if selected["completed"] != 74
        || selected["registration_sha256"] != campaign::PLAN_HASH
        || selected["weights_sha256"] != WEIGHTS
        || selected["status"] != "NOT_QUALIFIED"
        || !selected["final_manifest_sha256"]
            .as_str()
            .is_some_and(|v| v.len() == 64)
    {
        return Err("expected the registered completed campaign and frozen weights".into());
    }
    match mode {
        "archived" if selected==reference=>Ok(()),
        "retrained" if selected!=reference && root_training_id.is_some()=>Ok(()),
        "equivalent" if selected!=reference=>Ok(()),
        _=>Err("archived requires the exact original; retrained requires recorded training from update zero; use equivalent for a distinct numerically matching archive".into())
    }
}
fn joined_prefix(rows: &Sha256, preds: &[Sha256; 2], baseline: &Value) -> Result<Value, String> {
    let row = format!("{:x}", rows.clone().finalize());
    let outputs = preds.clone().map(|s| format!("{:x}", s.finalize()));
    if baseline["row_sha256"] != row || baseline["output_sha256_full_and_ablated"] != json!(outputs)
    {
        return Err("36,000-origin row, full or ablated prediction digest differs".into());
    }
    Ok(json!({"row":row,"outputs":outputs}))
}
pub fn run(mode: &str, root: &Path, reference_dir: &Path, dir: &Path) -> Result<Value, String> {
    if cycle_encoder::sha(PROTOCOL) != PROTOCOL_SHA {
        return Err("wrong coverage protocol".into());
    }
    let (prefix, original_freeze, _) = original(reference_dir)?;
    let (plan, freeze, lineage) = campaign::frozen_lineage(root)?;
    archive_mode(
        mode,
        &freeze,
        &original_freeze,
        lineage.root_training_id.as_deref(),
    )?;
    if plan.validation_seed != 930829
        || plan.validation_long != 8
        || plan.validation_origins != 36000
    {
        return Err("wrong family or original extent".into());
    }
    fs::create_dir(dir).map_err(err)?;
    let freeze_hash = record(dir, "freeze.json", &freeze)?;
    let binding = json!({"mode":mode,"training_lineage":lineage,"optimizer_steps_by_assessment":0,"new_training_runs_by_assessment":0,"selected_manifest_sha256":freeze["final_manifest_sha256"],"original_manifest_sha256":MANIFEST,"weights_sha256":WEIGHTS,"original_prefix_report_sha256":PREFIX_REPORT,"original_prefix_freeze_sha256":PREFIX_FREEZE,"protocol_sha256":PROTOCOL_SHA});
    record(dir, "binding.json", &binding)?;
    let (fits, fit_values) = fit(&plan)?;
    let fit_hash = record(dir, "train-only.json", &fit_values)?;
    if fit_hash != FIT {
        return Err("training comparator does not reproduce original fitted artifact".into());
    }
    let mut cont = [[ContinuousSet::<4>::default(); 3]; 5];
    let mut binary = [[BinarySet::<3>::default(); 3]; 5];
    let mut rows = Sha256::new();
    let mut predictions = [Sha256::new(), Sha256::new()];
    let mut matched = None;
    let mut clocks = [0u64; 3];
    let mut censored = [0u64; 5];
    let changed = campaign::heldout_six_hour(root, &freeze, |row, full, ablated| {
        rows.update(serde_json::to_vec(row).map_err(err)?);
        for (h, v) in predictions.iter_mut().zip([full, ablated]) {
            for p in v {
                h.update(p.to_le_bytes());
            }
        }
        if row.tick == plan.validation_origins {
            matched = Some(joined_prefix(&rows, &predictions, &prefix)?);
        }
        clocks[0] += 1;
        clocks[1] += u64::from(row.mid_update);
        clocks[2] += u64::from(row.slow_update);
        for (i, f) in row.future.iter().enumerate() {
            let outside = row.tick + HORIZONS[i] > ORIGINS;
            if f.offset_ticks != HORIZONS[i] || f.observed.is_none() != outside {
                return Err("invalid life horizon/censoring".into());
            }
            censored[i] += u64::from(outside);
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
    if clocks != [216000, 21600, 360] || censored != HORIZONS || campaign::frozen(root)?.1 != freeze
    {
        return Err("incomplete life or changed archive".into());
    }
    let (after_prefix, after_freeze, _) = original(reference_dir)?;
    if after_prefix != prefix || after_freeze != original_freeze {
        return Err("reference changed during coverage".into());
    }
    let report = json!({"format":"emo.c040.six-hour-coverage.v1","freeze_sha256":freeze_hash,
        "trainfit_sha256":fit_hash,"frozen_candidate":freeze,"qualification":"NOT_QUALIFIED","split":"validation","test_access":false,
        "dataset_seed":plan.validation_seed,"family":plan.validation_long,"origins":ORIGINS,
        "registered_prefix":matched.ok_or("missing original prefix boundary")?,"protocol_sha256":PROTOCOL_SHA,
        "nonzero_recall_erased":changed,"row_sha256":format!("{:x}",rows.finalize()),
        "output_sha256_full_and_ablated":predictions.map(|h|format!("{:x}",h.finalize())),"horizons":horizons});
    // Comparison-only view: archive-local identities can differ; keep the actual
    // selected archive in every published record. All numeric fields remain exact.
    let mut reference_view = report.clone();
    reference_view["freeze_sha256"] = json!(PREFIX_FREEZE);
    reference_view["frozen_candidate"] = original_freeze;
    if cycle_encoder::sha(&serde_json::to_vec_pretty(&reference_view).map_err(err)?)
        != EXTERNAL_REPORT
    {
        return Err(
            "six-hour data, predictions or matched metrics differ from frozen coverage".into(),
        );
    }
    let hash = record(dir, "report.json", &report)?;
    let verified = json!({"selection":binding,"actual_report_sha256":hash,"equivalent_reference_report_sha256":EXTERNAL_REPORT,
        "verified_original_prefix_origins":plan.validation_origins,"group_updates":clocks,"terminal_censored_origins":censored,
        "registered_study_origins":36000,"coverage_origins":ORIGINS,"new_validation_families":0,"qualification":"NOT_QUALIFIED"});
    record(dir, "verification.json", &verified)?;
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staged_origin_and_both_predictions_must_match() {
        let rows = Sha256::new();
        let a = Sha256::digest(b"a");
        let mut p = Sha256::new();
        p.update(b"a");
        let preds = [p, Sha256::new()];
        let mut v = json!({"row_sha256":format!("{:x}",rows.clone().finalize()),"output_sha256_full_and_ablated":[format!("{a:x}"),format!("{:x}",rows.clone().finalize())]});
        assert!(joined_prefix(&rows, &preds, &v).is_ok());
        for i in 0..2 {
            let mut changed = v.clone();
            changed["output_sha256_full_and_ablated"][i] = json!("other");
            assert!(joined_prefix(&rows, &preds, &changed).is_err());
        }
        v["row_sha256"] = json!("other");
        assert!(joined_prefix(&rows, &preds, &v).is_err());
    }
    #[test]
    fn archive_mode_never_substitutes() {
        let original = json!({"completed":74,"status":"NOT_QUALIFIED","registration_sha256":campaign::PLAN_HASH,"final_manifest_sha256":MANIFEST,"weights_sha256":WEIGHTS});
        let mut replica = original.clone();
        replica["final_manifest_sha256"] = json!("ab".repeat(32));
        assert!(archive_mode("retrained", &original, &original, None).is_err());
        assert!(archive_mode("archived", &replica, &original, None).is_err());
        assert!(archive_mode("archived", &original, &original, None).is_ok());
        assert!(archive_mode("retrained", &replica, &original, None).is_err());
        assert!(archive_mode("equivalent", &replica, &original, None).is_ok());
        assert!(archive_mode("retrained", &replica, &original, Some("recorded")).is_ok());
        replica["weights_sha256"] = json!("other");
        assert!(archive_mode("retrained", &replica, &original, Some("recorded")).is_err());
    }
}
