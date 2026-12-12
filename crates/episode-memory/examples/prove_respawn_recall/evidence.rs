//! Independent audit of the trial files and every column in the scoped PG rows.
//! The search executable has no dependency on this reader.
use super::{Result, digest};
use postgres::{
    Config, IsolationLevel, NoTls,
    config::{Host, TargetSessionAttrs},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

pub type Files = BTreeMap<PathBuf, Vec<u8>>;
type Tables = BTreeMap<&'static str, Vec<Value>>;

pub fn original(root: &Path) -> Result<Files> {
    fn visit(root: &Path, dir: &Path, files: &mut Files) -> Result<()> {
        for child in fs::read_dir(dir)? {
            let child = child?;
            let path = child.path();
            if child.file_type()?.is_dir() {
                visit(root, &path, files)?;
            } else {
                assert!(child.file_type()?.is_file());
                files.insert(path.strip_prefix(root)?.into(), fs::read(path)?);
            }
        }
        Ok(())
    }
    let mut files = Files::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

pub fn snapshot(agent: &str, branch: &str) -> Result<Tables> {
    let mut pg: Config = env::var("EMO_RECALL_DATABASE_URL")?.parse()?;
    assert!(
        matches!(pg.get_hosts(),[Host::Unix(dir)] if dir.is_absolute())
            && pg.get_hostaddrs().is_empty()
            && matches!(pg.get_ports(),[port] if *port>0)
    );
    let name = pg.get_dbname().ok_or("database")?.to_owned();
    assert!(
        name.strip_prefix("emo_respawn_")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    );
    let mut db = pg
        .options("-c default_transaction_read_only=on")
        .target_session_attrs(TargetSessionAttrs::Any)
        .connect(NoTls)?;
    let mut tx = db
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()?;
    tx.query_one(
        "SELECT 1 WHERE current_database()::text=$1 AND inet_server_addr() IS NULL
        AND current_setting('server_version_num')::int BETWEEN 170000 AND 179999
        AND current_setting('default_transaction_read_only')='on'
        AND current_setting('transaction_read_only')='on'
        AND current_setting('transaction_isolation')='repeatable read'
        AND current_setting('bytea_output')='hex'",
        &[&name],
    )?;
    let mut tables = Tables::new();
    for (table, count) in [
        ("agent_heads", 1),
        ("input_journal", 12),
        ("core_frames", 12),
        ("applied_inputs", 12),
        ("outbound_messages", 3),
        ("dispatch_claims", 3),
        ("dispatch_admissions", 3),
        ("dispatch_receipts", 2),
        ("quarantined_inputs", 0),
        ("legacy_dispatch_claims", 0),
    ] {
        let sql = format!(
            "SELECT to_jsonb(t)::text FROM emo_store.{table} t
            WHERE agent_id=$1 AND branch_id=$2 ORDER BY 1"
        );
        let rows = tx.query(&sql, &[&agent, &branch])?;
        assert_eq!(rows.len(), count, "{table}");
        let mut values = Vec::new();
        for row in rows {
            let value: Value = serde_json::from_str(row.try_get(0)?)?;
            assert!(value["agent_id"] == agent && value["branch_id"] == branch);
            values.push(value);
        }
        tables.insert(table, values);
    }
    tx.commit()?;
    Ok(tables)
}

fn bytea(raw: &[u8]) -> String {
    let mut s = String::from("\\x");
    for byte in raw {
        write!(s, "{byte:02x}").unwrap();
    }
    s
}

fn one<'a>(rows: &'a [Value], key: &str, id: &Value) -> &'a Value {
    let mut matches = rows.iter().filter(|row| row[key] == *id);
    let row = matches.next().expect("missing row");
    assert!(matches.next().is_none());
    row
}

pub fn compare(files: &Files, tables: &Tables, agent: &str, branch: &str) -> Result<()> {
    let read = |name: &str| &files[Path::new(name)];
    assert!(std::str::from_utf8(read("scope.txt"))?.trim() == branch);
    let head = &tables["agent_heads"][0];
    assert!(
        head["writer_epoch"] == 2 && head["latest_frame"] == 12 && head["state_revision"] == 12
    );
    let mut frame_list = String::new();
    let mut input_list = String::new();
    for rev in 1..=12 {
        let frame_id = format!("frame.{rev}");
        let obs_id = format!("obs.{rev}");
        let f = read(&format!("{frame_id}.json"));
        let o = read(&format!("{obs_id}.json"));
        let frame = one(&tables["core_frames"], "revision", &json!(rev));
        let observation = one(&tables["input_journal"], "ingest_seq", &json!(rev));
        let applied = one(&tables["applied_inputs"], "revision", &json!(rev));
        assert!(
            frame["commit_id"] == frame_id
                && frame["writer_epoch"] == if rev <= 9 { 1 } else { 2 }
                && frame["state_bytes"] == bytea(f)
                && frame["state_digest"] == format!("\\x{}", digest(f))
        );
        assert!(
            observation["record_id"] == obs_id
                && observation["source_seq"] == rev
                && observation["source_id"] == "local.client"
                && observation["world_id"] == "private.fixture"
                && observation["world_epoch"] == 1
                && observation["world_boot_id"] == branch
                && observation["source_boot_id"] == branch
                && observation["payload"] == bytea(o)
                && observation["digest"] == format!("\\x{}", digest(o))
        );
        assert!(applied["record_id"] == obs_id && applied["position"] == 0);
        writeln!(frame_list, "{rev}|{}|{frame_id}", digest(f))?;
        writeln!(input_list, "{obs_id}|{}", digest(o))?;
    }
    assert!(digest(frame_list.as_bytes()) == env::var("EMO_RECALL_FRAMES_SHA")?);
    assert!(digest(input_list.as_bytes()) == env::var("EMO_RECALL_INPUTS_SHA")?);
    for (rev, id, receipt) in [
        (3, "respawn.2", Some("confirmed-1.json")),
        (7, "look.3", Some("normal-look.json")),
        (9, "respawn.4", None),
    ] {
        let payload = read(&format!("{id}.json"));
        let message = one(&tables["outbound_messages"], "message_id", &json!(id));
        assert!(
            message["revision"] == rev
                && message["payload"] == bytea(payload)
                && message["digest"] == format!("\\x{}", digest(payload))
        );
        assert!(one(&tables["dispatch_claims"], "message_id", &json!(id))["claimed_epoch"] == 1);
        assert!(
            one(&tables["dispatch_admissions"], "message_id", &json!(id))["closed_by"]
                == "gateway_boundary"
        );
        if let Some(name) = receipt {
            let r = one(&tables["dispatch_receipts"], "message_id", &json!(id));
            assert!(r["confirmed_epoch"] == 1 && r["evidence"] == bytea(read(name)));
        } else {
            assert!(
                !tables["dispatch_receipts"]
                    .iter()
                    .any(|r| r["message_id"] == id)
            );
        }
    }
    assert!(read("confirmed-1.json") == read("obs.4.json"));
    let look: Value = serde_json::from_slice(read("normal-look.json"))?;
    assert!(look["server_rotation"] == std::str::from_utf8(read("oracle-normal-look.txt"))?.trim());
    for cycle in 1..=2 {
        for (state, hp) in [("alive", 20), ("dead", 0)] {
            let oracle = read(&format!("oracle-{state}-{cycle}.txt"));
            assert!(
                std::str::from_utf8(oracle)?.trim()
                    == format!("{agent} has the following entity data: {hp}f")
            );
        }
    }
    Ok(())
}
