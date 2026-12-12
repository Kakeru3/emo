//! End-to-end check against three separately pinned archives and T06h views.
//! Only a disposable copy is modified. No production reader in the oracle.
#[allow(dead_code)]
#[path = "../verify_annotations/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "../verify_annotations/fixture.rs"]
mod fixture;
mod oracle;
mod screen;
use anyhow::{Context, Result, bail, ensure};
use browser::Browser;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    source: PathBuf,
    manifest_sha256: String,
}
fn sha(raw: &[u8]) -> String {
    emo_contracts::sha256(raw)
        .trim_start_matches("sha256:")
        .into()
}
fn pinned(path: &Path, pin: &str) -> Result<Value> {
    let bytes = fs::read(path)?;
    ensure!(sha(&bytes) == pin, "receipt mismatch");
    Ok(serde_json::from_slice(&bytes)?)
}
fn inventory(path: &Path) -> Result<BTreeMap<String, String>> {
    fs::read_dir(path)?
        .map(|f| {
            let f = f?;
            ensure!(f.file_type()?.is_file());
            Ok((
                f.file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid filename"))?,
                sha(&fs::read(f.path())?),
            ))
        })
        .collect()
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(bin: &Path, source: &Path, pin: &str) -> Result<(Server, String)> {
    let mut proc = Server(
        Command::new(bin)
            .arg("--source")
            .arg(source)
            .args(["--manifest-sha256", pin, "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut line = String::new();
    BufReader::new(proc.0.stdout.take().context("viewer pipe")?).read_line(&mut line)?;
    let url = line.trim().to_owned();
    ensure!(
        url.starts_with("http://127.0.0.1:") && url.contains("/desk/"),
        "viewer failed to start"
    );
    Ok((proc, url))
}
fn reject(reader: &Path, source: &Path, pin: &str, reason: &str) -> Result<()> {
    let output = Command::new(reader)
        .args(["hud-history", "--source"])
        .arg(source)
        .args(["--manifest-sha256", pin])
        .output()?;
    ensure!(
        output.status.code() == Some(1)
            && output.stdout.is_empty()
            && String::from_utf8_lossy(&output.stderr).contains(reason),
        "expected atomic rejection for {reason}"
    );
    Ok(())
}
fn invalid_requests(url: &str) -> Result<()> {
    let http = browser::client();
    for q in [
        "?d=0&rev=1",
        "?d=0&rev=622",
        "?d=2048&rev=2",
        "?d=1&rev=2&d=0",
        "?d=511&rev=12&at=2",
        "?source=other",
        "?command=unknown",
        "history.json?source=other",
        "other",
    ] {
        ensure!(
            http.get(format!("{url}{q}"))
                .call()?
                .status()
                .is_client_error()
        );
    }
    ensure!(http.post(url).send_empty()?.status().is_client_error());
    let r = http.get(url).call()?;
    ensure!(
        r.status().is_success()
            && r.headers()["cache-control"] == "no-store"
            && r.headers()["referrer-policy"] == "no-referrer"
            && r.headers()["content-security-policy"]
                .to_str()?
                .contains("default-src 'none'")
    );
    Ok(())
}
fn verify_case(
    bin: &Path,
    out: &Path,
    case: &str,
    source: &Source,
    views: &Path,
    pin: &str,
    other: &Source,
) -> Result<Value> {
    fs::create_dir(out)?;
    let view = views.join(case);
    let original = inventory(&source.source)?;
    let derivative = inventory(&view)?;
    let manifest = pinned(
        &source.source.join("manifest.json"),
        &source.manifest_sha256,
    )?;
    let index = pinned(&view.join("manifest.json"), pin)?;
    let dir = out.join("copy");
    fs::create_dir(&dir)?;
    for name in original.keys() {
        fs::copy(source.source.join(name), dir.join(name))?;
    }
    let reader = bin.join("trace-export");
    let viewer = bin.join("emo-hud-observer");
    fixture::checked(
        Command::new(&reader)
            .args(["verify", "--out"])
            .arg(&dir)
            .args(["--manifest-sha256", &source.manifest_sha256]),
    )?;
    let (server, url) = start(&viewer, &dir, &source.manifest_sha256)?;
    invalid_requests(&url)?;
    let downloads = out.join("downloads");
    let browser = Browser::start_with_downloads(out, Some(&downloads))?;
    browser.resize(1480, 1480)?;
    browser.go(&url)?;
    let before = browser.text("#bits")?;
    let last = manifest["parts"]
        .as_array()
        .and_then(|p| p.last())
        .context("last part")?;
    fs::write(dir.join(last["name"].as_str().context("name")?), b"damaged")?;
    reject(
        &reader,
        &dir,
        &source.manifest_sha256,
        "chunk bytes mismatch",
    )?;
    fs::copy(
        other.source.join("registration.json"),
        dir.join("registration.json"),
    )?;
    reject(
        &reader,
        &dir,
        &source.manifest_sha256,
        "registration mismatch",
    )?;
    reject(
        &reader,
        &dir,
        &other.manifest_sha256,
        "manifest digest mismatch",
    )?;
    browser.action("refresh")?;
    ensure!(
        browser.text("#bits")? == before,
        "view changed after source replacement"
    );
    let bytes = browser.download(&downloads)?;
    let doc: Value = serde_json::from_slice(&bytes)?;
    let mut report = oracle::compare(case, &source.source, &manifest, &view, &index, &doc)?;
    report["view_sha256"] = pin.into();
    report["source_manifest_sha256"] = source.manifest_sha256.clone().into();
    report["download_sha256"] = sha(&bytes).into();
    report["firefox"] = browser.version.clone().into();
    report["screens"] = screen::check(&browser, out, case, &doc)?;
    drop(server);
    if case == "complete" {
        let (_process, new_url) = start(&viewer, &source.source, &source.manifest_sha256)?;
        let old = url.split_once("/desk/").unwrap().1;
        let prefix = new_url.split_once("/desk/").unwrap().0;
        ensure!(
            browser::client()
                .get(format!("{prefix}/desk/{old}"))
                .call()?
                .status()
                .as_u16()
                == 404
        );
        browser.go(&new_url)?;
        browser.choose(1536, 602)?;
        screen::selected(&browser, &doc, 1536, 601)?;
        browser.screenshot(&out.join("reopened.png"))?;
        report["separate_process"] = true.into();
    }
    ensure!(
        original == inventory(&source.source)? && derivative == inventory(&view)?,
        "originals changed"
    );
    report["controls"] = json!([
        "bad_pin",
        "corrupt_last_part",
        "mixed_registration",
        "invalid_urls",
        "immutable_after_replacement",
        "unchanged_source_and_view"
    ]);
    Ok(report)
}

fn main() -> Result<()> {
    let input_pin = env::var("EMO_HUD_TRACE_INPUTS_SHA256")?;
    let sources: BTreeMap<String, Source> = serde_json::from_value(pinned(
        Path::new(&env::var("EMO_HUD_TRACE_INPUTS")?),
        &input_pin,
    )?)?;
    let views = PathBuf::from(env::var("EMO_HUD_HISTORY_VIEWS")?);
    let pins = env::var("EMO_HUD_HISTORY_VIEWS_SHA256")?;
    let pins: Vec<_> = pins.split(',').collect();
    ensure!(pins.len() == 3 && sources.len() == 3);
    let root = PathBuf::from(env::var("EMO_HUD_HISTORY_PROOF_ROOT")?);
    ensure!(
        root.is_absolute() && fs::read_dir(&root)?.next().is_none(),
        "need new empty private proof directory"
    );
    let exe = env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .context("Cargo examples directory")?;
    let mut report = json!({"inputs_sha256":input_pin,"example_sha256":sha(&fs::read(&exe)?),
        "geckodriver":fixture::checked(Command::new("geckodriver").arg("--version"))?,
        "duckdb":fixture::checked(Command::new(env::var("EMO_DUCKDB")?).arg("--version"))?});
    for name in ["trace-export", "emo-hud-observer", "emo-latent-observer"] {
        let help = fixture::checked(Command::new(bin.join(name)).arg("--help"))?;
        ensure!(help.contains("Usage:"));
        report[name] = sha(&fs::read(bin.join(name))?).into();
    }
    for cmd in ["verify", "export", "hud-latents", "hud-history"] {
        ensure!(
            fixture::checked(Command::new(bin.join("trace-export")).args([cmd, "--help"]))?
                .contains("Usage:")
        );
    }
    let mut total = 0;
    for (case, pin) in ["complete", "open", "incomplete"].into_iter().zip(pins) {
        eprintln!("Firefox: {case}");
        let source = sources.get(case).context("missing archive")?;
        let other = if case == "open" { "incomplete" } else { "open" };
        let entry = verify_case(
            bin,
            &root.join(case),
            case,
            source,
            &views,
            pin,
            &sources[other],
        )
        .with_context(|| format!("verification failed: {case}"))?;
        total += entry["matched_latent_bits"]
            .as_u64()
            .context("coordinates")?;
        report[case] = entry;
    }
    ensure!(total == 3_016_704);
    report["matched_latent_bits"] = total.into();
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("Firefox: matched {total} latent coordinates in 3 actual downloads");
    Ok(())
}
