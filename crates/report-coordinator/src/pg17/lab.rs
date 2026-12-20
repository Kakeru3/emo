//! Isolated subprocesses for the registered PG test. No inherited DSN, default
//! PGDATA, network database, worker credentials on argv, or reusable lab.
use super::*;
use rustix::{
    fs::statvfs,
    process::{Pid, Signal, kill_process},
};
use std::{
    io::Write,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        process::ExitStatusExt,
    },
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod series;

const ROOT: &str = "/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada/emo-development/trials";
const ADMIN: &str = "report_owner";

pub fn timestamp() -> Value {
    json!({"clock":clock::Sample::read().ok(),"utc_ns":SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d|d.as_nanos().to_string())})
}

pub fn save(path: &Path, v: &Value) -> Result<()> {
    let mut f = fs::File::create_new(path)?;
    serde_json::to_writer(&mut f, v)?;
    f.sync_all()?;
    Ok(())
}
fn log(root: &Path, evt: Value) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("steps.jsonl"))?;
    writeln!(f, "{}", json!({"time":timestamp(),"event":evt}))?;
    f.sync_data()?;
    Ok(())
}
fn used(path: &Path) -> Result<u64> {
    let m = fs::symlink_metadata(path)?;
    let mut n = (m.blocks() * 512).max(m.len());
    if m.is_dir() {
        for entry in fs::read_dir(path)? {
            match used(&entry?.path()) {
                Ok(size) => n += size,
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(n)
}
pub struct Process {
    child: Child,
    root: PathBuf,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
    pg: bool,
    reaped: bool,
}
impl Process {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn input(&mut self, secret: &str) -> Result<()> {
        writeln!(self.child.stdin.take().ok_or("no child stdin")?, "{secret}")?;
        Ok(())
    }
    pub fn ensure_alive(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_some() {
            return Err(format!("child exited, see {}", self.stderr.display()).into());
        }
        Ok(())
    }
    fn finish(&mut self, seconds: u64) -> Result<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let status = loop {
            if let Some(s) = self.child.try_wait()? {
                break s;
            }
            if Instant::now() >= deadline {
                return Err(format!("child {} timed out", self.child.id()).into());
            }
            sleep(Duration::from_millis(10));
        };
        self.reaped = true;
        log(
            &self.root,
            json!({"reaped":self.pid(),"exit":status.code(),"signal":status.signal(),
            "stdout":self.stdout,"stdout_sha256":sha256(&fs::read(&self.stdout)?),
            "stderr":self.stderr,"stderr_sha256":sha256(&fs::read(&self.stderr)?)}),
        )?;
        Ok(status)
    }
    pub fn wait(mut self, success: bool) -> Result<Vec<u8>> {
        let s = self.finish(45)?;
        if s.code() != Some(if success { 0 } else { 1 }) {
            return Err(format!("unexpected exit {s}, see {}", self.stderr.display()).into());
        }
        Ok(fs::read(if success { &self.stdout } else { &self.stderr })?)
    }
    pub fn json(self) -> Result<Value> {
        Ok(serde_json::from_slice(&self.wait(true)?)?)
    }
    fn signal(&mut self) -> Result<()> {
        self.ensure_alive()?;
        if self.pg {
            kill_process(
                Pid::from_raw(self.pid().try_into()?).ok_or("bad postmaster pid")?,
                Signal::INT,
            )?;
        } else {
            self.child.kill()?;
        }
        Ok(())
    }
    pub fn stop(mut self) -> Result<()> {
        self.signal()?;
        let status = self.finish(20)?;
        if (self.pg && !status.success()) || (!self.pg && status.signal() != Some(9)) {
            return Err("unexpected child shutdown".into());
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.signal();
            if self.finish(15).is_err() {
                let _ = self.child.kill();
                let _ = self.finish(5);
                let _ = log(&self.root, json!({"cleanup_unconfirmed":self.pid()}));
            }
        }
    }
}

pub struct Login {
    pub user: String,
    secret: String,
    dsn: String,
}
impl Login {
    fn new(user: &str, dir: &Path) -> Result<Self> {
        let secret = fs::read_to_string("/proc/sys/kernel/random/uuid")?
            .trim()
            .to_owned();
        let dsn = format!(
            "host={} port=56533 dbname=postgres user={user} password={secret} connect_timeout=3",
            dir.join("s").display()
        );
        Ok(Self {
            user: user.into(),
            secret,
            dsn,
        })
    }
    pub fn connect(&self) -> Result<Client> {
        Ok(Client::connect(&self.dsn, NoTls)?)
    }
    pub fn authorize_guarded(&self, worker: &mut Process) -> Result<()> {
        worker.input(&self.secret)
    }
    pub fn replace_writer(&self, agent: &str, branch: &str) -> Result<()> {
        persistence::Store::connect(&self.dsn)?.acquire(persistence::Scope {
            agent_id: agent,
            branch_id: branch,
        })?;
        Ok(())
    }
}

pub struct Lab {
    pub root: PathBuf,
    pub bin: PathBuf,
    tools: PathBuf,
    pub owner: Login,
    postmaster: Option<Process>,
    start: Instant,
    serial: std::cell::Cell<usize>,
    binaries: Value,
}

impl Lab {
    pub fn create(start: Instant) -> Result<Self> {
        let requested = PathBuf::from(std::env::var("EMO_REPORT_ROOT")?);
        assert_eq!(requested, Path::new(ROOT));
        assert_eq!(requested.canonicalize()?, requested);
        assert!(
            fs::read_to_string("/proc/self/mountinfo")?
                .lines()
                .any(|s| s.split_whitespace().nth(4)
                    == Some("/run/media/kakeru/94cde630-4e6a-4414-9e7a-4bb9406fbada"))
        );
        let root = tempfile::Builder::new()
            .prefix("r")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(requested)?
            .keep();
        eprintln!("private publication artifacts {}", root.display());
        assert_eq!(fs::metadata(&root)?.mode() & 0o777, 0o700);
        for sub in ["s", "commands", "tmp"] {
            fs::DirBuilder::new().mode(0o700).create(root.join(sub))?;
        }
        assert!(root.join("s/.s.PGSQL.56533").as_os_str().len() < 108);
        let bin = PathBuf::from(std::env::var("CARGO_TARGET_DIR")?)
            .canonicalize()?
            .join("debug");
        let tools = PathBuf::from(std::env::var("EMO_PG17_BIN")?).canonicalize()?;
        let owner = Login::new(ADMIN, &root)?;
        let mut lab = Self {
            root,
            bin,
            tools,
            owner,
            postmaster: None,
            start,
            serial: 0.into(),
            binaries: Value::Null,
        };
        lab.monitor()?;
        lab.binaries = lab.inventory()?;
        save(&lab.root.join("executables.json"), &lab.binaries)?;
        Ok(lab)
    }
    fn inventory(&self) -> Result<Value> {
        let mut v = json!({});
        for path in [
            "report-coordinator",
            "reference-run",
            "episode-memory",
            "emo-workspace-core",
            "worker-rpc",
            "examples/lab-pki",
        ]
        .map(|name| self.bin.join(name))
        .into_iter()
        .chain(["initdb", "postgres", "psql"].map(|name| self.tools.join(name)))
        .chain([std::env::current_exe()?])
        {
            let bytes = fs::read(&path)?;
            v[path.to_str().ok_or("non UTF8 binary")?] =
                json!({"sha256":sha256(&bytes),"length":bytes.len()});
        }
        Ok(v)
    }
    pub fn evidence(&self, v: Value) -> Result<()> {
        log(&self.root, v)
    }
    pub fn monitor(&self) -> Result<()> {
        let space = statvfs(&self.root)?;
        let free = space.f_bavail * space.f_frsize;
        let bytes = used(&self.root)?;
        let seconds = self.start.elapsed().as_secs();
        self.evidence(json!({"bytes":bytes,"seconds":seconds,"free":free}))?;
        if free < 2 << 30 || bytes >= 1536 << 20 || seconds >= 1060 {
            return Err("trial reserve reached".into());
        }
        Ok(())
    }
    pub fn command(&self, name: &str) -> Command {
        let pg = matches!(name, "postgres" | "psql" | "initdb");
        let mut c = Command::new(if pg {
            self.tools.join(name)
        } else {
            self.bin.join(name)
        });
        c.env_clear()
            .current_dir(&self.root)
            .env("TMPDIR", self.root.join("tmp"))
            .env("HOME", &self.root)
            .stdin(Stdio::null());
        c
    }
    pub fn launch(&self, c: &mut Command, pg: bool) -> Result<Process> {
        if self.start.elapsed() >= Duration::from_secs(1060) {
            return Err("trial cleanup reserve".into());
        }
        let seq = self.serial.get() + 1;
        self.serial.set(seq);
        if seq.is_multiple_of(8) {
            self.monitor()?;
        }
        let stdout = self.root.join(format!("commands/{seq:04}.out"));
        let stderr = self.root.join(format!("commands/{seq:04}.err"));
        let args: Vec<_> = c
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        self.evidence(json!({"seq":seq,"program":c.get_program().to_str(),"argv":args}))?;
        let child = c
            .stdout(fs::File::create_new(&stdout)?)
            .stderr(fs::File::create_new(&stderr)?)
            .spawn()?;
        let process = Process {
            child,
            pg,
            stdout,
            stderr,
            root: self.root.clone(),
            reaped: false,
        };
        self.evidence(json!({"seq":seq,"spawned":process.pid()}))?;
        Ok(process)
    }
    pub fn cli(&self, who: &Login, bin: &str, args: &[&str]) -> Result<Process> {
        let mut c = self.command(bin);
        c.args(args).env("EMO_DATABASE_URL", &who.dsn);
        self.launch(&mut c, false)
    }
    pub fn sql(&self, script: &str, args: &[(&str, &str)]) -> Result<()> {
        let mut c = self.command("psql");
        c.env("PGPASSWORD", &self.owner.secret)
            .args(["-Xq", "-h"])
            .arg(self.root.join("s"))
            .args([
                "-p",
                "56533",
                "-U",
                ADMIN,
                "-d",
                "postgres",
                "-v",
                "ON_ERROR_STOP=1",
            ]);
        for (key, value) in args {
            c.arg("-v").arg(format!("{key}={value}"));
        }
        c.arg("-f").arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../")
                .join(script),
        );
        self.launch(&mut c, false)?.wait(true)?;
        Ok(())
    }
    pub fn login(&self, name: &str) -> Result<Login> {
        let who = Login::new(name, &self.root)?;
        self.owner.connect()?.batch_execute(&format!(
            "CREATE ROLE {name} LOGIN NOINHERIT PASSWORD '{}'",
            who.secret
        ))?;
        Ok(who)
    }
    pub fn initialize(&mut self) -> Result<Value> {
        self.initialize_profile(false)
    }
    fn initialize_profile(&mut self, series: bool) -> Result<Value> {
        let mut version = self.command("postgres");
        version.arg("--version");
        let actual = String::from_utf8(self.launch(&mut version, false)?.wait(true)?)?;
        assert_eq!(actual.trim(), "postgres (PostgreSQL) 17.12");
        let mut password = tempfile::NamedTempFile::new_in(&self.root)?;
        writeln!(password, "{}", self.owner.secret)?;
        password.flush()?;
        let mut c = self.command("initdb");
        c.args([
            "-U",
            ADMIN,
            "--no-locale",
            "-E",
            "UTF8",
            "-A",
            "scram-sha-256",
            "-D",
            "data",
        ])
        .arg(format!("--pwfile={}", password.path().display()));
        let result = self.launch(&mut c, false)?.wait(true);
        password.close()?;
        result?;
        let start = self.start_db()?;
        self.owner
            .connect()?
            .batch_execute("REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC")?;
        self.cli(
            &self.owner,
            "reference-run",
            &["init", "resident1", "life", "--frame-storage", "raw"],
        )?
        .json()?;
        for script in [
            "observer/annotation",
            "post-reflection/sql",
            "episode-memory/sql",
            "worker-rpc/sql",
            if series {
                "report-coordinator/sql/series"
            } else {
                "report-coordinator/sql"
            },
        ] {
            self.sql(&format!("{script}/install.sql"), &[])?;
        }
        Ok(start)
    }
    pub fn start_db(&mut self) -> Result<Value> {
        self.monitor()?;
        let mut c = self.command("postgres");
        c.arg("-D")
            .arg(self.root.join("data"))
            .args(["-h", "", "-p", "56533", "-k"])
            .arg(self.root.join("s"))
            .args([
                "-c",
                "fsync=on",
                "-c",
                "synchronous_commit=on",
                "-c",
                "full_page_writes=on",
                "-c",
                "unix_socket_permissions=0700",
                "-c",
                "log_min_error_statement=panic",
                "-c",
                "log_statement=none",
                "-c",
                "statement_timeout=15000",
                "-c",
                "idle_in_transaction_session_timeout=30000",
                "-c",
                "max_wal_size=128MB",
            ]);
        let mut p = self.launch(&mut c, true)?;
        let until = Instant::now() + Duration::from_secs(25);
        let mut db = loop {
            p.ensure_alive()?;
            if let Ok(db) = self.owner.connect() {
                break db;
            }
            if Instant::now() >= until {
                return Err("postmaster unavailable".into());
            }
            sleep(Duration::from_millis(40));
        };
        let mut id:Value=serde_json::from_str(db.query_one(
          "SELECT json_build_object('system',system_identifier::text,'started',pg_postmaster_start_time(),
             'data',current_setting('data_directory'),'socket',current_setting('unix_socket_directories'),
             'valid',current_setting('server_version_num')='170012' AND current_setting('fsync')='on'
             AND current_setting('synchronous_commit')='on' AND current_setting('full_page_writes')='on'
             AND current_setting('listen_addresses')='' AND inet_server_addr() IS NULL AND current_database()='postgres'
             AND system_user='scram-sha-256:report_owner')::text FROM pg_control_system()",&[])?.get(0))?;
        id["pid"] = json!(p.pid());
        assert!(
            id["valid"] == true
                && id["data"] == self.root.join("data").to_str().unwrap()
                && id["socket"] == self.root.join("s").to_str().unwrap()
        );
        assert_eq!(
            fs::read_to_string(self.root.join("data/postmaster.pid"))?
                .lines()
                .next()
                .unwrap()
                .parse::<u32>()?,
            p.pid()
        );
        self.evidence(json!({"postmaster":id}))?;
        self.postmaster = Some(p);
        Ok(id)
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.postmaster.take().ok_or("no live PG")?.stop()?;
        assert!(!self.root.join("data/postmaster.pid").try_exists()?);
        assert!(fs::read_dir(self.root.join("s"))?.next().is_none());
        self.monitor()
    }
    pub fn finish(&self) -> Result<()> {
        assert_eq!(self.binaries, self.inventory()?);
        self.monitor()?;
        self.evidence(json!({"checked_binaries":true,"completed":self.serial.get(),"shutdown":self.postmaster.is_none()}))?;
        assert!(self.start.elapsed() < Duration::from_secs(1200));
        Ok(())
    }
}
