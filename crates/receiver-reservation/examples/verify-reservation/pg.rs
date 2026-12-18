use crate::runner::{path, record};
use anyhow::{Context, Result, ensure};
use emo_receiver_reservation::Supervisor;
use persistence::{FrameStorage, Store};
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

pub fn tag(profile: FrameStorage) -> &'static str {
    match profile {
        FrameStorage::Raw => "raw",
        FrameStorage::AnchoredV1 => "anchored",
    }
}

pub fn other(profile: FrameStorage) -> FrameStorage {
    match profile {
        FrameStorage::Raw => FrameStorage::AnchoredV1,
        FrameStorage::AnchoredV1 => FrameStorage::Raw,
    }
}

pub struct Db {
    pub area: PathBuf,
    pub name: String,
    pub profile: FrameStorage,
    pub url: String,
}

impl Db {
    pub fn local(area: &Path, name: &str, profile: FrameStorage) -> Result<Self> {
        ensure!(
            name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                && area.is_absolute()
                && area
                    .as_os_str()
                    .as_encoded_bytes()
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(b)),
            "unsafe local endpoint"
        );
        Ok(Self {
            area: area.into(),
            name: name.into(),
            profile,
            url: format!(
                "host={} dbname={name} port=5432 connect_timeout=3",
                area.display()
            ),
        })
    }

    pub fn store(&self) -> Result<Store> {
        Ok(Store::connect(&self.url)?)
    }
    pub fn supervisor(&self) -> Result<Supervisor> {
        Supervisor::connect(&self.area, &self.name, self.profile)
    }
    pub fn sql(&self) -> Result<Client> {
        let mut c = Client::connect(&self.url, NoTls)?;
        c.batch_execute("SET search_path=emo_store,pg_catalog; SET statement_timeout='5s'")?;
        Ok(c)
    }

    pub fn event(&self, event: Value) -> Result<()> {
        record(&self.area, json!({"db":self.name,"observation":event}))
    }
}

pub struct Cluster {
    pub area: PathBuf,
    bin: PathBuf,
    data: PathBuf,
    started: Option<Value>,
    running: bool,
    serial: AtomicUsize,
}

impl Cluster {
    pub fn create(area: PathBuf) -> Result<Self> {
        let data = area.join("data");
        let mut cluster = Self {
            area,
            bin: path("EMO_PG17_BIN")?,
            data,
            started: None,
            running: false,
            serial: AtomicUsize::new(0),
        };
        for file in ["postgres", "initdb", "pg_ctl", "pg_dump", "pg_restore"] {
            let output = cluster.exec(cluster.pg(file).arg("--version"), 0)?;
            ensure!(String::from_utf8(output)?.contains(" 17."), "PG17 required");
        }
        cluster.exec(
            cluster
                .pg("initdb")
                .args(["--no-locale", "-A", "trust", "-E", "UTF8", "-D"])
                .arg(&cluster.data),
            0,
        )?;
        cluster.start()?;
        Ok(cluster)
    }

    fn pg(&self, program: &str) -> Command {
        let mut cmd = Command::new(self.bin.join(program));
        cmd.env_clear().env("LC_ALL", "C").env("TMPDIR", &self.area);
        cmd
    }

    /// Redirect to files from the start, so a failed command still leaves evidence.
    pub fn exec(&self, cmd: &mut Command, expected: i32) -> Result<Vec<u8>> {
        let i = self.serial.fetch_add(1, Ordering::Relaxed);
        let stdout = self.area.join(format!("{i:03}.out"));
        let stderr = self.area.join(format!("{i:03}.err"));
        let args = cmd.get_args().map(|s| s.to_str()).collect::<Vec<_>>();
        let urls = cmd
            .get_envs()
            .filter(|(k, _)| k.as_encoded_bytes().ends_with(b"DATABASE_URL"))
            .map(|(k, v)| (k.to_str(), v.and_then(|s| s.to_str())))
            .collect::<Vec<_>>();
        record(
            &self.area,
            json!({"command":i,"exe":cmd.get_program().to_str(),"args":args,"databases":urls,
            "stdout":stdout,"stderr":stderr,"expected":expected}),
        )?;
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(File::create_new(&stdout)?)
            .stderr(File::create_new(&stderr)?)
            .spawn()?;
        let status = child.wait()?;
        record(
            &self.area,
            json!({"command":i,"child":child.id(),"exit":status.to_string()}),
        )?;
        ensure!(
            status.code() == Some(expected),
            "command {i} exited {status}, see {}",
            stderr.display()
        );
        if expected == 1 {
            Ok(fs::read(stderr)?)
        } else {
            Ok(fs::read(stdout)?)
        }
    }

    fn start(&mut self) -> Result<()> {
        let settings = format!(
            "-p 5432 -k {} -c unix_socket_permissions=0700 -c listen_addresses='' \
            -c fsync=on -c synchronous_commit=on -c full_page_writes=on -c max_connections=40 \
            -c shared_buffers=16MB -c min_wal_size=32MB -c max_wal_size=128MB",
            self.area.display()
        );
        self.running = true;
        self.exec(
            self.pg("pg_ctl")
                .arg("-D")
                .arg(&self.data)
                .args(["start", "-w", "-t", "30", "-o", &settings, "-l"])
                .arg(self.area.join("postgres.log")),
            0,
        )?;
        let mut sql = Db::local(&self.area, "postgres", FrameStorage::Raw)?.sql()?;
        let row=sql.query_one("SELECT json_build_object('system',system_identifier::text,
            'started',pg_postmaster_start_time(),'version',current_setting('server_version'),
            'data',current_setting('data_directory'),'socket',current_setting('unix_socket_directories'),
            'listen',current_setting('listen_addresses'),'socket_only',inet_server_addr() IS NULL,
            'fsync',current_setting('fsync'),'sync',current_setting('synchronous_commit'),
            'full',current_setting('full_page_writes'))::text FROM pg_control_system()",&[])?;
        let info: Value = serde_json::from_str(row.get(0))?;
        record(&self.area, json!({"start":info}))?;
        ensure!(
            info["version"]
                .as_str()
                .is_some_and(|v| v.starts_with("17."))
                && info["data"] == self.data.to_str().context("data")?
                && info["socket"] == self.area.to_str().context("socket")?
                && info["listen"] == ""
                && info["socket_only"] == true
                && info["fsync"] == "on"
                && info["sync"] == "on"
                && info["full"] == "on",
            "wrong cluster or settings"
        );
        if let Some(old) = self.started.as_ref() {
            ensure!(
                old["started"] != info["started"] && old["system"] == info["system"],
                "restart mismatch"
            );
        }
        self.started = Some(info);
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.running {
            self.exec(
                self.pg("pg_ctl")
                    .arg("-D")
                    .arg(&self.data)
                    .args(["stop", "-m", "fast", "-w", "-t", "30"]),
                0,
            )?;
            self.running = false;
        }
        Ok(())
    }

    pub fn restart(&mut self) -> Result<()> {
        self.stop()?;
        self.start()
    }

    pub fn create_db(&self, name: &str, profile: FrameStorage) -> Result<Db> {
        let db = Db::local(&self.area, name, profile)?;
        Db::local(&self.area, "postgres", profile)?
            .sql()?
            .batch_execute(&format!("CREATE DATABASE {name}"))?;
        db.event(json!({"created":name,"profile":tag(profile)}))?;
        Ok(db)
    }

    pub fn database(&self, label: &str, profile: FrameStorage) -> Result<Db> {
        self.create_db(&format!("{}_{}", label, tag(profile)), profile)
    }

    pub fn legacy(&self, db: &Db, args: &[&str], error: Option<&str>) -> Result<Vec<u8>> {
        let mut cmd = Command::new(path("EMO_LEGACY_STORE")?);
        cmd.env_clear().env("EMO_DATABASE_URL", &db.url).args(args);
        let output = self.exec(&mut cmd, i32::from(error.is_some()))?;
        if let Some(reason) = error {
            let text = std::str::from_utf8(&output)?;
            ensure!(
                text.contains(reason),
                "legacy {args:?} wrong refusal: {text}"
            );
            db.event(json!({"legacy_refusal":args,"cause":text}))?;
        }
        Ok(output)
    }

    pub fn regression(&self, db: &Db) -> Result<()> {
        for suite in ["postgres", "anchored"] {
            if suite == "anchored" && db.profile == FrameStorage::Raw {
                continue;
            }
            let mut cmd = Command::new(path("CARGO")?);
            cmd.args([
                "test",
                "--locked",
                "--offline",
                "-p",
                "persistence",
                "--test",
                suite,
                "--",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("EMO_TEST_DATABASE_URL", &db.url)
            .env("EMO_TEST_ANCHORED_DATABASE_URL", &db.url)
            .env("TMPDIR", &self.area);
            let report = String::from_utf8(self.exec(&mut cmd, 0)?)?;
            let n = if suite == "postgres" { 7 } else { 1 };
            ensure!(
                report.contains(&format!(
                    "{n} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
                )) && report
                    .lines()
                    .filter(|s| s.starts_with("test ") && s.contains(" ... "))
                    .count()
                    == n,
                "incomplete PG suite {suite}"
            );
            db.event(json!({"suite":suite,"passed":n,"case_output":report}))?;
        }
        Ok(())
    }

    pub fn restore(&self, db: &Db) -> Result<Db> {
        let dump = self.area.join(format!("{}.dump", db.name));
        self.exec(
            self.pg("pg_dump")
                .arg("-h")
                .arg(&self.area)
                .args(["-p", "5432", "-Fc", "-f"])
                .arg(&dump)
                .arg(&db.name),
            0,
        )?;
        let restored = self.create_db(&format!("copy_{}", db.name), db.profile)?;
        self.exec(
            self.pg("pg_restore")
                .arg("-h")
                .arg(&self.area)
                .args(["-p", "5432", "--exit-on-error", "-d", &restored.name])
                .arg(dump),
            0,
        )?;
        Ok(restored)
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!("PG cleanup failed: {e:#}");
        }
    }
}
