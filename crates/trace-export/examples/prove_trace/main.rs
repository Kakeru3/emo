//! Independent real PostgreSQL 17 / DuckDB proof. Creates and stops a private cluster.
mod cluster;
mod oracle;
use anyhow::{Context, Result, bail, ensure};
use cluster::{Cluster, cli, fingerprint, run};
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use trace_export::{Codec, Registration, Stage, export_with_codec};
const CHUNK: i64 = 7;
fn receipt(cli_path: &Path, url: &str, branch: &str, last: i64, dir: &Path) -> Result<Value> {
    codec_receipt(cli_path, url, branch, last, dir, "auto")
}
fn codec_receipt(
    cli_path: &Path,
    url: &str,
    branch: &str,
    last: i64,
    dir: &Path,
    codec: &str,
) -> Result<Value> {
    cli(
        cli_path,
        url,
        &[
            "export",
            "--agent",
            "proof",
            "--branch",
            branch,
            "--last",
            &last.to_string(),
            "--chunk-rows",
            &CHUNK.to_string(),
            "--codec",
            codec,
            "--out",
            dir.to_str().context("UTF8 output path")?,
        ],
    )
}
fn main() -> Result<()> {
    let argv: Vec<_> = env::args().skip(1).collect();
    if let [mode, dir, last, stage, codec] = argv.as_slice()
        && mode == "interrupted"
    {
        let reg = Registration::new("proof".into(), "history".into(), 1, last.parse()?, CHUNK)?;
        let requested = match codec.as_str() {
            "uncompressed" => Codec::Uncompressed,
            "zstd-3" => Codec::Zstd3,
            _ => bail!("unexpected codec"),
        };
        export_with_codec(
            &env::var("EMO_DATABASE_URL")?,
            Path::new(dir),
            reg,
            Some(requested),
            |s| {
                if matches!(
                    (stage.as_str(), s),
                    ("before-part", Stage::BeforePart)
                        | ("after-part", Stage::AfterPart)
                        | ("before-manifest", Stage::BeforeManifest)
                        | ("after-manifest", Stage::AfterManifest)
                ) {
                    std::process::exit(77)
                }
            },
        )?;
        bail!("interruption point not reached");
    }
    let [destination] = argv.as_slice() else {
        bail!("expected a fresh evidence directory")
    };
    let dest = Path::new(destination);
    cluster::fresh_output(dest)?;
    let bin = env::current_exe()?
        .parent()
        .context("examples dir")?
        .parent()
        .context("target dir")?
        .to_owned();
    let trace = bin.join("trace-export");
    let reference = bin.join("reference-run");
    let duck = PathBuf::from(env::var_os("EMO_DUCKDB").context("set EMO_DUCKDB")?);
    let duck_version = String::from_utf8(run(Command::new(&duck).arg("--version"))?.stdout)?;
    let pg = Cluster::new()?;
    let mut admin = Client::connect(&pg.owner, NoTls)?;
    let version: String = admin.query_one("SHOW server_version", &[])?.get(0);
    ensure!(version.starts_with("17."), "expected PostgreSQL 17");
    cli(&reference, &pg.owner, &["init", "proof", "history"])?;
    for i in 1..=14 {
        cli(
            &reference,
            &pg.owner,
            &["step", "proof", "history", &format!("request.{i}")],
        )?;
    }
    let head:i64=admin.query_one("SELECT state_revision FROM emo_store.agent_heads WHERE agent_id='proof' AND branch_id='history'",&[])?.get(0);
    ensure!(head > 3 * CHUNK, "insufficient real fixture history");
    admin.batch_execute("INSERT INTO emo_store.agent_heads(agent_id,branch_id,writer_epoch) VALUES('proof','opaque',1);
 INSERT INTO emo_store.core_frames(agent_id,branch_id,revision,writer_epoch,commit_id,state_bytes) VALUES('proof','opaque',1,1,'one',decode('00ff104100','hex')),('proof','opaque',3,1,'three',decode('80','hex'));
 UPDATE emo_store.agent_heads SET state_revision=3 WHERE agent_id='proof' AND branch_id='opaque';
 CREATE ROLE trace_reader LOGIN; GRANT USAGE ON SCHEMA emo_store TO trace_reader;
 GRANT SELECT ON emo_store.agent_heads,emo_store.core_frames,emo_store.applied_inputs,emo_store.input_journal,emo_store.outbound_messages TO trace_reader;
 ALTER ROLE trace_reader SET default_transaction_read_only=on;")?;
    let before = fingerprint(&mut admin)?;
    let mut readonly = Client::connect(&pg.reader, NoTls)?;
    let ro: String = readonly
        .query_one("SHOW default_transaction_read_only", &[])?
        .get(0);
    let permitted: bool = readonly
        .query_one(
            "SELECT has_table_privilege(current_user,'emo_store.core_frames','UPDATE')",
            &[],
        )?
        .get(0);
    ensure!(ro == "on" && !permitted, "export role is writable");
    let full = dest.join("clean");
    let start = Instant::now();
    let written = receipt(&trace, &pg.reader, "history", head, &full)?;
    let export_us = start.elapsed().as_micros();
    let hash = written["manifest_sha256"]
        .as_str()
        .context("manifest hash")?;
    let verified = cli(
        &trace,
        "",
        &[
            "verify",
            "--out",
            full.to_str().context("output path")?,
            "--manifest-sha256",
            hash,
        ],
    )?;
    let independent = oracle::compare(&mut admin, &duck, &full, "history", 1, head)?;
    let compressed = dest.join("compressed");
    let compressed_write =
        codec_receipt(&trace, &pg.reader, "history", head, &compressed, "zstd-3")?;
    let compressed_pin = compressed_write["manifest_sha256"]
        .as_str()
        .context("compressed receipt")?;
    let compressed_read = cli(
        &trace,
        "",
        &[
            "verify",
            "--out",
            compressed.to_str().context("output path")?,
            "--manifest-sha256",
            compressed_pin,
        ],
    )?;
    let independent_compressed =
        oracle::compare(&mut admin, &duck, &compressed, "history", 1, head)?;
    for (dir, wrong) in [(&compressed, "uncompressed"), (&full, "zstd-3")] {
        for _ in 0..2 {
            let refusal =
                codec_receipt(&trace, &pg.reader, "history", head, dir, wrong).unwrap_err();
            ensure!(
                refusal
                    .to_string()
                    .contains("conflicts with immutable registration"),
                "wrong codec admitted"
            );
        }
    }
    // Rebind a separate plain test copy's declaration while retaining its genuine part digests.
    // A matching outer digest cannot conceal a contradictory column codec.
    let misdeclared = dest.join("misdeclared");
    fs::create_dir(&misdeclared)?;
    for entry in fs::read_dir(&full)? {
        let entry = entry?;
        fs::copy(entry.path(), misdeclared.join(entry.file_name()))?;
    }
    let compressed_reg = fs::read(compressed.join("registration.json"))?;
    fs::write(misdeclared.join("registration.json"), &compressed_reg)?;
    let mut altered: Value = serde_json::from_slice(&fs::read(full.join("manifest.json"))?)?;
    altered["registration"] = serde_json::from_slice(&compressed_reg)?;
    let bytes = serde_json::to_vec(&altered)?;
    fs::write(misdeclared.join("manifest.json"), &bytes)?;
    let mismatch = trace_export::verify(&misdeclared, &trace_export::sha(&bytes)).unwrap_err();
    ensure!(
        mismatch.to_string().contains("column codec"),
        "wrong failure: {mismatch}"
    );

    let mut interruptions = Vec::new();
    for (codec, hash, expected_dir) in [
        ("uncompressed", hash, &full),
        ("zstd-3", compressed_pin, &compressed),
    ] {
        for stage in [
            "before-part",
            "after-part",
            "before-manifest",
            "after-manifest",
        ] {
            let dir = dest.join(format!("{codec}-{stage}"));
            let crash = Command::new(env::current_exe()?)
                .arg("interrupted")
                .arg(&dir)
                .arg(head.to_string())
                .arg(stage)
                .arg(codec)
                .env("EMO_DATABASE_URL", &pg.reader)
                .output()?;
            ensure!(
                crash.status.code() == Some(77),
                "interruption failed: {}",
                String::from_utf8_lossy(&crash.stderr)
            );
            let visible = dir.join("manifest.json").exists();
            if stage == "after-part" {
                let wrong = if codec == "uncompressed" {
                    "zstd-3"
                } else {
                    "uncompressed"
                };
                let prior = fs::read(dir.join("registration.json"))?;
                let refusal =
                    codec_receipt(&trace, &pg.reader, "history", head, &dir, wrong).unwrap_err();
                ensure!(
                    refusal
                        .to_string()
                        .contains("conflicts with immutable registration")
                        && !dir.join("manifest.json").exists()
                        && fs::read(dir.join("registration.json"))? == prior,
                    "conflicting continuation altered a partial archive"
                );
            }
            ensure!(
                visible == (stage == "after-manifest"),
                "wrong publication point"
            );
            let partial = fs::read_dir(&dir)?
                .filter_map(|x| x.ok())
                .filter(|x| x.file_name().to_string_lossy().ends_with(".parquet"))
                .count();
            ensure!(
                match stage {
                    "before-part" => partial == 0,
                    "after-part" => partial == 1,
                    _ => partial as u64 == verified["parts"].as_u64().unwrap_or(0),
                },
                "incorrect part publication"
            );
            let resumed = receipt(&trace, &pg.reader, "history", head, &dir)?;
            ensure!(
                resumed["manifest_sha256"] == hash,
                "resumed different bytes"
            );
            trace_export::verify(&dir, hash)?;
            ensure!(
                fs::read_dir(&dir)?.count() == fs::read_dir(expected_dir)?.count(),
                "unexpected staging files after recovery"
            );
            interruptions.push(json!({"codec":codec,"stage":stage,"exit":77,"visible_manifest":visible,"published_parts":partial,"resumed_sha256":hash}));
        }
    }
    let foreign = receipt(&trace, &pg.reader, "opaque", 1, &full)
        .unwrap_err()
        .to_string();
    ensure!(
        foreign.contains("unlike"),
        "unexpected foreign scope result: {foreign}"
    );
    let gap = dest.join("gap");
    let missing = receipt(&trace, &pg.reader, "opaque", 3, &gap)
        .unwrap_err()
        .to_string();
    ensure!(
        missing.contains("missing revisions") && !gap.join("manifest.json").exists(),
        "missing revision accepted"
    );
    let beyond = receipt(
        &trace,
        &pg.reader,
        "history",
        head + 1,
        &dest.join("future"),
    )
    .unwrap_err()
    .to_string();
    ensure!(
        beyond.contains("exceeds committed head"),
        "outside head accepted"
    );
    let opaque = dest.join("opaque");
    receipt(&trace, &pg.reader, "opaque", 1, &opaque)?;
    let opaque_read = oracle::compare(&mut admin, &duck, &opaque, "opaque", 1, 1)?;
    let slice = dest.join("slice");
    let slice_receipt = cli(
        &trace,
        &pg.reader,
        &[
            "export",
            "--agent",
            "proof",
            "--branch",
            "history",
            "--first",
            "3",
            "--last",
            "23",
            "--chunk-rows",
            "18",
            "--out",
            slice.to_str().context("utf8 path")?,
        ],
    )?;
    let slice_read = oracle::compare(&mut admin, &duck, &slice, "history", 3, 23)?;
    let slice_digest = slice_receipt["manifest_sha256"]
        .as_str()
        .context("slice digest")?;
    let slice_manifest = trace_export::verify(&slice, slice_digest)?;
    ensure!(slice_manifest.parts.len() == 2, "unexpected slice layout");
    // Corrupt a separate test copy after publication. Both pinned verification and DB retry must fail.
    let damaged = dest.join("damaged");
    fs::create_dir(&damaged)?;
    for entry in fs::read_dir(&slice)? {
        let entry = entry?;
        fs::copy(entry.path(), damaged.join(entry.file_name()))?;
    }
    let wrong = damaged.join(&slice_manifest.parts[0].name);
    fs::write(&wrong, b"altered published chunk")?;
    ensure!(
        trace_export::verify(&damaged, slice_digest).is_err(),
        "accepted changed published chunk"
    );
    let damaged_retry = cli(
        &trace,
        &pg.reader,
        &[
            "export",
            "--agent",
            "proof",
            "--branch",
            "history",
            "--first",
            "3",
            "--last",
            "23",
            "--chunk-rows",
            "18",
            "--out",
            damaged.to_str().context("utf8 path")?,
        ],
    );
    ensure!(
        damaged_retry.is_err() && fs::read(wrong)? == b"altered published chunk",
        "overwrote corrupt published part"
    );
    let collision = dest.join("unlike");
    fs::create_dir(&collision)?;
    let filename = format!("part-{:016}-{:016}.parquet", 1, CHUNK);
    fs::write(collision.join(&filename), b"keep existing")?;
    let conflict = receipt(&trace, &pg.reader, "history", head, &collision)
        .unwrap_err()
        .to_string();
    ensure!(
        conflict.contains("unlike")
            && fs::read(collision.join(filename))? == b"keep existing"
            && !collision.join("manifest.json").exists(),
        "overwrote conflict"
    );
    ensure!(
        trace_export::verify(&full, &"0".repeat(64)).is_err(),
        "wrong pin accepted"
    );
    let after = fingerprint(&mut admin)?;
    ensure!(before == after, "database contents changed");
    let report = json!({
        "profile":if cfg!(debug_assertions){"debug"}else{"release"},
        "baseline":"4a8858e","postgres":version,"duckdb":duck_version.trim(),"rust_parquet":"60.2.0",
        "source":"real committed reference-run init + 14 steps",
        "database_fingerprint_before":before,"database_fingerprint_after":after,"database_role_read_only":true,
        "head":head,"registration_chunk_rows":CHUNK,"write_including_process_us":export_us,
        "clean":written,"verified":verified,"independent":independent,"opaque":opaque_read,
        "compressed":{"written":compressed_write,"verified":compressed_read,"independent":independent_compressed},
        "codec_controls":{"wrong_codec_per_destination":2,"misdeclared_footer_rejected":true},
        "slice":{"first":3,"last":23,"multi_group_part_rows":18,"independent":slice_read},
        "interruptions":interruptions,
        "denials":["foreign registration","missing revision inside head","above committed head",
                  "unlike published part","wrong manifest digest","corrupted published part and attempted retry"],
        "scope":"reference trial; physical and learned trajectories and one-hour C09/P06 unmeasured"
    });
    fs::write(
        dest.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
