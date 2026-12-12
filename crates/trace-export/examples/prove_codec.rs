//! Compare a pinned historical export, a fresh default export and Zstandard from the same PostgreSQL frames.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use trace_export::{Manifest, sha};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    source: PathBuf,
    #[arg(long)]
    manifest_sha256: String,
    #[arg(long)]
    out: PathBuf,
    /// Also check legacy continuation, interrupted legacy completion, and repeat a new compressed export.
    #[arg(long)]
    recovery: bool,
}
fn invoke(command: &mut Command) -> Result<Value> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{}: {}",
        command.get_program().to_string_lossy(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}
fn sql(duck: &Path, query: &str) -> Result<Value> {
    invoke(Command::new(duck).args(["-json", "-c", query]))
}
fn escaped(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("UTF-8 input path")?
        .replace('\'', "''"))
}
fn verify(binary: &Path, out: &Path, pin: &str) -> Result<Value> {
    invoke(
        Command::new(binary)
            .env_remove("EMO_DATABASE_URL")
            .args(["verify", "--out"])
            .arg(out)
            .args(["--manifest-sha256", pin]),
    )
}
fn publish(binary: &Path, out: &Path, source: &Manifest, codec: Option<&str>) -> Result<Value> {
    let r = &source.registration;
    let mut cmd = Command::new(binary);
    cmd.args([
        "export",
        "--agent",
        &r.agent,
        "--branch",
        &r.branch,
        "--first",
        &r.first.to_string(),
        "--last",
        &r.last.to_string(),
        "--chunk-rows",
        &r.chunk_rows.to_string(),
        "--out",
    ])
    .arg(out);
    if let Some(c) = codec {
        cmd.args(["--codec", c]);
    }
    invoke(&mut cmd)
}
fn source_rows(db: &mut Client, source: &Manifest) -> Result<Vec<Value>> {
    let r = &source.registration;
    let mut tx = db
        .build_transaction()
        .read_only(true)
        .isolation_level(postgres::IsolationLevel::RepeatableRead)
        .start()?;
    let rows=tx.query("SELECT revision,octet_length(state_bytes),encode(sha256(state_bytes),'hex'),encode(state_digest,'hex')
     FROM emo_store.core_frames WHERE agent_id=$1 AND branch_id=$2 AND revision BETWEEN $3 AND $4 ORDER BY revision",
     &[&r.agent,&r.branch,&r.first,&r.last])?;
    let mut result = Vec::new();
    for row in rows {
        let revision: i64 = row.try_get(0)?;
        let size: i32 = row.try_get(1)?;
        let digest: String = row.try_get(2)?;
        ensure!(digest == row.try_get::<_, String>(3)?, "PG digest mismatch");
        result.push(json!({"revision":revision,"bytes":size,"digest":digest}));
    }
    tx.commit()?;
    ensure!(
        result.len() as i64 == r.last - r.first + 1,
        "missing source rows"
    );
    Ok(result)
}
fn compare(
    duck: &Path,
    old: &Path,
    dir: &Path,
    manifest: &Manifest,
    expected_codec: &str,
    db_rows: &[Value],
) -> Result<Value> {
    let start = Instant::now();
    let mut compared = 0;
    let mut source_rows = Vec::new();
    for part in &manifest.parts {
        let a = escaped(&old.join(&part.name))?;
        let b = escaped(&dir.join(&part.name))?;
        let numeric=sql(duck,&format!("WITH a AS (SELECT * FROM read_parquet('{a}')), b AS (SELECT * FROM read_parquet('{b}')),
         difference AS ((SELECT * FROM a EXCEPT ALL SELECT * FROM b) UNION ALL (SELECT * FROM b EXCEPT ALL SELECT * FROM a))
         SELECT count(*) AS n FROM difference"))?;
        ensure!(numeric[0]["n"] == 0, "full-row difference: {}", part.name);
        compared += part.rows;
        let physical = sql(
            duck,
            &format!("SELECT DISTINCT compression FROM parquet_metadata('{b}')"),
        )?;
        ensure!(
            physical == json!([{"compression":expected_codec}]),
            "unexpected physical codec: {physical}"
        );
        let rows = sql(
            duck,
            &format!(
                "SELECT revision,octet_length(state_bytes) AS bytes,sha256(state_bytes) AS digest FROM read_parquet('{b}') ORDER BY revision"
            ),
        )?;
        source_rows.extend(rows.as_array().context("independent rows")?.iter().cloned());
    }
    ensure!(
        source_rows == db_rows,
        "Parquet state digest or length differs from PostgreSQL"
    );
    Ok(
        json!({"rows":compared,"parts":manifest.parts.len(),"full_row_bidirectional_differences":0,
        "all_recomputed_state_hashes_match_postgres":true,"footer_codec":expected_codec,"duckdb_comparison_ms":start.elapsed().as_millis()}),
    )
}
fn copy_legacy(source: &Path, dest: &Path, manifest: &Manifest, partial: bool) -> Result<()> {
    fs::create_dir(dest)?;
    fs::copy(
        source.join("registration.json"),
        dest.join("registration.json"),
    )?;
    if !partial {
        fs::copy(source.join("manifest.json"), dest.join("manifest.json"))?;
    }
    for p in manifest
        .parts
        .iter()
        .take(if partial { 1 } else { manifest.parts.len() })
    {
        fs::copy(source.join(&p.name), dest.join(&p.name))?;
    }
    Ok(())
}
fn same_files(a: &Path, b: &Path) -> Result<()> {
    for entry in fs::read_dir(a)? {
        let entry = entry?;
        let mut f = fs::File::open(entry.path())?;
        let mut g = fs::File::open(b.join(entry.file_name()))?;
        ensure!(
            f.metadata()?.len() == g.metadata()?.len(),
            "legacy file length changed"
        );
        let (mut l, mut r) = (vec![0; 65536], vec![0; 65536]);
        loop {
            let n = f.read(&mut l)?;
            if n == 0 {
                break;
            }
            g.read_exact(&mut r[..n])?;
            ensure!(l[..n] == r[..n], "legacy file bytes changed");
        }
    }
    ensure!(
        fs::read_dir(a)?.count() == fs::read_dir(b)?.count(),
        "legacy membership changed"
    );
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    fs::create_dir(&args.out).context("use a fresh evidence directory")?;
    let binary = env::current_exe()?
        .parent()
        .context("example directory")?
        .parent()
        .context("profile")?
        .join("trace-export");
    let duck = PathBuf::from(env::var_os("EMO_DUCKDB").context("set EMO_DUCKDB")?);
    let raw = fs::read(args.source.join("manifest.json"))?;
    ensure!(sha(&raw) == args.manifest_sha256, "wrong original pin");
    let orig: Manifest = serde_json::from_slice(&raw)?;
    let cold = verify(&binary, &args.source, &args.manifest_sha256)?;
    let url = env::var("EMO_DATABASE_URL")?;
    let mut db = Client::connect(&url, NoTls)?;
    ensure!(
        db.query_one("SHOW default_transaction_read_only", &[])?
            .try_get::<_, String>(0)?
            == "on",
        "supply a read-only session"
    );
    let before = source_rows(&mut db, &orig)?;
    let mut results = Vec::new();
    // Counterbalance order between the two measured Cargo profiles.
    let runs = if cfg!(debug_assertions) {
        [
            ("uncompressed", None, "UNCOMPRESSED"),
            ("zstd-3", Some("zstd-3"), "ZSTD"),
        ]
    } else {
        [
            ("zstd-3", Some("zstd-3"), "ZSTD"),
            ("uncompressed", None, "UNCOMPRESSED"),
        ]
    };
    for (name, codec, physical) in runs {
        let dir = args.out.join(name);
        let written = publish(&binary, &dir, &orig, codec)?;
        let pin = written["manifest_sha256"]
            .as_str()
            .context("missing receipt")?;
        let checked = verify(&binary, &dir, pin)?;
        let comparison = compare(&duck, &args.source, &dir, &orig, physical, &before)?;
        let result = json!({"codec":name,"manifest":dir.join("manifest.json"),"export":written,"verify":checked,"independent":comparison});
        fs::write(
            args.out.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&result)?,
        )?;
        results.push(result);
    }
    let recovery = if args.recovery {
        let legacy = args.out.join("legacy-copy");
        copy_legacy(&args.source, &legacy, &orig, false)?;
        for _ in 0..2 {
            let err = publish(&binary, &legacy, &orig, Some("zstd-3")).unwrap_err();
            ensure!(
                err.to_string()
                    .contains("conflicts with immutable registration"),
                "unexpected refusal {err}"
            );
        }
        let resumed = publish(&binary, &legacy, &orig, None)?;
        ensure!(
            resumed["manifest_sha256"] == args.manifest_sha256,
            "legacy resume differs"
        );
        same_files(&args.source, &legacy)?;
        let partial = args.out.join("legacy-interrupted");
        copy_legacy(&args.source, &partial, &orig, true)?;
        let finished = publish(&binary, &partial, &orig, Some("uncompressed"))?;
        ensure!(
            finished["manifest_sha256"] == args.manifest_sha256,
            "partial legacy resume differs"
        );
        same_files(&args.source, &partial)?;
        let duplicate = publish(
            &binary,
            &args.out.join("compressed-repeat"),
            &orig,
            Some("zstd-3"),
        )?;
        let compressed = results
            .iter()
            .find(|r| r["codec"] == "zstd-3")
            .context("compressed result")?;
        ensure!(
            duplicate["manifest_sha256"] == compressed["export"]["manifest_sha256"],
            "second compressed writer differed"
        );
        json!({"denied_legacy_zstd_attempts":2,"old_complete_files_unchanged":true,"old_partial_completed_exactly":true,
            "automatic_v1_resume":resumed,"explicit_v1_partial_resume":finished,"repeat_zstd3":duplicate})
    } else {
        Value::Null
    };
    let after = source_rows(&mut db, &orig)?;
    ensure!(before == after, "source rows changed");
    let report = json!({"profile":if cfg!(debug_assertions){"debug"}else{"release"},"old_manifest_sha256":args.manifest_sha256,
        "old_cold_verify":cold,"source_rows":before.len(),"source_index_sha256":sha(&serde_json::to_vec(&before)?),
        "source_unchanged":true,"comparisons":results,"recovery":recovery});
    fs::File::create_new(args.out.join("report.json"))?
        .write_all(&serde_json::to_vec_pretty(&report)?)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
