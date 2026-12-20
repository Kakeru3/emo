//! Directly owned, fresh PG17. All connections use one real private directory.
use super::*;
use postgres::{Client, IsolationLevel, NoTls, Transaction};
use runner::{Child, Process, file_hash, log, private, uid};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const EXPECTED: &str = "/home/kakeru/.local/state/emo-development/postgres17/bin";
const BIN: &str = "/nix/store/h9l8gjf4qp5rz73f973d0zjqi10wm5dj-postgresql-17.12/bin";
const POSTGRES: &str = "41bc8eaf07249db0a36e251156bdc4005bfab851136c961c059c75a80bbfc2b8";
const INITDB: &str = "22b78c771ec5a3654b7f5ad9ab16f85e3dc3d562013a7f2ed7024f3ee789c1d1";
const PORT: &str = "5432";

fn binary(name: &str) -> PathBuf {
    Path::new(BIN).join(name)
}

pub(super) fn binaries() -> Result<Value> {
    let bin = Path::new(BIN);
    let link = fs::symlink_metadata(Path::new(EXPECTED).parent().ok_or_eyre("PG link")?)?;
    ensure!(
        link.file_type().is_symlink() && link.uid() == uid()?,
        "PG link owner"
    );
    ensure!(
        std::env::var("EMO_PG17_BIN")? == EXPECTED
            && Path::new(EXPECTED).canonicalize()? == bin
            && bin.canonicalize()? == bin,
        "wrong PG registration path"
    );
    for (name, hash) in [("postgres", POSTGRES), ("initdb", INITDB)] {
        ensure!(
            runner::exe_hash(&binary(name), 0)? == hash,
            "PG17 binary {name}"
        );
    }
    Ok(json!({"bin":bin,"postgres":POSTGRES,"initdb":INITDB,"version":170012}))
}

fn launch(area: &Path, name: &str) -> Command {
    let mut c = Command::new(binary(name));
    c.current_dir(area)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env("TMPDIR", area)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    c
}

fn initialize(area: &Path) -> Result<()> {
    let data = area.join("data");
    ensure!(!data.try_exists()?, "refusing existing PGDATA");
    let output = log(area, "initdb.log")?;
    let mut child = Child(
        launch(area, "initdb")
            .arg("-D")
            .arg(data)
            .args([
                "--no-locale",
                "--encoding=UTF8",
                "--auth-local=trust",
                "--auth-host=reject",
                "-U",
                "resident",
            ])
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?,
    );
    ensure!(child.wait(60)?.success(), "private initdb failed");
    Ok(())
}

fn data_identity(area: &Path) -> Result<Value> {
    private(area)?;
    let data = area.join("data");
    private(&data)?;
    ensure!(
        fs::read_to_string(data.join("PG_VERSION"))? == "17\n",
        "PGDATA version"
    );
    let m = fs::metadata(&data)?;
    let mut configs = json!({});
    for f in [
        "PG_VERSION",
        "postgresql.conf",
        "postgresql.auto.conf",
        "pg_hba.conf",
        "pg_ident.conf",
    ] {
        configs[f] = json!(file_hash(&data.join(f))?);
    }
    Ok(json!({"path":data,"device":m.dev(),"inode":m.ino(),"config":configs}))
}

fn socket(area: &Path) -> PathBuf {
    area.join(".s.PGSQL.5432")
}

pub(super) fn stopped(area: &Path) -> Result<()> {
    for path in [
        socket(area),
        area.join(".s.PGSQL.5432.lock"),
        area.join("data/postmaster.pid"),
    ] {
        ensure!(!path.try_exists()?, "postmaster artifact remains: {path:?}");
    }
    Ok(())
}

fn pidfile(area: &Path, pid: u32) -> Result<String> {
    let s = fs::read_to_string(area.join("data/postmaster.pid"))?;
    let lines = s.lines().collect::<Vec<_>>();
    let socket = fs::symlink_metadata(socket(area))?;
    ensure!(
        lines.len() >= 8
            && lines[0].parse::<u32>()? == pid
            && Path::new(lines[1]) == area.join("data")
            && lines[2].parse::<u64>()? > 0
            && lines[3] == PORT
            && Path::new(lines[4]) == area
            && lines[7].trim() == "ready"
            && socket.uid() == uid()?
            && socket.file_type().is_socket()
            && socket.mode() & 0o777 == 0o700,
        "unexpected postmaster or Unix socket"
    );
    Ok(s)
}

fn server(c: &mut Client, area: &Path, cold: bool) -> Result<Value> {
    let row=c.query_one("SELECT json_build_object(
            'version',current_setting('server_version_num'),'encoding',current_setting('server_encoding'),
            'data',current_setting('data_directory'),'socket',current_setting('unix_socket_directories'),
            'tcp',current_setting('listen_addresses'),'port',current_setting('port'),
            'mode',current_setting('unix_socket_permissions'),'local',inet_server_addr() IS NULL,
            'sync',current_setting('synchronous_commit'),'fsync',current_setting('fsync'),
            'wal',current_setting('full_page_writes'),'recovery',pg_is_in_recovery(),
            'database',current_database(),'owner',current_user,'zone',current_setting('timezone'))::text,
            (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint,
            current_setting('default_transaction_read_only'),current_setting('transaction_read_only'),
            system_identifier::text,(SELECT oid::bigint FROM pg_database WHERE datname=current_database())
        FROM pg_control_system()",&[])?;
    let settings: Value = serde_json::from_str(row.try_get::<_, &str>(0)?)?;
    let expected = if cold { "on" } else { "off" };
    let system = row.try_get::<_, &str>(4)?;
    let oid = row.try_get::<_, i64>(5)?;
    ensure!(
        settings
            == json!({"version":"170012","encoding":"UTF8","data":area.join("data"),
        "socket":area,"tcp":"","port":PORT,"mode":"0700","local":true,"sync":"on","fsync":"on",
        "wal":"on","recovery":false,"database":"postgres","owner":"resident","zone":"UTC"})
            && row.try_get::<_, &str>(2)? == expected
            && row.try_get::<_, &str>(3)? == expected
            && system.parse::<u64>()? > 0
            && oid > 0,
        "PG17.12 or settings mismatch: {settings}"
    );
    Ok(
        json!({"settings":settings,"system":system,"oid":oid,"started_us":row.try_get::<_,i64>(1)?,
        "default_read_only":expected}),
    )
}

fn registration(tx: &mut Transaction<'_>) -> Result<Value> {
    let r = tx.query_one(
        "SELECT system_identifier::text,database_oid::bigint,database_name,
        data_directory,sockets,encode(catalog_digest,'hex')
        FROM current_receiver_database WHERE singleton AND NOT anchored
        AND current_setting('transaction_read_only')='on'
        AND current_setting('transaction_isolation')='repeatable read'
        AND (SELECT count(*) FROM receiver_registration)=1",
        &[],
    )?;
    let versions = tx.query(
        "SELECT version,sql_digest FROM schema_versions ORDER BY version",
        &[],
    )?;
    let migrations: [&[u8]; 3] = [
        include_bytes!("../../../persistence/migrations/0001_state_store.sql"),
        include_bytes!("../../../persistence/migrations/0002_enqueue_admission.sql"),
        include_bytes!("../../../persistence/migrations/0003_receiver_reservation_v1.sql"),
    ];
    ensure!(versions.len() == 3, "schema_versions");
    for (i, (row, sql)) in versions.iter().zip(migrations).enumerate() {
        ensure!(
            row.try_get::<_, i32>(0)? == i32::try_from(i + 1)?
                && row.try_get::<_, &[u8]>(1)? == persistence::digest(sql),
            "migration {i}"
        );
    }
    Ok(
        json!({"system":r.try_get::<_,&str>(0)?,"oid":r.try_get::<_,i64>(1)?,
        "name":r.try_get::<_,&str>(2)?,"data":r.try_get::<_,&str>(3)?,"sockets":r.try_get::<_,&str>(4)?,
        "catalog":r.try_get::<_,&str>(5)?,"raw":true,"migrations":migrations.map(sha)}),
    )
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    data: Value,
    process: Process,
    pidfile: String,
    server: Value,
    registration: Value,
}

pub(super) struct Db {
    pub(super) dsn: String,
    area: PathBuf,
    cold: bool,
    pub(super) identity: Identity,
}

impl Db {
    // Every call has a new socket. The cold process creates no Store.
    pub(super) fn snapshot(&self) -> Result<Vec<ledger::History>> {
        let mut c = Client::connect(&self.dsn, NoTls)?;
        ensure!(
            server(&mut c, &self.area, self.cold)? == self.identity.server,
            "postmaster changed"
        );
        c.batch_execute("SET search_path=emo_store,pg_catalog")?;
        let mut tx = c
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        ensure!(
            registration(&mut tx)? == self.identity.registration,
            "database registration"
        );
        let rows = ledger::snapshot(&mut tx)?;
        tx.commit()?;
        c.close()?;
        Ok(rows)
    }
}

pub(super) struct Cluster {
    pub(super) db: Db,
    child: Child,
}

impl Cluster {
    pub(super) fn start(area: &Path, prior: Option<&Identity>) -> Result<Self> {
        let cold = prior.is_some();
        binaries()?;
        private(area)?;
        stopped(area)?;
        if !cold {
            initialize(area)?;
        }
        let data = data_identity(area)?;
        if let Some(old) = prior {
            ensure!(old.data == data, "changed PGDATA before recovery");
        }
        let mut command = launch(area, "postgres");
        command
            .arg("-D")
            .arg(area.join("data"))
            .args(["-h", "", "-p", PORT, "-k"])
            .arg(area)
            .args([
                "-c",
                "unix_socket_permissions=0700",
                "-c",
                "fsync=on",
                "-c",
                "synchronous_commit=on",
                "-c",
                "full_page_writes=on",
                "-c",
                "timezone=UTC",
                "-c",
                "log_statement=none",
                "-c",
                "log_min_error_statement=panic",
                "-c",
                "statement_timeout=5000",
                "-c",
                "lock_timeout=1500",
                "-c",
                "shared_buffers=16MB",
                "-c",
                "max_connections=24",
                "-c",
                "min_wal_size=32MB",
                "-c",
                "max_wal_size=128MB",
                "-c",
                "checkpoint_timeout=15min",
            ])
            .stderr(log(
                area,
                if cold { "recovery.log" } else { "postgres.log" },
            )?);
        if cold {
            command.args(["-c", "default_transaction_read_only=on"]);
        }
        let mut child = Child(command.spawn()?);
        let dsn = format!(
            "host={} port={PORT} dbname=postgres user=resident connect_timeout=2",
            area.display()
        );
        let start = Instant::now();
        let mut c = loop {
            child.alive()?;
            ensure!(
                start.elapsed() < Duration::from_secs(30),
                "PG startup timeout"
            );
            if let Ok(c) = Client::connect(&dsn, NoTls) {
                break c;
            }
            sleep(Duration::from_millis(40));
        };
        let process = Process::read(child.0.id(), &binary("postgres"), 0)?;
        ensure!(
            process.ppid == std::process::id() && process.sha256 == POSTGRES,
            "server process"
        );
        let pidfile = pidfile(area, child.0.id())?;
        let server = server(&mut c, area, cold)?;
        if !cold {
            persistence::Store::connect(&dsn)?
                .init_with_receiver_reservation(persistence::FrameStorage::Raw)?;
        }
        c.batch_execute("SET search_path=emo_store,pg_catalog")?;
        let mut tx = c
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let registration = registration(&mut tx)?;
        ensure!(
            registration["system"] == server["system"]
                && registration["oid"] == server["oid"]
                && registration["data"] == server["settings"]["data"]
                && registration["sockets"] == server["settings"]["socket"]
                && registration["name"] == server["settings"]["database"],
            "registration scope"
        );
        tx.commit()?;
        c.close()?;
        let identity = Identity {
            data,
            process,
            pidfile,
            server,
            registration,
        };
        if let Some(old) = prior {
            ensure!(
                old.server["settings"] == identity.server["settings"]
                    && old.registration == identity.registration
                    && old.process.pid != identity.process.pid
                    && old.process.ppid != identity.process.ppid
                    && old.server["started_us"]
                        .as_i64()
                        .ok_or_eyre("first startup")?
                        < identity.server["started_us"]
                            .as_i64()
                            .ok_or_eyre("restart")?,
                "not a new process on the same cluster"
            );
            verify_redo(area)?;
        }
        let db = Db {
            dsn,
            area: area.to_owned(),
            cold,
            identity,
        };
        if !cold {
            ensure!(db.snapshot()?.is_empty(), "initial storage is not empty");
        }
        Ok(Self { db, child })
    }

    // A live direct child remains waitable by this sole owner, hence its PID
    // cannot be reused between the final identity check and this signal.
    pub(super) fn stop(mut self) -> Result<Value> {
        let area = &self.db.area;
        let pid = self.child.0.id();
        let id = &self.db.identity;
        ensure!(
            Process::read(pid, &binary("postgres"), 0)? == id.process
                && pidfile(area, pid)? == id.pidfile
                && data_identity(area)? == id.data,
            "postmaster changed before shutdown"
        );
        let mut c = Client::connect(&self.db.dsn, NoTls)?;
        ensure!(
            server(&mut c, area, self.db.cold)? == id.server,
            "different server"
        );
        let since = Instant::now();
        while c
            .query_one(
                "SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend'
            AND pid<>pg_backend_pid()",
                &[],
            )?
            .try_get::<_, i64>(0)?
            != 0
        {
            ensure!(since.elapsed() < Duration::from_secs(3), "other PG clients");
            sleep(Duration::from_millis(25));
        }
        c.close()?;
        let (signal, name) = if self.db.cold {
            (libc::SIGINT, "fast")
        } else {
            (libc::SIGQUIT, "immediate")
        };
        self.child.alive()?;
        let before = now()?;
        let owned_pid: i32 = pid.try_into()?;
        ensure!(owned_pid > 1, "invalid child pid");
        // SAFETY: checked positive, unreaped direct child. Never a group.
        ensure!(
            unsafe { libc::kill(owned_pid, signal) } == 0,
            "postmaster signal failed"
        );
        let status = self.child.wait(25)?;
        let after = now()?;
        stopped(area)?;
        let logfile = area.join(if self.db.cold {
            "recovery.log"
        } else {
            "postgres.log"
        });
        let log = runner::limited(&logfile)?;
        let seen = std::str::from_utf8(&log)?;
        ensure!(
            seen.contains(&format!("received {name} shutdown request"))
                && if self.db.cold {
                    status.success() && seen.contains("database system is shut down")
                } else {
                    matches!(status.code(), Some(0 | 1))
                },
            "incomplete shutdown: {status}"
        );
        Ok(
            json!({"mode":name,"pid":pid,"signal":signal,"before":before,"after":after,
            "exit":status.code(),"log":sha(&log),"stopped":true}),
        )
    }
}

fn verify_redo(area: &Path) -> Result<()> {
    let bytes = runner::limited(&area.join("recovery.log"))?;
    let mut rest = std::str::from_utf8(&bytes)?;
    for marker in [
        "automatic recovery in progress",
        "redo starts at",
        "redo done at",
        "database system is ready to accept connections",
    ] {
        rest = rest
            .split_once(marker)
            .ok_or_eyre("missing crash recovery or WAL redo")?
            .1;
    }
    Ok(())
}
