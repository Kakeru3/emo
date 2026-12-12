//! Post-run archival audit. This program does not link the decoder, renderer, or world simulator.
#[path = "support/interrupted.rs"]
mod interrupted;
#[path = "support/negatives.rs"]
mod negatives;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const REGISTRATION: &str = "bb577b78ea10e12652c590f17ef9680bf45c7c7cfecd3cb27f770e75f5d78184";
const ORIGINAL_REGISTRATION: &str =
    "e495b06b103b8275ca3acc5abc798b6e25e577a01a2edabd024912edbee5a3d4";
const ORIGINAL_MANIFEST: &str = "c456a59dd638763c884d9a3b09c8a39eec18595e682c98425eb16977ddb9c45a";
const ORIGINAL_SUMMARY: &str = "db9ec60c501c1a352f6f01e80bebd7055d34a8fd8a0c410bce7c19355dee6c1e";

fn ensure(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(message.to_owned().into())
    }
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn bound(path: &Path, expected: &str) -> Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    ensure(
        hash(&bytes) == expected,
        &format!("digest mismatch at {}", path.display()),
    )?;
    Ok(bytes)
}
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().ok_or("missing array")?)
}
fn string(v: &Value) -> Result<&str> {
    Ok(v.as_str().ok_or("missing string")?)
}

#[derive(Deserialize)]
struct Request {
    id: usize,
    world: u64,
    shared: bool,
    identity: String,
    memory: bool,
    artifact: String,
    artifact_sha256: String,
    reference_selected: usize,
    reference_reads: usize,
    order: [usize; 3],
    queries: Vec<Vec<String>>,
    shown: Vec<String>,
    history_events: usize,
    prompt: String,
    input_sha256: String,
}

fn check_source(r: &Request, source: &Value) -> Result<()> {
    let present = &source["world"]["state"];
    let events = array(&source["world"]["log"])?;
    ensure(
        events.len() == r.history_events
            && source["world_seed"] == r.world
            && source["shared"] == r.shared
            && source["identity"] == r.identity,
        "different frozen history",
    )?;
    let arms = array(&source["decisions"])?;
    let arm = |name: &str| {
        arms.iter()
            .find(|d| d["arm"] == name)
            .ok_or("missing policy")
    };
    let reference = arm("reference")?;
    ensure(
        reference["selected"] == r.reference_selected && reference["order"] == json!(r.order),
        "T choice or order mismatch",
    )?;
    let flatten = |decision: &Value| -> Result<Vec<Vec<String>>> {
        let mut result = vec![];
        for q in array(&decision["queries"])? {
            for role in array(q)? {
                result.push(serde_json::from_value(role["recalled"].clone())?);
            }
        }
        Ok(result)
    };
    let archived = flatten(reference)?;
    ensure(
        archived.iter().map(Vec::len).sum::<usize>() == r.reference_reads,
        "T evidence budget mismatch",
    )?;
    let mut retrieved = vec![];
    for slot in r.order {
        ensure(slot < 3, "invalid candidate slot")?;
        let site = Some(string(&present["sites"][slot])?);
        let peer = if slot == 2 {
            Some(string(&present["peer"])?)
        } else {
            None
        };
        for target in [site, peer] {
            let mut ids = vec![];
            if r.memory {
                for e in events.iter().rev() {
                    let at_site = e["worker_site"].as_str() == target;
                    let via_peer = array(&e["causes"])?.len() == 2 && e["peer"].as_str() == target;
                    if e["verb"] == "inspect_delivery" && (at_site || via_peer) {
                        ids.push(string(&e["id"])?.to_owned());
                        if ids.len() == 3 {
                            break;
                        }
                    }
                }
            }
            retrieved.push(ids);
        }
    }
    ensure(retrieved == r.queries, "generic ordinary retrieval differs")?;
    if r.memory {
        ensure(
            retrieved == flatten(arm("ordinary_memory")?)?,
            "source ordinary retrieval differs",
        )?;
    }
    let ids: BTreeSet<_> = retrieved.iter().flatten().map(String::as_str).collect();
    let shown: Vec<_> = events
        .iter()
        .filter_map(|e| e["id"].as_str())
        .filter(|id| ids.contains(id))
        .collect();
    ensure(shown == r.shown, "duplicate/missing displayed receipt")?;
    ensure(
        r.prompt.matches("you fitted at").count() == shown.len(),
        "prompt evidence count differs",
    )?;
    for term in [
        "signed_prior",
        "resulting_site",
        "prior_evidence",
        "shared",
        "parallel",
        "significance",
        "B0",
        "slot 0",
        "reference_selected",
    ] {
        ensure(!r.prompt.contains(term), "privileged label in prompt")?;
    }
    Ok(())
}

fn perf(log: &str, label: &str) -> Option<u64> {
    log.lines()
        .filter_map(|line| line.split_once("common_perf_print:"))
        .filter_map(|(_, data)| data.trim_start().strip_prefix(label))
        .filter_map(|s| s.trim_start().strip_prefix('='))
        .find_map(|tail| {
            tail.split_once(" ms")?
                .1
                .split_once('/')?
                .1
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}

#[derive(Default)]
struct Totals {
    status: BTreeMap<String, usize>,
    choices: BTreeMap<(u64, bool, String, bool), Option<usize>>,
    reported_tokens: [u64; 3],
}
fn check_decision(dir: &Path, r: &Request, source: &Value, sums: &mut Totals) -> Result<()> {
    let folder = dir.join(format!("row-{:03}", r.id));
    ensure(
        bound(&folder.join("prompt.txt"), &r.input_sha256)? == r.prompt.as_bytes(),
        "prompt differs from input binding",
    )?;
    let intent = fs::read(folder.join("intent.json"))?;
    ensure(
        serde_json::from_slice::<Value>(&intent)?
            == json!({"registration":REGISTRATION,"row":r.id,"source":r.artifact_sha256,"input":r.input_sha256}),
        "intent provenance mismatch",
    )?;
    let decision = fs::read(folder.join("decision.json"))?;
    let record: Value = serde_json::from_slice(&decision)?;
    ensure(record["intent"] == hash(&intent), "unbound terminal record")?;
    let v = &record["decision"];
    let out = bound(&folder.join("decoder.stdout"), string(&v["stdout_sha256"])?)?;
    let err = bound(&folder.join("decoder.stderr"), string(&v["stderr_sha256"])?)?;
    let log = String::from_utf8_lossy(&err);
    let prompt_tokens = perf(&log, "prompt eval time");
    let total_tokens = perf(&log, "total time");
    let decoded = std::str::from_utf8(&out).ok().map(|text| {
        text.trim()
            .strip_suffix("[end of text]")
            .unwrap_or(text.trim())
            .trim()
    });
    let elapsed = v["elapsed_ms"].as_u64().ok_or("missing elapsed time")?;
    let late = elapsed >= 30000;
    ensure(v["timed_out"] == late, "deadline mismatch")?;
    let status = if late {
        "timeout"
    } else if v["exit"] != 0 {
        "decoder_error"
    } else if prompt_tokens.is_none() || total_tokens.is_none() {
        "missing_metrics"
    } else if log.contains("truncating")
        || log.contains("truncated")
        || prompt_tokens.is_some_and(|n| n > 8192 - 64)
    {
        "context_overflow"
    } else if decoded == Some("PASS") {
        "refusal"
    } else if matches!(decoded, Some("A" | "B" | "C")) {
        "legal"
    } else {
        "no_legal_output"
    };
    ensure(v["status"] == status, "raw decoder status differs")?;
    let slot = if status == "legal" {
        let pos = ["A", "B", "C"]
            .iter()
            .position(|x| Some(*x) == decoded)
            .ok_or("invalid choice")?;
        Some(r.order[pos])
    } else {
        None
    };
    ensure(v["slot"] == json!(slot), "incorrect letter-to-slot mapping")?;
    ensure(
        sums.choices
            .insert((r.world, r.shared, r.identity.clone(), r.memory), slot)
            .is_none(),
        "reused observation row",
    )?;
    *sums.status.entry(status.into()).or_default() += 1;
    let receipt = read(&folder.join("outcome.json"))?;
    ensure(
        receipt["decision_sha256"] == hash(&decision),
        "unbound physical receipt",
    )?;
    if let Some(slot) = slot {
        let after = array(&receipt["observed"])?;
        let before = &source["world"]["state"];
        ensure(
            after.len() == 3
                && after[0]["id"] == format!("local-{}", r.history_events)
                && after[2]["worker_site"] == before["sites"][slot]
                && after[2]["delivered_after"]
                    == before["delivered"]
                        .as_u64()
                        .ok_or("missing start inventory")?
                        + 1
                && after[2]["at"] == before["time"].as_u64().ok_or("missing start clock")? + 30000,
            "incorrect selected action consequence",
        )?;
    } else {
        ensure(
            receipt["observed"].is_null(),
            "consequence given without legal output",
        )?;
    }
    ensure(
        v["prompt_tokens"] == json!(prompt_tokens)
            && v["llama_total_tokens"] == json!(total_tokens),
        "raw token counters differ",
    )?;
    if let (Some(p), Some(n)) = (prompt_tokens, total_tokens) {
        sums.reported_tokens[0] += p;
        sums.reported_tokens[1] += n;
        sums.reported_tokens[2] += 1;
    }
    Ok(())
}
fn inputs(source: &Path, report: &Path, pin: &str) -> Result<(Vec<Request>, Value)> {
    ensure(pin == REGISTRATION, "unknown published B0 registration")?;
    let reg: Value = serde_json::from_slice(&bound(&report.join("registration.json"), pin)?)?;
    for (path, field, original) in [
        (
            "registration.json",
            "pilot_registration",
            ORIGINAL_REGISTRATION,
        ),
        (
            "pilot/artifacts.json",
            "pilot_asset_manifest",
            ORIGINAL_MANIFEST,
        ),
        ("pilot/summary.json", "pilot_summary", ORIGINAL_SUMMARY),
    ] {
        ensure(reg[field] == original, "changed original study root")?;
        bound(&source.join(path), original)?;
    }
    let requests: Vec<Request> = serde_json::from_slice(&bound(
        &report.join("requests.json"),
        string(&reg["requests_sha256"])?,
    )?)?;
    let manifest = read(&source.join("pilot/artifacts.json"))?;
    Ok((requests, manifest))
}
fn archive_for(source: &Path, r: &Request, manifest: &Value) -> Result<Value> {
    ensure(
        !r.artifact.contains('/')
            && array(manifest)?
                .iter()
                .any(|a| a["path"] == r.artifact && a["sha256"] == r.artifact_sha256),
        "source not in frozen manifest",
    )?;
    let archive: Value = serde_json::from_slice(&bound(
        &source.join("pilot").join(&r.artifact),
        &r.artifact_sha256,
    )?)?;
    check_source(r, &archive)?;
    Ok(archive)
}

fn audit(source: &Path, report: &Path, pin: &str) -> Result<()> {
    let (requests, manifest) = inputs(source, report, pin)?;
    let mut ids = BTreeSet::new();
    let mut sums = Totals::default();
    let attempt = report.join("attempt");
    for r in requests {
        ensure(ids.insert(r.id), "reused request ID")?;
        let archive = archive_for(source, &r, &manifest)?;
        check_decision(&attempt, &r, &archive, &mut sums)?;
    }
    ensure(ids == BTreeSet::from_iter(0..192), "incomplete manifest")?;
    let summary = read(&attempt.join("summary.json"))?;
    ensure(
        summary["official_R09"] == "NOT_RUN"
            && summary["live_clearance"] == false
            && summary["registration_sha256"] == REGISTRATION,
        "incorrect qualification status",
    )?;
    ensure(
        summary["terminal"] == json!(sums.status),
        "incorrect status totals",
    )?;
    let cost = &summary["cpu_model_cost"];
    ensure(
        json!(sums.reported_tokens)
            == json!([
                cost["prompt_tokens"],
                cost["llama_total_tokens"],
                cost["all_rows_with_token_metrics"]
            ]),
        "incorrect compute totals",
    )?;
    let groups = array(&summary["groups"])?;
    ensure(groups.len() == 4, "wrong number of group estimates")?;
    for group in groups {
        let mut counts = [[0i32; 3]; 2];
        let mut refs = vec![];
        for (i, shared) in [true, false].into_iter().enumerate() {
            let chosen = sums.choices.iter().filter(|((_, h, id, m), _)| {
                *h == shared && group["identity"] == *id && group["memory"] == *m
            });
            for (_, selection) in chosen {
                counts[i][0] += 1;
                counts[i][1] += i32::from(*selection == Some(0));
                counts[i][2] += i32::from(selection.is_none());
            }
            refs.push(if shared {
                "scheduled_slot0_missing_shared"
            } else {
                "scheduled_slot0_missing_parallel"
            });
            ensure(
                counts[i][0] == 24 && group[refs[i]] == json!(counts[i]),
                "incorrect denominator or recurrence count",
            )?;
        }
        let [[_, a, c], [_, b, d]] = counts;
        ensure(
            group["missingness_bounds"]
                == json!([f64::from(a - b - d) / 24., f64::from(a + c - b) / 24.]),
            "incorrect missingness interval",
        )?;
    }
    for control in array(&summary["paired_controls"])? {
        let arm = &control["vs_original_with_memory"];
        let alt = string(&arm[0])?;
        let memory = arm[1].as_bool().ok_or("invalid memory setting")?;
        let (mut paired, mut changed) = (0, 0);
        for ((world, shared, variant, m), a) in &sums.choices {
            if variant == "original"
                && *m
                && let (Some(x), Some(y)) =
                    (a, sums.choices[&(*world, *shared, alt.into(), memory)])
            {
                paired += 1;
                changed += i32::from(*x != y);
            }
        }
        ensure(
            control["scheduled"] == 48
                && control["both_legal"] == paired
                && control["changed_slot"] == changed
                && control["missing_pair"] == 48 - paired,
            "wrong matched control counts",
        )?;
    }
    println!(
        "192 unique model decisions, sources, retrieved receipts, metrics, outcomes and denominators verified."
    );
    Ok(())
}

// The joined producer must recompute its registration under its own lockfile.
// Keep the independent frozen reader above free of producer dependencies.
fn joined(source: &Path, trial: &Path, pin: &str) -> Result<()> {
    ensure(
        pin != REGISTRATION,
        "a trial under the frozen producer registration must use its own acquisition mode",
    )?;
    ensure(
        pin.len() == 64
            && pin
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid joined registration SHA-256",
    )?;
    let status = std::process::Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "run",
            "--locked",
            "--offline",
            "-p",
            env!("CARGO_PKG_NAME"),
            "--bin",
            env!("CARGO_PKG_NAME"),
            "--",
            "verify",
        ])
        .arg(source.canonicalize()?)
        .arg(trial.canonicalize()?)
        .arg(pin)
        .status()?;
    ensure(status.success(), "joined producer verification failed")
}

fn repeat(source: &Path, root: &Path, pin: &str) -> Result<()> {
    interrupted::repeat_registration(root)?;
    let trial = root.join("replication");
    let summary = read(&trial.join("attempt/summary.json"))?;
    ensure(
        read(&root.join("result.json"))? == summary,
        "repeat process receipt differs from saved summary",
    )?;
    ensure(
        read(&trial.join("attempt/clock.json"))?["total_wall_ms"]
            .as_u64()
            .is_some()
            && read(&trial.join("attempt/setup.json"))?["model"]
                == "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db",
        "missing repeat process clock or wrong model",
    )?;
    audit(source, &trial, pin)?;
    println!(
        "Same-source repeat verified under its distinct pre-inference acquisition declaration."
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [mode, pilot, original, evidence, pin] if mode == "interrupted-original" => {
            let report = interrupted::audit(
                Path::new(pilot),
                Path::new(original),
                Path::new(evidence),
                pin,
            )?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        [mode, pilot, evidence, pin] if mode == "same-source-repeat" => {
            repeat(Path::new(pilot), Path::new(evidence), pin)
        }
        [mode, pilot, trial, pin] if mode == "joined" => {
            joined(Path::new(pilot), Path::new(trial), pin)
        }
        [mode, pilot, original, evidence] if mode == "interruption-negatives" => {
            negatives::check(Path::new(pilot), Path::new(original), Path::new(evidence))
        }
        [pilot, output, pin]
            if !matches!(
                pilot.as_str(),
                "joined" | "same-source-repeat" | "interrupted-original" | "interruption-negatives"
            ) =>
        {
            audit(Path::new(pilot), Path::new(output), pin)
        }
        _ => Err(concat!(
            "usage: audit-trial T12F_PILOT FULL_TRIAL PIN | ",
            "interrupted-original T12F_PILOT ORIGINAL_TRIAL REPEAT_EVIDENCE PIN | ",
            "same-source-repeat T12F_PILOT REPEAT_EVIDENCE PIN | ",
            "joined T12F_PILOT JOINED_TRIAL PIN | ",
            "interruption-negatives T12F_PILOT ORIGINAL_TRIAL REPEAT_EVIDENCE",
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_rejects_frozen_producer_before_replay() {
        let absent = Path::new("");
        assert_eq!(
            joined(absent, absent, REGISTRATION)
                .unwrap_err()
                .to_string(),
            "a trial under the frozen producer registration must use its own acquisition mode",
        );
    }

    #[test]
    fn joined_rejects_cli_flags_as_registration_digests() {
        let absent = Path::new("");
        assert_eq!(
            joined(absent, absent, "--help").unwrap_err().to_string(),
            "invalid joined registration SHA-256"
        );
    }

    #[test]
    fn frozen_reader_rejects_other_registrations_before_opening() {
        let absent = Path::new("");
        let error = audit(absent, absent, &"0".repeat(64)).unwrap_err();
        assert_eq!(error.to_string(), "unknown published B0 registration");
    }
}
