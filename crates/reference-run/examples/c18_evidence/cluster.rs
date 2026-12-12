//! Disposable PG17 cluster. Children receive only absolute paths.
use super::*;
use std::{
    os::unix::fs::DirBuilderExt,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Cluster {
    root: PathBuf,
    bin: PathBuf,
    running: bool,
}
fn checked(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{cmd:?} failed {status}").into());
    }
    Ok(())
}
impl Cluster {
    fn postgres(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.bin.join(name));
        cmd.env_clear()
            .env("LC_ALL", "C")
            .arg("-D")
            .arg(self.root.join("data"));
        cmd
    }
    fn start(&mut self) -> Result<()> {
        checked(
            self.postgres("pg_ctl")
                .args(["-w", "-l"])
                .arg(self.root.join("server.log"))
                .arg("-o")
                .arg(format!(
                    "-c listen_addresses='' -k {} -p 56018 -c cluster_name=c18_evidence",
                    self.root.display()
                ))
                .arg("start"),
        )?;
        self.running = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        checked(self.postgres("pg_ctl").args(["-w", "-m", "fast", "stop"]))?;
        self.running = false;
        Ok(())
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        if self.running {
            let _ = self.stop();
        }
    }
}
pub fn url(root: &Path, db: &str) -> Result<String> {
    let path = root.canonicalize()?;
    ensure(
        path.parent() == Some(Path::new("/tmp"))
            && path.file_name().unwrap().to_str().is_some_and(|s| {
                s.starts_with("c18e-") && s.chars().all(|c| c.is_ascii_digit() || "ce-".contains(c))
            }),
        "invalid socket path",
    )?;
    let url = format!("host={} port=56018 dbname={db} user=c18", path.display());
    let row = Client::connect(&url, NoTls)?.query_one(
        "SELECT current_setting('data_directory'),current_setting('server_version_num')::integer,
        current_setting('cluster_name'),current_setting('listen_addresses'),current_database()",
        &[],
    )?;
    ensure(
        Path::new(row.get::<_, &str>(0)) == path.join("data")
            && row.get::<_, i32>(1) / 10000 == 17
            && row.get::<_, &str>(2) == "c18_evidence"
            && row.get::<_, &str>(3).is_empty()
            && row.get::<_, &str>(4) == db,
        "not our private PG17 database",
    )?;
    Ok(url)
}

pub fn prove() -> Result<()> {
    let id = format!(
        "c18e-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let root = Path::new("/tmp").join(&id);
    let out = env::var_os("EMO_C18_OUTPUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .canonicalize()?
        .join(format!("{id}-evidence"));
    for path in [&root, &out] {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    println!("evidence={} socket={}", out.display(), root.display());
    let cases = plan::plans();
    for profile in cases.values() {
        profile.validate()?;
    }
    save(&out, "plans", &cases)?;
    let mut pg = Cluster {
        root: root.clone(),
        bin: PathBuf::from(env::var_os("EMO_C18_PG_BIN").ok_or("set EMO_C18_PG_BIN")?)
            .canonicalize()?,
        running: false,
    };
    checked(
        pg.postgres("initdb")
            .args(["-A", "trust", "-E", "UTF8", "-U", "c18", "--no-locale"]),
    )?;
    for stage in ["unknown", "gate", "finish", "audit"] {
        pg.start()?;
        if stage == "unknown" {
            let mut db = Client::connect(&url(&root, "postgres")?, NoTls)?;
            for name in cases.keys().filter(|&&n| n != "peer") {
                db.batch_execute(&format!("CREATE DATABASE {name}"))?;
            }
        }
        checked(
            Command::new(env::current_exe()?)
                .env_clear()
                .arg(stage)
                .arg(&root)
                .arg(&out)
                .arg(&pg.bin),
        )?;
        pg.stop()?;
    }
    fs::copy(root.join("server.log"), out.join("server.log"))?;
    fs::remove_dir_all(&root)?;
    println!("REFERENCE_ONLY evidence={}", out.display());
    Ok(())
}
