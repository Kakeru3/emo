//! A dedicated PG17 cluster. Inspect the actual rows independently of Store's APIs.
use super::*;
use postgres::{Client, NoTls};
use projection::Input;

pub(super) struct Cluster {
    process: Owned,
    socket: PathBuf,
    pub dsn: String,
    pub identity: Value,
}
impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.socket);
    }
}
impl Cluster {
    pub fn start(root: &Path, cold: bool) -> Result<Self> {
        let pg = env("PG_BIN")?;
        let data = root.join("pg");
        let evidence = root.join("evidence");
        if !cold {
            let log = File::create_new(evidence.join("init.log"))?;
            let mut child = Owned::launch(
                Command::new(pg.join("initdb"))
                    .env_clear()
                    .env("LC_ALL", "C")
                    .args(["-D"])
                    .arg(&data)
                    .args([
                        "--no-locale",
                        "--encoding=UTF8",
                        "--auth-local=trust",
                        "--auth-host=reject",
                        "-U",
                        "resident",
                    ])
                    .stdin(Stdio::null())
                    .stdout(log.try_clone()?)
                    .stderr(log),
            )?;
            child.wait(now()?.mono_us + 60_000_000)?;
        }
        let m = fs::symlink_metadata(&data)?;
        ensure!(
            m.is_dir()
                && m.mode() & 0o077 == 0
                && fs::read_to_string(data.join("PG_VERSION"))? == "17\n",
            "invalid private PG17 data"
        );
        let socket = PathBuf::from(format!("/tmp/c12-{}", random()?));
        fs::DirBuilder::new().mode(0o700).create(&socket)?;
        let mut cmd = Command::new(pg.join("postgres"));
        cmd.env_clear()
            .env("LC_ALL", "C")
            .arg("-D")
            .arg(data)
            .args(["-h", "", "-k"])
            .arg(&socket)
            .args([
                "-p",
                "5432",
                "-c",
                "unix_socket_permissions=0700",
                "-c",
                "fsync=on",
                "-c",
                "synchronous_commit=on",
                "-c",
                "log_statement=none",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if cold {
            cmd.args(["-c", "default_transaction_read_only=on"]);
        } else {
            cmd.stderr(File::create_new(evidence.join("postgres.log"))?);
        }
        let mut process = Owned::launch(&mut cmd)?;
        let dsn = format!(
            "host={} user=resident port=5432 dbname=postgres connect_timeout=2",
            socket.display()
        );
        let until = now()?.mono_us + 25_000_000;
        let mut client = loop {
            process.alive()?;
            if let Ok(c) = Client::connect(&dsn, NoTls) {
                break c;
            }
            ensure!(now()?.mono_us < until, "postgres startup timeout");
            sleep(Duration::from_millis(25));
        };
        let row=client.query_one("SELECT (pg_control_system()).system_identifier::text,(extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint,current_setting('server_version_num')::int,current_setting('listen_addresses'),current_setting('transaction_read_only'),current_setting('fsync'),current_setting('synchronous_commit')",&[])?;
        let version: i32 = row.get(2);
        ensure!(
            version / 10000 == 17
                && row.get::<_, String>(3).is_empty()
                && row.get::<_, String>(4) == if cold { "on" } else { "off" }
                && row.get::<_, String>(5) == "on"
                && row.get::<_, String>(6) == "on",
            "unexpected database settings"
        );
        let identity = json!({"system_id":row.get::<_,String>(0),"started_us":row.get::<_,i64>(1),"process":Process::read(process.0.id())?,"version":version,"read_only":cold});
        Ok(Self {
            process,
            socket,
            dsn,
            identity,
        })
    }
    pub fn stop(&mut self) -> Result<Stamp> {
        self.process.alive()?;
        // The child is still ours and unreaped, so its PID cannot have been recycled.
        ensure!(
            unsafe { libc::kill(self.process.0.id() as libc::pid_t, libc::SIGINT) } == 0,
            "database shutdown request failed"
        );
        self.process.wait(now()?.mono_us + 25_000_000)?;
        now()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub system: String,
    pub head: Value,
    pub journal: Vec<Value>,
    pub frames: Vec<Value>,
    pub applied: Vec<Value>,
    pub quarantined: Vec<Value>,
}
impl Snapshot {
    pub fn read(dsn: &str) -> Result<Self> {
        let mut client = Client::connect(dsn, NoTls)?;
        let mut tx = client
            .build_transaction()
            .read_only(true)
            .isolation_level(postgres::IsolationLevel::RepeatableRead)
            .start()?;
        tx.batch_execute("SET LOCAL search_path TO emo_store,pg_catalog")?;
        let system = tx
            .query_one("SELECT (pg_control_system()).system_identifier::text", &[])?
            .get(0);
        let empty:bool=tx.query_one("SELECT NOT EXISTS(SELECT 1 FROM outbound_messages) AND NOT EXISTS(SELECT 1 FROM dispatch_claims) AND NOT EXISTS(SELECT 1 FROM dispatch_receipts) AND NOT EXISTS(SELECT 1 FROM dispatch_admissions) AND NOT EXISTS(SELECT 1 FROM legacy_dispatch_claims)",&[])?.get(0);
        ensure!(empty, "unexpected pending or dispatched message");
        let mut query = |sql: &str| -> Result<Vec<Value>> {
            let rows = tx.query(&format!("SELECT row_to_json(t)::text FROM ({sql}) t"), &[])?;
            rows.iter()
                .map(|r| Ok(serde_json::from_str(r.get::<_, &str>(0))?))
                .collect()
        };
        let mut heads = query("SELECT * FROM agent_heads")?;
        ensure!(heads.len() == 1, "unexpected owner set");
        let head = heads.remove(0);
        let fields = "agent_id,branch_id,record_id,world_id,world_epoch,world_boot_id,source_id,source_boot_id,source_seq,(extract(epoch FROM received_at)*1000000)::bigint AS utc_us,convert_from(payload,'UTF8') AS payload,encode(digest,'hex') AS sha";
        let journal = query(&format!(
            "SELECT ingest_seq,{fields} FROM input_journal ORDER BY ingest_seq"
        ))?;
        let quarantined = query(&format!(
            "SELECT quarantine_id,{fields} FROM quarantined_inputs ORDER BY quarantine_id"
        ))?;
        let frames = query(
            "SELECT agent_id,branch_id,revision,writer_epoch,commit_id,convert_from(state_bytes,'UTF8') AS state,encode(state_digest,'hex') AS sha FROM core_frames ORDER BY revision",
        )?;
        let applied = query("SELECT * FROM applied_inputs ORDER BY revision,position")?;
        tx.commit()?;
        Ok(Self {
            system,
            head,
            journal,
            frames,
            applied,
            quarantined,
        })
    }
    pub fn fingerprint(&self) -> Result<String> {
        Ok(sha(canonical(self)?))
    }
    pub fn prefix(&self) -> Self {
        let mut prefix = self.clone();
        prefix.journal.truncate(3);
        prefix.applied.truncate(3);
        prefix.frames.truncate(2);
        prefix.quarantined.clear();
        prefix.head["writer_epoch"] = json!(1);
        prefix.head["state_revision"] = json!(2);
        prefix.head["latest_frame"] = json!(2);
        prefix
    }
}

pub(super) fn row(id: &Identity, input: &Input, seq: usize, utc: i64) -> Value {
    json!({"agent_id":ACTOR,"branch_id":id.branch,"record_id":input.id,"world_id":id.world,"world_epoch":1,"world_boot_id":id.boot,
 "source_id":input.source["source_id"],"source_boot_id":input.source["source_boot_id"],"source_seq":input.source["source_seq"],
 "ingest_seq":seq,"utc_us":utc,"payload":input.payload,"sha":sha(&input.payload)})
}
pub(super) fn conflict(input: &Input) -> Input {
    let mut changed = input.clone();
    changed.payload.push(' ');
    changed
}
