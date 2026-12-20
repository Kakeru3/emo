//! Adapt the existing W3C WebDriver helper to the private test environment.
use super::*;
use std::{
    net::TcpListener,
    os::unix::process::CommandExt,
    process::Child,
    sync::atomic::{AtomicBool, Ordering},
};

static FAILED: AtomicBool = AtomicBool::new(false);
pub fn executable(name: &str) -> Result<PathBuf> {
    env::split_paths(&env::var_os("PATH").context("PATH")?)
        .map(|path| path.join(name))
        .find(|file| file.is_absolute() && file.is_file())
        .with_context(|| format!("{name} の実行物"))
}
pub fn port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}
pub fn listeners() -> Result<Vec<String>> {
    let mut result = vec![];
    for name in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if name.ends_with('6') && !Path::new(name).try_exists()? {
            continue;
        }
        for row in fs::read_to_string(name)?.lines().skip(1) {
            let fields: Vec<_> = row.split_whitespace().collect();
            if fields.get(3) == Some(&"0A") {
                result.push(fields[1].to_owned());
            }
        }
    }
    Ok(result)
}
pub fn quiet() -> Result<()> {
    ensure!(
        !FAILED.load(Ordering::SeqCst),
        "ブラウザグループの停止未確認"
    );
    ensure!(listeners()?.is_empty(), "検査用のネットワークに残った待受");
    Ok(())
}
pub struct Process {
    child: Child,
    monitor: Option<children::Monitor>,
    report: PathBuf,
}
impl Process {
    pub fn start(cmd: &mut Command) -> Result<Self> {
        let profiles = PathBuf::from(cmd.get_args().last().context("プロファイル")?);
        let home = profiles.with_file_name("home");
        mkdir(&home)?;
        clean(cmd)?
            .process_group(0)
            .args(["--log", "fatal"])
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn()?;
        let monitor = Some(children::Monitor::new(child.id()));
        Ok(Self {
            child,
            monitor,
            report: profiles.with_file_name("processes.json"),
        })
    }
}
fn live_group(id: u32) -> Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        let Ok(line) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, fields)) = line.rsplit_once(')') else {
            continue;
        };
        let mut info = fields.split_whitespace();
        if info.next() != Some("Z") && info.nth(1).and_then(|s| s.parse::<u32>().ok()) == Some(id) {
            return Ok(true);
        }
    }
    Ok(false)
}
impl Process {
    fn close(&mut self) -> Result<()> {
        let id = self.child.id();
        let driver = children::stop(&mut self.child, true)?;
        let sample = self.monitor.take().context("観測")?.finish()?;
        for _ in 0..100 {
            if !live_group(id)? {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        ensure!(!live_group(id)?, "ブラウザプロセス残存");
        save(
            &self.report,
            &json!({"driver":driver,"descendants":sample,"group_empty":true}),
        )
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.close().is_err() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            FAILED.store(true, Ordering::SeqCst);
        }
    }
}
