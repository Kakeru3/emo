//! Executable evidence for the registered stream and the independent action interface.
use crate::score;
use cycle_encoder::{source::CycleStream, verify};
use emo_training_data::{Kind, ObservedWorld, Spec, Stream};
use emo_training_model::{action_index, campaign};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

type Result<T> = std::result::Result<T, String>;

pub fn identity() -> Result<Value> {
    campaign::Plan::registered()?;
    Ok(
        json!({"format":"emo.c040.campaign-execution.v1","qualification":"NOT_QUALIFIED",
        "registration_sha256":campaign::PLAN_HASH,"engine":campaign::Engine::current()?,
        "action_fork_source_sha256":cycle_encoder::sha(include_bytes!("../../../training-data/src/action_fork.rs")),
        "hud_readout_adapter_sha256":cycle_encoder::sha(include_bytes!("../bounded.rs")),
        "historical_trainer_sha256":"15b67a160eaf07219237b53e113317c3c1a040b3ae22b872f5532caba75cee13",
        "historical_assessment_operator_sha256":"2ab99ca4fbe5a7cb85360800efe4ab758066671759fbb9f059d0f48ac25091cb",
        "historical_six_hour_operator_sha256":"5d34583f0f3d4b80ee8ee33767ff79db816e9a0191e823b27d2780673542fad8"}),
    )
}

pub fn receipt(args: &[String], result: &Value) -> Result<()> {
    let mut evidence = identity()?;
    evidence["operation"] = json!(args[0]);
    evidence["result_sha256"] = json!(cycle_encoder::digest(result));
    let output = match args {
        [cmd, _, out] if cmd == "score" => Some(out),
        [cmd, mode, _, _, out] if cmd == "score-six-hour" => {
            evidence["archive_selection"] = json!(mode);
            Some(out)
        }
        _ => None,
    };
    if let Some(out) = output {
        let dir = Path::new(out);
        let report = fs::read(dir.join("report.json")).map_err(|e| e.to_string())?;
        evidence["report_sha256"] = json!(cycle_encoder::sha(&report));
        let name = format!("execution-{}.json", cycle_encoder::digest(&evidence));
        score::record(dir, &name, &evidence)?;
    }
    eprintln!("{}", evidence);
    Ok(())
}
fn compare_observations(spec: Spec, end: u64) -> Result<Value> {
    let mut registered = Stream::new(spec)?;
    let mut default = ObservedWorld::new(spec)?;
    let mut forced = default.clone();
    let mut sha = Sha256::new();
    let mut actions = [0u64; 6];
    for tick in 1..=end {
        let row = registered.next().ok_or("registered history exhausted")?;
        let unforced = default.advance(None);
        let selected = forced.advance(Some(row.input.action));
        if row.tick != tick
            || unforced.as_ref() != Some(&row.input)
            || selected.as_ref() != Some(&row.input)
        {
            return Err(format!("fork origin differs at {spec:?} tick {tick}"));
        }
        actions[action_index(row.input.action)] += 1;
        sha.update(serde_json::to_vec(&row).map_err(|e| e.to_string())?);
    }
    Ok(
        json!({"spec":spec,"origins":end,"rows_sha256":format!("{:x}",sha.finalize()),"counts_work_cooperate_ask_explore_eat_rest":actions}),
    )
}
pub fn compare(archive: &Path, reference: &Path) -> Result<Value> {
    let (prefix, expected, fit) = score::coverage::original(reference)?;
    let (plan, freeze) = campaign::frozen(archive)?;
    if freeze != expected {
        return Err("comparison requires the exact registered 74-window archive".into());
    }
    let mut train = vec![];
    for (_, (spec, end)) in score::unique_histories(&plan)? {
        train.push(compare_observations(spec, end)?);
    }
    let histories = fit["history_rows"]
        .as_array()
        .ok_or("missing original training rows")?;
    if histories.len() != train.len()
        || train.iter().zip(histories).any(|(actual, saved)| {
            actual["spec"] != saved["spec"]
                || actual["origins"] != saved["origins"]
                || actual["rows_sha256"] != saved["sha256_rows"]
        })
    {
        return Err("a registered training history differs from the frozen comparator rows".into());
    }
    let spec = Spec::standard(Kind::Long, plan.validation_long, plan.validation_seed);
    let h8 = compare_observations(spec, spec.ticks)?;
    let registered_prefix = compare_observations(spec, plan.validation_origins)?;
    if registered_prefix["rows_sha256"] != prefix["row_sha256"] {
        return Err("historical validation rows differ".into());
    }
    let mut snapshots = vec![];
    for sample in CycleStream::campaign_validation_v1(spec)? {
        let (row, source) = sample?;
        if [1, 600, plan.validation_origins, spec.ticks].contains(&row.tick) {
            let checked = verify(source.snapshot())?;
            snapshots.push(json!({"tick":row.tick,"snapshot_sha256":cycle_encoder::digest(checked.snapshot())}));
        }
    }
    if snapshots.len() != 4 {
        return Err("incomplete held-out source".into());
    }
    Ok(
        json!({"execution":identity()?,"archive":freeze,"training_histories":train,"heldout":h8,"prefix":registered_prefix,"restored_origins":snapshots}),
    )
}
