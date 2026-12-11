//! Physical Firefox proof against the frozen T09n reconfirmation, archive and curriculum.
#[allow(dead_code)]
#[path = "verify_annotations/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "verify_annotations/fixture.rs"]
mod fixture;
#[path = "latent/resident.rs"]
mod resident;

use anyhow::{Result, bail, ensure};
use browser::Browser;
use clap::Parser;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const FIRST: &str = "dc42cfe221fc8dc80a897958f209a93072ea19035b9198224c4ac24e946571eb";
const REPEAT: &str = "2a2d0e9d1d690ba48839c80d428f8093783f5f99dd9da4a3f4e2cbd050519bfd";
const OTHER: &str = "aac54bd926dd952512ddca6d517c800a147d1eeb046670125d3cc95a88cdce47";
const ORACLE: &str = "9077837a30720bef9932fe1ccd6ac5aa337740448deb0eb5055a2364e8c99c5b";
#[derive(Parser)]
struct Args {
    /// Add the accepted T09j full resident artifacts to the same operator desk.
    #[arg(long)]
    resident: Option<PathBuf>,
    first: PathBuf,
    repeat: PathBuf,
    other: PathBuf,
    oracle: PathBuf,
    out: PathBuf,
}
fn digest(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)
        .trim_start_matches("sha256:")
        .into()
}
impl Browser {
    fn capture(&self, path: &Path) -> Result<()> {
        self.cmd(
            "POST",
            "/window/rect",
            Some(json!({"width":1500,"height":1880})),
        )?;
        self.script("window.scrollTo(0,0)", json!([]))?;
        self.screenshot(path)
    }
    fn script(&self, source: &str, args: Value) -> Result<Value> {
        self.cmd(
            "POST",
            "/execute/sync",
            Some(json!({"script":source,"args":args})),
        )
    }
    fn click(&self, css: &str) -> Result<()> {
        let id = self.element(css)?;
        self.cmd("POST", &format!("/element/{id}/click"), Some(json!({})))?;
        Ok(())
    }
    fn settled(&self) -> Result<()> {
        for _ in 0..150 {
            if self
                .text("#pair")
                .is_ok_and(|s| !s.is_empty() && s != "Loading")
            {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        bail!("Firefox did not finish loading the selection")
    }
    fn index(&self, i: usize) -> Result<()> {
        let el = self.element("#index")?;
        self.cmd("POST", &format!("/element/{el}/clear"), Some(json!({})))?;
        self.cmd(
            "POST",
            &format!("/element/{el}/value"),
            Some(json!({"text":i.to_string()})),
        )?;
        self.click("#open")?;
        self.settled()
    }
    fn select(&self, selector: &str, value: &str) -> Result<()> {
        self.click(&format!("{selector} option[value='{value}']"))?;
        self.click("#open")?;
        self.settled()
    }
    fn pair(&self) -> Result<Vec<f32>> {
        self.text("#pair")?
            .split(" / ")
            .map(|v| Ok(v.parse()?))
            .collect()
    }
}
fn working_copy(source: &Path, target: &Path, forward: &Path) -> Result<()> {
    fs::create_dir(target)?;
    for name in ["manifest.json", "model.bpk", "adam.bpk", "stream.json"] {
        fs::hard_link(source.join(name), target.join(name))
            .or_else(|_| fs::copy(source.join(name), target.join(name)).map(|_| ()))?;
    }
    fs::copy(forward, target.join("forward.json"))?;
    Ok(())
}
fn groups(bytes: &[u8]) -> Result<Vec<f32>> {
    let f: emo_training_model::SavedForward = serde_json::from_slice(bytes)?;
    ensure!(f.h.each_ref().map(|v| v.len()) == [512, 1024, 512]);
    Ok(f.h.into_iter().flatten().collect())
}
fn check_download(
    browser: &Browser,
    which: &str,
    dir: &Path,
    pin: &str,
    expected: &[u8],
    oracle: &[f32],
) -> Result<String> {
    let el = browser.element(&format!("#panel-{which} .export"))?;
    let href = browser.cmd("GET", &format!("/element/{el}/attribute/href"), None)?;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let payload = href
        .as_str()
        .and_then(|v| v.strip_prefix("data:application/json;base64,"));
    ensure!(
        payload.is_some() && STANDARD.decode(payload.unwrap())? == expected,
        "download href is not bound to the approved bytes"
    );
    browser.click(&format!("#panel-{which} a.export"))?;
    let path = dir.join(format!("forward-{pin}.json"));
    for _ in 0..100 {
        if fs::read(&path).is_ok_and(|b| b == expected) {
            let bytes = fs::read(path)?;
            let values = groups(&bytes)?;
            ensure!(
                values.len() == 2048
                    && values
                        .iter()
                        .zip(oracle)
                        .all(|(v, o)| v.to_bits() == o.to_bits()),
                "Exported coordinates differ"
            );
            return Ok(digest(&bytes));
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!(
        "Firefox download missing or differs from pinned forward.json: {}",
        path.display()
    )
}
fn assert_empty(browser: &Browser, selector: &str) -> Result<()> {
    let found = browser.cmd(
        "POST",
        "/elements",
        Some(json!({"using":"css selector","value":selector})),
    )?;
    ensure!(found.as_array().is_some_and(Vec::is_empty));
    ensure!(browser.text("#delta")? == "—");
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    fs::create_dir(&args.out)?;
    let oracle_bytes = fs::read(&args.oracle)?;
    ensure!(digest(&oracle_bytes) == ORACLE);
    let oracle: Vec<f32> = serde_json::from_slice(&oracle_bytes)?;
    ensure!(oracle.len() == 2048);
    let first_raw = fs::read(args.first.join("forward.json"))?;
    let other_raw = fs::read(args.other.join("forward.json"))?;
    let other_values = groups(&other_raw)?;
    let mutable = args.out.join("operator-copy");
    working_copy(&args.first, &mutable, &args.first.join("forward.json"))?;
    let mixed = args.out.join("mixed");
    working_copy(&args.first, &mixed, &args.other.join("forward.json"))?;
    let port = fixture::port()?;
    let mut command = Command::new("emo-latent-observer");
    command.args(["--port", &port.to_string()]);
    let absent = args.out.join("absent");
    for (name, pin, path) in [
        ("first", FIRST, &mutable),
        ("repeat", REPEAT, &args.repeat),
        ("other", OTHER, &args.other),
        ("mixed", FIRST, &mixed),
        ("missing", FIRST, &absent),
        ("wrongpin", FIRST, &args.other),
    ] {
        command.args(["--checkpoint", name, pin]).arg(path);
    }
    if let Some(resident) = &args.resident {
        resident::register(&mut command, resident, &args.out.join("resident"))?;
    }
    let _server = fixture::Process::start(
        command
            .stdout(Stdio::from(fs::File::create(args.out.join("server.log"))?))
            .stderr(fs::File::create(args.out.join("server.err"))?),
    )?;
    let origin = format!("http://127.0.0.1:{port}");
    let http = browser::client();
    for _ in 0..1200 {
        if fs::metadata(args.out.join("server.log"))?.len() > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let url = fs::read_to_string(args.out.join("server.log"))?;
    let base = url.trim().trim_end_matches('/');
    ensure!(base.starts_with(&format!("{origin}/desk/")));
    ensure!(http.get(&format!("{origin}/")).call()?.status().as_u16() == 404);
    // Replace our mutable operator copy after retention; every subsequent HTTP
    // read must still expose first_raw. Original research data are read-only.
    fs::write(mutable.join("forward.json"), &other_raw)?;
    let first = format!("first~{FIRST}");
    let repeat = format!("repeat~{REPEAT}");
    let other = format!("other~{OTHER}");
    for endpoint in [
        "manifest.json",
        "forward.json",
        "stream.json",
        "model.bpk",
        "adam.bpk",
        "stream/../model.bpk",
        "unknown",
    ] {
        ensure!(
            http.get(&format!("{base}/artifact/{first}/{endpoint}"))
                .call()?
                .status()
                .as_u16()
                == 404
        );
    }
    let initial = format!("{base}/?a={first}&b={repeat}&i=0");
    let run = args.out.join("firefox-one");
    fs::create_dir(&run)?;
    let downloads = run.join("downloads");
    let b = Browser::start_with_downloads(&run, Some(&downloads))?;
    b.go(&initial)?;
    b.settled()?;
    let version = b.version.clone();
    ensure!(b.text("#panel-a .status")?.contains("candidate"));
    let svg=b.script("return Array.from(document.querySelectorAll('#panel-a svg path[data-value]'), p => p.dataset.value)",json!([]))?;
    let svg = svg.as_array().expect("WebDriver DOM values");
    ensure!(
        svg.len() == 2048
            && svg.iter().zip(&oracle).all(|(s, v)| s
                .as_str()
                .and_then(|s| s.parse::<f32>().ok())
                .is_some_and(|x| x.to_bits() == v.to_bits()))
    );
    ensure!(b.text("#correspondence")?.contains("Identical verified") && b.text("#delta")? == "0");
    let mut boundaries = Vec::new();
    for (group, indices) in [("0", [0, 511]), ("1", [512, 1535]), ("2", [1536, 2047])] {
        b.click(&format!("#group-{group}"))?;
        for i in indices {
            b.index(i)?;
            ensure!(b.text("#address")?.ends_with(&format!("global {i}")));
            let pair = b.pair()?;
            ensure!(pair.len() == 2 && pair.iter().all(|v| v.to_bits() == oracle[i].to_bits()));
            boundaries.push(json!({"index":i,"address":b.text("#address")?,"value":pair[0],"f32_bits":pair[0].to_bits()}));
        }
    }
    b.capture(&run.join("same-activation.png"))?;
    let exported = check_download(&b, "a", &downloads, FIRST, &first_raw, &oracle)?;
    b.select("#sb", "peak")?;
    let scale = b.text("#correspondence")?;
    ensure!(scale.contains("Incompatible") && b.text("#delta")? == "—");
    b.capture(&run.join("scale-mismatch.png"))?;
    b.select("#sb", "native")?;
    for (name, needle) in [
        ("missing", "Cannot read manifest"),
        ("mixed", "digest mismatch: forward"),
        ("wrongpin", "Manifest digest mismatch"),
    ] {
        b.select("#b", &format!("{name}~{FIRST}"))?;
        ensure!(b.text("#panel-b .status")?.contains(needle));
        assert_empty(&b, "#panel-b .export")?;
        b.capture(&run.join(format!("{name}.png")))?;
    }
    // Rebind a real, authorized label to a different genuine digest through
    // the bookmark. The URL must never fall back to the label alone.
    b.go(&format!("{base}/?a={first}&b=other~{FIRST}&i=511"))?;
    let switched = b.text("#panel-b .status")?;
    ensure!(switched.contains("unavailable for the selected label and manifest digest"));
    assert_empty(&b, "#panel-b .export")?;
    drop(b);
    let run = args.out.join("firefox-two");
    fs::create_dir(&run)?;
    let downloads = run.join("downloads");
    let b = Browser::start_with_downloads(&run, Some(&downloads))?;
    b.go(&initial)?;
    b.settled()?;
    let reopened = check_download(&b, "a", &downloads, FIRST, &first_raw, &oracle)?;
    b.select("#b", &other)?;
    b.index(1536)?;
    let pair = b.pair()?;
    ensure!(
        pair[0].to_bits() == oracle[1536].to_bits()
            && pair[1].to_bits() == other_values[1536].to_bits()
    );
    let unverified = b.text("#correspondence")?;
    ensure!(
        unverified.contains("Unverified")
            && b.text("#delta")? == "—"
            && b.text("#panel-b .metadata")?.contains(OTHER)
    );
    let other_export = check_download(&b, "b", &downloads, OTHER, &other_raw, &other_values)?;
    b.capture(&run.join("different-history.png"))?;
    b.select("#sa", "peak")?;
    b.select("#sb", "peak")?;
    ensure!(b.text("#correspondence")?.contains("Incompatible") && b.text("#delta")? == "—");
    let receipt = json!({"browser":version,"pins":[FIRST,REPEAT,OTHER],"boundaries":boundaries,"download_f32_count":oracle.len(),
        "oracle_sha256":ORACLE,"first_export_sha256":exported,"fresh_profile_export_sha256":reopened,"other_export_sha256":other_export,
        "coordinate_1536":[pair[0],pair[1]],"different_history":unverified,"scale_mismatch":scale,"browser_rebound_pin":switched,
        "svg_oracle_f32_count":svg.len(),"download_bytes":"embedded in exact rendered response and checked in Firefox","separate_components":"404",
        "wrong_disk_forward":"rejected","missing_directory":"unavailable","after_source_replacement":"frozen","raw_weights_routes":"404"});
    fs::write(
        args.out.join("evidence.json"),
        serde_json::to_vec_pretty(&receipt)?,
    )?;
    drop(b);
    if let Some(resident) = &args.resident {
        resident::verify(base, resident, &args.out.join("resident"))?;
    }
    println!("{}", args.out.join("evidence.json").display());
    Ok(())
}
