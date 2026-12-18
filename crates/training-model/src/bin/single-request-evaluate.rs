//! Offline evaluation of the two sealed synthetic single-request candidates.
#[path = "../audit/baseline.rs"]
pub mod baseline;
#[path = "../audit/metrics.rs"]
pub mod metrics;
use emo_training_data::HORIZONS;
use emo_training_model::{
    action_index,
    single_request::evaluation::{self, Evaluation},
    training::targets,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command, time::Instant};

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// The shared 3/4-method reports put persistence second. H8 keeps it fourth,
// so count the observed current channel explicitly, even on rows with no target.
#[derive(Default, Copy, Clone)]
struct H8Continuous {
    metrics: metrics::ContinuousSet<5>,
    origins: u64,
    current_missing: u64,
}

impl H8Continuous {
    fn add(
        &mut self,
        target: Option<f64>,
        current: Option<f64>,
        models: [Option<f64>; 3],
        baseline: Option<f64>,
    ) -> Result<()> {
        let [correct, control, parent] = models;
        self.metrics
            .add(target, [correct, control, parent, current, baseline])?;
        self.origins += 1;
        self.current_missing += u64::from(current.is_none());
        Ok(())
    }
    fn report(self) -> Value {
        let mut report = self.metrics.named(&[
            "correct",
            "correspondence_control",
            "parent",
            "persistence",
            "train_action_ols",
        ]);
        report["current_missing"] = self.current_missing.into();
        report["current_missing_rate"] =
            json!((self.origins > 0).then(|| self.current_missing as f64 / self.origins as f64));
        report
    }
}

fn h8(ctx: &Evaluation<'_>, bound: &str, score: &str) -> Result<String> {
    let dir = evaluation::h8_prefix(ctx.archive)?;
    let read = |name: &str, expected: &str| -> Result<Value> {
        let bytes = fs::read(dir.join(name)).map_err(err)?;
        if cycle_encoder::sha(&bytes) != expected {
            return Err(format!("changed H8 input {name}"));
        }
        serde_json::from_slice(&bytes).map_err(err)
    };
    let reference = read("report.json", evaluation::H8_REPORT)?;
    let fits: baseline::Fits =
        serde_json::from_value(read("train-only.json", evaluation::H8_FIT)?["fits"].clone())
            .map_err(err)?;
    let mut rows = Sha256::new();
    let mut outputs = [Sha256::new(), Sha256::new(), Sha256::new()];
    let mut continuous = [[H8Continuous::default(); 3]; 5];
    let mut binary = [[metrics::BinarySet::<4>::default(); 3]; 5];
    let mut missing_current = [0_u64; 3];
    evaluation::known_h8(ctx, bound, score, |row, p| {
        rows.update(serde_json::to_vec(row).map_err(err)?);
        for (count, reading) in missing_current.iter_mut().zip([
            row.input.nutrition,
            row.input.fatigue,
            row.input.project_progress,
        ]) {
            *count += u64::from(reading.is_none());
        }
        for (hash, arr) in outputs.iter_mut().zip(p) {
            for v in arr {
                hash.update(v.to_le_bytes());
            }
        }
        let labels = targets(row);
        for (j, label) in labels.into_iter().enumerate() {
            let h = j / 6;
            let ch = j % 6;
            let x = baseline::current(row, ch);
            let baseline = fits[action_index(row.input.action)][j].predict(x);
            let y = p.map(|a| f64::from(a[j]));
            if ch < 3 {
                let observed = row.future[h]
                    .observed
                    .as_ref()
                    .and_then(|t| [t.nutrition, t.fatigue, t.goal_progress][ch])
                    .map(|n| f64::from(n) / 1000.);
                continuous[h][ch].add(observed, x, y.map(Some), baseline)?;
            } else {
                let p = y.map(metrics::probability);
                binary[h][ch - 3].record(
                    label.map(f64::from),
                    [Some(p[0]), Some(p[1]), Some(p[2]), baseline],
                )?;
            }
        }
        Ok(())
    })?;
    let rows = format!("{:x}", rows.finalize());
    let hashes = outputs.map(|h| format!("{:x}", h.finalize()));
    if reference["row_sha256"] != rows
        || reference["output_sha256_full_and_ablated"][0] != hashes[2]
    {
        return Err("known original H8 rows or full parent output differ".into());
    }
    for channels in &continuous {
        if channels.map(|cell| cell.current_missing) != missing_current {
            return Err("H8 current-value counts differ from the original observations".into());
        }
    }
    let horizons:Vec<_>=HORIZONS.iter().enumerate().map(|(h,t)|{
        let c=continuous[h].map(H8Continuous::report);
        let b=binary[h].map(|v|v.named(&["correct","correspondence_control","parent","train_action_prevalence"]));
        json!({"seconds":t/10,"nutrition":c[0],"fatigue":c[1],"goal_progress":c[2],"task":b[0],"promise":b[1],"partner":b[2]})
    }).collect();
    evaluation::finish_h8(
        ctx,
        &json!({"format":"emo.single-request.known-h8-regression.v1","qualification":"NOT_QUALIFIED","test_access":false,
        "evaluator_sha256":bound,"seal_sha256":ctx.seal,"scores_sha256":score,"original_report_sha256":evaluation::H8_REPORT,
        "train_only_comparator_sha256":evaluation::H8_FIT,"row_sha256":rows,"full_output_sha256_correct_control_parent":hashes,
        "known_validation_family":8,"seed":930829,"origins":36000,"long_bit_comparisons_to_parent":36000*12*2,
        "long_bit_mismatches":0,"optimizer_steps":0,"horizons":horizons}),
    )
}

fn run_child(ctx: &Evaluation<'_>, phase: &str, args: &[&str]) -> Result<String> {
    let started = Instant::now();
    let program = std::env::current_exe().map_err(err)?;
    let argv = [
        Path::new(phase),
        ctx.archive,
        ctx.run,
        Path::new(ctx.seal),
        ctx.out,
    ]
    .into_iter()
    .chain(args.iter().map(Path::new))
    .collect::<Vec<_>>();
    let result = Command::new(&program).args(&argv).output().map_err(err)?;
    fs::write(ctx.out.join(format!("{phase}.stderr")), &result.stderr).map_err(err)?;
    fs::write(ctx.out.join(format!("{phase}.stdout")), &result.stdout).map_err(err)?;
    let completion = json!({"program":program,"args":argv,"phase":phase,"input_receipts":args,"elapsed_seconds":started.elapsed().as_secs_f64(),"exit":result.status.code()});
    fs::write(
        ctx.out.join(format!("{phase}.process.json")),
        serde_json::to_vec_pretty(&completion).map_err(err)?,
    )
    .map_err(err)?;
    if !result.status.success() {
        return Err(format!(
            "{phase} failed: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let value: Value = serde_json::from_slice(&result.stdout).map_err(err)?;
    value["receipt_sha256"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "missing stage digest".into())
}
fn gate(ctx: &Evaluation<'_>) -> Result<Value> {
    evaluation::h8_prefix(ctx.archive)?;
    fs::create_dir(ctx.out).map_err(err)?;
    let bound = run_child(ctx, "bind", &[])?;
    let issued = run_child(ctx, "issue", &[&bound])?;
    let observed = run_child(ctx, "observe", &[&bound, &issued])?;
    let score = run_child(ctx, "score", &[&bound, &issued, &observed])?;
    let h8 = run_child(ctx, "h8", &[&bound, &score])?;
    Ok(
        json!({"evaluator_sha256":bound,"issued_sha256":issued,"observed_sha256":observed,"score_sha256":score,
        "h8_sha256":h8,"valid_families":[8,18,28,38],"paired_origins":64,"test_access":false,"qualification":"NOT_QUALIFIED","live_authority":false}),
    )
}
fn execute(args: &[String]) -> Result<Value> {
    if std::env::var("RAYON_NUM_THREADS").as_deref() != Ok("1") {
        return Err("set RAYON_NUM_THREADS=1 for the registered CPU evaluation".into());
    }
    let [op, archive, run, seal, out, rest @ ..] = args else {
        return Err(
            "expected gate|bind|issue|observe|score|h8 ARCHIVE RUN SEAL OUTPUT [stage receipts]"
                .into(),
        );
    };
    let ctx = Evaluation {
        archive: Path::new(archive),
        run: Path::new(run),
        seal,
        out: Path::new(out),
    };
    let digest = match (op.as_str(), rest) {
        ("gate", []) => return gate(&ctx),
        ("bind", []) => evaluation::bind(&ctx)?,
        ("issue", [binding]) => evaluation::issue(&ctx, binding)?,
        ("observe", [binding, issue]) => evaluation::observe(&ctx, binding, issue)?,
        ("score", [binding, issue, obs]) => evaluation::score(&ctx, binding, issue, obs)?,
        ("h8", [binding, score]) => h8(&ctx, binding, score)?,
        _ => return Err("unknown phase or wrong number of prerequisite receipts".into()),
    };
    Ok(json!({"phase":op,"receipt_sha256":digest}))
}
fn main() -> Result<()> {
    let result = execute(&std::env::args().skip(1).collect::<Vec<_>>())?;
    println!("{result}");
    Ok(())
}

#[test]
fn h8_counts_current_independently_of_control_target_and_common_support() {
    let mut all = H8Continuous::default();
    let values = [Some(0.125), Some(0.25), Some(0.375)];
    for (target, current, control, missing) in [
        (Some(0.), None, Some(0.25), 1),
        (Some(0.), Some(0.5), None, 0),
        (None, Some(0.5), Some(0.25), 0),
        (Some(0.), Some(0.5), Some(0.25), 0),
    ] {
        let mut isolated = H8Continuous::default();
        for accumulator in [&mut isolated, &mut all] {
            accumulator
                .add(
                    target,
                    current,
                    [values[0], control, values[2]],
                    Some(0.625),
                )
                .unwrap();
        }
        assert_eq!(isolated.report()["current_missing"], missing);
    }
    let result = all.report();
    assert_eq!(result["forecast_origins"], 4);
    assert_eq!(result["current_missing"], 1);
    assert_eq!(result["current_missing_rate"], 0.25);
    assert_eq!(result["target_missing"], 1);
    assert_eq!(result["target_observed"], 3);
    assert_eq!(
        result["predictor_order"],
        json!([
            "correct",
            "correspondence_control",
            "parent",
            "persistence",
            "train_action_ols"
        ])
    );
    for (i, n) in [3, 2, 3, 2, 3].into_iter().enumerate() {
        assert_eq!(result["each_available"][i]["n"], n);
        assert_eq!(result["same_pairs"][i]["n"], 1);
        assert_eq!(result["same_pairs"][i]["mae"], (i + 1) as f64 / 8.);
        assert_eq!(
            result["range_all_origins"][i]["n_missing"],
            u64::from(matches!(i, 1 | 3))
        );
    }
}
