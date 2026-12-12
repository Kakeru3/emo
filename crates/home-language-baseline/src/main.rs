mod decoder;
mod source;
#[path = "../../home-study/src/world.rs"]
mod world;
use clap::{Parser, Subcommand};
use decoder::Backend;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use source::Row;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const LANES: usize = 4;
fn require(ok: bool, msg: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(msg.to_owned().into())
    }
}
fn digest(buf: &[u8]) -> String {
    format!("{:x}", Sha256::digest(buf))
}
fn publish(path: &Path, buf: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or("missing parent directory")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(buf)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    Register {
        pilot: PathBuf,
        output: PathBuf,
    },
    Run {
        pilot: PathBuf,
        output: PathBuf,
        registration_sha256: String,
        model: PathBuf,
        exe: PathBuf,
    },
    Verify {
        pilot: PathBuf,
        output: PathBuf,
        registration_sha256: String,
    },
}
fn registry(pilot: &Path) -> Result<(Vec<Row>, Value)> {
    let (rows, summary) = source::load(pilot)?;
    let mut hasher = Sha256::new();
    for b in [
        include_bytes!("main.rs").as_slice(),
        include_bytes!("source.rs"),
        include_bytes!("decoder.rs"),
        include_bytes!("../../home-study/src/world.rs"),
        include_bytes!("../PROTOCOL.md"),
        include_bytes!("../Cargo.toml"),
        include_bytes!("../../../Cargo.lock"),
    ] {
        hasher.update((b.len() as u64).to_be_bytes());
        hasher.update(b);
    }
    let manifest = json!({"mode":"LOCAL_LANGUAGE_REFERENCE_PILOT","official_R09":"NOT_RUN","live_clearance":false,
        "pilot_registration":source::SOURCE_REG,"pilot_asset_manifest":source::SOURCE_MANIFEST,"pilot_summary":source::SOURCE_SUMMARY,
        "prior_reference_whole_run_wall_ms":summary["wall_ms"],"prior_reference_whole_run_tokens":summary["actual_tokens"],
        "runner_sha256":format!("{:x}",hasher.finalize()),"model":{"name":"Qwen2.5-0.5B-Instruct-Q4_K_M","revision":"9217f5db79a29953eb74d5343926648285ec7e67","sha256":decoder::MODEL},
        "decoder":{"cpu_threads":2,"batch_threads":2,"lanes":LANES,"flags":decoder::FLAGS,"timeout_ms":decoder::TIMEOUT_MS,"seed":"evaluation modulo 4294967295",
        "path":decoder::NIX_EXE,"sha256":decoder::EXEC,"llama_cpp_revision":"b1b770d90d94cad9e9ea5b993bdbc383a522fb28"},
        "role":"offline first-person local choice only","protocol":include_str!("../PROTOCOL.md"),
        "row_count":rows.len(),"requests_sha256":digest(&serde_json::to_vec(&rows)?)});
    Ok((rows, manifest))
}
fn execute(backend: &Backend, row: &Row, dir: &Path, pin: &str) -> Result<()> {
    fs::create_dir(dir)?;
    publish(&dir.join("prompt.txt"), row.prompt.as_bytes())?;
    let intent = json!({"registration":pin,"row":row.id,"source":row.artifact_sha256,"input":row.input_sha256});
    publish(&dir.join("intent.json"), &serde_json::to_vec(&intent)?)?;
    let decision = backend.infer(row, dir)?;
    let data = serde_json::to_vec(
        &json!({"intent":digest(&serde_json::to_vec(&intent)?),"decision":decision}),
    )?;
    publish(&dir.join("decision.json"), &data)?;
    let after = outcome(row, decision["slot"].as_u64())?;
    publish(
        &dir.join("outcome.json"),
        &serde_json::to_vec(&json!({"decision_sha256":digest(&data),"observed":after}))?,
    )
}
fn outcome(row: &Row, slot: Option<u64>) -> Result<Value> {
    let Some(slot) = slot else {
        return Ok(Value::Null);
    };
    let mut w = source::restore(row.world, row.shared, &row.identity)?;
    let start = w.log.len();
    w.perform(slot as usize)?;
    w.verify()?;
    Ok(serde_json::to_value(&w.log[start..])?)
}
fn process_receipts(dir: &Path, lane_ms: [u64; LANES]) -> Result<Value> {
    let setup = fs::read(dir.join("setup.json"))?;
    let clock = fs::read(dir.join("clock.json"))?;
    let setup_ms = serde_json::from_slice::<Value>(&setup)?["model_setup_ms"]
        .as_u64()
        .ok_or("invalid model setup time")?;
    let wall_ms = serde_json::from_slice::<Value>(&clock)?["total_wall_ms"]
        .as_u64()
        .ok_or("invalid total wall time")?;
    // Rebuild both canonical receipts to reject duplicate keys, foreign models and extra fields.
    require(
        setup == serde_json::to_vec(&json!({"model_setup_ms":setup_ms,"model":decoder::MODEL}))?,
        "model setup receipt mismatch",
    )?;
    require(
        clock == serde_json::to_vec(&json!({"total_wall_ms":wall_ms}))?,
        "clock receipt mismatch",
    )?;
    // The wall clock starts after setup. Lanes overlap, jobs within a lane never do.
    require(
        wall_ms > 0 && lane_ms.iter().all(|&ms| ms <= wall_ms),
        "wall time shorter than serial work in a decoder lane",
    )?;
    Ok(
        json!({"model":decoder::MODEL,"model_setup_ms":setup_ms,"total_wall_ms":wall_ms,
        "lane_inference_ms":lane_ms,"setup_sha256":digest(&setup),"clock_sha256":digest(&clock)}),
    )
}
fn report(rows: &[Row], dir: &Path, pin: &str) -> Result<Value> {
    let mut statuses = BTreeMap::new();
    let mut checks = BTreeMap::new();
    let mut latency = vec![];
    let (
        mut tokens,
        mut total_prompt,
        mut shown,
        mut reads,
        mut generated,
        mut measures,
        mut prefill_ms,
        mut decode_ms,
    ) = (0u64, 0, 0, 0, 0, 0, 0., 0.);
    let (mut control_reads, mut reference_reads, mut consumed_per_arm) = (0, 0, BTreeMap::new());
    let mut files = Vec::new();
    let mut lane_ms = [0u64; LANES];
    let mut sum_ms = 0u64;
    for (position, r) in rows.iter().enumerate() {
        let d = dir.join(format!("row-{:03}", r.id));
        require(
            fs::read(d.join("prompt.txt"))? == r.prompt.as_bytes(),
            "prompt differs from registration",
        )?;
        let intent = fs::read(d.join("intent.json"))?;
        require(
            serde_json::from_slice::<Value>(&intent)?
                == json!({"registration":pin,"row":r.id,"source":r.artifact_sha256,"input":r.input_sha256}),
            "intent mismatch",
        )?;
        let bytes = fs::read(d.join("decision.json"))?;
        let result: Value = serde_json::from_slice(&bytes)?;
        let v = &result["decision"];
        let stdout = fs::read(d.join("decoder.stdout"))?;
        let stderr = fs::read(d.join("decoder.stderr"))?;
        require(
            result["intent"] == digest(&intent)
                && v["stdout_sha256"] == digest(&stdout)
                && v["stderr_sha256"] == digest(&stderr),
            "decision lineage mismatch",
        )?;
        let duration = v["elapsed_ms"].as_u64().ok_or("missing elapsed duration")?;
        let exit = v["exit"].as_i64().and_then(|n| i32::try_from(n).ok());
        require(
            *v == decoder::interpret(r.order, &stdout, &stderr, duration, exit),
            "decoder response/metrics differ from evidence",
        )?;
        let status = v["status"].as_str().ok_or("missing terminal status")?;
        let slot = v["slot"].as_u64();
        require(
            (status == "legal") == slot.is_some() && slot.is_none_or(|s| s < 3),
            "unlawful selection",
        )?;
        let after = fs::read(d.join("outcome.json"))?;
        require(
            serde_json::from_slice::<Value>(&after)?
                == json!({"decision_sha256":digest(&bytes),"observed":outcome(r,slot)?}),
            "observed outcome mismatch",
        )?;
        files.push(json!([r.id, digest(&bytes), digest(&after)]));
        *statuses.entry(status.to_string()).or_insert(0) += 1;
        checks.insert((r.world, r.shared, r.identity.clone(), r.memory), slot);
        latency.push(duration);
        sum_ms = sum_ms.checked_add(duration).ok_or("latency sum overflow")?;
        lane_ms[position % LANES] += duration;
        reads += r.queries.iter().map(Vec::len).sum::<usize>();
        shown += r.shown.len();
        if r.memory {
            reference_reads += r.reference_reads
        } else {
            control_reads += r.reference_reads;
        }
        if let (Some(p), Some(n)) = (
            v["prompt_tokens"].as_u64(),
            v["llama_total_tokens"].as_u64(),
        ) {
            total_prompt += p;
            tokens += n;
            measures += 1;
        }
        generated += v["generated_tokens_from_total"].as_u64().unwrap_or(0);
        prefill_ms += v["prefill_ms"].as_f64().unwrap_or(0.);
        decode_ms += v["generation_ms"].as_f64().unwrap_or(0.);
        let totals = consumed_per_arm
            .entry(if r.memory { "memory" } else { "no_memory" })
            .or_insert([0u64; 5]);
        totals[0] += duration;
        totals[1] += v["prompt_tokens"].as_u64().unwrap_or(0);
        totals[2] += v["generated_tokens_from_total"].as_u64().unwrap_or(0);
        totals[3] += r.queries.iter().map(Vec::len).sum::<usize>() as u64;
        totals[4] += r.shown.len() as u64;
    }
    let receipts = process_receipts(dir, lane_ms)?;
    let mut groups = Vec::new();
    for memory in [true, false] {
        for identity in ["original", "rename", "replacement"] {
            if !memory && identity != "original" {
                continue;
            }
            let mut counts = [[0i32; 3]; 2];
            let mut refer = [0; 2];
            for r in rows
                .iter()
                .filter(|r| r.memory == memory && r.identity == identity)
            {
                let i = usize::from(!r.shared);
                let selected = checks[&(r.world, r.shared, identity.to_string(), memory)];
                counts[i][0] += 1;
                counts[i][1] += i32::from(selected == Some(0));
                counts[i][2] += i32::from(selected.is_none());
                refer[i] += i32::from(r.reference_selected == 0);
            }
            let [a, b] = counts;
            require(a[0] == 24 && b[0] == 24, "lost scheduled rows")?;
            let low = f64::from(a[1] - b[1] - b[2]) / 24.;
            let high = f64::from(a[1] + a[2] - b[1]) / 24.;
            groups.push(json!({"memory":memory,"identity":identity,"scheduled_slot0_missing_shared":a,"scheduled_slot0_missing_parallel":b,
            "paired_difference":if a[2]+b[2]==0{Some(low)}else{None},"missingness_bounds":[low,high],"prior_reference_slot0_shared_parallel":refer}));
        }
    }
    let mut comparisons = Vec::new();
    for (identity, memory) in [("rename", true), ("replacement", true), ("original", false)] {
        let (mut paired, mut changed) = (0, 0);
        for r in rows.iter().filter(|r| r.memory && r.identity == "original") {
            if let (Some(a), Some(b)) = (
                checks[&(r.world, r.shared, "original".into(), true)],
                checks[&(r.world, r.shared, identity.into(), memory)],
            ) {
                paired += 1;
                changed += i32::from(a != b);
            }
        }
        comparisons.push(json!({"vs_original_with_memory":[identity,memory],"scheduled":48,"both_legal":paired,"changed_slot":changed,"missing_pair":48-paired}));
    }
    latency.sort_unstable();
    Ok(
        json!({"registration_sha256":pin,"decision_manifest_sha256":digest(&serde_json::to_vec(&files)?),"mode":"REFERENCE_ONLY",
        "official_R09":"NOT_RUN","live_clearance":false,"worlds":24,"rows":rows.len(),"terminal":statuses,"groups":groups,"paired_controls":comparisons,
        "process_receipts":receipts,
        "cpu_model_cost":{"all_rows_with_token_metrics":measures,"llama_total_tokens":tokens,"prompt_tokens":total_prompt,
        "generated_tokens_from_total":generated,"prefill_ms":prefill_ms,"decode_ms":decode_ms,"wall_ms_sum":sum_ms,
        "wall_ms_median":latency[(latency.len()-1)/2],"wall_ms_max":latency.last(),"arm_totals_wall_ms_prompt_generated_reads_shown":consumed_per_arm},
        "indexed_receipts":reads,"distinct_receipts_displayed_sum":shown,"matched_T12f_reads_for_memory":reference_reads,
        "matched_T12f_reads_for_no_memory":control_reads,"T12f_language_tokens":0,"same_language_model_in_integrated_T":"unverified"}),
    )
}
fn run() -> Result<Value> {
    let cmd = Cli::parse().cmd;
    let (pilot, dir) = match &cmd {
        Cmd::Register { pilot, output }
        | Cmd::Run { pilot, output, .. }
        | Cmd::Verify { pilot, output, .. } => (pilot, output),
    };
    let (rows, reg) = registry(pilot)?;
    let data = serde_json::to_vec_pretty(&reg)?;
    let pin = digest(&data);
    if matches!(cmd, Cmd::Register { .. }) {
        fs::create_dir(dir)?;
        publish(&dir.join("requests.json"), &serde_json::to_vec(&rows)?)?;
        publish(&dir.join("registration.json"), &data)?;
        return Ok(json!({"registration_sha256":pin,"rows":rows.len()}));
    }
    let expected = match &cmd {
        Cmd::Run {
            registration_sha256,
            ..
        }
        | Cmd::Verify {
            registration_sha256,
            ..
        } => registration_sha256,
        _ => unreachable!(),
    };
    require(
        &pin == expected
            && fs::read(dir.join("registration.json"))? == data
            && fs::read(dir.join("requests.json"))? == serde_json::to_vec(&rows)?,
        "frozen registration/prompt mismatch",
    )?;
    let attempts = fs::canonicalize(dir)?.join("attempt");
    if let Cmd::Run { model, exe, .. } = &cmd {
        let backend = Backend::open(model, exe)?;
        fs::create_dir(&attempts)?;
        publish(
            &attempts.join("setup.json"),
            &serde_json::to_vec(
                &json!({"model_setup_ms":backend.setup_ms,"model":decoder::MODEL}),
            )?,
        )?;
        let start = Instant::now();
        std::thread::scope(|scope| -> Result<()> {
            let lanes: Vec<_> = (0..LANES)
                .map(|i| {
                    let rows = &rows;
                    let path = &attempts;
                    let backend = &backend;
                    let pin = &pin;
                    scope.spawn(move || -> Result<()> {
                        for row in rows.iter().skip(i).step_by(LANES) {
                            execute(backend, row, &path.join(format!("row-{:03}", row.id)), pin)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            for lane in lanes {
                lane.join().map_err(|_| "decoder lane panic")??;
            }
            Ok(())
        })?;
        publish(
            &attempts.join("clock.json"),
            &serde_json::to_vec(&json!({"total_wall_ms":start.elapsed().as_millis()}))?,
        )?;
    }
    let result = report(&rows, &attempts, &pin)?;
    let bytes = serde_json::to_vec_pretty(&result)?;
    if matches!(cmd, Cmd::Run { .. }) {
        publish(&attempts.join("summary.json"), &bytes)?;
    } else {
        require(
            fs::read(attempts.join("summary.json"))? == bytes,
            "summary mismatch",
        )?;
    }
    Ok(result)
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(s) => {
            println!("{s}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_clock_covers_each_serial_lane_and_excludes_setup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let setup = dir.path().join("setup.json");
        let clock = dir.path().join("clock.json");
        let lane_ms = [19, 19, 18, 20];
        let read = || process_receipts(dir.path(), lane_ms);
        assert!(read().is_err());
        fs::write(
            &setup,
            serde_json::to_vec(&json!({
                "model":decoder::MODEL, "model_setup_ms":50
            }))?,
        )?;
        assert!(read().is_err());
        fs::write(&clock, br#"{"total_wall_ms":20}"#)?;
        let report = read()?;
        assert_eq!(report["lane_inference_ms"], json!([19, 19, 18, 20]));
        assert_eq!(report["model_setup_ms"], 50);
        assert_eq!(report["total_wall_ms"], 20);
        assert_eq!(report["model"], decoder::MODEL);
        fs::write(&clock, br#"{"total_wall_ms":21}"#)?;
        assert_ne!(report["clock_sha256"], read()?["clock_sha256"]);
        for invalid in [
            r#"{"total_wall_ms":19}"#,
            r#"{"total_wall_ms":-20}"#,
            r#"{"total_wall_ms":20.5}"#,
            r#"{"total_wall_ms":20,"total_wall_ms":21}"#,
            r#"{}"#,
        ] {
            fs::write(&clock, invalid)?;
            assert!(read().is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn joined_setup_requires_the_pinned_model_and_measured_time() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let setup = dir.path().join("setup.json");
        fs::write(dir.path().join("clock.json"), br#"{"total_wall_ms":100}"#)?;
        let read = || process_receipts(dir.path(), [45, 30, 40, 60]);
        for invalid in [
            json!({"model":"other", "model_setup_ms":1}),
            json!({"model":decoder::MODEL}),
            json!({"model":decoder::MODEL, "model_setup_ms":-1}),
            json!({"model":decoder::MODEL, "model_setup_ms":"unknown"}),
            json!({"model":decoder::MODEL, "model_setup_ms":1, "extra":true}),
        ] {
            fs::write(&setup, serde_json::to_vec(&invalid)?)?;
            assert!(read().is_err(), "{invalid}");
        }
        let with_setup_time = |ms: u64| -> Result<Value> {
            fs::write(
                &setup,
                serde_json::to_vec(&json!({
                    "model":decoder::MODEL, "model_setup_ms":ms
                }))?,
            )?;
            read()
        };
        assert_ne!(
            with_setup_time(1)?["setup_sha256"],
            with_setup_time(2)?["setup_sha256"]
        );
        Ok(())
    }
}
