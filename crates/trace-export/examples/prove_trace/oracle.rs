use crate::cluster::run;
use anyhow::{Context, Result, ensure};
use postgres::Client;
use serde_json::{Value, json};
use std::{path::Path, process::Command};
pub fn compare(
    db: &mut Client,
    duck: &Path,
    out: &Path,
    branch: &str,
    first: i64,
    last: i64,
) -> Result<Value> {
    let glob = out
        .join("part-*.parquet")
        .to_string_lossy()
        .replace('\'', "''");
    let q = format!(
        "SELECT agent_id,branch_id,revision,writer_epoch,commit_id,lower(hex(state_bytes)) AS state,lower(hex(state_sha256)) AS state_sha,applied_refs_json,outbound_refs_json,reference_format,reference_sim_ms,reference_energy_units,reference_observation_seq,lower(hex(reference_core_bytes)) AS core,lower(hex(reference_core_sha256)) AS core_sha FROM read_parquet('{glob}') ORDER BY revision"
    );
    let t = std::time::Instant::now();
    let res = run(Command::new(duck).args(["-json", "-c", &q]))?;
    let read_us = t.elapsed().as_micros();
    let actual: Vec<Value> = serde_json::from_slice(&res.stdout)?;
    let rows=db.query("SELECT revision,writer_epoch,commit_id,state_bytes,state_digest FROM emo_store.core_frames WHERE agent_id='proof' AND branch_id=$1 AND revision BETWEEN $2 AND $3 ORDER BY revision",&[&branch,&first,&last])?;
    ensure!(
        rows.len() == actual.len() && rows.len() as i64 == last - first + 1,
        "independent coverage mismatch"
    );
    let mut state_bytes = 0;
    let mut inputs = 0;
    let mut outputs = 0;
    let mut timed = 0;
    for (row, r) in rows.iter().zip(actual) {
        let revision: i64 = row.get(0);
        let bytes: Vec<u8> = row.get(3);
        ensure!(
            r["agent_id"] == "proof"
                && r["branch_id"] == branch
                && r["revision"] == revision
                && r["writer_epoch"] == row.get::<_, i64>(1)
                && r["commit_id"] == row.get::<_, String>(2)
                && r["state"] == hex::encode(&bytes)
                && r["state_sha"] == hex::encode(row.get::<_, Vec<u8>>(4))
                && r["state_sha"] == trace_export::sha(&bytes),
            "source frame {revision} mismatch"
        );
        state_bytes += bytes.len();
        if branch == "history" {
            let v: Value = serde_json::from_slice(&bytes)?;
            ensure!(
                r["reference_format"] == v["format"]
                    && r["reference_sim_ms"] == v["sim_ms"]
                    && r["reference_energy_units"] == v["observation"]["energy"]
                    && r["reference_observation_seq"] == v["observation"]["sequence"]
                    && r["core"] == v["core_postcard_hex"]
                    && r["core_sha"] == v["core_sha256"],
                "reference projection mismatch at {revision}"
            );
            timed += 1;
        } else {
            for key in [
                "reference_format",
                "reference_sim_ms",
                "reference_energy_units",
                "reference_observation_seq",
                "core",
                "core_sha",
            ] {
                ensure!(r[key].is_null(), "unexpected value in opaque frame");
            }
        }
        let applied: Vec<Value> = serde_json::from_str(
            r["applied_refs_json"]
                .as_str()
                .context("expected applies")?,
        )?;
        let db_inputs=db.query("SELECT a.position,i.record_id,i.world_id,i.world_epoch,i.world_boot_id,i.source_id,i.source_boot_id,i.source_seq,i.ingest_seq,(extract(epoch FROM received_at)*1000000)::bigint,payload FROM emo_store.input_journal i JOIN emo_store.applied_inputs a USING(agent_id,branch_id,record_id) WHERE a.agent_id='proof' AND a.branch_id=$1 AND a.revision=$2 ORDER BY a.position",&[&branch,&revision])?;
        ensure!(db_inputs.len() == applied.len(), "input count mismatch");
        for (src, view) in db_inputs.iter().zip(applied) {
            let payload: Vec<u8> = src.get(10);
            let expected = json!({"position":src.get::<_,i32>(0),"record_id":src.get::<_,String>(1),"world_id":src.get::<_,String>(2),"world_epoch":src.get::<_,i64>(3),"world_boot_id":src.get::<_,String>(4),"source_id":src.get::<_,String>(5),"source_boot_id":src.get::<_,String>(6),"source_seq":src.get::<_,i64>(7),"ingest_seq":src.get::<_,i64>(8),"received_unix_us":src.get::<_,i64>(9),"payload_length":payload.len(),"sha256":trace_export::sha(&payload)});
            ensure!(view == expected, "input reference mismatch");
            inputs += 1;
        }
        let emitted: Vec<Value> = serde_json::from_str(
            r["outbound_refs_json"]
                .as_str()
                .context("expected outbox")?,
        )?;
        let db_out=db.query("SELECT message_id,payload FROM emo_store.outbound_messages WHERE agent_id='proof' AND branch_id=$1 AND revision=$2 ORDER BY message_id COLLATE \"C\"",&[&branch,&revision])?;
        ensure!(db_out.len() == emitted.len(), "output count mismatch");
        for (src, view) in db_out.iter().zip(emitted) {
            let payload: Vec<u8> = src.get(1);
            ensure!(
                view == json!({"message_id":src.get::<_,String>(0),"payload_length":payload.len(),"sha256":trace_export::sha(&payload)}),
                "output reference mismatch"
            );
            outputs += 1;
        }
    }
    Ok(
        json!({"source_rows":rows.len(),"timed_rows":timed,"exact_state_bytes":state_bytes,"inputs":inputs,"outbounds":outputs,"independent_duckdb_read_us":read_us}),
    )
}
