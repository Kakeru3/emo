//! End-to-end proof using the three private historical T07w archives.
mod oracle;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Output},
    time::Instant,
};
use trace_export::{Stage, hud_latents, sha};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    source: PathBuf,
    manifest_sha256: String,
}

fn inventory(dir: &Path) -> Result<BTreeMap<PathBuf, String>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        entries.insert(path.clone(), sha(&fs::read(&path)?));
    }
    Ok(entries)
}

fn run(cli: &Path, s: &Source, out: &Path, pin: &str) -> Result<Output> {
    Ok(Command::new(cli)
        .env_remove("EMO_DATABASE_URL")
        .args(["hud-latents", "--source"])
        .arg(&s.source)
        .args(["--manifest-sha256", pin, "--out"])
        .arg(out)
        .output()?)
}
fn success(cli: &Path, s: &Source, out: &Path) -> Result<Value> {
    let result = run(cli, s, out, &s.manifest_sha256)?;
    ensure!(
        result.status.success(),
        "export: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}
fn refuse(cli: &Path, s: &Source, out: &Path, pin: &str, reason: &str) -> Result<()> {
    let result = run(cli, s, out, pin)?;
    ensure!(
        result.status.code() == Some(1) && String::from_utf8_lossy(&result.stderr).contains(reason),
        "missing rejection for {reason}"
    );
    Ok(())
}

fn main() -> Result<()> {
    let inputs = fs::read(env::var("EMO_HUD_TRACE_INPUTS")?)?;
    let cases: BTreeMap<String, Source> = serde_json::from_slice(&inputs)?;
    let open = cases.get("open").context("missing open prefix")?;
    let exe = env::current_exe()?;
    if let Some(out) = env::args_os().nth(1) {
        hud_latents(
            &open.source,
            &open.manifest_sha256,
            Path::new(&out),
            |stage| {
                if stage == Stage::AfterPart {
                    process::exit(73)
                }
            },
        )?;
        bail!("did not stop before publication");
    }
    let cli = exe
        .parent()
        .and_then(Path::parent)
        .context("expected Cargo examples directory")?
        .join("trace-export");
    let duck = PathBuf::from(env::var("EMO_DUCKDB")?);
    let root = tempfile::Builder::new()
        .prefix("hud-proof-")
        .tempdir_in(env::var("EMO_HUD_PROOF_ROOT")?)?
        .keep();
    let before = cases
        .values()
        .map(|s| inventory(&s.source))
        .collect::<Result<Vec<_>>>()?;
    let resumed = root.join("open");
    let status = Command::new(&exe)
        .env_remove("EMO_DATABASE_URL")
        .arg(&resumed)
        .status()?;
    ensure!(
        status.code() == Some(73) && !resumed.join("manifest.json").try_exists()?,
        "failed interruption before publication"
    );
    let part = fs::read(resumed.join("latents.parquet"))?;
    let mut report = json!({"inputs_sha256":sha(&inputs),"interrupted_exit":73});
    for name in ["complete", "open", "incomplete"] {
        let source = cases.get(name).context("missing proof case")?;
        let out = root.join(name);
        let receipt = success(&cli, source, &out)?;
        report[name] = oracle::compare(&duck, source, &out, name, &receipt)?;
    }
    ensure!(
        fs::read(resumed.join("latents.parquet"))? == part,
        "resumed data changed"
    );
    let reference = inventory(&resumed)?;
    let wrong = root.join("bad-pin");
    refuse(
        &cli,
        open,
        &wrong,
        &"0".repeat(64),
        "manifest digest mismatch",
    )?;
    ensure!(!wrong.try_exists()?, "published on bad pin");
    let other = &cases["incomplete"];
    refuse(
        &cli,
        other,
        &resumed,
        &other.manifest_sha256,
        "refusing unlike existing artifact",
    )?;
    success(&cli, open, &resumed)?;
    ensure!(
        inventory(&resumed)? == reference,
        "conflict or identical retry modified output"
    );
    let corrupt = root.join("corrupt");
    fs::create_dir(&corrupt)?;
    fs::copy(
        resumed.join("registration.json"),
        corrupt.join("registration.json"),
    )?;
    let mut damaged = part;
    damaged[0] ^= 1;
    fs::write(corrupt.join("latents.parquet"), damaged)?;
    let original = inventory(&corrupt)?;
    refuse(
        &cli,
        open,
        &corrupt,
        &open.manifest_sha256,
        "refusing unlike existing artifact",
    )?;
    ensure!(
        inventory(&corrupt)? == original,
        "corrupt destination modified"
    );
    for (s, previous) in cases.values().zip(before) {
        ensure!(inventory(&s.source)? == previous, "source changed");
    }
    report["verified"] = json!([
        "all_original_files_unchanged",
        "resume_after_data",
        "identical_retry",
        "bad_pin_rejected",
        "different_source_rejected",
        "corrupt_part_rejected"
    ]);
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", json!({"evidence":root,"report":report}));
    Ok(())
}
