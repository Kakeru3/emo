//! Independent audit of the first, interrupted acquisition. Bind the separate repeat declaration
//! and the original byte inventory taken before it began. No decoder is run here.
use super::{
    REGISTRATION, Request, Result, Totals, archive_for, bound, check_decision, ensure, hash,
    inputs, read,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

const DECLARATION: &str = "bc094d7790a4e9405f77b7fc43e4350ca69e1d7f380924299580f8e13efec2ec";
const PUBLICATION: &str = "d527d85b8781768175abed3470b06e2f70b31318d1de92099ce925f8cbfd85a2";
const REPEAT_PIN_FILE: &str = "c51384b401cafaca517e1d2a140e0c5c8ed62acca62ac031c7f3883583ad4cc9";
const FILES: &str = "f22552042fa578a9b7849605d659ec93fa264ba86c847cd02eff6797f65a684e";
const DECISIONS: &str = "1ddcbc571d3b9696eed14614b553729cd0b95372073655276f4be3bd084801a8";
const STATUS: &str = "c5002be0bea064dc7fa73871af2edf22299ea6004794b282fa7dd44c5356ec0e";
const DISPOSITION: &str = "9400084e0a4567dd85f29d9bc760dbc888ba63c4e675c2bae6fb22369cec01a3";
const ORIGIN: &str =
    "/home/kakeru/.local/state/emo-development/home-language-baseline/pilot-v1/attempt/";
pub fn repeat_registration(root: &Path) -> Result<()> {
    bound(&root.join("replication-before-inference.txt"), DECLARATION)?;
    bound(&root.join("replication-pin"), REPEAT_PIN_FILE)?;
    bound(&root.join("published.json"), PUBLICATION)?;
    ensure(
        read(&root.join("published.json"))?
            == json!({"registration_sha256":REGISTRATION,"rows":192}),
        "repeat registration mismatch",
    )
}
fn absolute_to_relative(abs: &str) -> Result<PathBuf> {
    let path = Path::new(
        abs.strip_prefix(ORIGIN)
            .ok_or("unknown interruption inventory root")?,
    );
    ensure(
        !path.as_os_str().is_empty()
            && path.components().all(|c| matches!(c, Component::Normal(_))),
        "unexpected inventory component",
    )?;
    Ok(path.to_path_buf())
}
fn entries(
    root: &Path,
    dir: &Path,
    files: &mut BTreeSet<PathBuf>,
    dirs: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path.strip_prefix(root)?.to_path_buf();
        let ty = entry.file_type()?;
        if ty.is_dir() {
            ensure(dirs.insert(rel), "duplicate archive directory")?;
            entries(root, &path, files, dirs)?;
        } else {
            ensure(
                ty.is_file() && files.insert(rel),
                "symlink or nonregular entry in interrupted archive",
            )?;
        }
    }
    Ok(())
}

fn check_inventory(attempt: &Path, evidence: &Path) -> Result<BTreeSet<PathBuf>> {
    let inventory = bound(&evidence.join("interrupted-files.sha256"), FILES)?;
    let verified_decisions = bound(&evidence.join("interrupted-decisions.list"), DECISIONS)?;
    bound(&evidence.join("interrupted-status-counts.json"), STATUS)?;
    bound(&evidence.join("original-disposition.md"), DISPOSITION)?;
    let mut expected = BTreeSet::new();
    let mut expected_dirs = BTreeSet::new();
    for line in std::str::from_utf8(&inventory)?.lines() {
        let (sha, abs) = line
            .split_once("  ")
            .ok_or("malformed interrupted inventory")?;
        let relative = absolute_to_relative(abs)?;
        ensure(
            expected.insert(relative.clone()),
            "duplicate inventory file",
        )?;
        if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            expected_dirs.insert(parent.to_path_buf());
        }
        bound(&attempt.join(relative), sha)?;
    }
    let (mut actual, mut dirs) = (BTreeSet::new(), BTreeSet::new());
    entries(attempt, attempt, &mut actual, &mut dirs)?;
    ensure(
        expected == actual && expected_dirs == dirs,
        "extra, removed or misplaced entries in first acquisition",
    )?;
    let decisions: BTreeSet<_> = std::str::from_utf8(&verified_decisions)?
        .lines()
        .map(absolute_to_relative)
        .collect::<Result<_>>()?;
    let observed: BTreeSet<_> = actual
        .iter()
        .filter(|p| p.ends_with("decision.json"))
        .cloned()
        .collect();
    ensure(
        decisions == observed && decisions.len() == 86,
        "terminal set differs from preserved interruption list",
    )?;
    Ok(actual)
}

fn check_open(dir: &Path, r: &Request) -> Result<()> {
    let files: BTreeSet<_> = fs::read_dir(dir)?
        .map(|f| f.map(|e| e.file_name()))
        .collect::<std::io::Result<_>>()?;
    let expected = [
        "decoder.stderr",
        "decoder.stdout",
        "intent.json",
        "prompt.txt",
    ]
    .into_iter()
    .map(std::ffi::OsString::from)
    .collect();
    ensure(files == expected, "unexpected open-row file set")?;
    ensure(
        bound(&dir.join("prompt.txt"), &r.input_sha256)? == r.prompt.as_bytes(),
        "incomplete row prompt mismatch",
    )?;
    ensure(
        read(&dir.join("intent.json"))?
            == json!({"registration":REGISTRATION,"row":r.id,"source":r.artifact_sha256,"input":r.input_sha256}),
        "incomplete intent mismatch",
    )
}
pub fn audit(source: &Path, original: &Path, evidence: &Path, pin: &str) -> Result<Value> {
    repeat_registration(evidence)?;
    let root_entries: BTreeSet<_> = fs::read_dir(original)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<std::io::Result<_>>()?;
    let expected = ["registration.json", "requests.json", "attempt"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();
    ensure(
        root_entries == expected,
        "unexpected original archive root entry",
    )?;
    let (requests, manifest) = inputs(source, original, pin)?;
    let attempt = original.join("attempt");
    let expected_files = check_inventory(&attempt, evidence)?;
    let mut sums = Totals::default();
    let mut grouped: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut dispositions: BTreeMap<String, usize> = BTreeMap::new();
    let mut rows = Vec::new();
    for r in requests {
        let archive = archive_for(source, &r, &manifest)?;
        let folder = PathBuf::from(format!("row-{:03}", r.id));
        let mut entry = json!({"id":r.id,"world":r.world,"shared":r.shared,"identity":r.identity,"memory":r.memory,"input_sha256":r.input_sha256});
        let disposition = if expected_files.contains(&folder.join("decision.json")) {
            check_decision(&attempt, &r, &archive, &mut sums)?;
            let record = read(&attempt.join(&folder).join("decision.json"))?;
            let decision = &record["decision"];
            entry["recorded_decision"] = decision.clone();
            if decision["status"] == "legal" {
                "completed_legal"
            } else if decision["status"] == "timeout" {
                "completed_timeout"
            } else {
                return Err("unexpected original terminal status".into());
            }
        } else if expected_files.contains(&folder.join("intent.json")) {
            let dir = attempt.join(&folder);
            check_open(&dir, &r)?;
            entry["raw_stdout_sha256"] = json!(hash(&fs::read(dir.join("decoder.stdout"))?));
            entry["raw_stderr_sha256"] = json!(hash(&fs::read(dir.join("decoder.stderr"))?));
            "started_without_terminal_record"
        } else {
            ensure(
                !attempt.join(&folder).try_exists()?,
                "unexpected partial row",
            )?;
            "never_started"
        };
        entry["disposition"] = json!(disposition);
        rows.push(entry);
        *dispositions.entry(disposition.to_string()).or_default() += 1;
        let label = format!(
            "{}/{}/{}",
            r.identity,
            if r.memory { "memory" } else { "no_memory" },
            if r.shared { "shared" } else { "parallel" }
        );
        let group = grouped.entry(label).or_default();
        *group.entry("scheduled".into()).or_default() += 1;
        *group.entry(disposition.to_string()).or_default() += 1;
    }
    ensure(
        rows.len() == 192 && grouped.len() == 8 && grouped.values().all(|g| g["scheduled"] == 24),
        "wrong original denominators",
    )?;
    ensure(
        json!(dispositions)
            == json!({"completed_legal":22,"completed_timeout":64,"started_without_terminal_record":4,"never_started":102}),
        "wrong interrupted row dispositions",
    )?;
    Ok(
        json!({"acquisition":"interrupted-original","registration_sha256":REGISTRATION,"pre_repeat_inventory_sha256":FILES,
        "complete_acquisition":false,"official_R09":"NOT_RUN","live_clearance":false,
        "scheduled":192,"terminal_records":86,"unresolved_started":4,"unstarted":102,"dispositions":dispositions,
        "groups":grouped,"rows":rows,"final_clock_or_summary_present":false}),
    )
}
