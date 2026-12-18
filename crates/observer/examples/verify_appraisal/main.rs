//! Real Firefox probe for the public observer. No shared reader or renderer.
#[allow(dead_code)]
#[path = "../verify_annotations/browser.rs"]
mod browser;
mod controls;
mod oracle;
mod originals;
mod screen;

use anyhow::{Context, Result, bail, ensure};
use browser::Browser;
use controls::Server;
use originals::{Originals, mkdir, new_file};
use serde_json::{Value as V, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn sha(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)
        .trim_start_matches("sha256:")
        .into()
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

// Reuse the Rust WebDriver protocol and download preferences. Isolate the
// child process's home, profile and transient files under this run's root.
mod fixture {
    use super::*;
    use std::process::Child;
    pub fn executable(name: &str) -> Result<PathBuf> {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|path| path.join(name))
            .find(|file| file.is_file())
            .context("Firefox / geckodriver が必要です")
    }
    pub fn port() -> Result<u16> {
        Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?
            .local_addr()?
            .port())
    }
    pub struct Process(Child);
    impl Process {
        pub fn start(cmd: &mut Command) -> Result<Self> {
            let profiles = PathBuf::from(cmd.get_args().last().context("プロファイル")?);
            let home = profiles.with_file_name("home");
            mkdir(&home)?;
            cmd.args(["--log", "fatal"])
                .env("HOME", &home)
                .env("TMPDIR", &home)
                .env("XDG_CACHE_HOME", home.join(".cache"))
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"));
            Ok(Self(cmd.spawn()?))
        }
    }
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn verify(root: &Path, workspace: &Path, bin: &Path) -> Result<()> {
    let start = now()?;
    let timer = Instant::now();
    let originals = Originals::verify(root, bin, workspace)?;
    let out = root.join("verify");
    mkdir(&out)?;
    let gecko = Command::new(fixture::executable("geckodriver")?)
        .arg("--version")
        .output()?;
    ensure!(gecko.status.success(), "geckodriver の版");
    let driver = String::from_utf8(gecko.stdout)?
        .lines()
        .next()
        .context("geckodriver")?
        .to_owned();
    let mut evidence = json!({"design":"D-T11aa-01","contract":"target-appraisal-observer 1","started_unix_s":start,
        "seed":null,"cost":"unmeasured","qualification":"NOT_QUALIFIED","subjective_experience":"not_determined",
        "mode":"REFERENCE_ONLY","geckodriver":driver,"os":env::consts::OS,"arch":env::consts::ARCH,
        "clock_unit":"ms","headless":true,"appraisal_sha256":originals.pin,"commands":"../manifest.json",
        "interventions":0,"limits":{"prepare_s":600,"verify_s":1200}});
    evidence["rejections"] = controls::mutated(bin, &out, &originals)?;
    new_file(
        &out.join("rejections.json"),
        &serde_json::to_vec_pretty(&evidence["rejections"])?,
    )?;
    println!(
        "AC2,7 negative launches {}",
        evidence["rejections"].as_array().unwrap().len()
    );
    let mut old = None;
    for (id, restart) in [("first", false), ("restart", true)] {
        let dir = out.join(id);
        mkdir(&dir)?;
        let source = dir.join("working.json");
        new_file(&source, originals.source())?;
        let app = Server::start(bin, &source, &originals.pin)?;
        // Never overwrite the prepared files. Move our disposable working
        // file aside, then put unrelated bytes at its former path.
        fs::rename(&source, dir.join("moved.json"))?;
        new_file(&source, b"{}\n")?;
        let http = app.http(old.as_deref())?;
        new_file(&dir.join("http.json"), &serde_json::to_vec_pretty(&http)?)?;
        println!(
            "AC2 {id} HTTP 4xx controls {}",
            http["rejected"].as_array().unwrap().len()
        );
        let downloads = dir.join("downloads");
        let browser = Browser::start_with_downloads(&dir, Some(&downloads))?;
        let version = browser.version.clone();
        let report = screen::inspect(&browser, &app, &dir, &originals, restart)
            .with_context(|| format!("Firefox {id}"))?;
        drop(browser);
        let saved = originals.downloads(&downloads)?;
        ensure!(
            fs::read(dir.join("moved.json"))? == originals.source(),
            "作業用原本の変更"
        );
        old = Some(app.token().to_owned());
        app.stop()?;
        println!("AC6,7 {id} Firefox {version} verified 10 downloads, server stopped");
        evidence[id] = json!({"firefox":version,"http":http,"screen":report,"downloads":saved,
            "after_working_copy_exchange":true,"socket_closed":true});
    }
    originals.finish(root, bin, workspace)?;
    evidence["unchanged_inputs_and_executables"] = json!(true);
    evidence["finished_unix_s"] = json!(now()?);
    evidence["elapsed_ms"] = json!(timer.elapsed().as_millis());
    evidence["evidence_index"] = json!({
        "AC1":["../manifest.json","../appraisal.sha256"],
        "AC2":["rejections.json","first/http.json","restart/http.json"],
        "AC3":["first/actions.jsonl","first/wide-matrix.png","first/narrow-timeline.png"],
        "AC4":["first/actions.jsonl","first/project-pressure.png","first/forecast-result.png","first/narrow-forecast-result.png"],
        "AC5":["first/actions.jsonl","first/wide-late.png","first/narrow-overdue.png"],
        "AC6":["first/actions.jsonl","first/wide-focus.png","first/narrow-focus.png","first/forecast-result.png","first/narrow-forecast-result.png"],
        "AC7":["first/downloads","restart/downloads","restart/actions.jsonl","restart/http.json"],
        "AC8":["report.json","../manifest.json"]
    });
    let bytes = serde_json::to_vec_pretty(&evidence)?;
    new_file(&out.join("report.json"), &bytes)?;
    println!(
        "AC8 report SHA-256 {}　{} ms",
        sha(&bytes),
        timer.elapsed().as_millis()
    );
    Ok(())
}

fn run() -> Result<()> {
    let root =
        PathBuf::from(env::var_os("EMO_APPRAISAL_PROOF_ROOT").context("EMO_APPRAISAL_PROOF_ROOT")?);
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let exe = env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .context("Cargo のビルド先")?;
    originals::location(&root, &workspace, bin)?;
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [command] if command == "prepare" => originals::prepare(&root, bin, &workspace),
        [command] if command == "verify" => verify(&root, &workspace, bin),
        _ => bail!("prepare または verify を指定してください"),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // A raw WebDriver error may contain the private page URL.
            for cause in err.chain() {
                let message = cause.to_string();
                if !message.contains("/desk/")
                    && !message.contains("://")
                    && !message.contains("/home/")
                    && !message.contains("/run/")
                {
                    eprintln!("{message}");
                } else {
                    eprintln!("非公開の接続情報を含むエラーは省略しました");
                }
            }
            ExitCode::FAILURE
        }
    }
}
