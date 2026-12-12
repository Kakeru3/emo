//! Only a newly-created private PG cluster. Never inherit a database URL.
use super::*;
use std::{
    os::unix::fs::DirBuilderExt,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn checked(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{cmd:?} failed {status}").into())
    }
}
struct Cluster {
    root: PathBuf,
    bin: PathBuf,
    running: bool,
}
impl Cluster {
    fn postgres(&self, program: &str) -> Command {
        let mut cmd = Command::new(self.bin.join(program));
        cmd.env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .env("LC_ALL", "C")
            .arg("-D")
            .arg(self.root.join("data"));
        cmd
    }
    fn start(&mut self) -> Result<()> {
        checked(
            self.postgres("pg_ctl")
                .arg("-w")
                .arg("-l")
                .arg(self.root.join("server.log"))
                .arg("-o")
                .arg(format!(
                    "-c listen_addresses='' -k {} -p 56018 -c cluster_name=c18_credit",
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
pub fn url(root: &Path, database: &str) -> Result<String> {
    let path = root.canonicalize()?;
    ensure(
        path.parent() == Some(Path::new("/tmp"))
            && path.file_name().unwrap().to_str().is_some_and(|x| {
                x.starts_with("c18-") && x.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }),
        "invalid private directory",
    )?;
    let url = format!(
        "host={} port=56018 dbname={database} user=c18",
        path.display()
    );
    let mut c = postgres::Client::connect(&url, postgres::NoTls)?;
    let row = c.query_one(
        "SELECT current_setting('data_directory'),current_setting('server_version_num')::integer,
        current_setting('cluster_name'),current_setting('listen_addresses')",
        &[],
    )?;
    ensure(
        Path::new(row.get::<_, &str>(0)) == path.join("data")
            && row.get::<_, i32>(1) / 10000 == 17
            && row.get::<_, &str>(2) == "c18_credit"
            && row.get::<_, &str>(3).is_empty(),
        "wrong database or server version",
    )?;
    Ok(url)
}
pub fn prove() -> Result<()> {
    let id = format!(
        "c18-{}-{}",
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
    fs::write(
        out.join("observer.json"),
        serde_json::to_vec(
            &json!({"id":"observer-mark","at":700,"annotation":"appears proud","target":"resident","personal_input":false}),
        )?,
    )?;
    let mut pg = Cluster {
        root: root.clone(),
        bin: PathBuf::from(env::var_os("EMO_C18_PG_BIN").ok_or("set EMO_C18_PG_BIN")?),
        running: false,
    };
    checked(
        pg.postgres("initdb")
            .args(["-A", "trust", "-E", "UTF8", "-U", "c18", "--no-locale"]),
    )?;
    pg.start()?;
    let server = url(&root, "postgres")?;
    postgres::Client::connect(&server, postgres::NoTls)?
        .batch_execute("CREATE DATABASE uninterrupted")?;
    for stage in ["control", "lost", "rollback", "candidate", "finish"] {
        if matches!(stage, "rollback" | "candidate" | "finish") {
            pg.stop()?;
            pg.start()?;
        }
        checked(
            Command::new(env::current_exe()?)
                .env_clear()
                .arg(stage)
                .arg(&root)
                .arg(&out),
        )?;
    }
    pg.stop()?;
    fs::copy(root.join("server.log"), out.join("server.log"))?;
    fs::remove_dir_all(&root)?;
    println!("C18 synthetic proof complete, evidence={}", out.display());
    Ok(())
}
