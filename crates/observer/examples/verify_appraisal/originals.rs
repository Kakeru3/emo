//! Independently capture and attest the 9 stdout streams and original journal.
//! Only fixed names are ever opened in the proof area.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    os::unix::process::CommandExt,
    process::Stdio,
};

const JOURNAL: &str = "crates/commitments/examples/delivery.json";
const JOURNAL_PIN: &str = "81487315472de6b818ee2cce675b8491ce7a4910e159c30e75b4087f26969f5a";
pub const APP: &str = "emo-appraisal-observer";
const EXAMPLE: &str = "examples/target_appraisal";
pub const READS: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "X"];
pub const CLOCKS: [[usize; 3]; 8] = [
    [2, 200, 100],
    [2, 400, 200],
    [2, 600, 300],
    [5, 800, 400],
    [6, 950, 500],
    [7, 1100, 600],
    [8, 1300, 700],
    [6, 1001, 600],
];
pub const SOURCE: &str = "appraisal.json";
const MANIFEST: &str = "manifest.json";
const PIN: &str = "appraisal.sha256";
type Files = BTreeMap<String, Vec<u8>>;

fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}
pub fn location(path: &Path, workspace: &Path, bin: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.as_os_str() == path.canonicalize()?.as_os_str(),
        "実絶対パスが必要です"
    );
    ensure!(
        !path.starts_with(workspace.canonicalize()?) && !path.starts_with(bin.canonicalize()?),
        "作業ツリーとビルド先の外に指定してください"
    );
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_dir()
            && m.uid() == uid()?
            && m.mode() & 0o7777 == 0o700
            && m.dev() == fs::metadata(bin)?.dev(),
        "ビルド先と同じデバイスの本人専用 0700 ディレクトリが必要です"
    );
    Ok(())
}
fn empty(root: &Path) -> Result<()> {
    ensure!(
        fs::read_dir(root)?.next().is_none(),
        "新しい空のディレクトリを指定してください"
    );
    Ok(())
}
pub fn new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}
pub fn mkdir(path: &Path) -> Result<()> {
    Ok(fs::DirBuilder::new().mode(0o700).create(path)?)
}
pub fn identify(bytes: &[u8]) -> V {
    json!({"bytes":bytes.len(),"sha256":sha(bytes)})
}
fn same_file(path: &Path, expected: &[u8], private: bool) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == uid()?
            && (!private || m.mode() & 0o7777 == 0o600),
        "ファイル種別・所有者・権限が一致しません"
    );
    ensure!(m.len() == expected.len() as u64, "長さが違います");
    let bytes = fs::read(path)?;
    ensure!(
        sha(&bytes) == sha(expected) && bytes == expected,
        "原本と一致しません"
    );
    Ok(())
}
fn inventory(root: &Path, files: &Files, verified: bool, private: bool) -> Result<()> {
    let mut names: BTreeSet<_> = files.keys().cloned().collect();
    if verified {
        names.insert("verify".into());
        let v = fs::symlink_metadata(root.join("verify"))?;
        ensure!(
            v.is_dir() && v.uid() == uid()? && v.mode() & 0o7777 == 0o700,
            "検査先の交換"
        );
    }
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        ensure!(
            names.remove(name.to_str().context("不明なファイル名")?),
            "許可した内容と異なります"
        );
    }
    ensure!(names.is_empty(), "準備済み原本の欠落");
    for (name, bytes) in files {
        same_file(&root.join(name), bytes, private).with_context(|| format!("照合失敗 {name}"))?;
    }
    Ok(())
}

fn collect(bin: &Path, workspace: &Path) -> Result<Files> {
    let mut files = Files::new();
    let mut binaries = BTreeMap::new();
    for name in [APP, "examples/verify_appraisal", EXAMPLE, "commitments"] {
        let path = bin.join(name);
        ensure!(
            fs::symlink_metadata(&path)?.is_file(),
            "同じビルド先の実行物が必要です"
        );
        binaries.insert(name, identify(&fs::read(path)?));
    }
    let journal = workspace.join(JOURNAL);
    let original = fs::read(&journal)?;
    ensure!(sha(&original) == JOURNAL_PIN, "約束の原本 SHA-256 不一致");
    files.insert("delivery.json".into(), original);
    let mut calls = vec![];
    for n in 0..=8 {
        let (exe, args, name, limit) = if n == 0 {
            (EXAMPLE, vec![], SOURCE.to_string(), 2 * 1024 * 1024)
        } else {
            let mut argv = vec!["replay".to_owned(), JOURNAL.into()];
            argv.extend(CLOCKS[n - 1].map(|x| x.to_string()));
            (
                "commitments",
                argv,
                format!("replay-{}.json", READS[n - 1]),
                8 * 1024 * 1024,
            )
        };
        let mut child = Command::new(bin.join(exe))
            .arg0(exe)
            .current_dir(workspace)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = vec![];
        let read = child
            .stdout
            .take()
            .context("stdout")?
            .take(limit + 1)
            .read_to_end(&mut stdout);
        if read.is_err() || stdout.len() as u64 > limit {
            let _ = child.kill();
        }
        let status = child.wait()?;
        read?;
        ensure!(
            status.success() && stdout.len() as u64 <= limit,
            "生成に失敗しました {name}"
        );
        let doc = emo_contracts::parse_bounded_json(&stdout)?;
        if n == 0 {
            ensure!(
                doc["format"] == "emo.target-appraisal-reference.v1"
                    && doc["status"] == "REFERENCE_ONLY",
                "参照例の形式"
            );
        } else {
            let [rev, w, a] = CLOCKS[n - 1];
            ensure!(
                doc["clock"] == json!({"world_ms":w,"ai_ms":a})
                    && doc["read_revision"] == rev
                    && doc["interpretation_version"] == "D-T04p-02",
                "読取条件の相違"
            );
        }
        let argv: Vec<_> = std::iter::once(exe)
            .chain(args.iter().map(String::as_str))
            .collect();
        calls.push(json!({"executable":exe,"argv":argv,"exit":status.code(),"stdout":name,"identity":identify(&stdout)}));
        files.insert(name, stdout);
    }
    ensure!(files["delivery.json"] == fs::read(journal)?, "原票の変更");
    for (name, expected) in &binaries {
        ensure!(
            identify(&fs::read(bin.join(name))?) == *expected,
            "実行物の変更"
        );
    }
    let pin = sha(&files[SOURCE]);
    let manifest = json!({
        "design":"D-T11aa-01","profile":"debug","executable_base":"Cargo profile","cwd":"workspace",
        "executables":binaries,"commands":calls,"journal":{"path":JOURNAL,"identity":identify(&files["delivery.json"])},
        "seed":null,"cost":"unmeasured"
    });
    files.insert(PIN.into(), format!("{pin}\n").into_bytes());
    files.insert(MANIFEST.into(), serde_json::to_vec_pretty(&manifest)?);
    Ok(files)
}

pub fn prepare(root: &Path, bin: &Path, workspace: &Path) -> Result<()> {
    empty(root)?;
    let files = collect(bin, workspace)?;
    for (name, bytes) in &files {
        new_file(&root.join(name), bytes)?;
        println!("AC1 {name} {} bytes SHA-256 {}", bytes.len(), sha(bytes));
    }
    inventory(root, &files, false, true)
}

pub struct Originals {
    files: Files,
    pub doc: V,
    pub journal: V,
    pub views: Vec<V>,
    pub pin: String,
}

impl Originals {
    pub fn verify(root: &Path, bin: &Path, workspace: &Path) -> Result<Self> {
        let files = collect(bin, workspace)?;
        inventory(root, &files, false, true)?;
        // Read independent, unchanged prepared files as the display oracle.
        let read =
            |name: &str| -> Result<V> { Ok(serde_json::from_slice(&fs::read(root.join(name))?)?) };
        let doc = read(SOURCE)?;
        let journal = read("delivery.json")?;
        let mut views = vec![];
        for name in READS {
            views.push(read(&format!("replay-{name}.json"))?);
        }
        let pin = fs::read_to_string(root.join(PIN))?.trim_end().to_owned();
        ensure!(pin == sha(&files[SOURCE]), "別保持した pin 不一致");
        Ok(Self {
            files,
            doc,
            journal,
            views,
            pin,
        })
    }
    pub fn source(&self) -> &[u8] {
        &self.files[SOURCE]
    }
    pub fn finish(&self, root: &Path, bin: &Path, workspace: &Path) -> Result<()> {
        location(root, workspace, bin)?;
        inventory(root, &self.files, true, true)?;
        ensure!(
            fs::read(workspace.join(JOURNAL))? == self.files["delivery.json"],
            "追跡中の原票の変更"
        );
        let manifest: V = serde_json::from_slice(&self.files[MANIFEST])?;
        for (name, expected) in manifest["executables"].as_object().context("実行物")? {
            ensure!(
                identify(&fs::read(bin.join(name))?) == *expected,
                "実行物の変更"
            );
        }
        Ok(())
    }
    pub fn downloads(&self, folder: &Path) -> Result<V> {
        let mut originals = self.files.clone();
        originals.remove(PIN);
        originals.remove(MANIFEST);
        inventory(folder, &originals, false, false)?;
        let mut matches = BTreeMap::new();
        for name in originals.keys() {
            matches.insert(name, identify(&fs::read(folder.join(name))?));
        }
        ensure!(matches.len() == 10, "原本数");
        Ok(json!(matches))
    }
    pub fn hash(&self, name: &str) -> String {
        sha(&self.files[name])
    }
    pub fn length(&self, name: &str) -> usize {
        self.files[name].len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::tempdir;
    #[test]
    fn refuse_non_private_worktrees_links_and_aliases() -> Result<()> {
        let tmp = tempdir()?;
        let base = tmp.path().canonicalize()?;
        let bin = base.join("bin");
        let ws = base.join("ws");
        let root = base.join("out");
        for p in [&bin, &ws, &root] {
            mkdir(p)?;
        }
        let link = base.join("alias");
        symlink(&root, &link)?;
        location(&root, &ws, &bin)?;
        for bad in [
            Path::new("out"),
            &ws,
            &bin,
            &link,
            &bin.join("../out"),
            &root.join("."),
        ] {
            assert!(location(bad, &ws, &bin).is_err());
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o750))?;
        assert!(location(&root, &ws, &bin).is_err());
        Ok(())
    }
    #[test]
    fn refuse_existing_files_links_and_changed_bytes() -> Result<()> {
        let tmp = tempdir()?;
        let root = tmp.path();
        let expected = Files::from([("one".into(), b"one".to_vec())]);
        let file = root.join("one");
        new_file(&file, b"one")?;
        inventory(root, &expected, false, true)?;
        assert!(empty(root).is_err());
        assert!(new_file(&file, b"two").is_err());
        let extra = root.join("extra");
        fs::hard_link(&file, &extra)?;
        assert!(same_file(&file, b"one", true).is_err());
        fs::remove_file(&file)?;
        symlink(&extra, &file)?;
        assert!(same_file(&file, b"one", true).is_err());
        assert!(inventory(root, &expected, false, true).is_err());
        assert!(same_file(&extra, b"two", true).is_err());
        assert!(same_file(&extra, b"one\n", true).is_err());
        Ok(())
    }
}
