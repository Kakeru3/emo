//! Isolated PostgreSQL and Firefox acceptance scenario for observer annotations.
mod browser;
mod fixture;

use anyhow::{Context, Result, ensure};
use browser::Browser;
use clap::Parser;
use fixture::{App, Database};
use postgres::{Client, error::SqlState};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, os::unix::fs::DirBuilderExt, path::PathBuf, thread};
use ureq::Agent;

#[derive(Parser)]
struct Args {
    /// New directory for the private cluster, logs, records and evidence.
    output: PathBuf,
}
const LABEL: &str = "負荷が高く見える";
const DETAIL: &str = "<em>実験者の仮説</em>";
const CORRECTION: &str = "観測だけでは判断が難しい";

fn get(http: &Agent, url: &str) -> Result<(u16, String)> {
    let mut response = http.get(url).call()?;
    Ok((
        response.status().as_u16(),
        response.body_mut().read_to_string()?,
    ))
}
fn record(http: &Agent, app: &App, id: &str) -> Result<String> {
    let (status, data) = get(http, &format!("{}/records/{id}", app.url))?;
    ensure!(status == 200, "record lookup returned {status}");
    Ok(data)
}
type Data<'a> = BTreeMap<&'a str, &'a str>;
fn with<'a>(original: &Data<'a>, changes: &[(&'a str, &'a str)]) -> Data<'a> {
    let mut copy = original.clone();
    copy.extend(changes.iter().copied());
    copy
}
fn post(http: &Agent, app: &App, data: &Data<'_>, origin: &str) -> Result<u16> {
    let response = http
        .post(&app.url)
        .header("Origin", origin)
        .send_form(data.iter().map(|(&k, &v)| (k, v)))?;
    Ok(response.status().as_u16())
}
fn count(db: &mut Client) -> Result<i64> {
    Ok(db
        .query_one("SELECT count(*) FROM emo_annotation.notes", &[])?
        .get(0))
}
fn id(db: &mut Client) -> Result<String> {
    Ok(db.query_one("SELECT gen_random_uuid()::text", &[])?.get(0))
}
fn digest(db: &mut Client, branch: &str, rev: i64) -> Result<String> {
    Ok(db.query_one("SELECT digest FROM emo_annotation.targets WHERE agent_id='example' AND branch_id=$1 AND revision=$2",&[&branch,&rev])?.get(0))
}
fn grants(db: &Database) -> Result<()> {
    for role in ["notes_writer", "notes_reader"] {
        let mut session = db.connect(role)?;
        for sql in [
            "SELECT * FROM emo_store.core_frames",
            "UPDATE emo_store.agent_heads SET state_revision=0",
            "DELETE FROM emo_annotation.notes",
            "SELECT * FROM emo_annotation.principals",
        ] {
            let err = session
                .batch_execute(sql)
                .expect_err("restricted credential performed private operation");
            ensure!(
                err.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE),
                "wrong rejection for {sql}: {err}"
            );
        }
    }
    let err=db.connect("notes_reader")?.batch_execute("SELECT emo_annotation.append('example','main','run-main',3,'',gen_random_uuid(),gen_random_uuid(),'x','','0',NULL)").expect_err("read role executed append");
    ensure!(
        err.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE),
        "expected denied function privilege"
    );
    let err = db
        .admin()?
        .batch_execute("UPDATE emo_annotation.notes SET label='overwrite'")
        .expect_err("owner overwrote immutable rows");
    ensure!(
        err.as_db_error()
            .is_some_and(|db| db.message().contains("append-only")),
        "expected immutability trigger"
    );
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&args.output)
        .context("specify a new output directory")?;
    let out = args.output.canonicalize()?;
    let db = Database::new(&out)?;
    db.seed()?;
    let before = db.snapshot()?;
    let mut writer = db.app("writer", "notes_writer", true)?;
    let reader = db.app("reader", "notes_reader", false)?;
    let other = db.app("other", "other_writer", true)?;
    let legacy = db.app("legacy", "legacy_reader", false)?;
    let http = browser::client();
    let legacy_frame = format!("{}/revision?rev=3", legacy.url);
    ensure!(
        get(&http, &legacy_frame)?.0 == 200
            && http.post(format!("{}/", legacy.url)).send_empty()?.status() == 405,
        "baseline read/write routes"
    );
    let browser = Browser::start(&out)?;
    fs::write(out.join("firefox-version.txt"), &browser.version)?;
    browser.go(&writer.url)?;
    browser.submit(LABEL, DETAIL, "0.5", "")?;
    fs::write(out.join("submit-result.txt"), browser.text("body")?)?;
    let original = browser.text("article code")?;
    let initial = record(&http, &reader, &original)?;
    browser.submit(CORRECTION, "先の解釈を保留する。", "", &original)?;
    let correction = browser.text("article code")?;
    ensure!(original != correction);
    browser.go(&reader.url)?;
    let history = browser.text("main")?;
    ensure!(history.contains(CORRECTION) && history.contains(DETAIL));
    browser.screenshot(&out.join("annotations-firefox.png"))?;
    browser.go(&legacy_frame)?;
    ensure!(!browser.text("main")?.contains(CORRECTION));
    let corrected = record(&http, &reader, &correction)?;
    ensure!(record(&http, &reader, &original)? == initial);
    let old: Value = serde_json::from_str(&initial)?;
    let new: Value = serde_json::from_str(&corrected)?;
    let mut admin = db.admin()?;
    let hash = digest(&mut admin, "main", 3)?;
    let expected_evidence = json!([format!("sha256:{hash}"), "settle.step-one"]);
    let identity = json!({"agent_id":"example","branch_id":"main","run_id":"run-main"});
    for row in [&old, &new] {
        ensure!(
            row["identity"] == identity
                && row["author_id"] == "notes_writer"
                && row["kind"] == "observer_annotation"
        );
        ensure!(
            row["revision_start"] == 3
                && row["revision_end"] == 3
                && row["used_as_training_target_by_default"] == false
        );
        ensure!(row["evidence_refs"] == expected_evidence);
    }
    ensure!(
        old["label_text"] == LABEL
            && old["explanation"] == DETAIL
            && new["label_text"] == CORRECTION
    );
    ensure!(
        old["supersedes"].is_null()
            && new["supersedes"] == original
            && old["confidence"] == json!(0.5)
            && new["confidence"].is_null()
    );
    ensure!(
        new["source"]["source_seq"]
            .as_u64()
            .context("correction sequence")?
            > old["source"]["source_seq"]
                .as_u64()
                .context("original sequence")?
    );
    ensure!(old["source"]["source_boot_id"] == new["source"]["source_boot_id"]);
    fs::write(
        out.join("notes.json"),
        serde_json::to_vec_pretty(&[&old, &new])?,
    )?;

    let form = Data::from([
        ("agent", "example"),
        ("branch", "main"),
        ("run", "run-main"),
        ("revision", "3"),
        ("digest", &hash),
        ("id", &original),
        ("label", LABEL),
        ("explanation", DETAIL),
        ("confidence", "0.50"),
        ("supersedes", ""),
    ]);
    ensure!(post(&http, &reader, &form, reader.origin())? == 405);
    ensure!(post(&http, &writer, &form, "http://example.invalid")? == 403);
    ensure!(post(&http, &writer, &form, writer.origin())? == 200);
    let bad_hash = "0".repeat(64);
    for (key, value, expected) in [
        ("label", "別の内容", 409),
        ("digest", &bad_hash, 404),
        ("agent", "other", 404),
        ("confidence", "1.000000000000000000001", 400),
    ] {
        ensure!(
            post(
                &http,
                &writer,
                &with(&form, &[(key, value)]),
                writer.origin()
            )? == expected,
            "altered {key}"
        );
    }
    ensure!(matches!(
        post(
            &http,
            &writer,
            &with(&form, &[("author_id", "somebody")]),
            writer.origin()
        )?,
        400 | 422
    ));
    ensure!(
        get(&http, &format!("{}/records/{original}", other.url))?.0 == 404
            && post(&http, &other, &form, other.origin())? == 404
    );
    ensure!(!get(&http, &reader.url)?.1.contains("note-entry"));
    ensure!(
        get(&http, &format!("{}?rev=2", reader.url))?
            .1
            .contains("注釈はありません")
    );
    ensure!(get(&http, &format!("{}?rev=1", reader.url))?.0 == 404);
    ensure!(count(&mut admin)? == 2);
    grants(&db)?;
    let digest2 = digest(&mut admin, "main", 2)?;
    let concurrent = id(&mut admin)?;
    let rev2 = with(
        &form,
        &[
            ("id", &concurrent),
            ("revision", "2"),
            ("digest", &digest2),
            ("label", "共同試験"),
        ],
    );
    ensure!(
        post(
            &http,
            &writer,
            &with(&rev2, &[("supersedes", &correction)]),
            writer.origin()
        )? == 404
            && count(&mut admin)? == 2
    );
    thread::scope(|scope| -> Result<()> {
        let first = scope.spawn(|| post(&http, &writer, &rev2, writer.origin()));
        let second = post(&http, &writer, &rev2, writer.origin())?;
        ensure!(first.join().expect("concurrent HTTP thread")? == 200 && second == 200);
        Ok(())
    })?;
    ensure!(count(&mut admin)? == 3);
    let other_digest = digest(&mut admin, "other", 3)?;
    let other_id = id(&mut admin)?;
    let another = with(
        &form,
        &[
            ("branch", "other"),
            ("run", "run-other"),
            ("digest", &other_digest),
            ("id", &other_id),
        ],
    );
    ensure!(
        post(
            &http,
            &other,
            &with(&another, &[("supersedes", &original)]),
            other.origin()
        )? == 404
    );
    ensure!(post(&http, &other, &another, other.origin())? == 200);
    let other_json: Value = serde_json::from_str(&record(&http, &other, &other_id)?)?;
    ensure!(other_json["source"]["source_seq"] == 1);
    ensure!(
        get(&http, &format!("{}/records/{other_id}", reader.url))?.0 == 404
            && count(&mut admin)? == 4
    );
    writer.process.stop()?;
    let again = db.app("restart", "notes_writer", true)?;
    ensure!(
        record(&http, &again, &original)? == initial
            && record(&http, &again, &correction)? == corrected
    );
    let after = db.snapshot()?;
    ensure!(before == after, "actor or world data changed");
    let recomputed: Value =
        serde_json::from_str(&db.reference(&["recompute", "example", "main", "3"])?)?;
    ensure!(recomputed["matches"] == true && recomputed["recomputed_sha256"] == hash);
    let pg: String = admin.query_one("SHOW server_version", &[])?.get(0);
    let proof = json!({"criterion":"T11a","verifier":"Rust verify_annotations","pg_version":pg,"firefox":browser.version,"original":original,"correction":correction,"digest":hash,"unchanged_table_hashes":after,"original_and_correction_readable_after_restart":true,"concurrent_identical_submissions_committed_once":true,"other_branch_sequence":1,"actor_recomputed":recomputed,"checks":"PASS"});
    fs::write(out.join("proof.json"), serde_json::to_vec_pretty(&proof)?)?;
    println!("{}", out.join("proof.json").display());
    Ok(())
}
