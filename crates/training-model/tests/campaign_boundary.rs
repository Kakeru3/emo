//! Offline CLI checks always run. The registered release stage additionally
//! supplies immutable training fixtures and a new directory for the evidence.
#[path = "campaign_boundary/adam.rs"]
mod adam;
use cycle_encoder::{digest, sha};
use emo_training_data::Stream;
use emo_training_model::campaign::{PLAN_HASH, Plan};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

const CURSOR: &str = "source cursor mismatch";
const ORIGINAL: &str = "40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b";

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn hash(p: &Path) -> String {
    sha(&fs::read(p).unwrap())
}

fn json_file(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}

fn record(p: &Path, value: &Value) {
    fs::write(p, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

struct Operator {
    binary: PathBuf,
    sha256: String,
    logs: PathBuf,
    cases: Vec<Value>,
}

impl Operator {
    fn invoke(&mut self, name: &str, args: &[&str], refusal: Option<&str>) -> Value {
        assert_eq!(hash(&self.binary), self.sha256);
        let out = Command::new(&self.binary)
            .env("RAYON_NUM_THREADS", "1")
            .args(args)
            .output()
            .unwrap();
        fs::write(self.logs.join(format!("{name}.stdout")), &out.stdout).unwrap();
        fs::write(self.logs.join(format!("{name}.stderr")), &out.stderr).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        let rc = out.status.code().unwrap();
        self.cases.push(json!({
            "name":name, "args":args, "rc":rc, "stdout_sha256":sha(&out.stdout),
            "stderr":stderr, "expected_refusal":refusal
        }));
        if let Some(reason) = refusal {
            assert_eq!(rc, 1, "{name}: {stderr}");
            assert_eq!(stderr, format!("Error: {reason:?}\n"), "{name}");
            assert!(out.stdout.is_empty(), "{name}");
            return Value::Null;
        }
        assert_eq!(rc, 0, "{name}: {stderr}");
        let receipt: Value = serde_json::from_str(&stderr).unwrap();
        assert_eq!(receipt["operation"], args[0]);
        assert_eq!(receipt["engine"]["executing_binary_sha256"], self.sha256);
        assert_eq!(receipt["registration_sha256"], PLAN_HASH);
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn refuse(&mut self, name: &str, args: &[&str]) {
        self.invoke(name, args, Some(CURSOR));
    }

    fn comparisons(
        &mut self,
        bad: &Path,
        clean: &Path,
        copy: &Path,
        end: &str,
        label: &str,
        reason: &str,
    ) {
        for (side, left, right) in [
            ("left", bad, clean),
            ("right", clean, bad),
            ("self", bad, bad),
            ("independent-copy", copy, bad),
        ] {
            self.invoke(
                &format!("compare-{label}{end}-{side}"),
                &["compare-prefix", path(left), path(right), end],
                Some(reason),
            );
        }
    }

    fn scoring(
        &mut self,
        label: &str,
        archives: [&Path; 3],
        reference: &Path,
        outputs: &Path,
        reason: &str,
    ) {
        let [archived, equivalent, retrained] = archives;
        let ordinary = outputs.join(format!("{label}ordinary"));
        self.invoke(
            &format!("{label}score"),
            &["score", path(retrained), path(&ordinary)],
            Some(reason),
        );
        assert_eq!(ordinary.read_dir().unwrap().count(), 0);
        for (mode, bad) in [
            ("archived", archived),
            ("equivalent", equivalent),
            ("retrained", retrained),
        ] {
            let name = format!("{label}{mode}");
            let dest = outputs.join(&name);
            self.invoke(
                &name,
                &[
                    "score-six-hour",
                    mode,
                    path(bad),
                    path(reference),
                    path(&dest),
                ],
                Some(reason),
            );
            assert!(!dest.try_exists().unwrap());
        }
        self.invoke(
            &format!("{label}verify"),
            &["verify-implementation", path(archived), path(reference)],
            Some(reason),
        );
    }
}

// Keep inode evidence for independent copies, and directory entries so even an
// empty published chunk or score directory would change the inventory.
fn inventory(roots: &[&Path]) -> BTreeMap<PathBuf, Value> {
    fn visit(
        p: &Path,
        files: &mut BTreeMap<PathBuf, Value>,
        hashes: &mut BTreeMap<(u64, u64), String>,
    ) {
        let m = p.symlink_metadata().unwrap();
        if m.is_dir() {
            files.insert(p.to_owned(), json!("directory"));
            for entry in fs::read_dir(p).unwrap() {
                visit(&entry.unwrap().path(), files, hashes);
            }
        } else {
            assert!(m.is_file(), "unexpected fixture {}", p.display());
            let sha = hashes.entry((m.dev(), m.ino())).or_insert_with(|| hash(p));
            files.insert(
                p.to_owned(),
                json!({
                    "device":m.dev(), "inode":m.ino(), "sha256":sha
                }),
            );
        }
    }
    let mut files = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for root in roots {
        visit(root, &mut files, &mut hashes);
    }
    files
}

fn chunk(root: &Path, end: usize) -> PathBuf {
    root.join(format!("chunk-{end:03}"))
}

// Only read-only binary payloads may be shared. Independent comparisons copy
// every byte to new inodes, including all preceding model and optimizer files.
fn prefix(src: &Path, dst: PathBuf, end: usize, independent: bool) -> PathBuf {
    fs::create_dir(&dst).unwrap();
    for n in Plan::registered().unwrap().chunk_ends {
        if n > end {
            break;
        }
        let dest = chunk(&dst, n);
        fs::create_dir(&dest).unwrap();
        for entry in fs::read_dir(chunk(src, n)).unwrap() {
            let entry = entry.unwrap();
            let p = entry.path();
            let target = dest.join(entry.file_name());
            if !independent && p.extension().unwrap() == "bpk" {
                fs::hard_link(p, target).unwrap();
            } else {
                fs::copy(&p, &target).unwrap();
                let before = p.metadata().unwrap();
                let after = target.metadata().unwrap();
                assert_ne!((before.dev(), before.ino()), (after.dev(), after.ino()));
                assert_eq!(hash(&p), hash(&target));
            }
        }
    }
    dst
}

// Preserve even the lexical representation of all other manifest fields.
fn replace_digest(p: &Path, old: &str, new: &str) {
    assert_eq!(p.metadata().unwrap().nlink(), 1);
    let text = fs::read_to_string(p).unwrap();
    assert_eq!(text.matches(old).count(), 1);
    assert_ne!(old, new);
    fs::write(p, text.replace(old, new)).unwrap();
}

fn substitute(dir: &Path, name: &str, index: usize, donor: &Path) {
    install(dir, name, index, &fs::read(donor).unwrap());
}

// Replace a private directory entry. Never open a linked payload for writing.
fn install(dir: &Path, name: &str, index: usize, bytes: &[u8]) {
    let file = dir.join(name);
    let manifest = dir.join("manifest.json");
    let old = hash(&file);
    assert_eq!(json_file(&manifest)["payload_sha256"][index], old);
    let new = tempfile::NamedTempFile::new_in(dir).unwrap();
    fs::write(new.path(), bytes).unwrap();
    new.persist(&file).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 1);
    replace_digest(&manifest, &old, &hash(&file));
    assert_eq!(json_file(&manifest)["payload_sha256"][index], sha(bytes));
}

fn wrong_source(fixture: &Path, dest: PathBuf, last: usize, at: usize, from: usize) -> PathBuf {
    let copy = prefix(fixture, dest, last, false);
    let target = chunk(&copy, at);
    let old = hash(&target.join("manifest.json"));
    substitute(
        &target,
        "source.json",
        3,
        &chunk(fixture, from).join("source.json"),
    );
    let manifest = json_file(&target.join("manifest.json"));
    let mut cursor = json_file(&target.join("source.json"));
    let bytes: Vec<u8> = serde_json::from_value(cursor["stream"].take()).unwrap();
    let stream = Stream::restore(&bytes).unwrap();
    let windows = Plan::registered().unwrap().windows().unwrap();
    let declared = windows[at - 1];
    let donor = windows[from - 1];
    assert_eq!(manifest["source"], json!(declared.source));
    assert_eq!(manifest["tick"], declared.end);
    assert_eq!(cursor["history"]["history"], donor.source.history);
    assert_eq!(cursor["history"]["tick"], donor.end);
    assert_eq!(stream.spec(), donor.source);
    assert_eq!(stream.consumed(), donor.end);
    assert_ne!((declared.source, declared.end), (donor.source, donor.end));
    if last != at {
        // The v1 two-chunk control has no training ID. Repair the child's link
        // to isolate restoration of position 1 when a valid position 2 follows.
        assert_eq!((at, last), (1, 2));
        replace_digest(
            &chunk(&copy, last).join("manifest.json"),
            &old,
            &hash(&target.join("manifest.json")),
        );
    }
    copy
}

fn registered_cases(op: &mut Operator, root: &Path, fixtures: &Path) -> Value {
    let v1 = fixtures.join("training-campaign-draft/campaign");
    let v2 = fixtures.join("campaign-integrated.rUb5hi/result/campaign");
    let v3 = fixtures.join("campaign-integrated.Tq9fqw/result/campaign");
    let projection = fixtures.join("artifacts/sha256").join(ORIGINAL);
    let reference = fixtures.join("training-campaign-draft/scores");
    let originals = [v1.as_path(), &v2, &v3, &projection, &reference];
    let before = inventory(&originals);
    assert_eq!(hash(&projection.join("manifest.json")), ORIGINAL);

    let inputs = root.join("controls");
    fs::create_dir(&inputs).unwrap();
    let old = prefix(&v1, inputs.join("v1"), 2, false);
    let fresh = prefix(&v3, inputs.join("v3"), 2, false);
    let early = wrong_source(&v3, inputs.join("wrong-tick"), 1, 1, 2);
    let earlier = wrong_source(&v1, inputs.join("wrong-tick-with-tail"), 2, 1, 2);
    let late = wrong_source(&v3, inputs.join("wrong-history"), 74, 74, 73);
    let archived = wrong_source(&v1, inputs.join("wrong-archived"), 74, 74, 73);
    let equivalent = wrong_source(&v2, inputs.join("wrong-equivalent"), 74, 74, 73);
    let early_copy = prefix(&early, inputs.join("tick-copy"), 1, true);
    let late_copy = prefix(&late, inputs.join("history-copy"), 74, true);
    let adam = prefix(&v3, inputs.join("foreign-adam"), 1, true);
    substitute(
        &chunk(&adam, 1),
        "adam.bpk",
        1,
        &chunk(&v3, 1).join("model.bpk"),
    );
    let forward = prefix(&v3, inputs.join("wrong-pool"), 1, false);
    substitute(
        &chunk(&forward, 1),
        "forward.json",
        2,
        &chunk(&v3, 2).join("forward.json"),
    );
    let outputs = root.join("outputs");
    fs::create_dir(&outputs).unwrap();
    fs::create_dir(outputs.join("ordinary")).unwrap();
    fs::create_dir(outputs.join("adam-ordinary")).unwrap();
    let optimizer = adam::Controls::prepare(&inputs, &v1, &v2, &v3);
    let controls = [inputs.as_path(), &outputs];
    let controls_before = inventory(&controls);
    let initial = json!({"originals":before, "controls":controls_before});
    record(&root.join("before.json"), &initial);

    let matches = op.invoke(
        "genuine-two",
        &["compare-prefix", path(&old), path(&fresh), "2"],
        None,
    );
    assert_eq!(
        matches["matched_weights_sha256"],
        "bd1c596851faf7f3f51d4bd53fa2f1930b5f416b94cc31b48a3350c88fa20cd5"
    );
    let terminal = op.invoke("genuine-terminal", &["check", path(&v3)], None);
    assert_eq!(terminal["completed"], 74);
    assert_eq!(terminal["tick"], 216000);
    assert_eq!(terminal["source"]["history"], 35);
    assert_eq!(terminal["optimizer_loaded"], true);
    assert_eq!(
        terminal["weights_sha256"],
        "7ee0191cef38e849cbe319214d9ce15e072d44e98e5b005e45ab23ec2be0ec29"
    );
    assert_eq!(
        terminal["counts"],
        json!([123647, 8308, 30403, 291, 9109, 36050944])
    );

    for (end, bad, clean, copy) in [
        (1, &early, &fresh, &early_copy),
        (74, &late, &v3, &late_copy),
    ] {
        let progress = op.invoke(&format!("progress-{end}"), &["progress", path(bad)], None);
        assert_eq!(progress["completed"], end);
        let end = end.to_string();
        op.refuse(&format!("check-{end}"), &["check", path(bad)]);
        op.refuse(
            &format!("reopen-{end}"),
            &["train", path(&projection), path(bad), &end],
        );
        op.comparisons(bad, clean, copy, &end, "", CURSOR);
    }
    op.refuse("continue", &["train", path(&projection), path(&early), "2"]);
    assert!(!chunk(&early, 2).try_exists().unwrap());
    op.refuse(
        "earlier",
        &["compare-prefix", path(&old), path(&earlier), "1"],
    );
    op.invoke(
        "valid-tail",
        &["compare-prefix", path(&old), path(&earlier), "2"],
        None,
    );
    for (name, bad, reason) in [
        ("adam", &adam, "incomplete AdamW optimizer state"),
        ("pool", &forward, "bad pool state"),
    ] {
        op.invoke(
            name,
            &["compare-prefix", path(bad), path(bad), "1"],
            Some(reason),
        );
    }

    optimizer.check(op, &fresh, &v3, &projection);
    op.scoring(
        "",
        [&archived, &equivalent, &late],
        &reference,
        &outputs,
        CURSOR,
    );
    optimizer.scoring(op, &reference, &outputs);

    let after = json!({"originals":inventory(&originals), "controls":inventory(&controls)});
    record(&root.join("after.json"), &after);
    assert_eq!(digest(&initial), digest(&after));
    json!({
        "declared_and_substituted": [
            {"boundary":1,"kind":"short","seed":713,"history":[0,0],"tick":[200,400]},
            {"boundary":74,"kind":"long","seed":713,"history":[35,0],"tick":[216000,216000]}
        ],
        "completed":terminal["completed"], "counts":terminal["counts"],
        "before_sha256":hash(&root.join("before.json")), "after_sha256":hash(&root.join("after.json")),
        "new_chunks":0, "new_score_files":0, "success_receipts_on_refusal":0
    })
}

#[test]
fn campaign_boundary() {
    let temp = tempfile::tempdir().unwrap();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_training-campaign"))
        .canonicalize()
        .unwrap();
    let (root, fixtures) = match [
        env::var_os("EMO_BOUNDARY_ROOT"),
        env::var_os("EMO_BOUNDARY_FIXTURES"),
        env::var_os("EMO_BOUNDARY_OPERATOR"),
    ] {
        [None, None, None] => (temp.path().join("offline"), None),
        [Some(root), Some(fixtures), Some(operator)] => {
            assert_eq!(PathBuf::from(operator).canonicalize().unwrap(), binary);
            assert_eq!(binary.parent().unwrap().file_name().unwrap(), "release");
            (PathBuf::from(root), Some(PathBuf::from(fixtures)))
        }
        _ => panic!("incomplete campaign preflight configuration"),
    };
    fs::create_dir(&root).unwrap();
    let mut op = Operator {
        sha256: hash(&binary),
        binary,
        logs: root.join("logs"),
        cases: vec![],
    };
    fs::create_dir(&op.logs).unwrap();
    let identity = op.invoke("identity", &["execution"], None);
    assert_eq!(identity["engine"]["executing_binary_sha256"], op.sha256);
    let empty = root.join("empty");
    fs::create_dir(&empty).unwrap();
    op.invoke("missing", &["check", path(&empty)], Some("empty campaign"));
    op.invoke(
        "incomplete",
        &["compare-prefix", path(&empty), path(&empty), "1"],
        Some("comparison prefix incomplete"),
    );
    op.invoke(
        "unfrozen",
        &["score", path(&empty), path(&empty)],
        Some("only completed registered campaign may enter validation"),
    );
    assert_eq!(empty.read_dir().unwrap().count(), 0);

    if let Some(fixtures) = fixtures {
        let evidence = registered_cases(&mut op, &root, &fixtures);
        assert_eq!(hash(&op.binary), op.sha256);
        let summary = json!({
            "operator":op.binary,"operator_sha256":op.sha256, "registration_sha256":PLAN_HASH,
            "case_count":op.cases.len(), "refusals":op.cases.iter().filter(|c|c["rc"]==1).count(),
            "cases":op.cases, "evidence":evidence
        });
        record(&root.join("results.json"), &summary);
        println!("{} recorded cases in {}", op.cases.len(), root.display());
    }
}
