use super::{Episode, Query, Result, lifecycle, require};
use emo_contracts::sha256;
use postgres::{
    Config, IsolationLevel, NoTls, Row, Transaction,
    config::{Host, TargetSessionAttrs},
};
use serde_json::Value;
use std::{env, fmt::Write};

pub(super) struct Entry {
    pub frame: Value,
    pub input: Value,
    pub frame_hash: String,
    pub input_hash: String,
}

fn hex(bytes: &[u8]) -> String {
    sha256(bytes)[7..].to_owned()
}

pub(super) fn local_config(url: &str) -> Result<Config> {
    let mut cfg: Config = url.parse()?;
    require(
        matches!(cfg.get_hosts(), [Host::Unix(path)] if path.is_absolute())
            && cfg.get_hostaddrs().is_empty()
            && matches!(cfg.get_ports(), [port] if *port > 0)
            && cfg
                .get_dbname()
                .and_then(|db| db.strip_prefix("emo_respawn_"))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())),
    )?;
    cfg.options("-c default_transaction_read_only=on")
        .target_session_attrs(TargetSessionAttrs::Any);
    Ok(cfg)
}

pub(super) fn load(query: &Query) -> Result<Episode> {
    let cfg = local_config(&env::var("EMO_RECALL_DATABASE_URL")?)?;
    let mut db = cfg.connect(NoTls)?;
    let mut tx = db
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    tx.query_one(
        "SELECT 1 WHERE current_database()::text = $1 AND inet_server_addr() IS NULL
        AND current_setting('server_version_num')::int / 10000 = 17
        AND current_setting('default_transaction_read_only') = 'on'
        AND current_setting('transaction_read_only') = 'on'
        AND current_setting('transaction_isolation') = 'repeatable read'",
        &[&cfg.get_dbname()],
    )?;
    let rows = read_history(&mut tx, query)?;
    let entries = resolve(
        &rows,
        &env::var("EMO_RECALL_FRAMES_SHA")?,
        &env::var("EMO_RECALL_INPUTS_SHA")?,
    )?;
    let actions = tx.query(
        "SELECT revision, message_id, payload, encode(digest,'hex'), claimed_epoch, ticket, closed_by,
            confirmed_epoch, evidence, state_bytes FROM emo_store.outbound_messages
         JOIN emo_store.core_frames USING (agent_id,branch_id,revision)
         JOIN emo_store.dispatch_claims USING (agent_id,branch_id,message_id)
         JOIN emo_store.dispatch_admissions USING (agent_id,branch_id,message_id)
         LEFT JOIN emo_store.dispatch_receipts USING (agent_id,branch_id,message_id)
         WHERE agent_id=$1 AND branch_id=$2 ORDER BY revision", &[&query.agent,&query.branch])?;
    let episode = lifecycle::verify(&entries, query)?;
    lifecycle::actions(&entries, &actions)?;
    tx.commit()?;
    Ok(episode)
}

fn read_history(tx: &mut Transaction<'_>, query: &Query) -> Result<Vec<Row>> {
    let scope: &[&(dyn postgres::types::ToSql + Sync)] = &[&query.agent, &query.branch];
    // Check cardinalities independently so a join cannot hide extra, unapplied or unclaimed rows.
    tx.query_one("SELECT 1 FROM emo_store.agent_heads
        WHERE agent_id=$1 AND branch_id=$2 AND state_revision=12 AND latest_frame=12 AND writer_epoch=2
        AND (SELECT count(*) FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2)=12
        AND (SELECT count(*) FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2)=12
        AND (SELECT count(*) FROM emo_store.applied_inputs WHERE agent_id=$1 AND branch_id=$2)=12
        AND (SELECT count(*) FROM emo_store.quarantined_inputs WHERE agent_id=$1 AND branch_id=$2)=0
        AND (SELECT count(*) FROM emo_store.outbound_messages WHERE agent_id=$1 AND branch_id=$2)=3
        AND (SELECT count(*) FROM emo_store.dispatch_claims WHERE agent_id=$1 AND branch_id=$2)=3
        AND (SELECT count(*) FROM emo_store.dispatch_admissions WHERE agent_id=$1 AND branch_id=$2)=3
        AND (SELECT count(*) FROM emo_store.dispatch_receipts WHERE agent_id=$1 AND branch_id=$2)=2
        AND (SELECT count(*) FROM emo_store.legacy_dispatch_claims WHERE agent_id=$1 AND branch_id=$2)=0", scope)?;
    Ok(tx.query(
        "SELECT revision, commit_id, state_bytes, encode(state_digest,'hex'),
            record_id, payload, encode(digest,'hex')
        FROM emo_store.core_frames
        JOIN emo_store.applied_inputs USING (agent_id,branch_id,revision)
        JOIN emo_store.input_journal USING (agent_id,branch_id,record_id)
        WHERE agent_id=$1 AND branch_id=$2 AND position=0 AND source_seq=revision
            AND world_id='private.fixture' AND world_epoch=1 AND world_boot_id=$2
            AND source_id='local.client' AND source_boot_id=$2
            AND writer_epoch=CASE WHEN revision<=9 THEN 1 ELSE 2 END
        ORDER BY ingest_seq",
        scope,
    )?)
}

// R2 lists are LF terminated, pipe delimited and sorted numerically.
// Check byte identities before interpreting either private v1 object.
fn resolve(rows: &[Row], frame_pin: &str, input_pin: &str) -> Result<Vec<Entry>> {
    require(rows.len() == 12)?;
    let mut frames = String::new();
    let mut inputs = String::new();
    let mut pairs = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let rev = i + 1;
        let frame: &[u8] = row.try_get(2)?;
        let input: &[u8] = row.try_get(5)?;
        let fh = hex(frame);
        let ih = hex(input);
        require(
            row.try_get::<_, i64>(0)? == rev as i64
                && row.try_get::<_, &str>(1)? == format!("frame.{rev}")
                && row.try_get::<_, &str>(3)? == fh
                && row.try_get::<_, &str>(4)? == format!("obs.{rev}")
                && row.try_get::<_, &str>(6)? == ih,
        )?;
        writeln!(frames, "{rev}|{fh}|frame.{rev}")?;
        writeln!(inputs, "obs.{rev}|{ih}")?;
        pairs.push((frame, input, fh, ih));
    }
    require(hex(frames.as_bytes()) == frame_pin && hex(inputs.as_bytes()) == input_pin)?;
    pairs
        .into_iter()
        .map(|(frame, input, frame_hash, input_hash)| {
            Ok(Entry {
                frame: serde_json::from_slice(frame)?,
                input: serde_json::from_slice(input)?,
                frame_hash,
                input_hash,
            })
        })
        .collect()
}
