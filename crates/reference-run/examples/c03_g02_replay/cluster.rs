//! Short-lived local PG17 instance. No user-supplied connection strings.
use super::*;
use std::{
    os::unix::fs::DirBuilderExt,
    time::{SystemTime, UNIX_EPOCH},
};

struct Cluster {
    root: PathBuf,
    bin: PathBuf,
    running: bool,
}

fn checked(cmd: &mut Command) -> Result<()> {
    let code = cmd.status()?;
    check(code.success(), &format!("{cmd:?} exited {code}"))
}

impl Cluster {
    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(self.bin.join(name));
        cmd.env_clear()
            .env("LC_ALL", "C")
            .arg("-D")
            .arg(self.root.join("data"));
        cmd
    }
    fn start(&mut self) -> Result<()> {
        checked(
            self.command("pg_ctl")
                .args(["-w", "-l"])
                .arg(self.root.join("server.log"))
                .arg("-o")
                .arg(format!(
                    "-c listen_addresses='' -k {} -p 56003 -c cluster_name=c03_replay",
                    self.root.display()
                ))
                .arg("start"),
        )?;
        self.running = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        checked(self.command("pg_ctl").args(["-w", "-m", "fast", "stop"]))?;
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

fn connection(root: &Path, db: &str, cold: bool) -> Result<(String, Value)> {
    let root = root.canonicalize()?;
    check(
        root.parent() == Some(Path::new("/tmp"))
            && root
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("c03-"))
                .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit() || c == '-')),
        "private socket required",
    )?;
    let mut url = format!("host={} port=56003 dbname={db} user=c03", root.display());
    if cold {
        url.push_str(" options='-c default_transaction_read_only=on'");
    }
    let row = Client::connect(&url, NoTls)?.query_one(
        "SELECT current_setting('data_directory'),current_setting('server_version_num')::integer,
        current_setting('cluster_name'),current_setting('listen_addresses'),current_database(),
        (SELECT system_identifier::text FROM pg_control_system()),pg_postmaster_start_time()::text,
        current_setting('fsync'), current_setting('transaction_read_only')",
        &[],
    )?;
    let version = row.get::<_, i32>(1);
    check(
        Path::new(row.get::<_, &str>(0)) == root.join("data")
            && version / 10000 == 17
            && row.get::<_, &str>(2) == "c03_replay"
            && row.get::<_, &str>(3).is_empty()
            && row.get::<_, &str>(4) == db
            && row.get::<_, &str>(7) == "on"
            && row.get::<_, &str>(8) == if cold { "on" } else { "off" },
        "unexpected PostgreSQL server",
    )?;
    Ok((
        url,
        json!({"system":row.get::<_,&str>(5),"started":row.get::<_,&str>(6),"version":version,"socket":root,
        "listen_addresses":row.get::<_,&str>(3),"fsync":row.get::<_,&str>(7),"read_only":row.get::<_,&str>(8),"pid":std::process::id()}),
    ))
}

fn plan(archive: Value) -> Result<Value> {
    Ok(
        json!({"profile":"REFERENCE_ONLY","design":"emotion-ai-2026-12-08-v2","decision":"D-T06g-01","capture":archive,
        "executable_sha256":sha(&fs::read(env::current_exe()?)?),"agent":LIFE.agent_id,"branch":LIFE.branch_id,
        "storage":"raw","copies":ARMS,"before_commit":[1,1,99],"after_commit":[0,1,1],"writer_epoch":1,
        "source":["c03.replay",1,"historical.v1","own.log","original session","one-based line"],
        "replay_step_ms":100,"context":"c03.replay/v1","candidates":[],"signals":"default","send":false,"confirm":false,
        "control":"separate scope after arm1","postgres_major":17}),
    )
}

pub fn cold(root: &Path) -> Result<()> {
    let out = PathBuf::from(env::var_os("EMO_C03_OUTPUT").ok_or("missing run directory")?);
    check(out.file_name() == root.file_name(), "unbound output")?;
    let (events, archive) = archive::read()?;
    check(
        load(&out, "plan.json")? == plan(archive)?,
        "changed replay plan",
    )?;
    let warm = load(&out, "warm.json")?;
    check(
        warm["socket"] == root.to_str().ok_or("invalid socket path")?,
        "socket not registered",
    )?;
    let mut baseline = None;
    let mut summaries = vec![];
    for n in ARMS {
        let (url, server) = connection(root, &format!("arm{n}"), true)?;
        check(
            server["system"] == warm["system"]
                && server["started"] != warm["started"]
                && server["pid"] != warm["pid"]
                && server["socket"] == warm["socket"]
                && server["version"] == warm["version"],
            "no cold restart",
        )?;
        if n == 1 {
            save(&out, "cold.json", &server)?;
        }
        let (frames, summary) = audit::arm(&url, n, &events, &out)?;
        summaries.push(summary);
        if let Some(first) = &baseline {
            check(first == &frames, "committed effects differ across arms")?;
        } else {
            baseline = Some(frames);
        }
    }
    save(
        &out,
        "summary.json",
        &json!({"profile":"REFERENCE_ONLY","identical_frames":true,"arms":summaries}),
    )
}

fn run(pg: &mut Cluster, out: &Path) -> Result<()> {
    let (events, archive) = archive::read()?;
    save(out, "plan.json", &plan(archive)?)?;
    checked(
        pg.command("initdb")
            .args(["-A", "trust", "-E", "UTF8", "-U", "c03", "--no-locale"]),
    )?;
    check(
        fs::read_to_string(pg.root.join("data/PG_VERSION"))?.trim() == "17",
        "PG17 required",
    )?;
    pg.start()?;
    let (admin, warm) = connection(&pg.root, "postgres", false)?;
    save(out, "warm.json", &warm)?;
    {
        let mut client = Client::connect(&admin, NoTls)?;
        for n in ARMS {
            client.batch_execute(&format!("CREATE DATABASE arm{n}"))?;
            let (url, _) = connection(&pg.root, &format!("arm{n}"), false)?;
            run_arm(&url, &events, n, out)?;
        }
    }
    pg.stop()?;
    pg.start()?;
    checked(
        Command::new(env::current_exe()?)
            .env_clear()
            .env("PATH", env::var_os("PATH").ok_or("PATH")?)
            .env("EMO_C03_OUTPUT", out)
            .arg("read")
            .arg(&pg.root),
    )?;
    pg.stop()?;
    fs::copy(pg.root.join("server.log"), out.join("server.log"))?;
    fs::remove_dir_all(&pg.root)?;
    Ok(())
}

pub fn prove() -> Result<()> {
    let id = format!(
        "c03-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let out = PathBuf::from(env::var_os("EMO_C03_OUTPUT").ok_or("set EMO_C03_OUTPUT")?)
        .canonicalize()?
        .join(&id);
    let mut pg = Cluster {
        root: Path::new("/tmp").join(id),
        bin: PathBuf::from(env::var_os("EMO_C03_PG_BIN").ok_or("set EMO_C03_PG_BIN")?)
            .canonicalize()?,
        running: false,
    };
    for dir in [&out, &pg.root] {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    println!("evidence={} socket={}", out.display(), pg.root.display());
    if let Err(error) = run(&mut pg, &out) {
        let _ = fs::write(out.join("failure.txt"), error.to_string());
        return Err(error);
    }
    println!(
        "REFERENCE_ONLY identical seven frames after restart evidence={}",
        out.display()
    );
    Ok(())
}
