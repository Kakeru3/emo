//! GR-D07/D08 reference-only controlled diagnostic. All data products are append-only.
mod fixture;
use fixture::{Pair, TIMES, trial};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn require(condition: bool, message: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn source() -> String {
    let files: &[&[u8]] = &[
        include_bytes!("main.rs"),
        include_bytes!("fixture.rs"),
        include_bytes!("../Cargo.toml"),
        include_bytes!("../../value-formation/src/lib.rs"),
        include_bytes!("../../value-formation/src/ledger.rs"),
        include_bytes!("../../value-formation/src/choice.rs"),
        include_bytes!("../../value-formation/Cargo.toml"),
    ];
    digest(
        files
            .iter()
            .map(|b| digest(b))
            .collect::<Vec<_>>()
            .join("/")
            .as_bytes(),
    )
}

const PILOT: usize = 24;
const ALPHA: f64 = 0.05;
// Design loss budget for the synthetic trial only: one displaced project per ten decisions.
const DELTA: f64 = 0.10;
const PRECISION: f64 = 0.08;
fn radius(n: usize) -> f64 {
    (2. * (2. * TIMES.len() as f64 / ALPHA).ln() / n as f64).sqrt()
}
fn sample_size() -> usize {
    (2. * (2. * TIMES.len() as f64 / ALPHA).ln() / PRECISION.powi(2)).ceil() as usize
}

fn verdict(lower: f64, upper: f64) -> &'static str {
    if upper < DELTA {
        "PASS_REFERENCE_CONDITION"
    } else if lower >= DELTA {
        "REVISE_REFERENCE_RULE"
    } else {
        "INCONCLUSIVE"
    }
}

fn study(split: &str, n: usize) -> Result<(Vec<Pair>, Value)> {
    let rows = (0..n)
        .map(|i| trial(split, i))
        .collect::<Result<Vec<_>>>()?;
    let mut time_bounds = Vec::new();
    let mut lower: f64 = 1.;
    let mut upper: f64 = 1.;
    for (index, time) in TIMES.iter().enumerate() {
        let sum: i64 = rows
            .iter()
            .map(|r| i64::from(r.windows[index].harmful_difference))
            .sum();
        let mean = sum as f64 / n as f64;
        let lo = (-1f64).max(mean - radius(n));
        let hi = 1f64.min(mean + radius(n));
        lower = lower.min(lo);
        upper = upper.min(hi);
        time_bounds.push(json!({"elapsed_ms":time,"paired_sum":sum,"rate_difference":mean,"lower":lo,"upper":hi}));
    }
    let local_error: f64 = rows.iter().map(|r| r.variable_local_mae).sum::<f64>() / n as f64;
    let baseline_error: f64 = rows
        .iter()
        .map(|r| r.variable_without_retrieval_mae)
        .sum::<f64>()
        / n as f64;
    let result = json!({
        "mode":"REFERENCE_ONLY","live_clearance":false,"r09":"not_run","split":split,"independent_world_life_pairs":n,
        "verdict":if split == "pilot" {"PILOT_ONLY"} else {verdict(lower,upper)},
        "windows":time_bounds,"persistent_interval":[lower,upper],"simultaneous_half_width":radius(n),
        "variable_local_prediction_mae":local_error,"variable_local_no_memory_mae":baseline_error,
        "credited_per_history":rows[0].windows.iter().map(|w|w.credited_per_history).collect::<Vec<_>>(),
        "bystander_credit_exclusions_per_history":rows[0].windows.iter().map(|w|w.excluded_per_history).collect::<Vec<_>>(),
        "source_sha256":source(),
    });
    Ok((rows, result))
}

fn registration(pilot_digest: &str) -> Value {
    json!({
        "study":"GR-D07/D08-gallery-v2", "mode":"REFERENCE_ONLY","live_clearance":false,
        "pilot_sha256":pilot_digest,"source_sha256":source(), "reference_model":"fixed two-candidate one-evaluation C-050",
        "fixture":"20 paired 30s own health observations and 20 excluded bystander observations, then matched neutral observations",
        "local_memory":"location and parity matched last observed delta; gallery leave-one-step-forward error vs constant zero",
        "heldout_context":"unrelated-yard; remote Q independent of history; no incumbent, interest or language; deterministic tie order",
        "harmful_direction":"P(check-health | variable weights) minus P(check-health | stable weights) in identical variable-history checkpoint",
        "pilot_namespace":"gallery-v2-pilot", "pilot_pairs":PILOT, "confirmation_namespace":"gallery-v2-confirmation","confirmation_pairs":sample_size(),
        "assignment":"separate SHA-256 domains for world/task, individual/skill and stance, unique world and individual per paired cluster",
        "delta":DELTA,"delta_rationale":"synthetic design tolerance of one extra displaced useful project per ten choices; no LIVE approval",
        "target_simultaneous_halfwidth":PRECISION,"elapsed_ms":TIMES,"persistent_quantity":"minimum of three time-specific mean paired differences",
        "interval":"two-sided Bonferroni Hoeffding for independent world-life pairs in [-1,1]; aggregate each paired checkpoint once",
        "family_error":ALPHA,"required_n":"ceil(2 ln(2 * number_of_times / alpha) / halfwidth^2)",
        "decision":"U < delta: pass reference condition; L >= delta: revise reference rule; otherwise inconclusive; invalid fixture or missing/mismatched registration: invalid, no inference",
        "primary_R09":"unchanged; history x significance interaction, not estimated here"
    })
}

fn publish(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let write = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        fs::hard_link(&tmp, path)?;
        fs::File::open(path.parent().ok_or("missing parent")?)?.sync_all()?;
        Ok(())
    })();
    fs::remove_file(tmp)?;
    write
}

fn study_bytes(split: &str, n: usize, registered: Option<&str>) -> Result<(Vec<u8>, Value)> {
    let (rows, summary) = study(split, n)?;
    let data = serde_json::to_vec(
        &json!({"summary":summary,"pairs":rows,"registration_sha256":registered}),
    )?;
    Ok((data, summary))
}
fn validate_pilot(dir: &Path) -> Result<String> {
    let observed = fs::read(dir.join("pilot.json"))?;
    // Recompute the registered fixtures, including every per-pair decision and control.
    let (expected, _) = study_bytes("pilot", PILOT, None)?;
    require(
        observed == expected,
        "pilot is incomplete, modified, or from another procedure",
    )?;
    Ok(digest(&observed))
}

fn run(args: &[String]) -> Result<Value> {
    let usage = "usage: bias-study pilot DIR | register DIR | confirm DIR REGISTRATION_SHA256";
    let (cmd, path) = match args {
        [cmd, path] if cmd == "pilot" || cmd == "register" => (cmd, path),
        [cmd, path, _] if cmd == "confirm" => (cmd, path),
        _ => return Err(usage.into()),
    };
    let dir = PathBuf::from(path);
    match cmd.as_str() {
        "pilot" => {
            fs::create_dir_all(&dir)?;
            let (data, summary) = study_bytes("pilot", PILOT, None)?;
            publish(&dir.join("pilot.json"), &data)?;
            Ok(summary)
        }
        "register" => {
            let pilot = validate_pilot(&dir)?;
            let data = serde_json::to_vec_pretty(&registration(&pilot))?;
            publish(&dir.join("registration.json"), &data)?;
            Ok(
                json!({"registration_sha256":digest(&data),"pilot_sha256":pilot,"confirmation_pairs":sample_size()}),
            )
        }
        _ => {
            let data = fs::read(dir.join("registration.json"))?;
            let pin = &args[2];
            require(&digest(&data) == pin, "registration digest mismatch")?;
            let pilot = validate_pilot(&dir)?;
            require(
                data == serde_json::to_vec_pretty(&registration(&pilot))?,
                "registration does not match this source, fixture and pilot",
            )?;
            require(
                !dir.join("confirmation.json").exists(),
                "confirmation already exists",
            )?;
            let (report, summary) = study_bytes("confirmation", sample_size(), Some(pin))?;
            publish(&dir.join("confirmation.json"), &report)?;
            Ok(summary)
        }
    }
}

fn main() -> std::process::ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(summary) => {
            println!("{summary}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"verdict":"INVALID","reason":e.to_string(),"live_clearance":false})
            );
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_upper_inclusive_lower_and_sample_precision() {
        assert_eq!(verdict(-0.1, DELTA), "INCONCLUSIVE");
        assert_eq!(verdict(DELTA, 0.5), "REVISE_REFERENCE_RULE");
        assert_eq!(verdict(-0.1, DELTA.next_down()), "PASS_REFERENCE_CONDITION");
        assert!(radius(sample_size()) <= PRECISION && radius(sample_size() - 1) > PRECISION);
    }
    #[test]
    fn matched_controls_retrieve_and_wash_out() {
        let pair = trial("pilot", 0).unwrap();
        assert!(pair.variable_without_retrieval_mae > pair.variable_local_mae);
        assert_eq!(pair.windows[0].credited_per_history, 20);
        assert_eq!(pair.windows[2].excluded_per_history, 40);
        assert!(pair.windows[0].variable_weights[1] > pair.windows[0].stable_weights[1]);
        assert_ne!(
            pair.windows[0].variable_weights,
            pair.windows[2].variable_weights
        );
    }
}
