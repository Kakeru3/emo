//! Fingerprint the physical store and its readable logical frame projection in one snapshot.
use super::*;
use postgres::Transaction;
use std::io::Read;

#[derive(PartialEq)]
pub(super) struct Snapshot {
    pub physical: BTreeMap<String, String>,
    pub logical: Value,
    pub epochs: BTreeMap<(String, String), i64>,
}
fn bytes(tx: &mut Transaction, query: &str) -> Result<String> {
    let mut bytes = Vec::new();
    tx.copy_out(&format!("COPY ({query}) TO STDOUT BINARY"))?
        .read_to_end(&mut bytes)?;
    Ok(emo_contracts::sha256(&bytes))
}
pub(super) fn snap(db: &mut Client) -> Result<Snapshot> {
    let mut tx = db
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let kinds = tx.query_one("SELECT
      (SELECT relkind::text FROM pg_class WHERE oid=to_regclass('emo_store.core_frames')),
      (SELECT relkind::text FROM pg_class WHERE oid=to_regclass('emo_store.anchor_frames_v1')),
      (SELECT relkind::text FROM pg_class WHERE oid=to_regclass('emo_store.frame_storage_registration'))", &[])?;
    let (core, anchor, registration): (Option<&str>, Option<&str>, Option<&str>) =
        (kinds.get(0), kinds.get(1), kinds.get(2));
    let migrations = tx.query(
        "SELECT version,encode(sql_digest,'hex') FROM emo_store.schema_versions ORDER BY version",
        &[],
    )?;
    let expected = [
        "9ff75c05175a21dc4f03f44f7bff760f97daa35ba81679a5ccfe93da5046228a",
        "4282e6c399f5331a8f9e8b23e2f61979cd6443a0215d19685a2baf02ed6a0993",
    ];
    ensure!(
        migrations.len() == expected.len()
            && migrations
                .iter()
                .zip(expected)
                .enumerate()
                .all(|(i, (r, digest))| r.get::<_, i32>(0) == (i + 1) as i32
                    && r.get::<_, &str>(1) == digest),
        "unexpected base store registration"
    );
    let epochs = tx
        .query(
            "SELECT agent_id,branch_id,writer_epoch FROM emo_store.agent_heads",
            &[],
        )?
        .into_iter()
        .map(|r| ((r.get(0), r.get(1)), r.get(2)))
        .collect();
    let stable_heads = bytes(
        &mut tx,
        "SELECT to_jsonb(h)-'writer_epoch' FROM emo_store.agent_heads h ORDER BY agent_id COLLATE \"C\",branch_id COLLATE \"C\"",
    )?;
    let (profile, delta_count) = match (core, anchor, registration) {
        (Some("r"), None, None) => {
            let generated:bool=tx.query_one("SELECT EXISTS (SELECT FROM pg_attribute a JOIN pg_attrdef d ON (a.attrelid,a.attnum)=(d.adrelid,d.adnum) WHERE a.attrelid='emo_store.core_frames'::regclass AND a.attname='state_digest' AND a.attgenerated='s' AND pg_get_expr(d.adbin,d.adrelid)='sha256(state_bytes)')",&[])?.get(0);
            ensure!(
                generated,
                "raw state digest is not generated from stored bytes"
            );
            ("raw", 0)
        }
        (Some("v"), Some("r"), Some("r")) => {
            let registered_view:bool=tx.query_one("SELECT
              bool_or(d.refclassid='pg_class'::regclass AND d.refobjid='emo_store.anchor_frames_v1'::regclass)
              AND bool_or(d.refclassid='pg_proc'::regclass AND d.refobjid='emo_store.frame_bytes_v1(bytea,integer[],integer[],integer,bytea,bytea,bytea)'::regprocedure)
              FROM pg_rewrite r JOIN pg_depend d ON d.classid='pg_rewrite'::regclass AND d.objid=r.oid
              WHERE r.ev_class='emo_store.core_frames'::regclass AND r.rulename='_RETURN'", &[])?.get(0);
            ensure!(
                registered_view,
                "logical frames do not read the registered anchor table and decoder"
            );
            let reg = tx.query(
                "SELECT profile,encode(sql_digest,'hex') FROM emo_store.frame_storage_registration",
                &[],
            )?;
            ensure!(
                reg.len() == 1
                    && reg[0].get::<_, &str>(0) == "anchored-v1"
                    && reg[0].get::<_, &str>(1)
                        == "55ca61563f2cfbb4b0a25aa0454049d66dfd854f46551fd2510e3ed25feeea41",
                "unexpected anchored migration registration"
            );
            let count=tx.query_one("SELECT count(*) FILTER (WHERE p.anchor_revision IS NOT NULL),
                count(*) FILTER (WHERE p.agent_id IS NULL OR f.agent_id IS NULL OR
                    (p.writer_epoch,p.commit_id,p.raw_size,p.state_digest) IS DISTINCT FROM
                    (f.writer_epoch,f.commit_id,octet_length(f.state_bytes),sha256(f.state_bytes)))
                FROM emo_store.anchor_frames_v1 p FULL JOIN emo_store.core_frames f USING (agent_id,branch_id,revision)", &[])?;
            let deltas: i64 = count.get(0);
            ensure!(
                deltas > 0 && count.get::<_, i64>(1) == 0,
                "anchored physical and logical frames differ or no delta was exercised"
            );
            ("anchored-v1", deltas)
        }
        _ => anyhow::bail!("unrecognized physical and logical frame relation kinds"),
    };
    let counts=tx.query_one("SELECT count(*),count(*) FILTER (WHERE state_bytes IS NULL OR octet_length(state_bytes)=0 OR sha256(state_bytes) IS DISTINCT FROM state_digest) FROM emo_store.core_frames",&[])?;
    let num: i64 = counts.get(0);
    ensure!(
        num > 0 && counts.get::<_, i64>(1) == 0,
        "empty or invalid logical frames"
    );
    let digest = bytes(
        &mut tx,
        "SELECT agent_id,branch_id,revision,writer_epoch,commit_id,state_bytes,state_digest FROM emo_store.core_frames ORDER BY agent_id COLLATE \"C\",branch_id COLLATE \"C\",revision",
    )?;
    let logical = json!({"profile":profile,"frames":num,"delta_frames":delta_count,"logical_copy_sha256":digest,"heads_except_writer_epoch_sha256":stable_heads});
    let mut physical = BTreeMap::new();
    for row in tx.query("SELECT format('%I.%I',schemaname,tablename) FROM pg_tables WHERE schemaname IN ('emo_store','emo_reference_world','emo_annotation','emo_reflection') ORDER BY 1",&[])? {
        let name:String=row.get(0);
        let digest=bytes(&mut tx,&format!("SELECT r.* FROM {name} r ORDER BY to_jsonb(r)::text COLLATE \"C\""))?;
        physical.insert(name,digest);
    }
    let required = [
        "emo_annotation.notes",
        "emo_annotation.principals",
        "emo_annotation.targets",
        "emo_reference_world.receipts",
        "emo_reference_world.registers",
        "emo_reflection.curators",
        "emo_reflection.jobs",
        "emo_reflection.outputs",
        "emo_reflection.principals",
        "emo_store.agent_heads",
        "emo_store.applied_inputs",
        "emo_store.dispatch_admissions",
        "emo_store.dispatch_claims",
        "emo_store.dispatch_receipts",
        "emo_store.input_journal",
        "emo_store.legacy_dispatch_claims",
        "emo_store.outbound_messages",
        "emo_store.quarantined_inputs",
        "emo_store.schema_versions",
    ];
    ensure!(
        required.iter().all(|t| physical.contains_key(*t)),
        "the registered fixture is missing physical source tables"
    );
    tx.commit()?;
    Ok(Snapshot {
        physical,
        logical,
        epochs,
    })
}
