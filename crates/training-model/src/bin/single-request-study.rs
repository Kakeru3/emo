use emo_training_model::single_request as study;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn child(program: &Path, args: &[&Path], out: &Path) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let output = Command::new("timeout")
        .args(["7200", "prlimit", "--as=12884901888", "--cpu=7200", "--"])
        .arg(program)
        .args(args)
        .env("RAYON_NUM_THREADS", "1")
        .output()
        .map_err(|e| e.to_string())?;
    fs::write(out.with_extension("stderr"), &output.stderr).map_err(|e| e.to_string())?;
    fs::write(out.with_extension("stdout"), &output.stdout).map_err(|e| e.to_string())?;
    let status = json!({"program":program,"args":args,"exit":output.status.code(),"elapsed_seconds":started.elapsed().as_secs_f64()});
    fs::write(
        out.with_extension("command.json"),
        serde_json::to_vec_pretty(&status).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "command failed, see {}",
            out.with_extension("stderr").display()
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}
fn link_checkpoint(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir(dst).map_err(|e| e.to_string())?;
    for ent in fs::read_dir(src).map_err(|e| e.to_string())? {
        let ent = ent.map_err(|e| e.to_string())?;
        fs::hard_link(ent.path(), dst.join(ent.file_name())).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Only the fitting process supplies these receipts. In particular, the checkpoint
// directory by itself cannot tell whether the two optimizers have been swapped.
fn receipts<'a, const N: usize>(
    fit: &'a Value,
    run: &Path,
    boundaries: [usize; N],
) -> Result<[&'a Path; N], String> {
    let records = fit["published"]
        .as_array()
        .ok_or("missing training receipts")?;
    if records.is_empty()
        || records.len() != N
        || fit["last_manifest_sha256"] != records[N - 1]["manifest_sha256"]
    {
        return Err("incomplete training receipts".into());
    }
    let mut hashes = [Path::new(""); N];
    for (i, n) in boundaries.into_iter().enumerate() {
        let hash = records[i]["manifest_sha256"]
            .as_str()
            .ok_or("missing training digest")?;
        let bytes =
            fs::read(run.join(format!("after-{n:02}/manifest.json"))).map_err(|e| e.to_string())?;
        if records[i]["completed"] != n || cycle_encoder::sha(&bytes) != hash {
            return Err(format!("wrong manifest at {n}"));
        }
        hashes[i] = Path::new(hash);
    }
    Ok(hashes)
}

fn gate() -> Result<Value, String> {
    let state = PathBuf::from(env::var_os("HOME").ok_or("HOME required for default archive")?)
        .join(".local/state/emo-development");
    let archive = env::var_os("EMO_SINGLE_REQUEST_ARCHIVE")
        .map(PathBuf::from)
        .unwrap_or_else(|| state.join("training-campaign-draft/campaign"));
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let eval = study::evaluator_path()?;
    if !eval.is_file() && env::var_os("EMO_SINGLE_REQUEST_EVALUATOR").is_none() {
        let status = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "emo-training-model",
                "--bin",
                "single-request-evaluate",
            ])
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("evaluation build failed".into());
        }
    }
    if !eval.is_file() {
        return Err(format!("missing evaluation executable {}", eval.display()));
    }
    let run = if let Some(dir) = env::var_os("EMO_SINGLE_REQUEST_RUN") {
        let p = PathBuf::from(dir);
        fs::create_dir(&p).map_err(|e| e.to_string())?;
        p
    } else {
        tempfile::Builder::new()
            .prefix("single-request-results.")
            .tempdir_in(&state)
            .map_err(|e| e.to_string())?
            .keep()
    };
    eprintln!("single request gate artifacts at {}", run.display());
    let cmd = |s: &'static str| Path::new(s);
    child(&exe, &[cmd("prefix"), &archive], &run.join("prefix"))?;
    let registered = child(
        &exe,
        &[cmd("register"), &archive, &run],
        &run.join("register"),
    )?;
    let registration = registered["registration_sha256"]
        .as_str()
        .ok_or("missing registration digest")?;
    let warm = child(
        &exe,
        &[
            cmd("train"),
            &archive,
            &run,
            cmd("2"),
            Path::new(registration),
        ],
        &run.join("fit-2"),
    )?;
    let [one, two] = receipts(&warm, &run, [1, 2])?;
    let cold = run.join("cold");
    fs::create_dir(&cold).map_err(|e| e.to_string())?;
    for name in ["registration", "after-01"] {
        link_checkpoint(&run.join(name), &cold.join(name))?;
    }
    let resume = child(
        &exe,
        &[cmd("train"), &archive, &cold, cmd("2"), one],
        &run.join("resume-2"),
    )?;
    let [restored] = receipts(&resume, &cold, [2])?;
    child(
        &exe,
        &[cmd("compare"), &archive, &run, &cold, two, restored],
        &run.join("comparison"),
    )?;
    let fit = child(
        &exe,
        &[cmd("train"), &archive, &run, cmd("32"), two],
        &run.join("fit-32"),
    )?;
    let [_, final_hash] = receipts(&fit, &run, [16, 32])?;
    let labels = child(
        &exe,
        &[cmd("counts"), &archive, &run, final_hash],
        &run.join("supported-labels"),
    )?;
    let seal = child(
        &exe,
        &[cmd("seal"), &archive, &run, final_hash],
        &run.join("seal"),
    )?;
    let hash = seal["seal_sha256"].as_str().ok_or("missing model seal")?;
    let bytes = fs::read(run.join("registration/registration.json")).map_err(|e| e.to_string())?;
    let sources: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if cycle_encoder::sha(&bytes) != registration
        || sources["registered_evaluator_sha256"]
            != cycle_encoder::sha(&fs::read(&eval).map_err(|e| e.to_string())?)
    {
        return Err("registered evaluator changed before assessment".into());
    }
    let result = child(
        &eval,
        &[
            cmd("gate"),
            &archive,
            &run,
            Path::new(hash),
            &run.join("evaluation"),
        ],
        &run.join("assessment"),
    )?;
    Ok(
        json!({"registration_sha256":registration,"warm":warm,"cold":resume,"training":fit,"seal_sha256":hash,"support":labels,"evaluation":result,"qualification":"NOT_QUALIFIED","live_authority":false,"test_access":false,"run":run}),
    )
}
fn execute(args: &[String]) -> Result<Value, String> {
    if env::var("RAYON_NUM_THREADS").as_deref() != Ok("1") {
        return Err("set RAYON_NUM_THREADS=1 for the registered CPU study".into());
    }
    match args {
        [op] if op == "gate" => gate(),
        [op, archive] if op == "prefix" => study::prefix_equivalence(Path::new(archive)),
        [op, archive, run] if op == "register" => {
            study::register(Path::new(archive), Path::new(run)).map(|s| json!({"registration_sha256":s}))
        }
        [op, archive, run, until, tip] if op == "train" => {
            let until=until.parse().map_err(|_| "expected registered boundary")?;
            study::train(Path::new(archive), Path::new(run), until, tip)
        }
        [op, archive, run, cold, warm_tip, cold_tip] if op == "compare" => {
            study::cold_comparison(Path::new(archive), Path::new(run), Path::new(cold), warm_tip, cold_tip)
        }
        [op, archive, run, tip] if op == "counts" => study::verify_counts(Path::new(archive), Path::new(run), tip),
        [op, archive, run, expected] if op == "seal" => {
            study::seal(Path::new(archive),Path::new(run),expected).map(|s| json!({"seal_sha256":s}))
        }
        _ => Err("expected gate | prefix ARCHIVE | register ARCHIVE RUN | train ARCHIVE RUN END PRIOR_SHA | compare ARCHIVE RUN COLD WARM_SHA COLD_SHA | counts ARCHIVE RUN TIP_SHA | seal ARCHIVE RUN FINAL_SHA".into()),
    }
}
fn main() {
    match execute(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

#[test]
fn every_produced_boundary_is_required_in_order_including_intermediate_files() {
    let run = tempfile::tempdir().unwrap();
    let mut entries = Vec::new();
    for n in [16, 32] {
        let dir = run.path().join(format!("after-{n}"));
        fs::create_dir(&dir).unwrap();
        let bytes = n.to_string();
        fs::write(dir.join("manifest.json"), &bytes).unwrap();
        entries
            .push(json!({"completed":n, "manifest_sha256":cycle_encoder::sha(bytes.as_bytes())}));
    }
    let receipt = json!({"published":entries,"last_manifest_sha256":entries[1]["manifest_sha256"]});
    assert!(receipts(&receipt, run.path(), [16, 32]).is_ok());
    assert!(receipts(&receipt, run.path(), [32, 16]).is_err());
    assert!(receipts(&receipt, run.path(), [32]).is_err());
    fs::write(run.path().join("after-16/manifest.json"), b"changed").unwrap();
    assert!(receipts(&receipt, run.path(), [16, 32]).is_err());
}
