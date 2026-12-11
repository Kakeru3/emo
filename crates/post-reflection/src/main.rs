//! C07 reference coordinator, bounded producer and scoped historical reader.
mod prepare;
mod producer;
use emo_contracts::{Contracts, sha256};
use persistence::Scope;
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Write},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const ANNOTATION: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/Annotation";

fn scoped_session(db: &mut Client, writer: bool) -> Result<()> {
    if !db
        .query_one(include_str!("../sql/check_session.sql"), &[&writer])?
        .get::<_, bool>(0)
    {
        return Err("login privileges exceed scoped reference role".into());
    }
    Ok(())
}
fn produce(url: &str) -> Result<Value> {
    let c = Contracts::new()?;
    let mut db = Client::connect(url, NoTls)?;
    scoped_session(&mut db, true)?;
    let mut added = 0;
    let mut checked = 0;
    for row in db.query(
        "SELECT job,run_id,review_ms,view_bytes FROM emo_reflection.work ORDER BY job",
        &[],
    )? {
        let k: &str = row.get(0);
        let bytes = producer::emit(&c, row.get(3), row.get(1), row.get(2), k)?;
        let one: bool = db
            .query_one("SELECT emo_reflection.append($1,$2)", &[&k, &bytes])?
            .get(0);
        added += u64::from(one);
        checked += 1;
    }
    Ok(json!({"producer":producer::MODEL,"checked":checked,"new_reflections":added}))
}
fn history(url: &str) -> Result<()> {
    let c = Contracts::new()?;
    let mut db = Client::connect(url, NoTls)?;
    scoped_session(&mut db, false)?;
    let mut tx = db
        .build_transaction()
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    let records = tx.query(
        "SELECT job,run_id,review_ms,evidence,view_bytes,output_bytes,produced_by::text,recorded_at
         FROM emo_reflection.history ORDER BY revision,review_revision,job",
        &[],
    )?;
    for row in records {
        let job: &str = row.get(0);
        let evidence_bytes: &[u8] = row.get(3);
        let view: &[u8] = row.get(4);
        let output: &[u8] = row.get(5);
        if sha256(evidence_bytes) != format!("sha256:{job}")
            || producer::emit(&c, view, row.get(1), row.get(2), job)? != output
        {
            return Err("cold source or interpretation mismatch".into());
        }
        let evidence: Value = serde_json::from_slice(evidence_bytes)?;
        if evidence["original_view_sha256"] != sha256(view) {
            return Err("view digest differs from observation".into());
        }
        let value = json!({"kind":"reflection_history","original_observed":evidence,
            "bounded_view":c.validate_verbal_report_view(view)?,"later_interpretation":c.validate_record(producer::SCHEMA,output)?,
            "output_sha256":sha256(output),"producer_login":row.get::<_,&str>(6),"recorded_at":row.get::<_,&str>(7)});
        serde_json::to_writer(&mut out, &value)?;
        writeln!(out)?;
    }
    for row in tx.query(include_str!("../sql/notes.sql"), &[])? {
        let raw: &str = row.get(0);
        let v = c.validate_record(ANNOTATION, raw.as_bytes())?;
        serde_json::to_writer(
            &mut out,
            &json!({"kind":"researcher_annotation","annotation":v}),
        )?;
        writeln!(out)?;
    }
    tx.commit()?;
    out.flush()?;
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let url = env::var("EMO_DATABASE_URL")?;
    let value = match args.as_slice() {
        [cmd, agent, branch, run, end, review] if cmd == "prepare" => {
            let scope = Scope { agent_id: agent, branch_id: branch };
            prepare::prepare(&url, scope, run, end.parse()?, review.parse()?)?
        }
        [cmd] if cmd == "produce" => produce(&url)?,
        [cmd] if cmd == "history" => return history(&url),
        _ => return Err("usage: emo-post-reflection prepare AGENT BRANCH RUN END_REV REVIEW_REV | produce | history".into()),
    };
    println!("{}", serde_json::to_string(&value)?);
    Ok(())
}

#[cfg(test)]
mod tests;
