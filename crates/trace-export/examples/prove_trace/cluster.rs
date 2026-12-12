use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

pub fn run(cmd: &mut Command) -> Result<Output> {
    let out = cmd.output().context("start verification subprocess")?;
    ensure!(
        out.status.success(),
        "subprocess {:?} failed: {}",
        cmd.get_program(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out)
}
pub struct Cluster {
    dir: TempDir,
    bin: PathBuf,
    pub owner: String,
    pub reader: String,
}
impl Cluster {
    pub fn new() -> Result<Self> {
        let bin = PathBuf::from(env::var_os("EMO_PG17_BIN").context("set EMO_PG17_BIN")?);
        let dir = tempfile::Builder::new()
            .prefix("emo-trace-pg.")
            .tempdir_in("/tmp")?;
        let data = dir.path().join("data");
        run(Command::new(bin.join("initdb"))
            .args([
                "-U",
                "trace_owner",
                "-A",
                "trust",
                "--no-locale",
                "-E",
                "UTF8",
                "-D",
            ])
            .arg(&data))?;
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let opts = format!(
            "-k {} -p {port} -c listen_addresses='' -c unix_socket_permissions=0700",
            dir.path().display()
        );
        run(Command::new(bin.join("pg_ctl"))
            .arg("-D")
            .arg(&data)
            .args(["start", "-w", "-o", &opts, "-l"])
            .arg(dir.path().join("server.log")))?;
        let base = format!(
            "host={} port={} dbname=trace_trial",
            dir.path().display(),
            port
        );
        let cluster = Self {
            dir,
            bin,
            owner: format!("{base} user=trace_owner"),
            reader: format!("{base} user=trace_reader"),
        };
        run(Command::new(cluster.bin.join("createdb"))
            .arg("-h")
            .arg(cluster.dir.path())
            .args(["-p", &port.to_string(), "-U", "trace_owner", "trace_trial"]))?;
        Ok(cluster)
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(self.dir.path().join("data"))
            .args(["stop", "-w", "-m", "immediate"])
            .output();
    }
}
pub fn cli(program: &Path, env_url: &str, args: &[&str]) -> Result<serde_json::Value> {
    let output = run(Command::new(program)
        .env("EMO_DATABASE_URL", env_url)
        .args(args))?;
    Ok(serde_json::from_slice(&output.stdout)?)
}
pub fn fingerprint(db: &mut postgres::Client) -> Result<String> {
    let mut bytes = Vec::new();
    let tables = db.query(
        "SELECT quote_ident(schemaname)||'.'||quote_ident(tablename)
         FROM pg_tables WHERE schemaname NOT LIKE 'pg_%' AND schemaname<>'information_schema'
         ORDER BY 1",
        &[],
    )?;
    for row in tables {
        let name: String = row.try_get(0)?;
        bytes.extend_from_slice(name.as_bytes());
        let sql = format!(
            "SELECT to_jsonb(t)::text FROM {name} t ORDER BY to_jsonb(t)::text COLLATE \"C\""
        );
        for r in db.query(&sql, &[])? {
            let s: String = r.try_get(0)?;
            bytes.extend_from_slice(&(s.len() as u64).to_be_bytes());
            bytes.extend_from_slice(s.as_bytes());
        }
    }
    Ok(trace_export::sha(&bytes))
}
pub fn fresh_output(path: &Path) -> Result<()> {
    ensure!(!path.exists(), "use a fresh evidence path");
    fs::create_dir(path)?;
    Ok(())
}
