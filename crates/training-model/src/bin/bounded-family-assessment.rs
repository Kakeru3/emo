#[path = "../audit/baseline.rs"]
pub mod baseline;
#[path = "../audit/metrics.rs"]
pub mod metrics;
use baseline::{Fits, current};
use cycle_encoder::native_family::{FAMILIES, Family, LIFE_TICKS, ORIGINS};
use emo_training_data::{HORIZONS, Row};
use emo_training_model::{
    action_index,
    bounded::evaluation::native::{self, Frozen},
    training::targets,
};
use metrics::{BinarySet, ContinuousSet, probability};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, fs, io::Write, path::Path};
type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn save(dir: &Path, name: &str, v: &Value) -> Result<String> {
    let data = serde_json::to_vec_pretty(v).map_err(err)?;
    let mut t = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    t.write_all(&data)
        .and_then(|_| t.as_file().sync_all())
        .map_err(err)?;
    t.persist_noclobber(dir.join(name)).map_err(err)?;
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(err)?;
    Ok(cycle_encoder::sha(&data))
}
#[derive(Deserialize)]
struct Stored {
    stats: Fits,
}
#[derive(Default)]
struct Metrics {
    c: [[ContinuousSet<4>; 3]; 5],
    b: [[BinarySet<3>; 3]; 5],
}
impl Metrics {
    fn row(
        &mut self,
        row: &Row,
        full: &[f32; 30],
        ablation: &[f32; 30],
        fits: &Fits,
    ) -> Result<()> {
        for (i, y) in targets(row).into_iter().enumerate() {
            let ch = i % 6;
            let h = i / 6;
            let x = current(row, ch);
            let ordinary = fits[action_index(row.input.action)][i].predict(x);
            let y = y.map(f64::from);
            let p = f64::from(full[i]);
            let a = f64::from(ablation[i]);
            if ch < 3 {
                self.c[h][ch].add(y, [Some(p), x, ordinary, Some(a)])?;
            } else {
                self.b[h][ch - 3]
                    .record(y, [Some(probability(p)), ordinary, Some(probability(a))])?;
            }
        }
        Ok(())
    }
    fn report(&self) -> Vec<Value> {
        (0..5).map(|i|{
            let c=self.c[i].map(|v|v.named(&["bounded_resident","persistence","train_ols","without_recall"]));
            let b=self.b[i].map(|v|v.named(&["bounded_resident","train_action_prevalence","without_recall"]));
            json!({"seconds":HORIZONS[i]/10,"nutrition":c[0],"fatigue":c[1],"goal_progress":c[2],"task":b[0],"promise":b[1],"partner":b[2]})
        }).collect()
    }
}
fn uncertainty(blocks: &[Metrics]) -> Vec<Value> {
    let reports: Vec<_> = blocks.iter().map(Metrics::report).collect();
    let mut result = vec![];
    for h in 0..5 {
        for (ch, key) in [
            "nutrition",
            "fatigue",
            "goal_progress",
            "task",
            "promise",
            "partner",
        ]
        .iter()
        .enumerate()
        {
            let metric = if ch < 3 { "mae" } else { "brier" };
            let cell = &reports[0][h][key];
            let names = cell["predictor_order"].as_array().unwrap();
            let stats:Vec<_>=names.iter().enumerate().map(|(i,name)|{
                let vals:Vec<_>=reports.iter().map(|report|report[h][key]["same_pairs"][i][metric].as_f64()).collect();
                let mut min=None::<f64>;let mut max=None::<f64>;let mut missing=0;
                for x in &vals{
                    match x {Some(x)=>{min=Some(min.map_or(*x,|v|v.min(*x)));max=Some(max.map_or(*x,|v|v.max(*x)));},None=>missing+=1}
                }
                json!({"predictor":name,"min":min,"max":max,"empty_blocks":missing,"in_order":vals})
            }).collect();
            result.push(json!({"seconds":HORIZONS[h]/10,"channel":key,"matched_metric":metric,"blocks":stats}));
        }
    }
    result
}
fn measure(model: &Frozen, family: Family, fits: &Fits) -> Result<Value> {
    let mut metrics = Metrics::default();
    let mut blocks: Vec<_> = (0..12).map(|_| Metrics::default()).collect();
    let mut rows = Sha256::new();
    let mut outs = [Sha256::new(), Sha256::new()];
    let mut scene_changes = 0;
    let mut previous = None;
    let mut physical = 0;
    let mut replies = 0;
    let changed = model.assess(family, |row, p, a| {
        metrics.row(row, p, a, fits)?;
        blocks[((row.tick - 1) / 1000) as usize].row(row, p, a, fits)?;
        rows.update(serde_json::to_vec(row).map_err(err)?);
        for (v, s) in [p, a].into_iter().zip(&mut outs) {
            for y in v {
                s.update(y.to_le_bytes());
            }
        }
        if previous
            .replace(row.input.scene)
            .is_some_and(|v| v != row.input.scene)
        {
            scene_changes += 1;
        }
        physical += usize::from(row.input.nutrition.is_some());
        replies += usize::from(row.input.partner_response.is_some());
        Ok(())
    })?;
    Ok(
        json!({"family":family,"seed":family.seed(),"rule_sha256":family.fingerprint(),"origins":ORIGINS,"life_ticks":LIFE_TICKS,
        "observed_scene_changes":scene_changes,"observed_origin_nutrition":physical,"observed_origin_replies":replies,
        "row_sha256":format!("{:x}",rows.finalize()),"prediction_sha256_full_ablation":outs.map(|h|format!("{:x}",h.finalize())),
        "nonzero_recall_erased_origins":changed,"horizons":metrics.report(),"twelve_consecutive_1000_origin_blocks":uncertainty(&blocks)}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [cmd, checkpoint, fit, out] = args.as_slice() else {
        return Err(
            "usage: bounded-family-assessment score FROZEN_T09R FROZEN_TRAIN_FIT NEW_DIR".into(),
        );
    };
    if cmd != "score" || env::var("RAYON_NUM_THREADS").as_deref() != Ok("1") {
        return Err("use score and RAYON_NUM_THREADS=1".into());
    }
    let model = Frozen::load(Path::new(checkpoint))?;
    let bytes = fs::read(fit).map_err(err)?;
    if cycle_encoder::sha(&bytes) != native::FIT_SHA {
        return Err("wrong prior train-only fit".into());
    }
    let fits = serde_json::from_slice::<Stored>(&bytes).map_err(err)?.stats;
    let out = Path::new(out);
    fs::create_dir(out).map_err(err)?;
    let freeze = save(
        out,
        "freeze.json",
        &json!({"plan_sha256":native::PLAN_SHA,"model_manifest_sha256":native::MODEL_MANIFEST,
        "weights_sha256":native::WEIGHTS,"fit_sha256":native::FIT_SHA,"registrations":FAMILIES.map(|f|json!({"family":f,"seed":f.seed(),"rules":f.rules(),"fingerprint":f.fingerprint()}))}),
    )?;
    let mut lives = vec![];
    for family in FAMILIES {
        lives.push(measure(&model, family, &fits)?);
    }
    let hash = save(
        out,
        "report.json",
        &json!({"format":"bounded-native-family-assessment.v1","freeze_sha256":freeze,
        "qualification":"NOT_QUALIFIED","role":"validation_only","test_access":false,"training_reads":0,"model_updates":0,"histories":lives}),
    )?;
    println!("{}", json!({"report_sha256":hash,"status":"NOT_QUALIFIED"}));
    Ok(())
}
