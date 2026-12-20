//! Dedicated raw owner, SCRAM and consistent owner-side snapshots.
//! Only ordinary command lines issue, submit, judge and hear reports.
use super::*;
use postgres::{Client, IsolationLevel, NoTls};
use std::{thread::sleep, time::Instant};

pub const ROLES: [&str; 4] = ["actor", "publisher", "speaker", "receiver"];
const CLUSTER: &str = r#"SELECT json_build_object(
    'system',system_identifier::text,'started',pg_postmaster_start_time(),
    'settings',json_build_object('zone',current_setting('timezone'),
       'version',current_setting('server_version_num'),'data',current_setting('data_directory'),
       'socket',current_setting('unix_socket_directories'),'port',current_setting('port'),
       'listen',current_setting('listen_addresses'),'unix',inet_server_addr() IS NULL,
       'encoding',current_setting('server_encoding'),'permissions',current_setting('unix_socket_permissions'),
       'fsync',current_setting('fsync'),'synchronous_commit',current_setting('synchronous_commit'),
       'full_page_writes',current_setting('full_page_writes'),'database',current_database(),
       'identity',system_user,'auth',current_setting('password_encryption'),
       'rules',(SELECT bool_and(error IS NULL AND auth_method='scram-sha-256') FROM pg_hba_file_rules))
      )::text FROM pg_control_system()"#;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    sql: String,
    value: Value,
    pidfile: String,
    inode: u64,
}
impl Generation {
    pub fn check(&self, t: &Trial, pid: u32) -> Result<()> {
        let v = &self.value;
        require_keys(v, &["system", "started", "settings"])?;
        require!(
            self.sql == CLUSTER
                && self.inode > 0
                && !string(&v["started"])?.is_empty()
                && string(&v["system"])?.parse::<u64>()? > 0,
            "PG generation"
        );
        let lines = self.pidfile.lines().collect::<Vec<_>>();
        require!(
            lines.len() >= 8
                && lines[0] == pid.to_string()
                && lines[1] == text(&t.path("data"))?
                && lines[2].parse::<u64>()? > 0
                && lines[3] == PORT
                && lines[4] == text(&t.path("s"))?
                && lines[7].trim() == "ready",
            "postmaster.pid"
        );
        require!(
            v["settings"]
                == json!({"zone":"UTC","version":"170012","data":t.path("data"),"socket":t.path("s"),"port":PORT,
            "listen":"","unix":true,"encoding":"UTF8","permissions":"0700","fsync":"on","synchronous_commit":"on","full_page_writes":"on",
            "database":"postgres","identity":"scram-sha-256:report_owner","auth":"scram-sha-256","rules":true}),
            "dedicated PG settings"
        );
        Ok(())
    }
    pub fn restarted(&self, after: &Self) -> Result<()> {
        require!(
            self.inode == after.inode
                && self.value["system"] == after.value["system"]
                && self.value["settings"] == after.value["settings"]
                && self.value["started"] != after.value["started"]
                && self.pidfile.lines().next() != after.pidfile.lines().next(),
            "PGDATA or generation mismatch"
        );
        Ok(())
    }
}
const REVOKE: &str = "REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC";
const CLIENTS: &str = "SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend' AND pid<>pg_backend_pid()";
impl Trial {
    pub fn connect(&self) -> Result<Client> {
        Client::connect(&self.dsn(ADMIN)?, NoTls)
            .map_err(|_| "dedicated owner connection failed".into())
    }
    fn admin(&mut self, sql: &str, role: Option<&str>) -> Result<()> {
        let actual: String = self.event("admin", |t| {
            let mut db = t.connect()?;
            let statement = match role {
                Some(k) => sql.replace("<redacted>", t.secret(k)?),
                None => sql.to_owned(),
            };
            db.batch_execute(&statement)
                .map_err(|_| "owner grant failed")?;
            db.close()?;
            Ok(sql.to_owned())
        })?;
        require!(actual == sql, "unexpected administration command");
        Ok(())
    }
    pub fn initdb(&mut self) -> Result<()> {
        self.login(ADMIN)?;
        let p = self.path("tmp/init.password");
        if !self.replay {
            system::save(&p, format!("{}\n", self.secret(ADMIN)?).as_bytes())?;
        }
        let result = self.run(
            "initdb",
            ADMIN,
            &[
                "-U",
                ADMIN,
                "--no-locale",
                "-E",
                "UTF8",
                "-A",
                "scram-sha-256",
                "-D",
                text(&self.path("data"))?,
                &format!("--pwfile={}", text(&p)?),
            ],
        );
        if !self.replay {
            fs::remove_file(&p)?;
        }
        result?;
        Ok(())
    }
    pub fn start_db(&mut self) -> Result<(Process, Generation)> {
        let line = CommandLine::new(
            self,
            "postgres",
            "",
            &[
                "-D",
                text(&self.path("data"))?,
                "-h",
                "",
                "-p",
                PORT,
                "-k",
                text(&self.path("s"))?,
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
                "-c",
                "timezone=UTC",
            ],
        )?;
        let mut p = self.launch(line)?;
        let g: Generation = self.event("cluster", |t| {
            let start = Instant::now();
            let mut db = loop {
                system::active()?;
                p.live.as_mut().ok_or("missing PG")?.alive()?;
                if let Ok(db) = t.connect() {
                    break db;
                }
                require!(
                    start.elapsed() < Duration::from_secs(25),
                    "PG startup timeout"
                );
                sleep(Duration::from_millis(40));
            };
            let raw: String = db.query_one(CLUSTER, &[])?.try_get(0)?;
            db.close()?;
            let value = parse_bounded_json(raw.as_bytes())?;
            let pidfile = fs::read_to_string(t.path("data/postmaster.pid"))?;
            system::private_dir(&t.path("data"))?;
            let inode = t.path("data").metadata()?.ino();
            Ok(Generation {
                sql: CLUSTER.into(),
                value,
                pidfile,
                inode,
            })
        })?;
        g.check(self, p.pid())?;
        Ok((p, g))
    }
    pub fn no_clients(&mut self) -> Result<()> {
        let got: Value = self.event("sessions", |t| {
            let mut db = t.connect()?;
            let start = Instant::now();
            let n = loop {
                system::active()?;
                let n: i64 = db.query_one(CLIENTS, &[])?.try_get(0)?;
                if n == 0 || start.elapsed() >= Duration::from_secs(3) {
                    break n;
                }
                sleep(Duration::from_millis(20));
            };
            db.close()?;
            Ok(json!({"sql":CLIENTS,"other_clients":n}))
        })?;
        require!(
            got == json!({"sql":CLIENTS,"other_clients":0}),
            "live PG client"
        );
        Ok(())
    }
    pub fn stop_db(&mut self, p: Process) -> Result<Report> {
        self.no_clients()?;
        let report = p.finish(self)?;
        let cleared: bool = self.event("shutdown", |t| {
            Ok(!t.path("data/postmaster.pid").try_exists()?
                && system::entries(&t.path("s"))?.is_empty())
        })?;
        require!(cleared, "PG not completely shut down");
        Ok(report)
    }
    pub fn sql(&mut self, script: &str, args: &[(&str, &str)]) -> Result<()> {
        let socket = self.path("s");
        let key = format!("crates/{script}.sql");
        if !self.replay {
            self.plan
                .objects
                .get(&key)
                .ok_or("unregistered SQL")?
                .recheck()?;
            if script == "report-coordinator/sql/series/install" {
                for child in ["authority", "selection", "slot", "journal", "reception"] {
                    self.plan.objects[&format!("crates/report-coordinator/sql/series/{child}.sql")]
                        .recheck()?;
                }
            }
            if script == "episode-memory/sql/install" {
                for child in ["recall_v2", "observer_history"] {
                    self.plan.objects[&format!("crates/episode-memory/sql/{child}.sql")]
                        .recheck()?;
                }
            }
        }
        let path = self.plan.path(&key)?;
        let mut flags = vec![
            "-Xq",
            "-h",
            text(&socket)?,
            "-p",
            PORT,
            "-U",
            ADMIN,
            "-d",
            "postgres",
            "-v",
            "ON_ERROR_STOP=1",
        ];
        let pairs: Vec<_> = args.iter().map(|(k, v)| format!("{k}={v}")).collect();
        for pair in &pairs {
            flags.extend(["-v", pair]);
        }
        let sql = path.to_owned();
        flags.extend(["-f", text(&sql)?]);
        self.run("psql", ADMIN, &flags)?;
        Ok(())
    }
    pub fn initialize(&mut self, agent: &str) -> Result<Value> {
        self.admin(REVOKE, None)?;
        let init = self.cli(
            "reference-run",
            ADMIN,
            &["init", agent, "life", "--frame-storage", "raw"],
        )?;
        for path in [
            "observer/annotation",
            "post-reflection/sql",
            "episode-memory/sql",
            "worker-rpc/sql",
            "report-coordinator/sql/series",
        ] {
            self.sql(&format!("{path}/install"), &[])?;
        }
        Ok(init)
    }
    pub fn create_login(&mut self, role: &str) -> Result<()> {
        self.login(role)?;
        self.admin(
            &format!("CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '<redacted>'"),
            Some(role),
        )
    }
    pub fn enroll(&mut self, agent: &str) -> Result<()> {
        for prefix in ROLES {
            self.create_login(&format!("{prefix}1"))?;
        }
        self.sql(
            "report-coordinator/sql/series/life",
            &[
                ("actor", "actor1"),
                ("receiver", "receiver1"),
                ("publisher", "publisher1"),
                ("speaker", "speaker1"),
                ("agent", agent),
                ("branch", "life"),
                ("run", "delivery"),
            ],
        )
    }
}
const CATALOG: &str = "SELECT n.nspname||'.'||c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema' AND c.relkind IN ('r','p','m','S','f') ORDER BY 1";
const GRANTS: &str = r#"
WITH app AS (SELECT * FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname<>'information_schema'),
objects AS (SELECT c.*,n.nspname FROM pg_class c JOIN app n ON n.oid=c.relnamespace)
SELECT json_build_object(
 'role',r.rolname,'oid',r.oid,
 'safe',rolcanlogin AND NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls OR rolinherit)
   AND NOT EXISTS(SELECT FROM pg_auth_members WHERE member=r.oid OR roleid=r.oid)
   AND NOT EXISTS(SELECT FROM pg_database WHERE datdba=r.oid)
   AND has_database_privilege(r.oid,current_database(),'CONNECT')
   AND NOT has_database_privilege(r.oid,current_database(),'CREATE,TEMPORARY,CONNECT WITH GRANT OPTION')
   AND NOT EXISTS(SELECT FROM app WHERE nspowner=r.oid OR has_schema_privilege(r.oid,oid,'CREATE,USAGE WITH GRANT OPTION'))
   AND NOT EXISTS(SELECT FROM objects WHERE relowner=r.oid
      OR (relkind IN ('r','p','v','m','f') AND
         (has_table_privilege(r.oid,oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN,SELECT WITH GRANT OPTION')
         OR has_any_column_privilege(r.oid,oid,'INSERT,UPDATE,REFERENCES,SELECT WITH GRANT OPTION')
         OR has_any_column_privilege(r.oid,oid,'SELECT')<>has_table_privilege(r.oid,oid,'SELECT')))
      OR (relkind='S' AND has_sequence_privilege(r.oid,oid,'USAGE,SELECT,UPDATE')))
   AND NOT EXISTS(SELECT FROM pg_proc p JOIN app a ON a.oid=p.pronamespace
       WHERE p.proowner=r.oid OR has_function_privilege(r.oid,p.oid,'EXECUTE WITH GRANT OPTION'))
   AND NOT has_function_privilege(r.oid,'emo_episode.offer(text,bigint,bytea,text)','EXECUTE')
   AND NOT has_function_privilege(r.oid,'emo_episode.accept_record(text)','EXECUTE'),
 'schemas',ARRAY(SELECT nspname FROM app WHERE has_schema_privilege(r.oid,oid,'USAGE') ORDER BY 1),
 'views',ARRAY(SELECT nspname||'.'||relname FROM objects WHERE relkind IN ('r','p','v','m','f') AND has_table_privilege(r.oid,oid,'SELECT') ORDER BY 1),
 'functions',ARRAY(SELECT a.nspname||'.'||p.proname||'('||replace(oidvectortypes(p.proargtypes),' ','')||')'
       FROM pg_proc p JOIN app a ON a.oid=p.pronamespace
       WHERE (p.prosecdef OR a.nspname IN ('emo_episode','emo_rpc','emo_delivery'))
       AND has_function_privilege(r.oid,p.oid,'EXECUTE') ORDER BY 1)
)::text FROM pg_roles r WHERE r.rolname !~ '^pg_' AND r.rolname<>session_user ORDER BY r.rolname"#;
fn tables() -> BTreeSet<String> {
    let groups = [
        (
            "emo_store",
            "schema_versions agent_heads core_frames input_journal quarantined_inputs applied_inputs outbound_messages dispatch_claims dispatch_receipts dispatch_admissions legacy_dispatch_claims input_journal_ingest_seq_seq quarantined_inputs_quarantine_id_seq dispatch_admissions_ticket_seq",
        ),
        ("emo_reference_world", "registers receipts"),
        ("emo_annotation", "principals targets notes"),
        ("emo_reflection", "principals jobs curators outputs"),
        (
            "emo_episode",
            "lives chat records views candidates receptions lives_life_seq chat_stream_seq_seq records_ord_seq",
        ),
        ("emo_rpc", "bindings"),
        (
            "emo_delivery",
            "principals enrollment events retirements events_seq_seq",
        ),
    ];
    groups
        .iter()
        .flat_map(|(schema, names)| {
            names
                .split_whitespace()
                .map(move |name| format!("{schema}.{name}"))
        })
        .collect()
}
pub fn roles(workers: usize) -> Vec<Value> {
    let mut rows = vec![];
    let projection = [
        "emo_episode.my_records",
        "emo_episode.my_reports",
        "emo_episode.my_scope",
        "emo_episode.my_views",
    ];
    for role in ["actor", "publisher", "receiver", "speaker", "worker"] {
        let (mut schemas, views, functions) = match role {
            "actor" => (
                vec!["emo_episode"],
                projection.to_vec(),
                vec!["emo_episode.recall(text,text,bigint,bigint)"],
            ),
            "publisher" => (
                vec!["emo_delivery", "emo_episode"],
                [
                    vec!["emo_delivery.my_archive", "emo_delivery.my_events"],
                    projection.to_vec(),
                ]
                .concat(),
                vec![
                    "emo_delivery.append_event(text,bytea,bytea,bytea,bytea,text)",
                    "emo_delivery.choice()",
                    "emo_delivery.coordinates()",
                    "emo_delivery.disposition(text,text,boolean)",
                    "emo_delivery.fingerprint()",
                    "emo_delivery.lock_life()",
                    "emo_delivery.select_revision(bigint,boolean)",
                ],
            ),
            "speaker" => (
                vec!["emo_episode"],
                vec![],
                vec!["emo_episode.speak(text,text)"],
            ),
            "receiver" => (
                vec!["emo_episode"],
                vec!["emo_episode.receiver_queue"],
                vec!["emo_episode.accept(text)", "emo_episode.inbox()"],
            ),
            _ => (vec!["emo_rpc"], vec!["emo_rpc.my_binding"], vec![]),
        };
        schemas.push("public");
        let versions = if role == "worker" {
            &[3, 5][..workers]
        } else {
            &[1][..]
        };
        for n in versions {
            rows.push(json!({"role":format!("{role}{n}"),"safe":true,"schemas":schemas,"views":views,"functions":functions}));
        }
    }
    rows
}

pub fn grants(actual: &[Value], workers: usize) -> Result<()> {
    require!(
        matches!(workers, 1 | 2) && actual.len() == workers + 4,
        "business login count"
    );
    let mut ids = BTreeSet::new();
    for (row, mut expected) in actual.iter().zip(roles(workers)) {
        let raw = &row["oid"];
        let oid = raw
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| raw.to_string());
        let id = oid.parse::<u32>()?;
        require!(
            id > 0 && id.to_string() == oid && ids.insert(id),
            "invalid or reused login oid"
        );
        expected["oid"] = raw.clone();
        require!(
            row == &expected,
            "unexpected login or effective permissions"
        );
    }
    Ok(())
}
fn query(name: &str) -> String {
    if name == "emo_delivery.retirements" {
        return "SELECT row_to_json(x)::text FROM (SELECT t.*, t.facts::text AS facts_text FROM emo_delivery.retirements t) x ORDER BY 1".into();
    }
    if name.ends_with("_seq") {
        format!(
            "SELECT json_build_object('last_value',last_value,'log_cnt',log_cnt,'is_called',is_called)::text FROM {name}"
        )
    } else {
        format!("SELECT row_to_json(x)::text FROM {name} x ORDER BY 1")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub sql: Vec<String>,
    pub roles: Vec<Value>,
    pub rows: BTreeMap<String, Vec<Value>>,
}
impl Snapshot {
    pub fn oid(&self, role: &str) -> Result<&Value> {
        self.roles
            .iter()
            .find(|r| r["role"] == role)
            .and_then(|r| r.get("oid"))
            .ok_or("missing login OID".into())
    }
    pub fn rows(&self, key: &str) -> Result<&[Value]> {
        self.rows
            .get(key)
            .map(Vec::as_slice)
            .ok_or("missing table".into())
    }
    pub fn one(&self, key: &str, fields: &Value) -> Result<&Value> {
        let fields = fields.as_object().ok_or("no row filter")?;
        let mut found = self
            .rows(key)?
            .iter()
            .filter(|v| fields.iter().all(|(k, val)| v.get(k) == Some(val)));
        let row = found
            .next()
            .ok_or_else(|| format!("no matching row in {key}"))?;
        require!(found.next().is_none(), "nonunique evidence");
        Ok(row)
    }
    pub fn count(&self, key: &str, n: usize) -> Result<()> {
        if self.rows(key)?.len() != n {
            return Err(format!("wrong row count in {key}").into());
        }
        Ok(())
    }
    fn take(t: &Trial) -> Result<Self> {
        let mut db = t.connect()?;
        let mut tx = db
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let found = tx
            .query(CATALOG, &[])?
            .into_iter()
            .map(|r| r.try_get::<_, String>(0))
            .collect::<std::result::Result<BTreeSet<_>, _>>()?;
        require!(found == tables(), "unknown business relation");
        let mut sql = vec![CATALOG.into()];
        let mut get = |stmt: String| -> Result<Vec<Value>> {
            system::active()?;
            let rows = tx.query(&stmt, &[])?;
            sql.push(stmt);
            rows.into_iter()
                .map(|r| Ok(parse_bounded_json(r.try_get::<_, &str>(0)?.as_bytes())?))
                .collect()
        };
        let roles = get(GRANTS.into())?;
        let mut rows = BTreeMap::new();
        for table in found {
            let result = get(query(&table))?;
            rows.insert(table, result);
        }
        tx.commit()?;
        db.close()?;
        Ok(Self { sql, roles, rows })
    }
    pub fn check(&self) -> Result<()> {
        let mut sql = vec![CATALOG.to_string(), GRANTS.to_string()];
        sql.extend(tables().iter().map(|name| query(name)));
        require!(
            self.sql == sql && self.rows.keys().cloned().collect::<BTreeSet<_>>() == tables(),
            "incomplete snapshot"
        );
        require!(
            self.roles.len() == 4 + self.rows("emo_delivery.enrollment")?.len(),
            "unexpected login or effective permissions"
        );
        grants(&self.roles, self.rows("emo_delivery.enrollment")?.len())?;
        for (name, rows) in &self.rows {
            let cols = match name.as_str() {
                "emo_store.schema_versions" => "version sql_digest",
                "emo_store.agent_heads" => {
                    "agent_id branch_id writer_epoch state_revision latest_frame"
                }
                "emo_store.core_frames" => {
                    "agent_id branch_id revision writer_epoch commit_id state_bytes state_digest"
                }
                "emo_store.input_journal" => {
                    "agent_id branch_id record_id world_id world_epoch world_boot_id source_id source_boot_id source_seq ingest_seq received_at payload digest"
                }
                "emo_store.applied_inputs" => "agent_id branch_id record_id revision position",
                "emo_store.outbound_messages" => {
                    "agent_id branch_id message_id revision payload digest"
                }
                "emo_store.dispatch_claims" => {
                    "agent_id branch_id message_id claimed_epoch claimed_at"
                }
                "emo_store.dispatch_receipts" => {
                    "agent_id branch_id message_id confirmed_epoch evidence recorded_at"
                }
                "emo_reference_world.registers" => "agent branch sequence energy",
                "emo_reference_world.receipts" => "agent branch action_id sequence evidence digest",
                "emo_episode.lives" => "life agent branch run actor publisher speaker receiver",
                "emo_episode.records" => {
                    "life id ord available origin kind cue recorded_at entry digest"
                }
                "emo_episode.views" => "life revision data",
                "emo_episode.candidates" => "life id revision candidate sentence",
                "emo_episode.receptions" => "life id recipient heard revision",
                "emo_rpc.bindings" => "login leaf agent branch",
                "emo_delivery.enrollment" => {
                    "life revision agent origin derived origin_writer derived_writer origin_sha derived_sha view_sha worker worker_oid leaf ca coordinator directory"
                }
                "emo_delivery.principals" => "life duty login role_oid",
                "emo_delivery.retirements" => {
                    "life revision report task attempt basis facts fingerprint committed_by login logged_at facts_text"
                }
                "emo_delivery.events" => {
                    "life revision seq committed_by stage logged_at login body body_sha payload payload_sha blob blob_sha report task attempt cancel_id"
                }
                key if key.ends_with("_seq") => "last_value log_cnt is_called",
                _ => {
                    require!(rows.is_empty(), "unexpected business row");
                    continue;
                }
            };
            let fields = cols.split_whitespace().collect::<Vec<_>>();
            for row in rows {
                require_keys(row, &fields)?;
            }
        }
        Ok(())
    }
}
impl Trial {
    pub fn snapshot(&mut self, name: &str) -> Result<Snapshot> {
        let db: Snapshot = self.event(name, Snapshot::take)?;
        db.check()?;
        Ok(db)
    }
}
pub fn bytes(row: &Value, col: &str) -> Result<Vec<u8>> {
    let encoded = string(&row[col])?.strip_prefix("\\x").ok_or("not bytea")?;
    unhex(encoded)
}
pub fn unhex(encoded: &str) -> Result<Vec<u8>> {
    require!(
        !encoded.is_empty()
            && encoded.len().is_multiple_of(2)
            && ledger::hex(encoded, encoded.len()),
        "noncanonical hex"
    );
    (0..encoded.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&encoded[i..i + 2], 16)?))
        .collect()
}
pub fn authenticated(row: &Value, col: &str, sha: &str) -> Result<Vec<u8>> {
    let value = bytes(row, col)?;
    require!(
        row[sha] == format!("\\x{}", rawhash(&value)),
        "stored digest mismatch"
    );
    Ok(value)
}
