use emo_interests::{Scenario, replay};
use std::{env, fs, process::ExitCode};

fn run() -> Result<(), String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let [command, path] = args.as_slice() else {
        return Err("usage: emo-interests replay|compare SCENARIO.json".into());
    };
    if !matches!(command.as_str(), "replay" | "compare") {
        return Err("expected replay or compare".into());
    }
    let scenario: Scenario = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let report = replay(&scenario)?;
    let json = if command == "compare" {
        serde_json::json!({
            "format": report.format, "profile": report.profile, "config": report.config,
            "agent": report.agent, "branch": report.branch, "empirical_status":report.empirical_status,
            "reviews": report.frames.iter().filter_map(|f| f.review.as_ref()).collect::<Vec<_>>()
        })
    } else {
        serde_json::to_value(report).map_err(|e| e.to_string())?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
