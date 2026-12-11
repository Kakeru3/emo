use anyhow::{Context, Result, ensure};
use decision_witness::sha;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

mod native;

fn load(file: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(file)?)?)
}
fn exec(file: &Path, body: &str, kind: &str, rev: u64, extra: &[&str]) -> Result<Output> {
    Ok(Command::new("decision-witness")
        .args(["--case"])
        .arg(file)
        .args([
            "--sha256",
            &sha(&fs::read(file)?),
            "--agent",
            "agent",
            "--branch",
            "main",
            "--body",
            body,
            "--proposal",
            "ask",
            kind,
            &rev.to_string(),
        ])
        .args(extra)
        .output()?)
}
fn answer(file: &Path, body: &str, kind: &str, rev: u64) -> Result<Value> {
    let result = exec(file, body, kind, rev, &[])?;
    ensure!(
        result.status.success(),
        "{file:?} {kind} {rev}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}
fn old_oracles(root: &Path, out: &Path) -> Result<Value> {
    let cases = root.join("commitment-order-design/evidence.json");
    let assessment = root.join("commitment-design-assessment/evidence.json");
    ensure!(
        sha(&fs::read(&cases)?)
            == "6b2309cef56ca16be75489470ca2c305e579e30d84f835c62d5b84fb76bf1587"
    );
    ensure!(
        sha(&fs::read(&assessment)?)
            == "87b2c4b86a10be37238a93dfde88fedca0b668a2a17f04fa8de0ea259287d153"
    );
    let cases = load(&cases)?;
    let assessment = load(&assessment)?;
    let mut summary = vec![];
    let mut decisions = 0;
    let mut old_views = 0;
    for (name, hash) in cases["original_inputs"].as_object().unwrap() {
        let file = root.join(name);
        let original = fs::read(&file)?;
        ensure!(hash == &sha(&original));
        let src: Value = serde_json::from_slice(&original)?;
        let receipts = src["receipts"].as_array().unwrap();
        let n = receipts.len() as u64;
        let stem = file.file_stem().unwrap().to_str().unwrap();
        let oracle = assessment["independent_archives"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == stem)
            .context("missing independent expectation")?;
        let mut prefixes = vec![];
        for (rev, k) in [(n, "head"), (n - 1, "penultimate")] {
            let result = answer(&file, "unrecorded", "--at", rev)?;
            let view = &result["projection"];
            ensure!(
                view["effective_boundaries"].is_null()
                    && result["mode"] == "historical_reported_unverified"
            );
            let expected = &oracle[k][0];
            let mutual = if expected[0] == "effective" {
                "all_orders"
            } else {
                "not_witnessed"
            };
            ensure!(
                view["mutual_assent"] == mutual,
                "{stem} {k}: {expected} => {view}"
            );
            for outcome in view["alternatives"]
                .as_array()
                .context("no interpretations")?
            {
                if let Some(f) = outcome["first_concurrence"].as_object() {
                    ensure!(
                        f["clock"]["world_ms"] == expected[1][0]
                            && f["clock"]["ai_ms"] == expected[1][1]
                            && f["event_id"] == "lee.assent"
                    );
                }
                if expected[0] == "refused" {
                    let last = &outcome["positions"]["pat"];
                    ensure!(
                        view["lineage"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|l| l["event_id"] == *last && l["action"]["vote"] == "decline")
                    );
                }
            }
            ensure!(view["lineage"].as_array().unwrap().len() == rev as usize);
            prefixes.push(json!({"revision":rev,"oracle":expected,"mutual_assent":mutual,"readset_sha256":view["readset_sha256"],"alternatives":view["alternatives"]}));
            if k == "head" && stem.starts_with("cross-") {
                let side = root.join(format!("tester/T04p/r4/{stem}-out-head.json"));
                let prior = fs::read_to_string(&side)?;
                let raw = prior.as_str();
                let mut envelope = json!({"format":"historical_commitment_view.v1","case_sha256":hash,"readset_sha256":view["readset_sha256"],"read_revision":rev,"scope":src["scope"],"answer_sha256":sha(raw.as_bytes()),"answer_utf8":raw});
                let bytes = serde_json::to_string(&envelope)?;
                let path = out.join(format!("{stem}-prior.json"));
                fs::write(&path, &bytes)?;
                let bound = exec(
                    &file,
                    "unrecorded",
                    "--at",
                    rev,
                    &[
                        "--historical-view",
                        path.to_str().unwrap(),
                        "--historical-pin",
                        &sha(bytes.as_bytes()),
                    ],
                )?;
                ensure!(
                    bound.status.success(),
                    "{}",
                    String::from_utf8_lossy(&bound.stderr)
                );
                envelope = serde_json::from_slice(&bound.stdout)?;
                ensure!(
                    envelope["archived_view"]["raw_utf8"] == raw && envelope["projection"] == *view
                );
                old_views += 1;
            }
        }
        for r in receipts
            .iter()
            .filter(|r| r["event"]["action"]["type"] == "decide")
        {
            let d = answer(
                &file,
                "unrecorded",
                "--decision",
                r["revision"].as_u64().unwrap(),
            )?;
            let prefix = answer(
                &file,
                "unrecorded",
                "--at",
                r["event"]["action"]["read_revision"].as_u64().unwrap(),
            )?;
            ensure!(
                d["projection"] == prefix["projection"]
                    && d["decision"]["selected_action"] == r["event"]["action"]["selected_action"]
                    && d["decision"]["candidates"] == r["event"]["action"]["candidates"]
            );
            decisions += 1;
        }
        ensure!(fs::read(&file)? == original);
        summary.push(json!({"name":stem,"sha256":hash,"prefixes":prefixes}));
    }
    ensure!(summary.len() == 21 && decisions == 12 && old_views == 9);
    Ok(
        json!({"archives":summary,"n":21,"prefixes":42,"decision_reads":decisions,"prior_views_preserved":old_views}),
    )
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().context("required state directory")?);
    let out = PathBuf::from(args.next().context("required new output directory")?);
    ensure!(args.next().is_none());
    fs::create_dir(&out)?;
    let history = old_oracles(&root, &out)?;
    let native = native::check(&out)?;
    fs::write(
        out.join("evidence.json"),
        serde_json::to_vec_pretty(&json!({"legacy":history,"native":native,
            "native_input_checks":load(&out.join("r2-boundaries.json"))?}))?,
    )?;
    println!("{}", out.join("evidence.json").display());
    Ok(())
}
