//! Independent read-only checks over SQL facts, delivery traces and the original prefix.
//! No candidate preparation, writer acquisition or ledger transitions during recovery.
use super::*;
use archive::Body;
use value_formation::{
    UNIFORM_WEIGHTS,
    ledger::{Attribution, AxisDecision, Provenance, Revision, Status},
};

const TABLES: [(&str, &str); 9] = [
    ("agent_heads", "agent_id"),
    ("input_journal", "ingest_seq"),
    ("applied_inputs", "revision,position"),
    ("core_frames", "revision"),
    ("outbound_messages", "revision,message_id"),
    ("dispatch_claims", "message_id"),
    ("dispatch_admissions", "ticket"),
    ("dispatch_receipts", "message_id"),
    ("quarantined_inputs", "quarantine_id"),
];
pub fn sql(client: &mut Client, s: Scope) -> Result<Value> {
    let mut dump = json!({"queries": {}});
    for (table, order) in TABLES {
        let query = format!(
            "SELECT row_to_json(t)::text FROM emo_store.{table} t WHERE agent_id=$1 AND branch_id=$2 ORDER BY {order}"
        );
        let rows = client
            .query(&query, &[&s.agent_id, &s.branch_id])?
            .iter()
            .map(|r| serde_json::from_str::<Value>(r.get(0)))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        dump["queries"][table] = Value::String(query);
        dump[table] = Value::Array(rows);
    }
    Ok(dump)
}

fn counts(dump: &Value, scope: Scope, expected: [usize; 9]) -> Result<()> {
    for ((name, _), count) in TABLES.into_iter().zip(expected) {
        let rows = dump[name].as_array().ok_or("SQL rows")?;
        check(
            rows.len() == count
                && rows
                    .iter()
                    .all(|r| r["agent_id"] == scope.agent_id && r["branch_id"] == scope.branch_id),
            name,
        )?;
    }
    let head = &dump["agent_heads"][0];
    check(
        head["writer_epoch"] == 1
            && head["latest_frame"] == expected[3]
            && head["state_revision"] == expected[3],
        "wrong head",
    )
}

fn bytea(bytes: &[u8]) -> String {
    format!("\\x{}", hex::encode(bytes))
}
fn payload(row: &Value, bytes: &[u8]) -> Result<()> {
    check(
        row["payload"] == bytea(bytes) && row["digest"] == bytea(&digest(bytes)),
        "SQL payload/digest",
    )
}
fn source(row: &Value, e: &Event, id: &str) -> Result<()> {
    check(
        row["record_id"] == id
            && row["world_id"] == "c03.replay"
            && row["world_epoch"] == 1
            && row["world_boot_id"] == "historical.v1"
            && row["source_id"] == "own.log"
            && row["source_boot_id"] == e.body.session()
            && row["source_seq"] == e.line,
        "SQL source tuple",
    )
}

fn controls(dump: &Value, e: &Event, out: &Path) -> Result<()> {
    let evidence = load(out, "controls.json")?;
    check(
        dump == &evidence["before"]
            && dump == &evidence["after"]
            && evidence["attempt"]["sqlstate"] == "23505"
            && evidence["attempt"]["constraint"] == "applied_inputs_pkey",
        "control drift",
    )?;
    counts(dump, CONTROL, [1, 1, 1, 1, 0, 0, 0, 0, 2])?;
    source(&dump["input_journal"][0], e, &e.id)?;
    payload(&dump["input_journal"][0], &e.raw)?;
    let f = &dump["core_frames"][0];
    check(
        f["commit_id"] == "baseline"
            && f["revision"] == 1
            && f["state_bytes"] == bytea(b"baseline")
            && dump["applied_inputs"][0]["record_id"] == e.id
            && dump["applied_inputs"][0]["revision"] == 1,
        "baseline changed",
    )?;
    for (i, (id, bytes)) in [(e.id.as_str(), b"different".as_slice()), ("alias", &e.raw)]
        .into_iter()
        .enumerate()
    {
        let row = &dump["quarantined_inputs"][i];
        source(row, e, id)?;
        payload(row, bytes)?;
        check(
            evidence["quarantined"][i]
                == json!({"quarantine_id":row["quarantine_id"],"record_id":id,"sha256":sha(bytes)}),
            "quarantine evidence",
        )?;
    }
    Ok(())
}

// Check every reference directly from the sealed prefix, including unresolved gaps.
// Never run Snapshot::prepare to generate the expected state.
pub fn inspect(snapshot: &state::Snapshot, prefix: &[Event]) -> Result<()> {
    let ledger = snapshot.core.ledger();
    let value = ledger.state();
    let revision = prefix.len() as u64;
    check(
        snapshot.profile == "private.c03.replay.v1"
            && snapshot.core.revision() == revision
            && ledger.scope().instance == LIFE.agent_id
            && ledger.scope().branch == LIFE.branch_id
            && value.last_commit_sim_ms == revision * 100,
        "revision or scope",
    )?;
    check(
        value.axis_evidence_counts == [0; 8]
            && value.history_salience == [0.; 8]
            && value.total_unique_credited_outcomes == 0
            && value.confirmed_outcome_count_since_update == 0
            && value.learned_weights == UNIFORM_WEIGHTS
            && value.weight_update_count == 0
            && value.last_update_sim_ms == 0
            && ledger.weight_journal().is_empty(),
        "unearned evidence or weight update",
    )?;
    let core = serde_json::to_value(&snapshot.core)?;
    check(
        core["records"] == json!({})
            && core["rules"] == json!([])
            && ["credited", "aliases", "measurement_owner"]
                .iter()
                .all(|k| core["ledger"][k] == json!({})),
        "unexpected significance or measurement owner",
    )?;
    let mut observations = 0;
    let mut proposals = 0;
    let mut last = None;
    for (i, e) in prefix.iter().enumerate() {
        match &e.body {
            Body::Observation(o) => {
                let m = snapshot.memory.get(observations).ok_or("missing memory")?;
                check(
                    m.event_id == e.id
                        && m.value_sha256 == sha(&e.raw)
                        && m.session == o.source_session
                        && m.inventory_revision == o.inventory.revision
                        && m.apples == o.apples()
                        && m.pickup_packet == o.pickup(),
                    "wrong memory or provenance",
                )?;
                observations += 1;
                last = Some(&o.inventory);
            }
            Body::Proposal(p) => {
                let gap = snapshot.gaps.get(proposals).ok_or("missing gap")?;
                let next = prefix.get(i + 1);
                check(
                    gap.proposal_id == e.id
                        && gap.proposal_sha256 == sha(&e.raw)
                        && gap.verb == p.verb
                        && gap.before == prefix[i - 1].id
                        && gap.resynchronized_by.as_ref() == next.map(|v| &v.id),
                    "wrong gap links",
                )?;
                let entry = ledger
                    .record_journal()
                    .get(proposals)
                    .ok_or("missing outcome")?;
                let r = &entry.record;
                let now = (i as u64 + 1) * 100;
                check(
                    &r.scope == ledger.scope()
                        && r.record_id == format!("unknown.{}", e.id)
                        && r.outcome_id == format!("outcome.{}", e.id)
                        && r.event_ids.iter().eq([&e.id])
                        && r.milestone_id.is_none()
                        && entry.received_sim_ms == now
                        && r.measured_at_sim_ms == now
                        && r.status == Status::Unknown
                        && r.provenance == Provenance::Recalled
                        && r.evidence_provenance.is_none()
                        && r.revision == Revision::Original
                        && matches!(&r.attribution,Attribution::Excluded{reason} if reason=="missing own post-action observation")
                        && !r.new_evidence_credit
                        && r.measurements.iter().all(Option::is_none)
                        && r.eligible == [false; 8]
                        && !entry.counted_outcome
                        && entry.canonical.is_none()
                        && entry.decisions.iter().all(|d| *d == AxisDecision::Missing)
                        && core["ledger"]["record_index"][&r.record_id] == proposals,
                    "unknown was lost or credited",
                )?;
                proposals += 1;
            }
        }
    }
    check(
        snapshot.memory.len() == observations
            && snapshot.last_known.as_ref() == last
            && snapshot.gaps.len() == proposals
            && snapshot.awaiting_absolute
                == matches!(prefix.last().map(|e| &e.body), Some(Body::Proposal(_)))
            && ledger.record_journal().len() == proposals
            && core["ledger"]["record_index"]
                .as_object()
                .is_some_and(|m| m.len() == proposals),
        "extra records or incorrect inventory",
    )
}

fn check_acks(trace: &Value, row: &Value, n: usize, e: &Event) -> Result<usize> {
    let acks = trace["acks"].as_array().ok_or("missing ACKs")?;
    check(
        acks.len() == n && trace["event_id"] == e.id && trace["revision"] == e.rev,
        "wrong delivery count or order",
    )?;
    for (i, a) in acks.iter().enumerate() {
        let after = n > 1 && i == n - 1;
        check(
            a["after_commit"] == after
                && a["pending"] == usize::from(!after)
                && a["duplicate"] == (i != 0)
                && a["sequence"] == row["ingest_seq"],
            "ACK chronology",
        )?;
    }
    Ok(acks.iter().filter(|a| a["duplicate"] == true).count())
}

fn action(dump: &Value, trace: &Value, e: &Event, i: usize) -> Result<()> {
    let message = &dump["outbound_messages"][i];
    let claim = &dump["dispatch_claims"][i];
    let id = format!("archive.{}", e.id);
    let expected = format!("private.c03.archive-ref.v1/{}/{}", e.id, sha(&e.raw));
    payload(message, expected.as_bytes())?;
    check(
        message["revision"] == e.rev
            && message["message_id"] == id
            && claim["message_id"] == id
            && claim["claimed_epoch"] == 1
            && trace["claim"]
                == json!({"message_id":id,"payload_sha256":sha(expected.as_bytes()),"second":"AlreadyClaimed"}),
        "missing or repeated claim",
    )
}

pub fn arm(
    url: &str,
    n: usize,
    events: &[Event],
    out: &Path,
) -> Result<(Vec<persistence::Frame>, Value)> {
    let mut client = Client::connect(url, NoTls)?;
    check(
        client
            .query_one("SHOW transaction_read_only", &[])?
            .get::<_, &str>(0)
            == "on",
        "cold reader must be read-only",
    )?;
    let heads: i64 = client
        .query_one("SELECT count(*) FROM emo_store.agent_heads", &[])?
        .get(0);
    check(heads == if n == 1 { 2 } else { 1 }, "unexpected scope")?;
    if n == 1 {
        controls(&sql(&mut client, CONTROL)?, &events[0], out)?;
    }
    let dump = sql(&mut client, LIFE)?;
    save(out, &format!("sql-{n}.json"), &dump)?;
    counts(&dump, LIFE, [1, 7, 7, 7, 2, 2, 0, 0, 0])?;
    let trace = load(out, &format!("delivery-{n}.json"))?;
    check(
        trace.as_array().is_some_and(|v| v.len() == 7),
        "incomplete delivery log",
    )?;
    let mut db = Store::connect(url)?;
    let mut result = vec![];
    let mut actions = 0;
    let mut calls = 0;
    let mut duplicates = 0;
    for (i, e) in events.iter().enumerate() {
        let journal = &dump["input_journal"][i];
        source(journal, e, &e.id)?;
        payload(journal, &e.raw)?;
        duplicates += check_acks(&trace[i], journal, n, e)?;
        calls += trace[i]["acks"].as_array().ok_or("missing ACKs")?.len();
        let f = db.frame(LIFE, Some(e.rev))?.ok_or("missing revision")?;
        let frame = &dump["core_frames"][i];
        let applied = &dump["applied_inputs"][i];
        check(
            f.revision == e.rev
                && f.writer_epoch == 1
                && f.commit_id == format!("apply.{}", e.id)
                && frame["revision"] == e.rev
                && frame["writer_epoch"] == 1
                && frame["commit_id"] == f.commit_id
                && frame["state_bytes"] == bytea(&f.state)
                && frame["state_digest"] == bytea(&f.digest)
                && trace[i]["state_sha256"] == sha(&f.state)
                && trace[i]["commit_id"] == f.commit_id
                && applied["revision"] == e.rev
                && applied["position"] == 0
                && applied["record_id"] == e.id
                && f.inputs == [e.id.clone()]
                && db.input(LIFE, &e.id)?.as_deref() == Some(&e.raw),
            "SQL vs Store vs warm evidence",
        )?;
        let state: state::Snapshot = serde_json::from_slice(&f.state)?;
        inspect(&state, &events[..=i])?;
        check(
            serde_json::to_vec(&state)? == f.state,
            "noncanonical snapshot",
        )?;
        if n == 1 {
            fs::File::create_new(out.join(format!("state-{}.json", e.rev)))?.write_all(&f.state)?;
        }
        if matches!(e.body, Body::Proposal(_)) {
            action(&dump, &trace[i], e, actions)?;
            check(
                f.message_ids == [format!("archive.{}", e.id)],
                "wrong message link",
            )?;
            actions += 1;
        } else {
            check(
                f.message_ids.is_empty() && trace[i]["claim"].is_null(),
                "unexpected claim",
            )?;
        }
        result.push(f);
    }
    let outbox = db.outbox(LIFE, None)?;
    let pending = db.pending_inputs(LIFE)?;
    check(
        actions == 2
            && outbox.len() == 2
            && outbox.iter().zip([4, 6]).all(|(o, rev)| {
                o.revision == rev
                    && o.committed_epoch == 1
                    && o.evidence.is_none()
                    && o.delivery == persistence::Delivery::Unknown
            })
            && pending.is_empty()
            && db.frame(LIFE, None)?.as_ref() == result.last()
            && duplicates == 7 * (n - 1),
        "cold ledger mismatch",
    )?;
    let last: state::Snapshot =
        serde_json::from_slice(&result.last().ok_or("no committed frame")?.state)?;
    let ledger = last.core.ledger();
    let lengths: std::collections::BTreeMap<_, _> = TABLES
        .iter()
        .map(|(name, _)| (*name, dump[*name].as_array().map(Vec::len)))
        .collect();
    let summary = json!({
        "copies":n,"ingests":calls,"duplicates":duplicates,"sql_rows":lengths,
        "pending":pending.len(),"memory":last.memory.len(),"gaps":last.gaps.len(),
        "unknown":ledger.record_journal().iter().filter(|r|r.record.status==Status::Unknown).count(),
        "credited_outcomes":ledger.state().total_unique_credited_outcomes,
        "axis_evidence_counts":ledger.state().axis_evidence_counts,
        "weight_updates":ledger.weight_journal().len(),
        "significance_records":serde_json::to_value(&last.core)?["records"].as_object().map(|m|m.len()),
        "claims_checked":actions,"state_sha256":result.iter().map(|f|sha(&f.state)).collect::<Vec<_>>()
    });
    println!(
        "cold copies={n} ingests={calls} duplicates={duplicates} revisions={} claims={actions} pid={}",
        result.len(),
        std::process::id()
    );
    Ok((result, summary))
}
