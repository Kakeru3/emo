//! Actual T11a append and correction, made by a separate, scoped LOGIN.
use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
};
const SQL: &str = concat!(
    include_str!("../../../observer/annotation/install.sql"),
    "\n",
    "CREATE ROLE annotator LOGIN;\n",
    include_str!("../../../observer/annotation/grant.sql"),
    "\n",
    include_str!("../../../observer/annotation/register.sql")
);
const ORIGINAL: &str = "10000000-0000-4000-8000-000000000001";
const CORRECTION: &str = "10000000-0000-4000-8000-000000000002";
const RUN: &str = "credit_trial";

fn session(url: &str) -> Result<Client> {
    let mut config = url.parse::<postgres::Config>()?;
    let mut db = config.user("annotator").connect(NoTls)?;
    let row = db.query_one(
        "SELECT session_user,rolsuper FROM pg_roles WHERE rolname=session_user",
        &[],
    )?;
    assert_eq!(row.get::<_, &str>(0), "annotator");
    assert!(!row.get::<_, bool>(1));
    let denied = db
        .query("SELECT 1 FROM emo_store.core_frames", &[])
        .unwrap_err();
    assert_eq!(
        denied.code(),
        Some(&postgres::error::SqlState::INSUFFICIENT_PRIVILEGE)
    );
    Ok(db)
}
pub fn write(bin: &Path, url: &str, p: &Profile, r: &Resident, out: &Path) -> Result<()> {
    let frame = r.frame();
    let s = scope(p);
    assert_eq!(Store::connect(url)?.frame(s, None)?.as_ref(), Some(frame));
    let hash = sha(&frame.state);
    assert_eq!(hash, hex::encode(frame.digest));
    let mut cmd = Command::new(bin.join("psql"));
    cmd.env_clear()
        .args(["-X", "-v", "ON_ERROR_STOP=1", "-d", url]);
    for (name, value) in [
        ("login", "annotator"),
        ("author", "observer"),
        ("agent", s.agent_id),
        ("branch", s.branch_id),
        ("run", RUN),
        ("writer", "true"),
        ("rev", &frame.revision.to_string()),
        ("digest", &hash),
    ] {
        cmd.arg("-v").arg(format!("{name}={value}"));
    }
    let mut child = cmd.stdin(Stdio::piped()).spawn()?;
    child.stdin.take().unwrap().write_all(SQL.as_bytes())?;
    ensure(child.wait()?.success(), "annotation setup failed")?;
    let mut db = session(url)?;
    let mut append = |branch: &str, digest: &str, id: &str, label: &str, prior: Option<&str>| {
        db.query_one(
            "SELECT emo_annotation.append($1,$2,$3,$4,$5,$6::text::uuid,
        '00000000-0000-4000-8000-000000000001',$7,'observer-only',0.5,$8::text::uuid)::text",
            &[
                &s.agent_id,
                &branch,
                &RUN,
                &frame.revision,
                &digest,
                &id,
                &label,
                &prior,
            ],
        )
    };
    let mut refusals = vec![];
    for (branch, digest) in [
        ("foreign", hash.as_str()),
        (s.branch_id, "0".repeat(64).as_str()),
    ] {
        let denied = append(branch, digest, ORIGINAL, "wrong", None).unwrap_err();
        assert_eq!(
            denied.code(),
            Some(&postgres::error::SqlState::NO_DATA_FOUND)
        );
        refusals.push(
            json!({"branch":branch,"digest":digest,"sqlstate":denied.code().unwrap().code()}),
        );
    }
    let mut notes = vec![];
    for (id, label, prior) in [
        (ORIGINAL, "observer-only-1", None),
        (CORRECTION, "observer-only-2", Some(ORIGINAL)),
    ] {
        let row = append(s.branch_id, &hash, id, label, prior)?;
        let note: Value = serde_json::from_str(row.get(0))?;
        assert_eq!(
            note["identity"],
            json!({"agent_id":s.agent_id,"branch_id":s.branch_id,"run_id":RUN})
        );
        assert_eq!(note["record_id"], id);
        assert_eq!(note["author_id"], "observer");
        assert_eq!(note["revision_start"], frame.revision);
        assert_eq!(note["revision_end"], frame.revision);
        assert_eq!(note["label_text"], label);
        assert_eq!(
            note["evidence_refs"],
            json!([format!("sha256:{hash}"), frame.commit_id])
        );
        assert_eq!(note["supersedes"], json!(prior));
        assert_eq!(note["used_as_training_target_by_default"], false);
        notes.push(note);
    }
    assert_eq!(Store::connect(url)?.frame(s, None)?.as_ref(), Some(frame));
    save(out, "denied", &refusals)?;
    save(out, "notes", &notes)
}
pub fn cold(url: &str, out: &Path) -> Result<()> {
    let rows = session(url)?.query(
        "SELECT payload::text FROM emo_annotation.my_notes ORDER BY sequence",
        &[],
    )?;
    let notes = rows
        .iter()
        .map(|r| serde_json::from_str::<Value>(r.get(0)))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(notes.len(), 2);
    assert_eq!(
        serde_json::to_vec(&notes)?,
        fs::read(out.join("notes.json"))?
    );
    save(out, "cold-notes", &notes)
}
