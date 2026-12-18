//! A disposable socket, persistent PGDATA, and independent readback of every committed row.
use anyhow::{Context, Result, ensure};
use postgres::{Client, IsolationLevel, NoTls, Row};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Seek, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use tempfile::TempDir;
use trace_export::{Codec, Registration, export_with_codec, sha, verify};

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let result = cmd
        .env_clear()
        .output()
        .with_context(|| format!("start {:?}", cmd.get_program()))?;
    ensure!(
        result.status.success(),
        "{:?} failed ({}): {} {}",
        cmd.get_program(),
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(result.stdout)
}

pub struct Cluster {
    bin: PathBuf,
    data: PathBuf,
    socket: PathBuf,
    running: bool,
    startup: Value,
    pub url: String,
    pub reader_url: String,
}

// The outermost supervisor owns the socket, even if it has to stop a worker.
pub fn socket() -> Result<TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("emo-clock-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?)
}

impl Cluster {
    pub fn new(dir: &Path, socket: &Path) -> Result<Self> {
        let bin = PathBuf::from(env::var("EMO_PG17_BIN")?).canonicalize()?;
        let data = dir.canonicalize()?.join("pgdata");
        // pg_ctl and initdb construct shell commands internally.
        for path in [&bin, &data] {
            ensure!(
                !path
                    .to_str()
                    .context("UTF-8 trial path")?
                    .contains(['"', '\'', '`', '$', '\\', '\n']),
                "unsafe PG tool path"
            );
        }
        fs::DirBuilder::new().create(&data)?;
        run(Command::new(bin.join("initdb"))
            .args([
                "-U",
                "clock_owner",
                "-A",
                "trust",
                "--no-locale",
                "-E",
                "UTF8",
                "-D",
            ])
            .arg(&data))?;
        ensure!(
            fs::read_to_string(data.join("PG_VERSION"))?.trim() == "17",
            "PostgreSQL 17 required"
        );
        let suffix = socket
            .to_str()
            .and_then(|p| p.strip_prefix("/tmp/emo-clock-"));
        ensure!(
            suffix.is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric())),
            "invalid socket directory"
        );
        let base = format!("host={} port=5432 dbname=postgres", socket.display());
        let mut cluster = Self {
            bin,
            data,
            socket: socket.to_owned(),
            running: false,
            startup: Value::Null,
            url: format!("{base} user=clock_owner"),
            reader_url: format!("{base} user=clock_reader"),
        };
        cluster.startup = cluster.start()?;
        // Store::init runs as clock_owner in the writer. Apply these grants to its
        // still-to-be-created schema and tables without modifying the migrations.
        Client::connect(&cluster.url, NoTls)?.batch_execute(
            "
            CREATE ROLE clock_reader LOGIN;
            REVOKE TEMP ON DATABASE postgres FROM PUBLIC;
            ALTER ROLE clock_reader SET default_transaction_read_only=on;
            ALTER DEFAULT PRIVILEGES GRANT USAGE ON SCHEMAS TO clock_reader;
            ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO clock_reader;",
        )?;
        Ok(cluster)
    }

    fn start(&mut self) -> Result<Value> {
        let socket = self.socket.to_str().context("socket path")?;
        let opts = format!(
            "-p 5432 -k {socket} -c unix_socket_permissions=0700 -c listen_addresses='' \
                            -c fsync=on -c synchronous_commit=on -c full_page_writes=on"
        );
        // Also try to stop our private server if start times out after launching it.
        self.running = true;
        run(Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.data)
            .args(["start", "-w", "-o", &opts, "-l"])
            .arg(self.data.with_file_name("postgres.log")))?;
        let mut db = Client::connect(&self.url, NoTls)?;
        let row = db.query_one("SELECT json_build_object(
            'version',current_setting('server_version'), 'database',current_database(),
            'system_id',system_identifier::text, 'started',pg_postmaster_start_time(),
            'data',current_setting('data_directory'), 'socket',current_setting('unix_socket_directories'),
            'listen_addresses',current_setting('listen_addresses'),
            'socket_only',inet_server_addr() IS NULL, 'fsync',current_setting('fsync'),
            'synchronous_commit',current_setting('synchronous_commit'),
            'full_page_writes',current_setting('full_page_writes'))::text FROM pg_control_system()", &[])?;
        let v: Value = serde_json::from_str(row.try_get(0)?)?;
        ensure!(
            v["version"].as_str().is_some_and(|s| s.starts_with("17."))
                && v["database"] == "postgres"
                && v["data"] == self.data.to_str().context("PGDATA")?
                && v["socket"] == socket
                && v["socket_only"] == true
                && v["listen_addresses"] == ""
                && v["fsync"] == "on"
                && v["synchronous_commit"] == "on"
                && v["full_page_writes"] == "on",
            "unexpected private cluster settings: {v}"
        );
        Ok(v)
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.running {
            run(Command::new(self.bin.join("pg_ctl"))
                .arg("-D")
                .arg(&self.data)
                .args(["stop", "-w", "-m", "fast"]))?;
            self.running = false;
        }
        Ok(())
    }

    pub fn restart(&mut self) -> Result<Value> {
        self.stop()?;
        let after = self.start()?;
        ensure!(
            self.startup["system_id"] == after["system_id"]
                && self.startup["started"] != after["started"],
            "expected a new postmaster on the same cluster"
        );
        Ok(json!({"before":self.startup,"after":after}))
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            eprintln!(
                "private PG shutdown failed at {}: {e:#}",
                self.data.display()
            );
        }
    }
}

pub fn metrics(url: &str) -> Result<Value> {
    let mut db = Client::connect(url, NoTls)?;
    let wal: i64 = db
        .query_one(
            "SELECT pg_wal_lsn_diff(pg_current_wal_insert_lsn(),'0/0')::bigint",
            &[],
        )?
        .try_get(0)?;
    let rows = db.query("SELECT relname::text,pg_total_relation_size(oid),pg_indexes_size(oid),
        CASE WHEN reltoastrelid <> 0 THEN pg_total_relation_size(reltoastrelid) ELSE 0 END
        FROM pg_class WHERE relnamespace='emo_store'::regnamespace AND relkind='r' ORDER BY relname", &[])?;
    let mut tables = json!({});
    let mut total = 0_i64;
    for row in rows {
        let size: i64 = row.try_get(1)?;
        total += size; // includes indexes, TOAST and its index
        tables[row.try_get::<_, &str>(0)?] = json!({"total_bytes":size,
            "index_bytes":row.try_get::<_,i64>(2)?, "toast_including_index_bytes":row.try_get::<_,i64>(3)?});
    }
    ensure!(
        tables.get("core_frames").is_some() && tables.get("input_journal").is_some(),
        "expected raw Store tables"
    );
    Ok(json!({"wal_bytes":wal,"total_bytes":total,"tables":tables}))
}

/// Hash every column of all user tables, ordering only fixed-size row digests.
/// record_send uses binary values and includes types, lengths and NULL markers.
pub fn fingerprint(url: &str) -> Result<String> {
    let mut db = Client::connect(url, NoTls)?;
    let mut tx = db
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let mut digest = Sha256::new();
    for table in tx.query("SELECT quote_ident(schemaname)||'.'||quote_ident(tablename)
        FROM pg_tables WHERE schemaname NOT LIKE 'pg_%' AND schemaname <> 'information_schema' ORDER BY 1", &[])? {
        let name: &str = table.try_get(0)?;
        let rows = tx.query(&format!("SELECT sha256(record_send(t)) FROM {name} t ORDER BY 1"), &[])?;
        digest.update((name.len() as u64).to_be_bytes());
        digest.update(name.as_bytes());
        digest.update((rows.len() as u64).to_be_bytes());
        for row in rows {
            digest.update(row.try_get::<_,&[u8]>(0)?);
        }
    }
    tx.commit()?;
    Ok(hex::encode(digest.finalize()))
}

// Deliberately separate from trace-export's SQL and JSON construction. Only
// the independently read PG bytes are passed to the semantic state checker.
const HISTORY: &str = "
    SELECT f.revision, f.writer_epoch, f.commit_id, f.state_bytes, f.state_digest,
        a.position, i.payload, i.digest,
        (extract(epoch FROM i.received_at)*1000000)::bigint AS received_unix_us,
        i.record_id='input-'||(f.revision-1)::text AND i.world_id='synthetic'
            AND i.world_epoch=1 AND i.world_boot_id=f.agent_id AND i.source_id='energy'
            AND i.source_boot_id=f.agent_id AND i.source_seq=f.revision-1
            AND i.ingest_seq=f.revision-1 AS valid_origin
    FROM emo_store.core_frames f
    LEFT JOIN emo_store.applied_inputs a USING(agent_id,branch_id,revision)
    LEFT JOIN emo_store.input_journal i USING(agent_id,branch_id,record_id)
    WHERE f.agent_id=$1 AND f.branch_id='clock' AND f.revision BETWEEN $2 AND $3
    ORDER BY f.revision,a.position";

fn check_input<'a>(row: &'a Row, duck: &Value, agent: &str, tick: u32) -> Result<Option<&'a [u8]>> {
    let applied: Value =
        serde_json::from_str(duck["applied_refs_json"].as_str().context("applied refs")?)?;
    let position: Option<i32> = row.try_get("position")?;
    let payload: Option<&[u8]> = row.try_get("payload")?;
    if tick == 0 {
        ensure!(
            position.is_none() && payload.is_none() && applied == json!([]),
            "birth had input"
        );
        return Ok(None);
    }
    let bytes = payload.context("missing journal payload")?;
    let utc: i64 = row.try_get("received_unix_us")?;
    let hash = sha(bytes);
    ensure!(
        position == Some(0)
            && utc > 0
            && row.try_get::<_, bool>("valid_origin")?
            && hex::encode(row.try_get::<_, &[u8]>("digest")?) == hash,
        "journal identity/digest mismatch at tick {tick}"
    );
    let expected = json!([{
        "position":0,"record_id":format!("input-{tick}"),"world_id":"synthetic","world_epoch":1,
        "world_boot_id":agent,"source_id":"energy","source_boot_id":agent,"source_seq":tick,
        "ingest_seq":tick,"received_unix_us":utc,"payload_length":bytes.len(),"sha256":hash
    }]);
    ensure!(applied == expected, "applied refs mismatch at tick {tick}");
    Ok(Some(bytes))
}

fn check_state<'a>(row: &'a Row, duck: &Value, agent: &str, rev: i64) -> Result<&'a [u8]> {
    ensure!(
        row.try_get::<_, i64>("revision")? == rev && duck["revision"] == rev,
        "missing revision {rev}"
    );
    let bytes: &[u8] = row.try_get("state_bytes")?;
    let hash = sha(bytes);
    let id = format!("rev-{rev}");
    ensure!(
        row.try_get::<_, i64>("writer_epoch")? == 1
            && row.try_get::<_, &str>("commit_id")? == id
            && hex::encode(row.try_get::<_, &[u8]>("state_digest")?) == hash
            && duck["agent_id"] == agent
            && duck["branch_id"] == "clock"
            && duck["writer_epoch"] == 1
            && duck["commit_id"] == id
            && duck["size_bytes"] == bytes.len()
            && duck["computed"] == hash
            && duck["stored"] == hash
            && duck["outbound_refs_json"] == "[]"
            && duck["opaque"] == true,
        "PG/DuckDB frame mismatch at revision {rev}"
    );
    Ok(bytes)
}

fn duck_rows(bin: &Path, dir: &Path, part: &trace_export::Part) -> Result<Vec<Value>> {
    // The exact basename is checked by verify(). No glob and no untrusted
    // parent path interpolated into SQL. Return no state BLOBs to the CLI.
    let sql = format!(
        "SET threads=1; SELECT agent_id,branch_id,revision,writer_epoch,commit_id,
        octet_length(state_bytes) AS size_bytes,sha256(state_bytes) AS computed,
        lower(hex(state_sha256)) AS stored,applied_refs_json,outbound_refs_json,
        reference_format IS NULL AND reference_sim_ms IS NULL AND reference_energy_units IS NULL
        AND reference_observation_seq IS NULL AND reference_core_bytes IS NULL
        AND reference_core_sha256 IS NULL AS opaque
        FROM read_parquet('{}') ORDER BY revision",
        part.name
    );
    let bytes = run(Command::new(bin).current_dir(dir).args([
        "-init",
        "/dev/null",
        "-batch",
        "-json",
        "-c",
        &sql,
    ]))?;
    let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
    ensure!(
        i64::try_from(rows.len())? == part.rows,
        "DuckDB row count {}",
        part.name
    );
    Ok(rows)
}

fn negative(dir: &Path, archive: &Path, pin: &str, first: &trace_export::Part) -> Result<Value> {
    let wrong_pin = sha(pin.as_bytes());
    let wrong = verify(archive, &wrong_pin)
        .err()
        .context("accepted wrong pin")?
        .to_string();
    ensure!(
        wrong == "manifest digest mismatch",
        "wrong refusal: {wrong}"
    );
    // Only the first part is needed to reach the byte check. A real copy
    // avoids mutating a positive file through an alias and bounds disk use.
    let copy = dir.join("damaged-first-part");
    fs::create_dir(&copy)?;
    for name in ["manifest.json", "registration.json", &first.name] {
        fs::copy(archive.join(name), copy.join(name))?;
    }
    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(copy.join(&first.name))?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    file.rewind()?;
    file.write_all(&[byte[0] ^ 1])?;
    file.sync_all()?;
    let damaged = verify(&copy, pin)
        .err()
        .context("accepted corrupt part")?
        .to_string();
    ensure!(
        damaged == format!("chunk bytes mismatch: {}", first.name),
        "wrong refusal: {damaged}"
    );
    Ok(
        json!({"wrong_pin":wrong_pin,"pin_refusal":wrong,"flipped_byte_offset":0,"corrupt_refusal":damaged}),
    )
}

pub fn recover(
    dir: &Path,
    url: &str,
    agent: &str,
    ticks: u32,
    mut visit: impl FnMut(u32, &[u8], Option<&[u8]>) -> Result<()>,
) -> Result<Value> {
    let mut db = Client::connect(url, NoTls)?;
    let access: bool = db.query_one("SELECT current_user='clock_reader'
        AND current_setting('transaction_read_only')='on'
        AND NOT EXISTS (SELECT FROM pg_class WHERE relnamespace='emo_store'::regnamespace AND relkind='r' AND
            has_table_privilege(current_user,oid,'INSERT,UPDATE,DELETE,TRUNCATE'))", &[])?.try_get(0)?;
    ensure!(access, "recovery requires the private read-only role");
    let mut tx = db
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let head = i64::from(ticks) + 1;
    let shape: bool = tx
        .query_one(
            "SELECT agent_id=$1 AND branch_id='clock' AND writer_epoch=1 AND state_revision=$2
        AND (SELECT count(*) FROM emo_store.core_frames)=$2
        AND (SELECT count(*) FROM emo_store.applied_inputs)=$2-1
        AND (SELECT count(*) FROM emo_store.input_journal)=$2-1
        AND NOT EXISTS (SELECT FROM emo_store.quarantined_inputs)
        AND NOT EXISTS (SELECT FROM emo_store.outbound_messages)
        FROM emo_store.agent_heads",
            &[&agent, &head],
        )?
        .try_get(0)?;
    ensure!(shape, "unexpected private store head or journal counts");

    let duck = PathBuf::from(env::var("EMO_DUCKDB")?).canonicalize()?;
    let version = String::from_utf8(run(Command::new(&duck).arg("--version"))?)?;
    let archive = dir.join("parquet");
    ensure!(!archive.try_exists()?, "unexpected prior archive");
    let reg = Registration::new(agent.into(), "clock".into(), 1, head, 600)?;
    let start = Instant::now();
    let pin = export_with_codec(url, &archive, reg, Some(Codec::Zstd3), |_| {})?;
    let export_us = start.elapsed().as_micros();
    let receipt = dir.join("manifest.sha256");
    let mut file = fs::File::create_new(&receipt)?;
    writeln!(file, "{pin}")?;
    file.sync_all()?;
    fs::File::open(dir)?.sync_all()?;
    let external = fs::read_to_string(&receipt)?;
    ensure!(external.trim() == pin, "failed to retain export receipt");
    let start = Instant::now();
    let manifest = verify(&archive, external.trim())?;
    let verify_us = start.elapsed().as_micros();
    let reg = &manifest.registration;
    ensure!(
        reg.agent == agent
            && reg.branch == "clock"
            && reg.first == 1
            && reg.last == head
            && reg.chunk_rows == 600
            && reg.codec() == Codec::Zstd3,
        "unexpected archive registration"
    );

    let start = Instant::now();
    let history = tx.prepare(HISTORY)?;
    let mut next = 1_i64;
    let mut state_bytes = 0_u64;
    let mut duckdb_us = 0_u128;
    for part in &manifest.parts {
        ensure!(
            part.first == next && part.timed_rows == 0,
            "noncontiguous or projected archive"
        );
        let timer = Instant::now();
        let rows = duck_rows(&duck, &archive, part)?;
        duckdb_us += timer.elapsed().as_micros();
        for batch in rows.chunks(16) {
            let last = next + i64::try_from(batch.len())? - 1;
            let source = tx.query(&history, &[&agent, &next, &last])?;
            ensure!(
                source.len() == batch.len(),
                "missing or duplicate history at {next}..={last}"
            );
            for (row, projected) in source.iter().zip(batch) {
                let tick = u32::try_from(next - 1)?;
                let state = check_state(row, projected, agent, next)?;
                let payload = check_input(row, projected, agent, tick)?;
                visit(tick, state, payload)
                    .with_context(|| format!("semantic readback at tick {tick}"))?;
                state_bytes += state.len() as u64;
                next += 1;
            }
        }
    }
    ensure!(next == head + 1, "incomplete history");
    tx.commit()?;
    let compare_us = start.elapsed().as_micros();
    let denials = negative(
        dir,
        &archive,
        &pin,
        manifest.parts.first().context("no parts")?,
    )?;
    Ok(json!({
        "reader":"clock_reader","read_only":true,"manifest_sha256":pin,"registration":reg,
        "part_rows":manifest.parts.iter().map(|p|p.rows).collect::<Vec<_>>(),
        "parquet_bytes":manifest.parts.iter().map(|p|p.bytes).sum::<u64>(),
        "state_bytes":state_bytes,"duckdb_version":version.trim(),"rows_compared":next-1,
        "columns_compared":15,"journal_rows":ticks,"applied_inputs":ticks,"outbound_messages":0,
        "export_us":export_us,"verify_us":verify_us,"duckdb_us":duckdb_us,
        "compare_us":compare_us,"negative":denials
    }))
}
