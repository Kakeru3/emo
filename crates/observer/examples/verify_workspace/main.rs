//! Collect independent PostgreSQL and CLI originals, then exercise the
//! ordinary server in Firefox with PostgreSQL stopped. No renderer imports.
#[allow(dead_code)]
#[path = "../verify_annotations/browser.rs"]
mod browser;
mod children;
mod controls;
mod fixture;
mod oracle;
mod pg;
mod screen;

use anyhow::{Context, Result, bail, ensure};
use emo_contracts::parse_bounded_json as parse;
use serde_json::{Value as V, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const APP: &str = "emo-workspace-observer";
const SNAP: &str = "examples/workspace_snapshot";
const REFERENCE: &str = "reference-run";
const WORKSPACE: &str = "emo-workspace-core";
const EXAMPLE: &str = "examples/verify_workspace";
const PROFILES: [&str; 3] = ["OnePass", "TwoPass", "BlockRecall"];
const CASES: [&str; 3] = ["A", "B", "C"];
const LIMIT: u64 = 1280 * 1024 * 1024;

fn sha(bytes: &[u8]) -> String {
    emo_contracts::sha256(bytes)
        .trim_start_matches("sha256:")
        .into()
}
fn identify(bytes: &[u8]) -> V {
    json!({"bytes":bytes.len(),"sha256":sha(bytes)})
}
fn time() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn base(phase: &str) -> Result<V> {
    Ok(
        json!({"design":"D-T11ab-01","contract":"workspace-observer 1","mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
        "subjective_experience":"not_determined","phase":phase,"seed":null,"cost":"unmeasured",
        "os":env::consts::OS,"arch":env::consts::ARCH,"profile":"debug","started_unix_s":time()?,
        "limits":{"prepare_s":720,"verify_s":1020,"stop_at_bytes":LIMIT}}),
    )
}
fn strv(value: &V) -> Result<&str> {
    value.as_str().context("文字列")
}
fn arr(value: &V) -> Result<&[V]> {
    value.as_array().map(Vec::as_slice).context("配列")
}
fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}
fn location(path: &Path, workspace: &Path, target: &Path, ssd: bool) -> Result<()> {
    ensure!(
        path.is_absolute() && path.as_os_str() == path.canonicalize()?.as_os_str(),
        "実絶対パスが必要です"
    );
    ensure!(
        !path.starts_with(workspace) && !path.starts_with(target),
        "作業ツリーとビルド先の外に指定してください"
    );
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_dir() && m.uid() == uid()? && m.mode() & 0o7777 == 0o700,
        "所有者専用0700が必要です"
    );
    ensure!(
        !ssd || m.dev() == fs::metadata(target)?.dev(),
        "ビルド先と別のデバイスです"
    );
    Ok(())
}
fn empty(path: &Path) -> Result<()> {
    ensure!(
        fs::read_dir(path)?.next().is_none(),
        "当回専用の空ディレクトリが必要です"
    );
    Ok(())
}
fn mkdir(path: &Path) -> Result<()> {
    Ok(fs::DirBuilder::new().mode(0o700).create(path)?)
}
fn create(path: &Path) -> Result<fs::File> {
    Ok(fs::OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(path)?)
}
fn put(path: &Path, data: &[u8]) -> Result<()> {
    Ok(create(path)?.write_all(data)?)
}
fn save(path: &Path, value: &V) -> Result<()> {
    put(path, &serde_json::to_vec_pretty(value)?)
}
fn owned(path: &Path, private: bool) -> Result<Vec<u8>> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file()
            && m.uid() == uid()?
            && m.nlink() == 1
            && (!private || m.mode() & 0o7777 == 0o600)
            && m.len() <= 16 * 1024 * 1024,
        "証拠ファイルの所有者・権限・種別・サイズ"
    );
    Ok(fs::read(path)?)
}
fn storage(path: &Path) -> Result<u64> {
    // Browser caches can disappear during sampling. Never follow links.
    let m = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        r => r?,
    };
    let mut size = (m.blocks() * 512).max(m.len());
    if m.is_dir() {
        let entries = match fs::read_dir(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(size),
            r => r?,
        };
        for entry in entries {
            size += storage(&entry?.path())?;
        }
    }
    Ok(size)
}
fn clean(cmd: &mut Command) -> Result<&mut Command> {
    cmd.env_clear()
        .env("PATH", env::var_os("PATH").context("PATH")?)
        .stdin(Stdio::null());
    if let Some(lang) = env::var_os("LANG") {
        cmd.env("LANG", lang);
    }
    Ok(cmd)
}
struct Run {
    root: PathBuf,
    socket: PathBuf,
    bin: PathBuf,
    start: Instant,
    limit: u64,
}
impl Run {
    fn check(&self) -> Result<u64> {
        let bytes = storage(&self.root)?;
        ensure!(bytes < LIMIT, "証拠先の容量上限");
        self.time_check()?;
        Ok(bytes)
    }
    fn time_check(&self) -> Result<()> {
        ensure!(
            self.start.elapsed().as_secs() < self.limit,
            "内部の時間制限"
        );
        Ok(())
    }
    fn binaries(&self) -> Result<V> {
        let mut ids = json!({});
        for name in [APP, EXAMPLE, SNAP, REFERENCE, WORKSPACE] {
            let exe = self.bin.join(name);
            ensure!(
                fs::symlink_metadata(&exe)?.is_file(),
                "実行物がありません {name}"
            );
            ids[name] = identify(&fs::read(exe)?);
        }
        ensure!(
            env::current_exe()? == self.bin.join(EXAMPLE),
            "検証例の実行先"
        );
        Ok(ids)
    }
    fn closed(&self) -> Result<()> {
        empty(&self.socket)?;
        let cluster = self.root.join("pgdata");
        ensure!(
            fs::symlink_metadata(&cluster)?.is_dir() && cluster.canonicalize()? == cluster,
            "PGDATA の交換"
        );
        ensure!(
            !self.root.join("pgdata/postmaster.pid").try_exists()?,
            "PG の停止未確認"
        );
        ensure!(
            std::os::unix::net::UnixStream::connect(self.socket.join(".s.PGSQL.5432")).is_err(),
            "PG の待受残存"
        );
        Ok(())
    }
    fn inventory(&self) -> Result<V> {
        let folder = self.root.join("prepare");
        ensure!(
            fs::symlink_metadata(&folder)?.is_dir() && folder.canonicalize()? == folder,
            "準備先"
        );
        let mut files = json!({});
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            files[entry.file_name().to_str().context("証拠名")?] =
                identify(&owned(&entry.path(), true)?);
        }
        Ok(files)
    }
    fn unchanged(&self, manifest: &V) -> Result<()> {
        ensure!(
            manifest["executables"] == self.binaries()?
                && manifest["after_executables"] == manifest["executables"],
            "実行物が一致しません"
        );
        ensure!(
            manifest["files"] == self.inventory()?,
            "準備済み原本の不一致"
        );
        self.closed()
    }
    fn layout(&self, verified: bool) -> Result<()> {
        let mut names = vec![
            "execution.json",
            "manifest.json",
            "pg-processes.json",
            "pgdata",
            "prepare",
            "shared",
        ];
        if verified {
            names.push("verify");
        }
        for entry in fs::read_dir(&self.root)? {
            let file = entry?.file_name();
            let i = names
                .iter()
                .position(|name| file.to_str() == Some(*name))
                .context("不明な証拠先の内容")?;
            names.remove(i);
        }
        ensure!(names.is_empty(), "証拠の不足");
        for dir in ["prepare", "pgdata", "shared"]
            .into_iter()
            .chain(verified.then_some("verify"))
        {
            let m = fs::symlink_metadata(self.root.join(dir))?;
            let expected = if dir == "shared" { 0o750 } else { 0o700 };
            ensure!(
                m.is_dir() && m.uid() == uid()? && m.mode() & 0o7777 == expected,
                "専用ディレクトリの変更 {dir}"
            );
        }
        empty(&self.root.join("shared"))
    }
}
fn path_var(key: &str) -> Result<PathBuf> {
    Ok(env::var_os(key)
        .context("検証用の環境変数が必要です")?
        .into())
}
fn run() -> Result<()> {
    let start = Instant::now();
    let prepare = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [arg] if arg == "prepare" => true,
        [arg] if arg == "verify" => false,
        _ => bail!("prepare または verify が必要です"),
    };
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let exe = env::current_exe()?;
    let bin = exe
        .parent()
        .and_then(Path::parent)
        .context("Cargo のビルド先")?
        .to_owned();
    let target = bin.parent().context("target")?;
    let root = path_var("EMO_WORKSPACE_PROOF_ROOT")?;
    let socket = path_var("EMO_WORKSPACE_TEST_SOCKET")?;
    location(&root, &workspace, target, true)?;
    location(&socket, &workspace, target, false)?;
    ensure!(
        !root.starts_with(&socket)
            && !socket.starts_with(&root)
            && socket.as_os_str().len() <= 88
            && socket
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(b)),
        "専用の短いソケット先が必要です"
    );
    empty(&socket)?;
    ensure!(uid()? != 0, "非 root で実行してください");
    let net = fs::read_to_string("/proc/net/dev")?;
    ensure!(
        net.lines()
            .skip(2)
            .map(|s| s.split(':').next().unwrap_or("").trim())
            .eq(["lo"]),
        "loopback のみの専用ネットワークで実行してください"
    );
    let ctx = Run {
        root,
        socket,
        bin,
        start,
        limit: if prepare { 720 } else { 1020 },
    };
    ctx.check()?;
    if prepare {
        empty(&ctx.root)?;
        pg::prepare(&ctx)
    } else {
        verify(&ctx)
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Omit connection strings, URLs and any protocol errors containing them.
            for cause in error.chain() {
                let message = cause.to_string();
                if [
                    "/desk",
                    "/home/",
                    "/run/",
                    "/tmp/",
                    "host=",
                    "user=",
                    "dbname=",
                    "://",
                    "sessionId",
                ]
                .iter()
                .any(|k| message.contains(k))
                    || message.len() > 500
                {
                    eprintln!("非公開のエラー詳細を省略しました");
                } else {
                    eprintln!("{message}");
                }
            }
            ExitCode::FAILURE
        }
    }
}

struct Material {
    doc: V,
    source: Vec<u8>,
    pin: String,
}
impl Material {
    fn open(ctx: &Run, name: &str, manifest: &V) -> Result<Self> {
        let dir = ctx.root.join("prepare");
        let source = owned(&dir.join(format!("{name}.json")), true)?;
        let pin = sha(&source);
        let doc = parse(&owned(&dir.join(format!("{name}-independent.json")), true)?)?;
        ensure!(
            owned(&dir.join(format!("{name}.sha256")), true)? == format!("{pin}\n").as_bytes()
                && manifest[name]["snapshot"]["sha256"] == pin
                && parse(&source)? == doc,
            "資料と独立原本・別保存の確認値 {name}"
        );
        ensure!(
            oracle::check(name, &doc)? == manifest[name]["independent"],
            "検算の再照合 {name}"
        );
        Ok(Self { doc, source, pin })
    }
}

fn verify(ctx: &Run) -> Result<()> {
    ctx.layout(false)?;
    let manifest_bytes = owned(&ctx.root.join("manifest.json"), true)?;
    let manifest = parse(&manifest_bytes)?;
    let entry = parse(&owned(&ctx.root.join("execution.json"), true)?)?;
    ensure!(
        entry["executables"] == manifest["executables"],
        "準備開始時の実行物"
    );
    ensure!(
        parse(&owned(&ctx.root.join("pg-processes.json"), true)?)? == manifest["descendants"],
        "PG プロセス証拠"
    );
    ctx.unchanged(&manifest)?;
    fixture::quiet()?;
    let a = Material::open(ctx, "A", &manifest)?;
    let b = Material::open(ctx, "B", &manifest)?;
    let c = Material::open(ctx, "C", &manifest)?;
    let out = ctx.root.join("verify");
    mkdir(&out)?;
    let mut report = base("verify")?;
    report["manifest"] = identify(&manifest_bytes);
    report["executables"] = ctx.binaries()?;
    save(&out.join("execution.json"), &report)?;
    let driver = fixture::executable("geckodriver")?;
    let version = clean(&mut Command::new(&driver))?
        .arg("--version")
        .output()?;
    ensure!(version.status.success(), "geckodriver");
    let text = std::str::from_utf8(&version.stdout)?
        .lines()
        .next()
        .context("geckodriver 版")?;
    ensure!(
        text.split_whitespace()
            .take(2)
            .eq(["geckodriver", "0.37.1"]),
        "geckodriver 版が異なります"
    );
    report["browser"] = json!({"driver":text,"geckodriver":identify(&fs::read(driver)?),
        "firefox_entry":identify(&fs::read(fixture::executable("firefox")?)?),"headless":true});
    report["rejections"] = controls::negatives(ctx, &out, &a.source, &b.doc)?;
    let mut old = None;
    let mut first = None;
    let mut sessions = std::collections::BTreeSet::new();
    for (id, material) in [("A", &a), ("B", &b), ("C", &c), ("restart", &a)] {
        let dir = out.join(id);
        mkdir(&dir)?;
        let path = dir.join("working.json");
        put(&path, &material.source)?;
        let server = controls::Server::start(ctx, &path, &material.pin)
            .with_context(|| format!("通常起動 {id}"))?;
        let moved = dir.join("moved.json");
        fs::rename(&path, &moved)?;
        put(&path, b"{}\n")?;
        let mut files = oracle::raws(&material.doc)?;
        files.insert("session.json".into(), material.source.as_slice());
        let prior = if id == "restart" {
            first.as_deref()
        } else {
            old.as_deref()
        };
        let http = server
            .http(ctx, prior, &files)
            .with_context(|| format!("HTTP {id}"))?;
        save(&dir.join("http.json"), &http)?;
        println!(
            "AC7–8 {id} {} HTTP originals, {} 4xx controls",
            files.len(),
            arr(&http["rejected"])?.len()
        );
        let downloads = dir.join("downloads");
        let browser = browser::Browser::start_with_downloads(&dir, Some(&downloads))?;
        let version = browser.version.clone();
        ensure!(version == "161.0.1", "Firefox 版が異なります");
        let screen = screen::inspect(ctx, &browser, &server, &dir, id, &material.doc, &files)
            .with_context(|| format!("Firefox {id}"));
        drop(browser);
        let (previous, stop) = server.stop()?;
        ensure!(
            sessions.insert(previous.clone()),
            "管理用の経路が重複しました"
        );
        let screen = screen?;
        let processes = parse(&owned(&dir.join("processes.json"), true)?)?;
        ensure!(
            owned(&moved, true)? == material.source && owned(&path, true)? == b"{}\n",
            "起動後の作業資料"
        );
        if id == "A" {
            first = Some(previous.clone());
        }
        old = Some(previous);
        report[id] = json!({"firefox":version,"source_sha256":material.pin,"http":identify(&fs::read(dir.join("http.json"))?),
            "argv":[APP,"--source",format!("verify/{id}/working.json"),"--source-sha256",material.pin,"--port","0"],
            "working_copy_replaced":true,"screen":screen,"server_stop":stop,"processes":processes});
        save(&dir.join("result.json"), &report[id])?;
        println!(
            "AC4–8 {id} Firefox {version} screen, downloads, restart controls as applicable, children stopped"
        );
    }
    ctx.unchanged(&manifest)?;
    ctx.layout(true)?;
    ensure!(
        owned(&ctx.root.join("manifest.json"), true)? == manifest_bytes,
        "manifest の変更"
    );
    report["after_executables"] = ctx.binaries()?;
    report["elapsed_ms"] = json!(ctx.start.elapsed().as_millis());
    report["used_before_report_bytes"] = json!(ctx.check()?);
    report["evidence_index"] = json!({
        "AC1":["../manifest.json","../prepare/commands.jsonl"],
        "AC2":["../prepare/before.json","../prepare/after.json","../prepare/{A,B,C}-independent.json","../pg-processes.json"],
        "AC3":["rejected/events.jsonl","rejected/*.json"],
        "AC4":["A/actions.jsonl","A/*-map.png","A/*-uses.png","A/*-slots.png"],
        "AC5":["{A,B,C}/actions.jsonl","A/*-forecast.png","A/*-feedback.png","B/*-feedback.png"],
        "AC6":["A/actions.jsonl","A/*-compare.png","A/result.json"],
        "AC7":["*/actions.jsonl","*/http.json","*/processes.json","*/*.png"],
        "AC8":["*/downloads","restart/result.json","report.json","../manifest.json"]
    });
    let bytes = serde_json::to_vec_pretty(&report)?;
    put(&out.join("report.json"), &bytes)?;
    println!(
        "AC8 report SHA-256 {}, {} ms, {} bytes",
        sha(&bytes),
        ctx.start.elapsed().as_millis(),
        ctx.check()?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn private_new_real_paths_and_new_files_only() -> Result<()> {
        let t = tempfile::tempdir()?;
        let base = t.path().canonicalize()?;
        let ws = base.join("repo");
        let target = base.join("target");
        let root = base.join("proof");
        for p in [&ws, &target, &root] {
            mkdir(p)?;
        }
        let link = base.join("alias");
        symlink(&root, &link)?;
        location(&root, &ws, &target, true)?;
        for bad in [
            Path::new("proof"),
            &ws,
            &target,
            &link,
            &ws.join("../proof"),
            &root.join("."),
        ] {
            assert!(location(bad, &ws, &target, true).is_err());
        }
        let file = root.join("pin");
        put(&file, b"data")?;
        assert!(empty(&root).is_err());
        assert!(put(&file, b"changed").is_err());
        assert_eq!(owned(&file, true)?, b"data");
        fs::hard_link(&file, root.join("alias"))?;
        assert!(owned(&file, true).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o750))?;
        assert!(location(&root, &ws, &target, true).is_err());
        Ok(())
    }
}
