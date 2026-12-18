//! Fresh PG17, a claimed outbox, and a separately reconstructed immutable history.
use super::*;
use persistence::{Commit, EnqueueAuthority, Message, Scope, Source, Store};
use postgres::{Client, NoTls};
use std::os::{fd::AsRawFd, unix::net::UnixDatagram};

const POSTGRES: &str = "41bc8eaf07249db0a36e251156bdc4005bfab851136c961c059c75a80bbfc2b8";
const INITDB: &str = "22b78c771ec5a3654b7f5ad9ab16f85e3dc3d562013a7f2ed7024f3ee789c1d1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    bin: PathBuf,
    system: String,
    version: i32,
    started_us: i64,
    configs: Vec<String>,
    process: Process,
    read_only: bool,
}

impl Identity {
    pub fn check(&self, owner: &Process) -> Result<()> {
        self.process.child_of(owner, POSTGRES)?;
        ensure!(
            self.version / 10000 == 17 && !self.read_only && self.system.parse::<u64>()? > 0,
            "original PostgreSQL identity"
        );
        Ok(())
    }
}

pub(super) struct Cluster {
    process: Owned,
    _socket: File,
    pub identity: Identity,
    pub dsn: String,
}

fn configs(root: &Path) -> Result<Vec<String>> {
    [
        "PG_VERSION",
        "postgresql.conf",
        "postgresql.auto.conf",
        "pg_hba.conf",
        "pg_ident.conf",
    ]
    .iter()
    .map(|name| digest(&root.join(name)))
    .collect()
}

impl Cluster {
    pub fn start(root: &Path, old: Option<&Identity>) -> Result<Self> {
        let cold = old.is_some();
        let bin = match old {
            Some(id) => id.bin.clone(),
            None => PathBuf::from(std::env::var("EMO_PG17_BIN")?).canonicalize()?,
        };
        ensure!(
            digest(&bin.join("postgres"))? == POSTGRES && digest(&bin.join("initdb"))? == INITDB,
            "unregistered PG17"
        );
        let data = root.join("pg");
        let dir = root.join("pg-socket");
        if !cold {
            ensure!(!data.try_exists()?, "prior PostgreSQL");
            mkdir(&dir)?;
            let out = File::create_new(root.join("initdb.log"))?;
            let mut cmd = Owned::command(&bin.join("initdb"), root);
            cmd.arg("-D")
                .arg(&data)
                .args([
                    "--no-locale",
                    "--encoding=UTF8",
                    "--auth-local=trust",
                    "--auth-host=reject",
                    "-U",
                    "resident",
                ])
                .stdout(out.try_clone()?)
                .stderr(out);
            Owned::launch(&mut cmd, None)?.wait(60)?;
        }
        machine::private(&data)?;
        machine::private(&dir)?;
        ensure!(
            fs::read_to_string(data.join("PG_VERSION"))? == "17\n"
                && fs::read_dir(&dir)?.next().is_none(),
            "stale PG socket"
        );
        let configs = configs(&data)?;
        if let Some(id) = old {
            ensure!(configs == id.configs, "PG configuration changed")
        }
        // socket_path must fit sockaddr_un even on deeply nested SSD mounts.
        let socket = File::open(&dir)?;
        let short = format!("/proc/{}/fd/{}", std::process::id(), socket.as_raw_fd());
        let mut cmd = Owned::command(&bin.join("postgres"), root);
        cmd.arg("-D").arg(&data).args([
            "-h",
            "",
            "-k",
            &short,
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
            "-c",
            "statement_timeout=5000",
            "-c",
            "lock_timeout=1500",
        ]);
        if cold {
            cmd.args(["-c", "default_transaction_read_only=on"]);
        } else {
            cmd.stderr(File::create_new(root.join("postgres.log"))?);
        }
        let mut process = Owned::launch(&mut cmd, None)?;
        let dsn = format!("host={short} port=5432 dbname=postgres user=resident connect_timeout=2");
        let limit = Instant::now() + Duration::from_secs(25);
        let mut client = loop {
            process.alive()?;
            if let Ok(c) = Client::connect(&dsn, NoTls) {
                break c;
            }
            ensure!(Instant::now() < limit, "postgres startup");
            sleep(Duration::from_millis(40));
        };
        let row = client.query_one(
            "SELECT (pg_control_system()).system_identifier::text,
            (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint,
            current_setting('server_version_num')::int, current_setting('listen_addresses'),
            current_setting('transaction_read_only'), current_setting('fsync'),
            current_setting('synchronous_commit'),current_setting('unix_socket_directories'),
            current_setting('data_directory'),inet_server_addr() IS NULL",
            &[],
        )?;
        let identity = Identity {
            bin,
            system: row.get(0),
            version: row.get(2),
            started_us: row.get(1),
            configs,
            process: Process::read(process.0.id())?,
            read_only: cold,
        };
        ensure!(
            identity.process.exe == POSTGRES
                && identity.version / 10000 == 17
                && row.get::<_, String>(3).is_empty()
                && row.get::<_, String>(4) == if cold { "on" } else { "off" }
                && row.get::<_, String>(5) == "on"
                && row.get::<_, String>(6) == "on"
                && row.get::<_, String>(7) == short
                && Path::new(row.get::<_, &str>(8)) == data
                && row.get::<_, bool>(9),
            "unsafe PostgreSQL"
        );
        if let Some(prior) = old {
            ensure!(
                prior.system == identity.system
                    && prior.version == identity.version
                    && prior.started_us < identity.started_us
                    && prior.process != identity.process,
                "different cold storage"
            );
        } else {
            Store::connect(&dsn)?.init()?;
        }
        Ok(Self {
            process,
            _socket: socket,
            dsn,
            identity,
        })
    }
    pub fn stop(mut self) -> Result<()> {
        self.process.alive()?;
        ensure!(
            unsafe { libc::kill(self.process.0.id() as i32, libc::SIGINT) } == 0,
            "postgres stop"
        );
        self.process.wait(25)
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        if self.process.alive().is_ok() {
            unsafe {
                libc::kill(self.process.0.id() as i32, libc::SIGINT);
            }
            let _ = self.process.wait(8);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Admission {
    pub id: String,
    pub request_ms: u64,
    pub permit_ms: u64,
    pub closed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CommitRecord {
    pub opens_utc_us: i64,
    pub closes_utc_us: i64,
    pub durable_ms: u64,
    pub admissions: Vec<Admission>,
}

fn state(a: &Assignment, pre: &Reading) -> Value {
    json!({"mode":"REFERENCE_ONLY","assignment":a,"pre":pre,"receipt":null})
}

fn send(channel: &UnixDatagram, value: &impl Serialize) -> Result<()> {
    let b = serde_json::to_vec(value)?;
    ensure!(
        b.len() <= 65536 && channel.send(&b)? == b.len(),
        "truncated local instruction"
    );
    Ok(())
}

fn receive(channel: &UnixDatagram) -> Result<Vec<u8>> {
    let mut b = vec![0; 65537];
    let n = channel.recv(&mut b)?;
    ensure!(n > 0 && n < b.len(), "local authorization frame");
    b.truncate(n);
    Ok(b)
}

/// The release has a second one-use admission in the original immutable
/// frame. Neither admission spans a server response or a continuation delay.
pub(super) fn dispatch(
    dsn: &str,
    player: &mut Owned,
    channel: &UnixDatagram,
    a: &Assignment,
    pre: &Reading,
) -> Result<CommitRecord> {
    let instructions = a.instructions(pre)?;
    let mut store = Store::connect(dsn)?;
    let writer = store.acquire(Scope {
        agent_id: ACTOR,
        branch_id: &a.branch,
    })?;
    ensure!(writer.epoch == a.writer, "writer epoch");
    let opens_utc_us = utc()?;
    let input = store.ingest(
        writer,
        "origin",
        Source {
            world_id: &a.world,
            world_epoch: 1,
            world_boot_id: &a.server_boot,
            source_id: "own_hud",
            source_boot_id: &pre.hud.session,
            source_seq: pre.hud.watermark.try_into()?,
        },
        &serde_json::to_vec(pre)?,
    )?;
    ensure!(!input.duplicate, "duplicate source");
    let frame = serde_json::to_vec(&state(a, pre))?;
    let payloads = instructions
        .iter()
        .map(|op| serde_json::to_vec(&json!(op)))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let messages: Vec<_> = instructions
        .iter()
        .zip(&payloads)
        .map(|(op, b)| Message {
            id: &op.id,
            payload: b,
        })
        .collect();
    ensure!(
        store.commit(
            writer,
            Commit {
                id: "fixed",
                expected_revision: 0,
                state: &frame,
                digest: persistence::digest(&frame),
                inputs: &["origin"],
                messages: &messages
            }
        )? == 1,
        "first commit"
    );
    let mut claimed = vec![];
    for (op, bytes) in instructions.iter().zip(&payloads) {
        ensure!(millis()? < op.expiry_ms, "expired before claim");
        let original = store.claim(writer, &op.id)?;
        ensure!(original == *bytes, "durable claim mismatch");
        claimed.push(serde_json::from_slice::<Instruction>(&original)?);
    }
    let mut record = CommitRecord {
        opens_utc_us,
        closes_utc_us: utc()?,
        durable_ms: millis()?,
        admissions: vec![],
    };
    let mut authority = EnqueueAuthority::connect(dsn, player.0.id())?;
    send(channel, &(a, &claimed))?;
    for (op, bytes) in instructions.iter().zip(&payloads) {
        channel.set_read_timeout(Some(Duration::from_secs(3)))?;
        let request = receive(channel)?;
        let request_ms = millis()?;
        ensure!(
            &request == bytes && request_ms < op.expiry_ms,
            "invalid admission request"
        );
        player.alive()?;
        let guard = authority.begin(writer, &op.id, &request)?;
        let permit_ms = millis()?;
        let ack = (|| -> Result<()> {
            ensure!(permit_ms < op.expiry_ms, "expired admission");
            channel.set_read_timeout(Some(Duration::from_millis(750)))?;
            send(channel, &json!({"permit":op.id}))?;
            ensure!(
                receive(channel)? == serde_json::to_vec(&json!({"closed":op.id}))?,
                "uncertain boundary"
            );
            Ok(())
        })();
        if let Err(e) = ack {
            // Child is ours and has not been reaped. Never lift the durable
            // interlock on an uncertain permit, or retry it in any branch.
            let _ = player.0.kill();
            let _ = player.0.wait();
            return Err(e);
        }
        guard.close()?;
        record.admissions.push(Admission {
            id: op.id.clone(),
            request_ms,
            permit_ms,
            closed_ms: millis()?,
        });
    }
    Ok(record)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub system: String,
    pub rows: Vec<Value>,
    pub dispatch: Vec<Value>,
    pub migrations: Vec<Value>,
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
        let sizes:bool=tx.query_one("SELECT NOT EXISTS(SELECT FROM dispatch_receipts)
            AND NOT EXISTS(SELECT FROM legacy_dispatch_claims) AND NOT EXISTS(SELECT FROM quarantined_inputs)
            AND (SELECT count(*) FROM agent_heads)=7 AND (SELECT count(*) FROM core_frames)=7
            AND (SELECT count(*) FROM input_journal)=7 AND (SELECT count(*) FROM applied_inputs)=7
            AND (SELECT count(*) FROM outbound_messages)=5 AND (SELECT count(*) FROM dispatch_claims)=5
            AND (SELECT count(*) FROM dispatch_admissions)=5",&[])?.get(0);
        ensure!(sizes, "unexpected store cardinality or receipt");
        let mut query = |sql: &str| -> Result<Vec<Value>> {
            tx.query(&format!("SELECT row_to_json(t)::text FROM ({sql}) t"), &[])?
                .iter()
                .map(|row| Ok(serde_json::from_str(row.get::<_, &str>(0))?))
                .collect()
        };
        let migrations = query(
            "SELECT version,encode(sql_digest,'hex') AS sha FROM schema_versions ORDER BY version",
        )?;
        let rows=query("SELECT h.*,f.writer_epoch AS frame_epoch,f.commit_id,convert_from(f.state_bytes,'UTF8') AS state,
            encode(f.state_digest,'hex') AS state_sha,j.record_id,j.world_id,j.world_epoch,j.world_boot_id,j.source_id,
            j.source_boot_id,j.source_seq,j.ingest_seq,(extract(epoch FROM j.received_at)*1000000)::bigint AS received_us,
            convert_from(j.payload,'UTF8') AS input,encode(j.digest,'hex') AS input_sha,i.position
            FROM agent_heads h JOIN core_frames f USING(agent_id,branch_id)
            JOIN input_journal j USING(agent_id,branch_id) JOIN applied_inputs i USING(agent_id,branch_id,revision,record_id)
            WHERE f.revision=h.latest_frame ORDER BY ingest_seq")?;
        let dispatch=query("SELECT a.*,o.revision,convert_from(o.payload,'UTF8') AS payload,encode(o.digest,'hex') AS sha,
            c.claimed_epoch,(extract(epoch FROM c.claimed_at)*1000000)::bigint AS claimed_us
            FROM dispatch_admissions a JOIN outbound_messages o USING(agent_id,branch_id,message_id)
            JOIN dispatch_claims c USING(agent_id,branch_id,message_id) ORDER BY ticket")?;
        tx.commit()?;
        Ok(Self {
            system,
            rows,
            dispatch,
            migrations,
        })
    }
    pub fn check(&self, id: &Identity, cases: &[&Attempt]) -> Result<()> {
        let migrations = [
            include_bytes!("../../../persistence/migrations/0001_state_store.sql").as_slice(),
            include_bytes!("../../../persistence/migrations/0002_enqueue_admission.sql").as_slice(),
        ];
        ensure!(
            self.system == id.system
                && self.migrations
                    == migrations
                        .iter()
                        .enumerate()
                        .map(|(i, b)| json!({"version":i+1,"sha":hash(b)}))
                        .collect::<Vec<_>>()
                && self.rows.len() == cases.len(),
            "database identity or count"
        );
        let mut ticket = 0;
        for (i, session) in cases.iter().enumerate() {
            let a = &session.assignment;
            let pre = &session.pre;
            let c = &session.commit;
            let process = &session.process;
            let input = serde_json::to_string(pre)?;
            let state = serde_json::to_string(&state(a, pre))?;
            let row = &self.rows[i];
            let received = row["received_us"]
                .as_i64()
                .ok_or_else(|| eyre!("journal time"))?;
            ensure!(
                c.opens_utc_us <= received
                    && received <= c.closes_utc_us
                    && *row
                        == json!({"agent_id":ACTOR,"branch_id":a.branch,"writer_epoch":a.writer,"state_revision":1,"latest_frame":1,
                    "frame_epoch":a.writer,"commit_id":"fixed","state":state,"state_sha":hash(state.as_bytes()),"record_id":"origin",
                    "world_id":a.world,"world_epoch":1,"world_boot_id":a.server_boot,"source_id":"own_hud","source_boot_id":pre.hud.session,
                    "source_seq":pre.hud.watermark,"ingest_seq":i+1,"received_us":received,"input":input,"input_sha":hash(input.as_bytes()),"position":0}),
                "PG journal or frame"
            );
            let mut last = received;
            for op in a.instructions(pre)? {
                let row = self
                    .dispatch
                    .get(ticket)
                    .ok_or_else(|| eyre!("missing admission"))?;
                ticket += 1;
                let claimed = row["claimed_us"]
                    .as_i64()
                    .ok_or_else(|| eyre!("claim time"))?;
                let payload = serde_json::to_string(&json!(op))?;
                ensure!(
                    last <= claimed
                        && claimed <= c.closes_utc_us
                        && *row
                            == json!({"ticket":ticket,"agent_id":ACTOR,
                    "branch_id":a.branch,"message_id":op.id,"actuator_host":process.host,"actuator_boot":process.boot,
                    "pid_namespace":process.namespace,"actuator_uid":process.uid,"actuator_pid":process.pid,"process_start":process.start,
                    "closed_by":"gateway_boundary","revision":1,"payload":payload,"sha":hash(payload.as_bytes()),
                    "claimed_epoch":a.writer,"claimed_us":claimed}),
                    "PG outbox claim or admission"
                );
                last = claimed;
            }
        }
        ensure!(
            ticket == 5 && ticket == self.dispatch.len(),
            "extra operation"
        );
        Ok(())
    }
}
