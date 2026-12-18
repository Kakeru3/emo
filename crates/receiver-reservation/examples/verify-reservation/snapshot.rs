//! A separate read-only process. No Store or reservation API, no grants.
//! Compare every stored row and every sequence, including identity gaps.
use crate::pg::{Cluster, Db};
use anyhow::{Context, Result, ensure};
use persistence::FrameStorage;
use postgres::IsolationLevel;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{env, fs, os::unix::fs::MetadataExt, process::Command};

fn rows<'a>(image: &'a Value, table: &str) -> Result<&'a [Value]> {
    image[table]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("missing {table}"))
}

fn unique<'a>(image: &'a Value, table: &str, source: &Value, fields: &[&str]) -> Result<&'a Value> {
    let mut matches = rows(image, table)?.iter().filter(|v| {
        v["agent_id"] == source["agent_id"]
            && v["branch_id"] == source["branch_id"]
            && fields.iter().all(|&k| v[k] == source[k])
    });
    let row = matches
        .next()
        .with_context(|| format!("missing reference to {table}"))?;
    ensure!(matches.next().is_none(), "ambiguous reference to {table}");
    Ok(row)
}

fn bytes(v: &Value) -> Result<Vec<u8>> {
    Ok(hex::decode(
        v.as_str()
            .and_then(|s| s.strip_prefix("\\x"))
            .context("hex bytea")?,
    )?)
}

fn number(v: &Value) -> Result<i64> {
    v.as_i64().context("expected integer")
}

fn checked(row: &Value, field: &str, hash: &str) -> Result<Vec<u8>> {
    let data = bytes(&row[field])?;
    ensure!(
        bytes(&row[hash])? == Sha256::digest(&data).as_slice(),
        "bad {field} digest"
    );
    Ok(data)
}

fn delta(image: &Value, frame: &Value, state: &[u8]) -> Result<bool> {
    let row = unique(image, "anchor_frames_v1", frame, &["revision"])?;
    let literals = bytes(&row["literal_bytes"])?;
    ensure!(
        number(&row["raw_size"])? as usize == state.len()
            && row["state_digest"] == frame["state_digest"],
        "wrong physical frame"
    );
    if row["anchor_revision"].is_null() {
        ensure!(literals == state, "literal mismatch");
        return Ok(false);
    }
    let mut key = json!({"agent_id":row["agent_id"],"branch_id":row["branch_id"]});
    key["revision"] = row["anchor_revision"].clone();
    let anchor = unique(image, "anchor_frames_v1", &key, &["revision"])?;
    let basis = checked(anchor, "literal_bytes", "state_digest")?;
    ensure!(
        anchor["state_digest"] == row["anchor_digest"],
        "anchor mismatch"
    );
    let starts = rows(row, "starts")?;
    let lengths = rows(row, "lengths")?;
    ensure!(
        !starts.is_empty() && starts.len() == lengths.len(),
        "invalid spans"
    );
    let mut data = Vec::new();
    for (start, len) in starts.iter().zip(lengths) {
        let n = number(start)?;
        let (src, offset) = if n >= 0 {
            (&basis, n as usize)
        } else {
            (&literals, (-n - 1) as usize)
        };
        data.extend_from_slice(
            src.get(offset..offset + number(len)? as usize)
                .context("span")?,
        );
    }
    ensure!(data == state, "delta could not reconstruct original bytes");
    Ok(literals.len() < data.len())
}

fn core(image: &Value, anchored: bool) -> Result<()> {
    for table in ["input_journal", "quarantined_inputs", "outbound_messages"] {
        for row in rows(image, table)? {
            let data = checked(row, "payload", "digest")?;
            if table == "input_journal" && row["branch_id"] == "main" {
                let agent = row["agent_id"].as_str().context("agent")?;
                let revision = number(&row["source_seq"])?;
                let applied = unique(image, "applied_inputs", row, &["record_id"])?;
                ensure!(
                    data == format!("reference/{agent}/{revision}").as_bytes()
                        && row["record_id"] == format!("eye-{revision}")
                        && row["world_id"] == "synthetic"
                        && row["source_id"] == "eye"
                        && applied["position"] == 0
                        && applied["revision"] == revision,
                    "journal or application mismatch"
                );
            }
        }
    }
    let mut deltas = 0;
    for frame in rows(image, "core_frames")? {
        let data = checked(frame, "state_bytes", "state_digest")?;
        if anchored && delta(image, frame, &data)? {
            deltas += 1;
        }
        if frame["branch_id"] == "main" {
            let revision = number(&frame["revision"])?;
            let agent = frame["agent_id"].as_str().context("agent")?;
            let mut expected = vec![0x43; 8192];
            expected[128..128 + agent.len()].copy_from_slice(agent.as_bytes());
            expected[2048..2056].copy_from_slice(&revision.to_be_bytes());
            let input = unique(image, "applied_inputs", frame, &["revision"])?;
            ensure!(
                data == expected
                    && frame["commit_id"] == format!("frame-{revision}")
                    && input["record_id"] == format!("eye-{revision}"),
                "wrong state or input"
            );
        }
    }
    ensure!(!anchored || deltas > 0, "missing actual delta");
    for head in rows(image, "agent_heads")? {
        let frames = rows(image, "core_frames")?
            .iter()
            .filter(|v| v["agent_id"] == head["agent_id"] && v["branch_id"] == head["branch_id"])
            .count();
        ensure!(
            frames as i64 == number(&head["state_revision"])?,
            "head mismatch"
        );
    }
    for row in rows(image, "outbound_messages")? {
        unique(image, "core_frames", row, &["revision"])?;
    }
    for row in rows(image, "dispatch_claims")? {
        let original = unique(image, "outbound_messages", row, &["message_id"])?;
        let frame = unique(image, "core_frames", original, &["revision"])?;
        ensure!(
            row["claimed_epoch"] == frame["writer_epoch"],
            "wrong claimed writer"
        );
    }
    for table in [
        "legacy_dispatch_claims",
        "dispatch_admissions",
        "dispatch_receipts",
    ] {
        for row in rows(image, table)? {
            unique(image, "dispatch_claims", row, &["message_id"])?;
        }
    }
    Ok(())
}

fn audit(db: &Db, row: &Value, d: &Value) -> Result<()> {
    let token = row["connection_id"].as_str().context("connection")?;
    ensure!(
        token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
        "token"
    );
    let data = fs::read_to_string(db.area.join(format!("{token}.audit")))?;
    let mut lines = data.lines();
    let request: Value = serde_json::from_str(lines.next().context("request")?)?;
    let since = number(&row["requested_ns"])?;
    ensure!(
        request["since"] == since
            && request["connection"] == token
            && request["hash"] == hex::encode(bytes(&row["original_digest"])?),
        "wrong child request"
    );
    let mut pulses = String::new();
    let mut pending = None;
    let mut ack = None;
    let mut last = since;
    let mut denied = Vec::new();
    for line in lines {
        if line == "S" || line == "T" {
            ensure!(pending.replace(line).is_none(), "unmeasured action");
            pulses.push_str(line);
            continue;
        }
        let observation: Value = serde_json::from_str(line)?;
        let start = number(&observation["before"])?;
        let end = number(&observation["after"])?;
        ensure!(
            observation["request"] == request && start >= last && end >= start,
            "order or request mismatch"
        );
        last = end;
        if observation["accepted"] == true {
            let signal = match pending.take() {
                Some("S") => {
                    ack = Some(Sha256::digest(line.as_bytes()).to_vec());
                    "Start"
                }
                Some("T") => "BackendLost",
                _ => anyhow::bail!("missing exact pulse"),
            };
            ensure!(
                observation["signal"] == signal && end - since < 600_000_000,
                "late or mismatched pulse"
            );
        } else {
            ensure!(
                pending.is_none() && observation["accepted"] == false,
                "unacknowledged action"
            );
            denied.push((
                observation["signal"].as_str().context("signal")?.to_owned(),
                start - since,
            ));
        }
    }
    ensure!(pending.is_none(), "missing time interval");
    let expected = match row["agent_id"].as_str().context("agent")? {
        "held" => {
            ensure!(
                denied.len() == 2 && denied[0].0 == "BackendLost" && denied[1].0 == "Start",
                "missing duplicate rejection"
            );
            "ST"
        }
        "late_start" | "late_stop" => {
            ensure!(
                denied.len() == 1 && denied[0].1 >= 600_000_000,
                "did not exercise deadline"
            );
            if row["agent_id"] == "late_start" {
                ""
            } else {
                "S"
            }
        }
        "ack_loss" => "S",
        "pre_ack_normal" | "pre_ack_hold" | "pre_ack_loss" => {
            ensure!(
                denied.len() == 1
                    && denied[0].0 == "BackendLost"
                    && d["closed_by"] == "observed_exit",
                "missing duplicate rejection or premature closure"
            );
            "ST"
        }
        "witness" | "abandoned" => "",
        _ => anyhow::bail!("unexpected receiver"),
    };
    ensure!(pulses == expected, "missing or duplicate action");
    if d["closed_by"] == "gateway_boundary" {
        ensure!(
            ack.context("missing ACK")? == bytes(&d["boundary_proof"])?,
            "ACK proof mismatch"
        );
    } else {
        ensure!(
            d["closed_by"] == "observed_exit" && d["boundary_proof"] == row["exit_proof"],
            "exit closure mismatch"
        );
    }
    Ok(())
}

fn reservations(db: &Db, image: &Value, complete: bool) -> Result<()> {
    let executable = hex::encode(Sha256::digest(fs::read("/proc/self/exe")?));
    let machine = fs::read_to_string("/etc/machine-id")?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let pid_ns = fs::read_link("/proc/self/ns/pid")?;
    let time_ns = fs::read_link("/proc/self/ns/time")?;
    let holds = rows(image, "receiver_reservations")?;
    ensure!(
        holds.len() == rows(image, "dispatch_claims")?.len()
            && holds.len() == rows(image, "dispatch_admissions")?.len()
            && rows(image, "dispatch_receipts")?.is_empty()
            && rows(image, "legacy_dispatch_claims")?.is_empty(),
        "unexpected history"
    );
    if complete {
        let required = [
            "held",
            "late_start",
            "late_stop",
            "ack_loss",
            "witness",
            "abandoned",
            "pre_ack_normal",
            "pre_ack_hold",
            "pre_ack_loss",
        ];
        ensure!(
            holds.len() == required.len()
                && required
                    .iter()
                    .all(|&agent| holds.iter().any(|row| row["agent_id"] == agent)),
            "missing reserved case"
        );
    }
    for row in holds {
        let outbox = unique(image, "outbound_messages", row, &["message_id", "revision"])?;
        let frame = unique(image, "core_frames", row, &["revision"])?;
        let claim = unique(
            image,
            "dispatch_claims",
            row,
            &["message_id", "connection_id"],
        )?;
        let ticket = unique(
            image,
            "dispatch_admissions",
            row,
            &["message_id", "connection_id"],
        )?;
        let head = unique(image, "agent_heads", row, &[])?;
        let plan: Value = serde_json::from_slice(&bytes(&outbox["payload"])?)?;
        ensure!(
            plan["operation"]
                == "reference/v1:start-once;stop-once-on-backend-loss;before-request-plus-600ms"
                && plan["agent"] == row["agent_id"]
                && plan["branch"] == row["branch_id"]
                && plan["epoch"] == row["issued_epoch"]
                && claim["claimed_epoch"] == row["issued_epoch"]
                && frame["writer_epoch"] == row["issued_epoch"]
                && outbox["digest"] == row["original_digest"]
                && plan["message"] == row["message_id"]
                && plan["revision"] == row["revision"],
            "wrong original"
        );
        let process = &plan["receiver"];
        let host = &process["host"];
        ensure!(
            process["sha256"] == executable
                && host["machine"] == machine.trim()
                && host["boot"] == boot.trim()
                && host["uid"] == fs::metadata("/proc/self")?.uid()
                && host["pid_namespace"] == pid_ns.to_str().context("pid namespace")?
                && host["time_namespace"] == time_ns.to_str().context("time namespace")?,
            "wrong executable, machine, boot or namespace"
        );
        let token = row["connection_id"].as_str().context("connection")?;
        ensure!(
            token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "connection format"
        );
        let holder = db.area.join(token);
        let m = fs::symlink_metadata(&holder)?;
        ensure!(
            process["hold_path"] == holder.to_str().context("private holder")?
                && m.is_file()
                && process["hold"]["ino"] == m.ino()
                && process["hold"]["dev"] == m.dev()
                && fs::read_to_string(&holder)? == token,
            "wrong lifetime witness"
        );
        let witness = fs::File::open(holder)?;
        for (name, value) in [
            ("actuator_host", &host["machine"]),
            ("actuator_boot", &host["boot"]),
            ("pid_namespace", &host["pid_namespace"]),
            ("actuator_uid", &host["uid"]),
            ("actuator_pid", &process["pid"]),
            ("connection_id", &process["connection"]),
            ("process_start", &process["start"]),
        ] {
            ensure!(
                &row[name] == value && &ticket[name] == value,
                "wrong physical binding"
            );
        }
        if row["holding_epoch"].is_null() {
            witness
                .try_lock()
                .context("unreleased witness after retirement")?;
            let mut proof = Sha256::new();
            proof.update(bytes(&outbox["digest"])?);
            proof.update(number(&ticket["ticket"])?.to_be_bytes());
            proof.update(b"gone+unlocked");
            ensure!(
                bytes(&row["exit_proof"])? == proof.finalize().as_slice()
                    && row["retired_ticket"] == ticket["ticket"]
                    && !row["retired_at"].is_null(),
                "unproven retirement"
            );
        } else {
            ensure!(
                matches!(witness.try_lock(), Err(fs::TryLockError::WouldBlock)),
                "missing live holder"
            );
            ensure!(
                !complete
                    && row["holding_epoch"] == head["writer_epoch"]
                    && row["retired_ticket"].is_null()
                    && row["exit_proof"].is_null()
                    && row["retired_at"].is_null(),
                "incorrect live hold"
            );
        }
        audit(db, row, ticket)?;
    }
    Ok(())
}

fn registrations(image: &Value, anchored: bool) -> Result<()> {
    let migrations: &[&[u8]] = &[
        include_bytes!("../../../persistence/migrations/0001_state_store.sql"),
        include_bytes!("../../../persistence/migrations/0002_enqueue_admission.sql"),
        include_bytes!("../../../persistence/migrations/0003_receiver_reservation_v1.sql"),
    ];
    let versions = rows(image, "schema_versions")?;
    ensure!(
        versions.len()
            == if image.get("receiver_registration").is_some() {
                3
            } else {
                2
            },
        "schema version count"
    );
    for (i, source) in migrations.iter().take(versions.len()).enumerate() {
        let row = versions
            .iter()
            .find(|v| v["version"] == i + 1)
            .context("missing migration")?;
        ensure!(
            bytes(&row["sql_digest"])? == Sha256::digest(source).as_slice(),
            "wrong migration bytes"
        );
    }
    if anchored {
        let registration = rows(image, "frame_storage_registration")?;
        let migration = include_bytes!("../../../persistence/migrations/anchored_v1.sql");
        ensure!(
            registration.len() == 1
                && registration[0]["profile"] == "anchored-v1"
                && bytes(&registration[0]["sql_digest"])? == Sha256::digest(migration).as_slice(),
            "anchor registration"
        );
    } else {
        ensure!(
            image.get("frame_storage_registration").is_none(),
            "unexpected anchor registration"
        );
    }
    Ok(())
}

pub fn read(db: &Db, complete: bool) -> Result<()> {
    let mut sql = db.sql()?;
    let mut tx = sql
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()?;
    tx.batch_execute("SET LOCAL TIME ZONE 'UTC'; SET LOCAL bytea_output='hex'")?;
    ensure!(
        tx.query_one("SHOW transaction_read_only", &[])?
            .get::<_, &str>(0)
            == "on",
        "mutable observer"
    );
    let mut image = Map::new();
    let relations = tx.query(
        "SELECT quote_ident(relname),relkind::text FROM pg_class
        WHERE relnamespace='emo_store'::regnamespace AND relkind IN ('r','S') ORDER BY relname",
        &[],
    )?;
    for row in relations {
        let name: &str = row.get(0);
        // pg_dump preserves the logical sequence position. log_cnt is a
        // postmaster WAL optimization and can change on SETVAL or restart.
        let statement = if row.get::<_, &str>(1) == "S" {
            format!(
                "SELECT jsonb_build_array(jsonb_build_object('last_value',last_value,'is_called',is_called))::text FROM emo_store.{name}"
            )
        } else {
            format!(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text COLLATE \"C\"),'[]')::text FROM emo_store.{name} t"
            )
        };
        image.insert(
            name.into(),
            serde_json::from_str(tx.query_one(&statement, &[])?.get(0))?,
        );
    }
    let anchored = db.profile == FrameStorage::AnchoredV1;
    if anchored {
        let row=tx.query_one("SELECT jsonb_agg(to_jsonb(t) ORDER BY agent_id,branch_id,revision)::text FROM core_frames t",&[])?;
        image.insert("core_frames".into(), serde_json::from_str(row.get(0))?);
    }
    tx.commit()?;
    let image = Value::Object(image);
    registrations(&image, anchored)?;
    core(&image, anchored)?;
    if image.get("receiver_registration").is_some() {
        reservations(db, &image, complete)?;
    }
    println!("{}", serde_json::to_string(&image)?);
    Ok(())
}

pub fn snapshot(cluster: &Cluster, db: &Db, complete: bool) -> Result<Vec<u8>> {
    let mut command = Command::new(env::current_exe()?);
    command
        .env_clear()
        .arg("--read")
        .arg(&db.area)
        .arg(&db.name)
        .arg(if complete { "final" } else { "live" });
    let bytes = cluster.exec(&mut command, 0)?;
    let image: Value = serde_json::from_slice(&bytes)?;
    let mut counts = Map::new();
    for (name, items) in image.as_object().context("empty DB snapshot")? {
        counts.insert(
            name.clone(),
            json!(items.as_array().context("bad table")?.len()),
        );
    }
    db.event(
        json!({"snapshot":hex::encode(Sha256::digest(&bytes)),"rows":counts,
        "read_only":true,"complete":complete}),
    )?;
    Ok(bytes)
}

pub fn compare_restore(cluster: &Cluster, db: &Db, dedicated: bool) -> Result<()> {
    let original = snapshot(cluster, db, true)?;
    let copy = cluster.restore(db)?;
    ensure!(
        snapshot(cluster, &copy, true)? == original,
        "restore differs from original"
    );
    if dedicated {
        ensure!(
            matches!(
                copy.store()?.init_with_receiver_reservation(copy.profile),
                Err(persistence::Error::MigrationMismatch)
            ) && copy.supervisor().is_err(),
            "restored authority"
        );
    }
    db.event(json!({"matched_restore":copy.name,"receiver_launch":false}))
}
