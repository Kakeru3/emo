//! One blank PGDATA. The coordinator and workspace CLIs are the only writers.
//! After generation we compare the database before and after all read paths.
use super::*;
use postgres::{Client, NoTls};
use std::os::unix::process::CommandExt;
const OWNER: &str = "postgres";
const READER: &str = "ws_reader";
const CAL: &[&str] = &[
    "--fit",
    "fit",
    "life",
    "2",
    "--heldout",
    "hold",
    "life",
    "2",
];
const GRANTS: &str = "
CREATE ROLE ws_reader LOGIN;
ALTER ROLE ws_reader SET default_transaction_read_only = on;
REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;
GRANT USAGE ON SCHEMA emo_store,emo_reference_world TO ws_reader;
GRANT SELECT ON emo_store.agent_heads,emo_store.core_frames,
    emo_store.input_journal,emo_store.applied_inputs,emo_store.outbound_messages,
    emo_store.dispatch_claims,emo_store.dispatch_receipts,emo_reference_world.receipts TO ws_reader;
SET default_transaction_read_only = on";

struct Database<'a> {
    ctx: &'a Run,
    tools: PathBuf,
    active: bool,
}
impl Database<'_> {
    fn control(&self, exe: &str, args: &[&str]) -> Result<()> {
        let mut cmd = Command::new(self.tools.join(exe));
        let status = clean(&mut cmd)?
            .current_dir(&self.ctx.root)
            .env("PGDATA", self.ctx.root.join("pgdata"))
            .env("LC_ALL", "C")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "{exe} が失敗しました {status}");
        Ok(())
    }
    fn start(&mut self) -> Result<V> {
        ensure!(
            self.tools.is_absolute()
                && self.tools.as_os_str() == self.tools.canonicalize()?.as_os_str(),
            "EMO_PG17_BIN"
        );
        let mut tools = json!({});
        for name in ["postgres", "pg_ctl", "initdb"] {
            tools[name] = identify(&fs::read(self.tools.join(name))?);
        }
        let init = [
            "--no-locale",
            "--encoding=UTF8",
            "-U",
            "postgres",
            "--auth-local=trust",
            "--auth-host=scram-sha-256",
        ];
        self.control("initdb", &init)?;
        let mut config = fs::OpenOptions::new()
            .append(true)
            .open(self.ctx.root.join("pgdata/postgresql.conf"))?;
        writeln!(
            config,
            "\nlisten_addresses = ''\nport = 5432\nunix_socket_directories = '{}'\nunix_socket_permissions = 0700\nfsync = on\nsynchronous_commit = on\nfull_page_writes = on\ntimezone = 'UTC'",
            self.ctx.socket.display()
        )?;
        drop(config);
        self.active = true;
        let start = ["-w", "-t", "40", "-l", "/dev/null", "start"];
        self.control("pg_ctl", &start)?;
        Ok(
            json!({"executables":tools,"initdb":init,"pg_ctl":start,"exit":[0,0],"network":"private Unix socket only"}),
        )
    }
    fn stop(&mut self) -> Result<V> {
        let stop = ["-w", "-t", "40", "-m", "fast", "stop"];
        let pid = fs::read_to_string(self.ctx.root.join("pgdata/postmaster.pid"))?
            .lines()
            .next()
            .context("PG PID")?
            .parse::<u32>()?;
        self.control("pg_ctl", &stop)?;
        self.active = false;
        self.ctx.closed()?;
        // With a non-reaping PID 1 a stopped daemon can briefly be a zombie.
        for _ in 0..100 {
            let path = format!("/proc/{pid}/status");
            if !Path::new(&path).try_exists()?
                || fs::read_to_string(path).is_ok_and(|s| {
                    s.lines()
                        .any(|l| l.starts_with("State:") && l.contains("Z (zombie)"))
                })
            {
                return Ok(
                    json!({"pg_ctl":stop,"exit":0,"postmaster_stopped":true,"socket_closed":true}),
                );
            }
            thread::sleep(Duration::from_millis(25));
        }
        bail!("PostgreSQL プロセスが残っています")
    }
}
impl Drop for Database<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.control("pg_ctl", &["-w", "-t", "40", "-m", "fast", "stop"]);
        }
    }
}
pub struct Calls<'a> {
    ctx: &'a Run,
    dir: PathBuf,
    log: fs::File,
    count: usize,
    read: bool,
}
impl Calls<'_> {
    fn url(&self, role: &str) -> String {
        format!(
            "host={} port=5432 user={role} dbname=postgres",
            self.ctx.socket.display()
        )
    }
    fn invoke(&mut self, exe: &str, args: &[&str], reject: Option<&str>) -> Result<Vec<u8>> {
        self.ctx.check()?;
        let owner = !self.read || reject == Some("owner");
        let role = if owner { OWNER } else { READER };
        let mut command = Command::new(self.ctx.bin.join(exe));
        clean(&mut command)?
            .current_dir(&self.dir)
            .arg0(exe)
            .args(args);
        if exe == SNAP {
            command
                .env("EMO_WORKSPACE_PG_SOCKET", &self.ctx.socket)
                .env("EMO_WORKSPACE_PG_DB", "postgres")
                .env("EMO_WORKSPACE_PG_READER", role);
        } else {
            command.env("EMO_DATABASE_URL", self.url(role));
        }
        self.count += 1;
        let name = format!("cli-{:03}.json", self.count);
        let timer = Instant::now();
        let output = children::capture(self.ctx, &mut command)?;
        let directory = self.dir.to_str().context("取得先")?;
        let argv = args
            .iter()
            .map(|a| a.replace(directory, "prepare"))
            .collect::<Vec<_>>();
        let event = json!({"executable":exe,"args":argv,"role":if owner{"generator"}else{"reader"},"reject":reject,"exit":output.status.code(),"stdout":name,"identity":identify(&output.stdout),"stderr":identify(&output.stderr),"ms":timer.elapsed().as_millis()});
        writeln!(self.log, "{event}")?;
        put(&self.dir.join(&name), &output.stdout)?;
        if reject.is_some() {
            ensure!(
                matches!(output.status.code(), Some(1 | 2))
                    && output.stdout.is_empty()
                    && !output.stderr.is_empty(),
                "想定外の拒否応答 {name}"
            );
        } else {
            ensure!(
                output.status.success(),
                "CLI 失敗 {exe} {name} 終了 {:?}",
                output.status.code()
            );
            parse(&output.stdout).with_context(|| format!("CLI JSON {name}"))?;
        }
        Ok(output.stdout)
    }
    pub fn reference(&mut self, args: &[&str]) -> Result<V> {
        Ok(parse(&self.invoke(REFERENCE, args, None)?)?)
    }
    pub fn workspace(&mut self, args: &[&str], calibrated: bool) -> Result<Vec<u8>> {
        let path = self.dir.join("calibration.json");
        let mut args = args.to_vec();
        if calibrated {
            args.extend(["--calibration", path.to_str().context("校正パス")?]);
        }
        self.invoke(WORKSPACE, &args, None)
    }
    fn generate(&mut self, b: &str) -> Result<V> {
        for agent in ["fit", "hold", "subject"] {
            self.reference(&["init", agent, "life"])?;
            for req in ["a", "b"] {
                self.reference(&["step", agent, "life", req])?;
            }
        }
        let bytes = self.workspace(
            &["calibrate", "fit", "life", "2", "hold", "life", "2"],
            false,
        )?;
        put(&self.dir.join("calibration.json"), &bytes)?;
        for mode in oracle::MODES {
            for revision in ["2", "5"] {
                self.workspace(&["derive", "subject", "life", mode, revision], true)?;
            }
        }
        self.reference(&["init", b, "other-life"])?;
        for req in ["x", "y"] {
            self.reference(&["step", b, "other-life", req])?;
        }
        self.reference(&["step", b, "other-life", "z", "--stop-after", "claim"])?;
        for mode in oracle::MODES {
            self.workspace(&["derive", b, "other-life", mode, "6"], false)?;
        }
        self.read = true;
        Ok(parse(&bytes)?)
    }
    fn negative(&mut self) -> Result<V> {
        let shared = self.ctx.root.join("shared");
        mkdir(&shared)?;
        fs::set_permissions(&shared, std::os::unix::fs::PermissionsExt::from_mode(0o750))?;
        let mut rejected = vec![];
        for (name, agent, end, cal) in [
            ("fit-only", "subject", "5", &CAL[..4]),
            ("heldout-only", "subject", "5", &CAL[4..]),
            ("overlap", "fit", "4", CAL),
            ("missing-revision", "subject", "6", CAL),
            ("missing-experiment", "subject", "5", &[]),
            ("zero", "subject", "0", CAL),
            ("above-bound", "subject", "17", CAL),
            ("owner", "subject", "5", CAL),
            ("shared", "subject", "5", CAL),
            ("relative", "subject", "5", CAL),
        ] {
            let file = format!("rejected-{name}.json");
            let path = match name {
                "shared" => shared.join(file),
                "relative" => PathBuf::from(file),
                _ => self.dir.join(file),
            };
            ensure!(!self.dir.join(&path).try_exists()?, "既存の拒否先");
            let mut args = vec!["--agent", agent, "--branch", "life", "--through", end];
            args.extend_from_slice(cal);
            args.extend(["--out", path.to_str().context("出力パス")?]);
            self.invoke(SNAP, &args, Some(name))?;
            ensure!(
                !self.dir.join(&path).try_exists()?,
                "拒否時の部分出力 {name}"
            );
            rejected.push(name);
        }
        empty(&shared)?;
        Ok(json!(rejected))
    }
    fn collect(&mut self, case: &str, doc: &V) -> Result<V> {
        let path = self.dir.join(format!("{case}.json"));
        let target = &doc["histories"][0];
        let end = doc["through"].to_string();
        let mut args = vec![
            "--agent",
            strv(&target["agent"])?,
            "--branch",
            strv(&target["branch"])?,
            "--through",
            &end,
        ];
        if case != "B" {
            args.extend_from_slice(CAL);
        }
        args.extend(["--out", path.to_str().context("出力パス")?]);
        let response = parse(&self.invoke(SNAP, &args, None)?)?;
        let bytes = owned(&path, true)?;
        let expected = oracle::raws(doc)?;
        ensure!(
            bytes.len() <= 8 * 1024 * 1024
                && bytes.ends_with(b"\n")
                && response
                    == json!({"through":doc["through"],"sha256":sha(&bytes),"bytes":bytes.len(),"originals":expected.len()}),
            "取得確認値 {case}"
        );
        let received = parse(&bytes)?;
        ensure!(
            received == *doc,
            "独立採取した CLI・PG の原本と不一致 {case}"
        );
        put(
            &self.dir.join(format!("{case}.sha256")),
            format!("{}\n", sha(&bytes)).as_bytes(),
        )?;
        let checks = oracle::check(case, doc)?;
        println!(
            "AC1–3 {case} {} bytes, {} originals, SHA-256 {}",
            bytes.len(),
            expected.len(),
            sha(&bytes)
        );
        Ok(json!({"snapshot":response,"independent":checks}))
    }
}

// Fixed fresh-cluster relations, including tables the reader cannot see.
// Compare all columns of all rows (not just the output subset) and heads.
fn audit(db: &mut Client, ctx: &Run) -> Result<V> {
    // Only the cluster owner may inspect the full directory list here.
    // Require the exact single directory and retain only the comparison.
    let socket_matched: bool = db
        .query_one(
            "SELECT current_user::text=$1 AND session_user=current_user
             AND inet_client_addr() IS NULL AND inet_server_addr() IS NULL
             AND current_setting('unix_socket_directories')=$2",
            &[&OWNER, &ctx.socket.to_str().context("socket")?],
        )?
        .try_get(0)?;
    ensure!(socket_matched, "所有役の接続または socket 設定が不一致");
    let mut result = json!({"owner_socket_matched":socket_matched});
    let tables = [
        ("emo_store.schema_versions", 2),
        ("emo_store.agent_heads", 10),
        ("emo_store.core_frames", 54),
        ("emo_store.input_journal", 17),
        ("emo_store.applied_inputs", 17),
        ("emo_store.quarantined_inputs", 0),
        ("emo_store.outbound_messages", 9),
        ("emo_store.dispatch_claims", 9),
        ("emo_store.dispatch_receipts", 8),
        ("emo_store.dispatch_admissions", 0),
        ("emo_store.legacy_dispatch_claims", 0),
        ("emo_reference_world.registers", 4),
        ("emo_reference_world.receipts", 8),
    ];
    let count:i64=db.query_one("SELECT count(*) FROM pg_tables WHERE schemaname IN ('emo_store','emo_reference_world')",&[])?.get(0);
    ensure!(count == tables.len() as i64, "監査する関係表の総数");
    for (table, n) in tables {
        let sql = format!("SELECT row_to_json(t)::text FROM {table} t ORDER BY 1");
        let rows: Vec<String> = db.query(&sql, &[])?.iter().map(|r| r.get(0)).collect();
        ensure!(rows.len() == n, "{table} 件数 {}、期待 {n}", rows.len());
        result[table] =
            json!({"count":rows.len(),"contents":identify(&serde_json::to_vec(&rows)?)});
        if table == "emo_store.agent_heads" {
            result["heads"] = json!(
                rows.iter()
                    .map(|s| parse(s.as_bytes()))
                    .collect::<std::result::Result<Vec<_>, _>>()?
            );
        }
    }
    for seq in [
        "input_journal_ingest_seq_seq",
        "quarantined_inputs_quarantine_id_seq",
        "dispatch_admissions_ticket_seq",
    ] {
        let sql = format!("SELECT last_value,is_called FROM emo_store.{seq}");
        let row = db.query_one(&sql, &[])?;
        result[seq] = json!({"last_value":row.get::<_,i64>(0),"is_called":row.get::<_,bool>(1)});
    }
    Ok(result)
}

fn settings(client: &mut Client, audit: &V) -> Result<V> {
    let row=client.query_one("SELECT current_setting('server_version_num')='170012',
        current_setting('listen_addresses')='', current_setting('port')='5432',
        inet_client_addr() IS NULL, inet_server_addr() IS NULL,
        current_setting('fsync')='on', current_setting('synchronous_commit')='on',
        current_setting('full_page_writes')='on', current_setting('default_transaction_read_only')='on',
        current_setting('transaction_read_only')='on',
        (SELECT relkind='r' FROM pg_class WHERE oid='emo_store.core_frames'::regclass),
        current_user='ws_reader' AND session_user=current_user,
        NOT has_database_privilege(current_database(),'CREATE,TEMP'),
        NOT has_schema_privilege('emo_store','CREATE') AND NOT has_schema_privilege('emo_reference_world','CREATE'),
        NOT EXISTS (SELECT FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname=current_user)),
        (SELECT NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls) FROM pg_roles WHERE rolname=current_user)",
        &[])?;
    for i in 0..row.len() {
        ensure!(row.get::<_, bool>(i), "PG 読取環境 {i}");
    }
    let rows = client.query(
        "SELECT n.nspname||'.'||c.relname,has_table_privilege(c.oid,'SELECT'),
        has_table_privilege(c.oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')
        FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname IN ('emo_store','emo_reference_world') AND c.relkind='r' ORDER BY 1",
        &[],
    )?;
    let mut allowed = vec![];
    for row in rows {
        ensure!(!row.get::<_, bool>(2), "PG の変更権限");
        if row.get::<_, bool>(1) {
            allowed.push(row.get::<_, String>(0));
        }
    }
    ensure!(allowed.len() == 8, "SELECT 範囲");
    Ok(
        json!({"server_version_num":170012,"listen_addresses":"","port":5432,"socket_matched":audit["owner_socket_matched"],"fsync":true,"synchronous_commit":true,"full_page_writes":true,"raw":true,"reader":{"default_read_only":true,"read_only":true,"privileged":false,"memberships":0,"select":allowed,"write":false}}),
    )
}

fn data(ctx: &Run, report: &mut V) -> Result<()> {
    let dir = ctx.root.join("prepare");
    mkdir(&dir)?;
    let mut cli = Calls {
        ctx,
        log: create(&dir.join("commands.jsonl"))?,
        dir,
        count: 0,
        read: false,
    };
    let b = format!("B{}", "9".repeat(99));
    let calibration = cli.generate(&b)?;
    let mut owner = Client::connect(&cli.url(OWNER), NoTls)?;
    owner.batch_execute(GRANTS)?;
    let before = audit(&mut owner, ctx)?;
    drop(owner);
    save(&cli.dir.join("before.json"), &before)?;
    let mut reader = Client::connect(&cli.url(READER), NoTls)?;
    report["postgres"] = settings(&mut reader, &before)?;
    // The claim on B is visible to the auditor, not an input to the
    // historical observer. Similarly, C ends before the applied receipt.
    let claim=reader.query_one("SELECT c.claimed_epoch, r.evidence IS NULL, w.evidence IS NULL,
            NOT EXISTS (SELECT FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id='other-life' AND record_id='result.z')
        FROM emo_store.dispatch_claims c
        LEFT JOIN emo_store.dispatch_receipts r USING (agent_id,branch_id,message_id)
        LEFT JOIN emo_reference_world.receipts w ON (c.agent_id,c.branch_id,c.message_id)=(w.agent,w.branch,w.action_id)
        WHERE c.agent_id=$1 AND c.branch_id='other-life' AND c.message_id='action.z'",&[&b])?;
    ensure!(
        claim.get::<_, i64>(0) == 4 && (1..=3).all(|i| claim.get::<_, bool>(i)),
        "B の claim と未確認"
    );
    report["B_claim"] = json!({"claimed_epoch":4,"dispatch":false,"world":false,"applied":false});
    let docs = oracle::collect(&mut reader, &mut cli, &b, calibration)?;
    drop(reader);
    // Freeze all independent results first, including C without the
    // already committed delivery and later transition on A.
    for (case, doc) in CASES.into_iter().zip(docs.iter()) {
        save(&cli.dir.join(format!("{case}-independent.json")), doc)?;
    }
    for (case, doc) in CASES.into_iter().zip(docs.iter()) {
        report[case] = cli.collect(case, doc)?;
    }
    report["negative"] = cli.negative()?;
    let mut owner = Client::connect(&cli.url(OWNER), NoTls)?;
    owner.batch_execute("SET default_transaction_read_only = on")?;
    let after = audit(&mut owner, ctx)?;
    drop(owner);
    save(&cli.dir.join("after.json"), &after)?;
    ensure!(
        after == before,
        "読取の前後で表の内容・writer が変化しました"
    );
    let mut reader = Client::connect(&cli.url(READER), NoTls)?;
    ensure!(
        report["postgres"] == settings(&mut reader, &after)?,
        "読取設定が変化しました"
    );
    report["commands"] = json!({"log":"prepare/commands.jsonl","count":cli.count});
    report["audit"] = json!({"all_tables_unchanged":true,"heads_and_writers_unchanged":true,
        "owner_socket_checked_before_and_after":true,"reader_settings_unchanged":true});
    Ok(())
}
pub fn prepare(ctx: &Run) -> Result<()> {
    let mut report = base("prepare")?;
    report["executables"] = ctx.binaries()?;
    save(&ctx.root.join("execution.json"), &report)?;
    let mut db = Database {
        ctx,
        tools: path_var("EMO_PG17_BIN")?,
        active: false,
    };
    report["start"] = db.start()?;
    let postmaster = fs::read_to_string(ctx.root.join("pgdata/postmaster.pid"))?
        .lines()
        .next()
        .context("PG PID")?
        .parse::<u32>()?;
    let monitor = children::Monitor::new(postmaster);
    let collected = data(ctx, &mut report);
    report["stop"] = db.stop()?;
    report["descendants"] = monitor.finish()?;
    save(&ctx.root.join("pg-processes.json"), &report["descendants"])?;
    collected?;
    report["files"] = ctx.inventory()?;
    report["after_executables"] = ctx.binaries()?;
    ctx.unchanged(&report)?;
    report["elapsed_ms"] = json!(ctx.start.elapsed().as_millis());
    report["used_before_manifest_bytes"] = json!(ctx.check()?);
    let manifest = serde_json::to_vec_pretty(&report)?;
    put(&ctx.root.join("manifest.json"), &manifest)?;
    ctx.layout(false)?;
    println!(
        "AC1–3 PG stopped, all tables unchanged, manifest SHA-256 {}, {} ms, {} bytes",
        sha(&manifest),
        ctx.start.elapsed().as_millis(),
        ctx.check()?
    );
    Ok(())
}
