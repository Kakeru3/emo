use anyhow::{Context, Result, ensure};
use postgres::{Client, NoTls};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{BufRead, BufReader},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};
use tempfile::TempDir;

const ADMIN: &str = "annotation_test_admin";
const SQL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/annotation");

pub fn checked(cmd: &mut Command) -> Result<String> {
    let output = cmd
        .output()
        .with_context(|| format!("launch {:?}", cmd.get_program()))?;
    ensure!(
        output.status.success(),
        "{:?} failed: {}",
        cmd.get_program(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

pub struct Process(Child);
impl Process {
    pub fn start(cmd: &mut Command) -> Result<Self> {
        Ok(Self(cmd.spawn()?))
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.0.try_wait()?.is_none() {
            self.0.kill()?;
        }
        self.0.wait()?;
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub struct App {
    pub process: Process,
    pub url: String,
}
impl App {
    pub fn origin(&self) -> &str {
        self.url.split_once("/desk/").map_or(&self.url, |x| x.0)
    }
}

pub struct Database {
    _socket: TempDir,
    dsn: String,
    cluster: PathBuf,
    out: PathBuf,
}
impl Drop for Database {
    fn drop(&mut self) {
        if let Err(e) = checked(
            Command::new("pg_ctl")
                .arg("-D")
                .arg(&self.cluster)
                .args(["-m", "fast", "-w", "stop"]),
        ) {
            eprintln!("stop PostgreSQL: {e}");
        }
    }
}
impl Database {
    pub fn new(out: &Path) -> Result<Self> {
        let socket = tempfile::Builder::new()
            .prefix("emo-ann-")
            .tempdir_in("/tmp")?;
        let port = port()?;
        let cluster = out.join("postgres");
        checked(Command::new("initdb").arg("-D").arg(&cluster).args([
            "-U",
            ADMIN,
            "-A",
            "trust",
            "--encoding=UTF8",
            "--no-locale",
        ]))?;
        let opts = format!(
            "-k {} -p {port} -c listen_addresses='' -c unix_socket_permissions=0700",
            socket.path().display()
        );
        checked(
            Command::new("pg_ctl")
                .arg("-D")
                .arg(&cluster)
                .arg("-l")
                .arg(out.join("postgres.log"))
                .arg("-o")
                .arg(opts)
                .args(["-w", "start"]),
        )?;
        Ok(Self {
            dsn: format!(
                "host={} port={port} dbname=postgres",
                socket.path().display()
            ),
            _socket: socket,
            cluster,
            out: out.to_owned(),
        })
    }
    fn login(&self, role: &str) -> String {
        format!("{} user={role}", self.dsn)
    }
    pub fn connect(&self, role: &str) -> Result<Client> {
        Ok(Client::connect(&self.login(role), NoTls)?)
    }
    pub fn admin(&self) -> Result<Client> {
        self.connect(ADMIN)
    }
    pub fn reference(&self, args: &[&str]) -> Result<String> {
        checked(
            Command::new("reference-run")
                .env("EMO_DATABASE_URL", self.login(ADMIN))
                .args(args),
        )
    }
    fn script(&self, name: &str, vars: &[(&str, &str)]) -> Result<()> {
        let mut cmd = Command::new("psql");
        cmd.args(["-X", "-v", "ON_ERROR_STOP=1", "-d", &self.login(ADMIN)]);
        for (key, value) in vars {
            cmd.arg("-v").arg(format!("{key}={value}"));
        }
        checked(cmd.arg("-f").arg(Path::new(SQL).join(name)))?;
        Ok(())
    }
    pub fn seed(&self) -> Result<()> {
        for branch in ["main", "other"] {
            self.reference(&["init", "example", branch])?;
            self.reference(&["step", "example", branch, "step-one"])?;
        }
        self.script("install.sql", &[])?;
        let mut db = self.admin()?;
        for (role, branch, writer) in [
            ("notes_writer", "main", "true"),
            ("notes_reader", "main", "false"),
            ("other_writer", "other", "true"),
        ] {
            db.batch_execute(&format!("CREATE ROLE {role} LOGIN"))?;
            self.script(
                "grant.sql",
                &[
                    ("login", role),
                    ("author", role),
                    ("agent", "example"),
                    ("branch", branch),
                    ("run", &format!("run-{branch}")),
                    ("writer", writer),
                ],
            )?;
        }
        for branch in ["main", "other"] {
            for revision in [2i64, 3] {
                let hash:String=db.query_one("SELECT encode(state_digest,'hex') FROM emo_store.core_frames WHERE agent_id='example' AND branch_id=$1 AND revision=$2",&[&branch,&revision])?.get(0);
                self.script(
                    "register.sql",
                    &[
                        ("agent", "example"),
                        ("branch", branch),
                        ("run", &format!("run-{branch}")),
                        ("rev", &revision.to_string()),
                        ("digest", &hash),
                    ],
                )?;
            }
        }
        db.batch_execute("CREATE ROLE legacy_reader LOGIN; GRANT USAGE ON SCHEMA emo_store TO legacy_reader; GRANT SELECT ON ALL TABLES IN SCHEMA emo_store TO legacy_reader")?;
        Ok(())
    }
    pub fn snapshot(&self) -> Result<BTreeMap<String, String>> {
        let mut db = self.admin()?;
        let mut output = BTreeMap::new();
        for row in db.query("SELECT format('%I.%I',schemaname,tablename) FROM pg_tables WHERE schemaname IN ('emo_store','emo_reference_world') ORDER BY 1",&[])? {
            let table:String=row.get(0);
            let rows:Vec<String>=db.query(&format!("SELECT to_jsonb(r)::text FROM {table} r ORDER BY 1"),&[])?.into_iter().map(|r|r.get(0)).collect();
            output.insert(table,emo_contracts::sha256(rows.join("\n").as_bytes()));
        }
        ensure!(
            output.contains_key("emo_store.core_frames")
                && output.contains_key("emo_reference_world.receipts"),
            "fixture tables are missing"
        );
        Ok(output)
    }
    pub fn app(&self, name: &str, role: &str, writer: bool) -> Result<App> {
        let mut cmd = if role == "legacy_reader" {
            let mut c = Command::new("emo-observer");
            c.env("EMO_DATABASE_URL", self.login(role))
                .args(["--agent", "example", "--branch", "main"]);
            c
        } else {
            let mut c = Command::new("emo-annotations");
            c.env("EMO_ANNOTATION_URL", self.login(role));
            if writer {
                c.arg("--write");
            }
            c
        };
        let stderr = self.out.join(format!("{name}.stderr"));
        let mut process = Process::start(
            cmd.args(["--port", "0"])
                .stdout(Stdio::piped())
                .stderr(File::create(&stderr)?),
        )?;
        let mut line = String::new();
        BufReader::new(process.0.stdout.take().context("missing stdout")?).read_line(&mut line)?;
        let url = line.trim().to_owned();
        ensure!(
            url.starts_with("http://127.0.0.1:"),
            "failed starting {name}: {}",
            fs::read_to_string(stderr)?
        );
        Ok(App { process, url })
    }
}

pub fn executable(name: &str) -> Result<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .with_context(|| format!("{name} missing from PATH"))
}
