//! Record the backend's actual invocation before replacing this process with
//! the pinned decoder. Nothing reads, writes or proxies decoder stdout here.
use crate::{Result, cluster::Cluster};
use emo_contracts::{Contracts, sha256};
use language_worker::{MODEL_ID, MODEL_SHA256, OUTPUT, RESULT};
use serde_json::{Value, json};
use std::{env, fs, io::Write, os::unix::process::CommandExt, path::Path, process::Command};

const EXE_SHA: &str = "sha256:b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0";
const TRACE: &str = "record-c08-input";

pub fn forward() -> Result<()> {
    let exe = env::current_exe()?;
    if exe.file_name().is_none_or(|n| n != TRACE) {
        return Ok(());
    }
    let root = exe.parent().ok_or("missing trace path")?;
    // A second launch, including a retry which later discards the result,
    // is observable even when the backend reports failure.
    let mut file = fs::File::create_new(root.join("calls").join(std::process::id().to_string()))?;
    let decoder = fs::read_to_string(root.join("decoder"))?;
    assert_eq!(sha256(&fs::read(&decoder)?), EXE_SHA);
    let args: Vec<String> = env::args().skip(1).collect();
    let home = env::current_dir()?;
    assert_eq!(env::vars_os().count(), 2);
    assert_eq!(env::var("LC_ALL")?, "C");
    assert_eq!(Path::new(&env::var("HOME")?), home);
    let flags = [
        "--offline",
        "--no-display-prompt",
        "--no-conversation",
        "--no-warmup",
        "--no-context-shift",
        "-t",
        "2",
        "-ngl",
        "0",
        "-c",
        "8192",
        "-n",
        "64",
        "--temp",
        "0",
        "--seed",
        "42",
        "-m",
    ];
    assert_eq!(args.len(), flags.len() + 3);
    assert_eq!(args[..flags.len()], flags);
    let actual = &args[flags.len()];
    let (prefix, fd) = actual.rsplit_once('/').ok_or("missing model fd")?;
    let stat = fs::read_to_string("/proc/self/status")?;
    let ppid = stat
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .ok_or("missing parent")?
        .trim();
    assert_eq!(prefix, format!("/proc/{ppid}/fd"));
    fd.parse::<u32>()?;
    assert_eq!(fs::metadata(actual)?.len(), 491400032);
    // Keep the independent debug-build hash off the 8 s inference clock.
    // The worker already verifies the descriptor before invoking us.
    assert_eq!(fs::copy(actual, root.join("actual.gguf"))?, 491400032);
    assert_eq!(args[flags.len() + 1], "-f");
    let path = Path::new(&args[flags.len() + 2]);
    assert_eq!(path, home.join("prompt"));
    let prompt = fs::read(path)?;
    let record = json!({"argv":args,"env":["HOME=private_cwd","LC_ALL=C"],"decoder_sha256":EXE_SHA,
        "byte_length":prompt.len(),"sha256":sha256(&prompt),"prompt":std::str::from_utf8(&prompt)?});
    file.write_all(&serde_json::to_vec(&record)?)?;
    drop(file);
    Err(Command::new(decoder).args(args).exec().into())
}

pub fn install(pg: &Cluster) -> Result<()> {
    let decoder = fs::canonicalize(env::var("EMO_LLAMA_COMPLETION")?)?;
    assert_eq!(
        sha256(&fs::read(&decoder)?),
        EXE_SHA,
        "unregistered decoder"
    );
    fs::copy(env::current_exe()?, pg.path().join(TRACE))?;
    fs::write(
        pg.path().join("decoder"),
        decoder.as_os_str().as_encoded_bytes(),
    )?;
    fs::create_dir(pg.path().join("calls"))?;
    Ok(())
}
pub fn report(pg: &Cluster) -> Result<Value> {
    let tracer = pg.path().join(TRACE);
    let model = fs::canonicalize(env::var("EMO_VERBAL_MODEL")?)?;
    pg.episode(
        "publisher",
        &[
            "report",
            "5",
            "--llama-completion",
            tracer.to_str().ok_or("bad tracer path")?,
            "--model",
            model.to_str().ok_or("bad model path")?,
        ],
    )
}
pub fn calls(pg: &Cluster) -> Result<Vec<Value>> {
    fs::read_dir(pg.path().join("calls"))?
        .map(|item| Ok(serde_json::from_slice(&fs::read(item?.path())?)?))
        .collect()
}
pub fn verify(pg: &Cluster, c: &Contracts, archive: &Value, material: &Value) -> Result<Value> {
    assert_eq!(archive["actual_material"], *material);
    let worker = &archive["worker"];
    let result = c.validate_record(RESULT, &serde_json::to_vec(&worker["worker_result"])?)?;
    assert_eq!(result["status"], "proposed", "inference failed: {result}");
    let calls = calls(pg)?;
    let [call] = calls.as_slice() else {
        return Err("need exactly one decoder invocation".into());
    };
    let expected = material["prompt"]
        .as_str()
        .ok_or("missing prompt")?
        .as_bytes();
    assert_eq!(
        call["prompt"].as_str().ok_or("missing -f")?.as_bytes(),
        expected
    );
    assert_eq!(call["byte_length"], expected.len());
    assert_eq!(call["sha256"], sha256(expected));
    let model_digest = sha256(&fs::read(pg.path().join("actual.gguf"))?);
    assert_eq!(model_digest, MODEL_SHA256);
    fs::remove_file(pg.path().join("actual.gguf"))?;
    assert_eq!(call["decoder_sha256"], EXE_SHA);
    let elapsed = result["elapsed_ms"]
        .as_u64()
        .ok_or("missing elapsed time")?;
    assert!((1..=8000).contains(&elapsed));
    for key in ["task_sha256", "view_sha256", "intent_sha256"] {
        assert_eq!(worker["lineage"][key], material["control"][key]);
    }
    let view = &material["view"];
    for key in [
        "source_workspace_id",
        "source_self_model_id",
        "verbal_report_view_id",
    ] {
        assert_eq!(worker["lineage"][key], view[key]);
    }
    assert_eq!(
        worker["lineage"]["allowed_memory_ids"],
        view["selected_memory_evidence_ids"]
    );
    assert_eq!(worker["lineage"]["model_sha256"], MODEL_SHA256);
    let raw = worker["candidate_utf8_json"]
        .as_str()
        .ok_or("missing candidate bytes")?
        .as_bytes();
    let candidate = c.validate_record(OUTPUT, raw)?;
    assert_eq!(candidate, worker["candidate"]);
    assert_eq!(result["outputs"].as_array().ok_or("no output")?.len(), 1);
    assert_eq!(result["outputs"][0]["digest"], sha256(raw));
    assert_eq!(result["outputs"][0]["byte_length"], raw.len());
    assert_eq!(result["outputs"][0]["artifact_id"], candidate["payload_id"]);
    for output in [&candidate, &result] {
        for key in ["task_id", "attempt_id", "identity", "read_set"] {
            assert_eq!(output[key], material["task"][key]);
        }
        assert_eq!(output["based_on"], view["source_state"]);
        assert_eq!(output["model_artifact_id"], MODEL_ID);
    }
    assert_eq!(candidate["model_digest"], MODEL_SHA256);
    assert_eq!(
        candidate["communication_intent_id"],
        material["intent"]["communication_intent_id"]
    );
    assert_eq!(candidate["span_unit"], "unicode_code_point");
    assert_eq!(candidate["new_external_evidence_credit"], false);
    assert_eq!(candidate["direct_dispatch_allowed"], false);
    assert_eq!(candidate["direct_state_write_authority"], false);
    let [span] = candidate["claim_spans"]
        .as_array()
        .ok_or("missing claim spans")?
        .as_slice()
    else {
        return Err(format!("no unique verbatim claim in {}", candidate["text"]).into());
    };
    let text = candidate["text"]
        .as_str()
        .ok_or("missing text")?
        .chars()
        .collect::<Vec<_>>();
    let start = usize::try_from(span["start"].as_u64().ok_or("missing start")?)?;
    let end = usize::try_from(span["end"].as_u64().ok_or("missing end")?)?;
    let selected = text
        .get(start..end)
        .ok_or("invalid span")?
        .iter()
        .collect::<String>();
    let claim = &material["intent"]["selected_claims"][0];
    assert_eq!(span["claim_kind"], "self_estimate");
    assert_eq!(span["communication_claim_id"], claim["claim_id"]);
    assert_eq!(
        span["grounded_evidence_event_ids"],
        claim["evidence_event_ids"]
    );
    assert_eq!(claim["content"], selected);
    assert_eq!(archive["selected_span"], selected);
    assert_eq!(archive["offered"], true);
    assert_eq!(archive["source_episode"], material["source_episode"]);
    assert_eq!(archive["id"], material["id"]);
    Ok(
        json!({"invocation":call,"model_sha256":model_digest,"elapsed_ms":elapsed,"candidate_ref":result["outputs"][0],
        "candidate_utf8_json":worker["candidate_utf8_json"],"selected":selected,"span":span}),
    )
}
