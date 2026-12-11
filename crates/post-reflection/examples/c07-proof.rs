//! Validate C07 evidence offline and take consistent binary snapshots of an
//! isolated reference database. No journal record is created by this verifier.
use postgres::{Client, IsolationLevel, NoTls};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, BufRead},
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn dump(path: &Path) -> Result<Value> {
    fs::create_dir(path)?;
    let mut db = Client::connect(&env::var("EMO_DATABASE_URL")?, NoTls)?;
    let mut tx = db
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()?;
    let mut rows = vec![];
    // All permanent tables in the two actor schemas; column types are preserved by binary COPY.
    for r in tx.query(
        "SELECT n.nspname,c.relname,quote_ident(n.nspname)||'.'||quote_ident(c.relname),
       (SELECT string_agg(quote_ident(a.attname),',' ORDER BY k.ord)
         FROM pg_index i CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY k(att,ord)
         JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=k.att
         WHERE i.indrelid=c.oid AND i.indisprimary)
       FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
       WHERE n.nspname IN ('emo_store','emo_reference_world') AND c.relkind='r' ORDER BY 1,2",
        &[],
    )? {
        let name = format!("{}.{}", r.get::<_, String>(0), r.get::<_, String>(1));
        let table: String = r.get(2);
        let primary: Option<String> = r.get(3);
        let order = primary.ok_or("source table without deterministic primary key")?;
        let count: i64 = tx
            .query_one(&format!("SELECT count(*) FROM {table}"), &[])?
            .get(0);
        let mut file = fs::File::create_new(path.join(&name))?;
        let copied = io::copy(
            &mut tx.copy_out(&format!(
                "COPY (SELECT * FROM {table} ORDER BY {order}) TO STDOUT BINARY"
            ))?,
            &mut file,
        )?;
        rows.push(json!({"relation":name,"rows":count,"bytes":copied}));
    }
    tx.commit()?;
    Ok(json!(rows))
}
fn original(tx: &mut postgres::Transaction<'_>, v: &Value) -> Result<()> {
    let e = &v["original_observed"];
    let actor = e["agent"].as_str().ok_or("missing actor")?;
    let branch = e["branch"].as_str().ok_or("missing life branch")?;
    let rev = e["source_revision"].as_i64().ok_or("missing revision")?;
    let event = e["event_id"].as_str().ok_or("missing event ID")?;
    let message = e["outbound_message_id"]
        .as_str()
        .ok_or("missing message ID")?;
    let dest = e["workspace_branch"]
        .as_str()
        .ok_or("missing workspace branch")?;
    let later = e["review_revision"]
        .as_i64()
        .ok_or("missing later revision")?;
    let row = tx.query_one(
        "SELECT i.payload, o.payload, r.evidence, src.state_bytes, sel.state_bytes, ws.state_bytes, anchor.state_bytes
         FROM emo_store.input_journal i JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id)
         JOIN emo_store.core_frames src ON (src.agent_id,src.branch_id,src.revision)=(a.agent_id,a.branch_id,a.revision)
         JOIN emo_store.core_frames sel ON (sel.agent_id,sel.branch_id,sel.revision)=(i.agent_id,i.branch_id,$3::bigint-1)
         JOIN emo_store.core_frames ws ON (ws.agent_id,ws.branch_id,ws.revision)=(i.agent_id,$6,a.revision)
         JOIN emo_store.core_frames anchor ON (anchor.agent_id,anchor.branch_id,anchor.revision)=(i.agent_id,i.branch_id,$7)
         JOIN emo_store.outbound_messages o ON (o.agent_id,o.branch_id,o.revision,o.message_id)=(sel.agent_id,sel.branch_id,sel.revision,$5)
         JOIN emo_store.dispatch_receipts r ON (r.agent_id,r.branch_id,r.message_id)=(o.agent_id,o.branch_id,o.message_id)
         WHERE (i.agent_id,i.branch_id,src.revision,i.record_id)=($1,$2,$3,$4)",
        &[&actor,&branch,&rev,&event,&message,&dest,&later])?;
    for (column, key) in [
        "event_sha256",
        "intent_sha256",
        "receipt_sha256",
        "source_frame_sha256",
        "selection_frame_sha256",
        "workspace_frame_sha256",
        "review_frame_sha256",
    ]
    .iter()
    .enumerate()
    {
        let bytes: &[u8] = row.get(column);
        if emo_contracts::sha256(bytes)
            != format!(
                "sha256:{}",
                e[*key].as_str().ok_or("missing original digest")?
            )
        {
            return Err(format!("independent original digest mismatch: {key} at {rev}").into());
        }
    }
    let receipt: Value = serde_json::from_slice(row.get(0))?;
    let intent: Value = serde_json::from_slice(row.get(1))?;
    let src: Value = serde_json::from_slice(row.get(3))?;
    let anchor: Value = serde_json::from_slice(row.get(6))?;
    if receipt["intent"] != intent
        || intent["selected"] != e["action"]
        || receipt["after"] != e["after"]
        || intent["observation"] != e["before"]
        || rev >= later
        || src["sim_ms"] != e["original_sim_ms"]
        || anchor["sim_ms"] != e["review_sim_ms"]
        || src["state_summary"]["value_state"]["total_unique_credited_outcomes"]
            != e["source_credits_at_revision"]
    {
        return Err("independent original projection differs".into());
    }
    let hypothesis = &v["later_interpretation"]["interpretations"][0];
    let text = hypothesis["interpretation"]
        .as_str()
        .ok_or("missing interpretation")?;
    let delta = receipt["after"]["energy"]
        .as_i64()
        .ok_or("missing measured result")?
        - intent["observation"]["energy"]
            .as_i64()
            .ok_or("missing measured origin")?;
    let action = intent["selected"]
        .as_str()
        .ok_or("missing selected action")?;
    if !text.contains(&format!("「{action}」"))
        || !text.contains(&format!("{delta:+}"))
        || hypothesis["target_event_ids"] != json!([event])
        || hypothesis["alternative_interpretations"]
            .as_array()
            .is_none_or(Vec::is_empty)
        || v["later_interpretation"]["questions_for_future_observation"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        return Err("language report differs from original receipt or lacks alternatives".into());
    }
    Ok(())
}

fn cold(path: &Path, mut source: Option<&mut postgres::Transaction<'_>>) -> Result<Value> {
    let mut events = BTreeSet::new();
    let mut jobs = BTreeSet::new();
    let mut views = BTreeSet::new();
    let mut notes = vec![];
    let mut actions = BTreeSet::new();
    for line in io::BufReader::new(fs::File::open(path)?).lines() {
        let v: Value = serde_json::from_str(&line?)?;
        match v["kind"].as_str() {
            Some("reflection_history") => {
                if let Some(tx) = source.as_deref_mut() {
                    original(tx, &v)?;
                }
                let e = &v["original_observed"];
                let r = &v["later_interpretation"];
                let view = &v["bounded_view"];
                if !events.insert(e["event_id"].as_str().ok_or("missing event")?.to_owned())
                    || !jobs.insert(
                        v["output_sha256"]
                            .as_str()
                            .ok_or("missing output")?
                            .to_owned(),
                    )
                    || !views.insert(
                        view["verbal_report_view_id"]
                            .as_str()
                            .ok_or("missing bounded view")?
                            .to_owned(),
                    )
                    || e["event_sha256"] != e["receipt_sha256"]
                    || e["source_revision"] != view["source_state"]["state_revision"]
                    || r["created_sim_time_ms"] != e["review_sim_ms"]
                    || r["based_on"] != view["source_state"]
                    || r["provenance"]["source_event_ids"] != json!([e["event_id"]])
                    || r["interpretations"][0]["epistemic_status"] != "hypothesis"
                    || r["direct_state_write_authority"] != false
                    || r["new_observed_facts_count"] != 0
                    || r["new_external_evidence_credit"] != false
                    || r["overwrite_existing_records"] != false
                {
                    return Err("reflection does not bind an independent measured result".into());
                }
                actions.insert(e["action"].as_str().ok_or("missing action")?.to_owned());
            }
            Some("researcher_annotation") => {
                notes.push(v["annotation"].clone());
            }
            _ => return Err("unknown record".into()),
        }
    }
    if events.len() != 100
        || actions.len() != 2
        || notes.len() != 2
        || !notes[0]["supersedes"].is_null()
        || notes[1]["supersedes"] != notes[0]["record_id"]
        || notes[1]["evidence_refs"] != notes[0]["evidence_refs"]
        || notes
            .iter()
            .any(|v| v["used_as_training_target_by_default"] != false)
    {
        return Err("C07 count, actual action diversity or annotation correction missing".into());
    }
    Ok(
        json!({"distinct_settled_actions":events.len(),"actions":actions,"distinct_verified_views":views.len(),"distinct_outputs":jobs.len(),"notes":notes.len(),"supersedes":notes[1]["supersedes"],"new_reflection_credit":0,"raw_source_verified":source.is_some()}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [cmd, path] = args.as_slice() else {
        return Err(
            "usage: c07-proof snapshot NEW_DIR | cold HISTORY_JSONL | verify-sources HISTORY_JSONL"
                .into(),
        );
    };
    let v = match cmd.as_str() {
        "snapshot" => dump(Path::new(path))?,
        "cold" => cold(Path::new(path), None)?,
        "verify-sources" => {
            let mut db = Client::connect(&env::var("EMO_DATABASE_URL")?, NoTls)?;
            let mut tx = db
                .build_transaction()
                .read_only(true)
                .isolation_level(IsolationLevel::RepeatableRead)
                .start()?;
            let result = cold(Path::new(path), Some(&mut tx))?;
            tx.commit()?;
            result
        }
        _ => return Err("unknown command".into()),
    };
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
