//! The reader knows neither the exporter's decoder nor its Parquet writer.
use super::*;
use parquet::{
    file::reader::{FileReader, SerializedFileReader},
    record::RowAccessor,
};
use std::fs::File;

fn read_view(duck: &Path, data: &Path) -> Result<Vec<Value>> {
    let path = data
        .to_str()
        .context("expected UTF-8 path")?
        .replace('\'', "''");
    // DuckDB's FLOAT to VARCHAR conversion emits round-tripping decimal
    // representations. Preserve signs (including -0.0) through the JSON envelope.
    let query=format!("SELECT * EXCLUDE (fast,mid,slow),fast::VARCHAR AS fast,mid::VARCHAR AS mid,slow::VARCHAR AS slow,
        typeof(fast) AS tf,typeof(mid) AS tm,typeof(slow) AS ts FROM read_parquet('{path}') ORDER BY tick");
    let output = Command::new(duck)
        .args(["-init", "/dev/null", "-json", "-c", &query])
        .output()?;
    ensure!(
        output.status.success(),
        "DuckDB: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn compare_group(actual: &Value, src: &Value, dim: usize) -> Result<()> {
    let text = actual.as_str().context("expected FLOAT[]")?;
    let tokens = text
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .context("missing array")?
        .split(',');
    let mut expected = src.as_array().context("missing original vector")?.iter();
    ensure!(expected.len() == dim, "wrong original dimension");
    for token in tokens {
        let original = expected
            .next()
            .and_then(Value::as_f64)
            .context("unexpected coordinate")? as f32;
        ensure!(
            token.trim().parse::<f32>()?.to_bits() == original.to_bits(),
            "FLOAT bit pattern changed"
        );
    }
    ensure!(expected.len() == 0, "missing coordinates");
    Ok(())
}

pub fn compare(
    duck: &Path,
    source: &Source,
    out: &Path,
    case: &str,
    receipt: &Value,
) -> Result<Value> {
    let started = Instant::now();
    let pin = fs::read(out.join("manifest.json"))?;
    ensure!(
        receipt["manifest_sha256"] == sha(&pin),
        "wrong output receipt"
    );
    let index: Value = serde_json::from_slice(&pin)?;
    let data = out.join("latents.parquet");
    let rows = read_view(duck, &data)?;
    let duck_ms = started.elapsed().as_millis();
    let raw = fs::read(source.source.join("manifest.json"))?;
    ensure!(
        sha(&raw) == source.manifest_sha256,
        "unexpected input receipt"
    );
    let input: Value = serde_json::from_slice(&raw)?;
    let registration: Value = serde_json::from_slice(&fs::read(out.join("registration.json"))?)?;
    let (count, known, held, carriers, status) = match case {
        "complete" => (620, 620, 609, 20, "complete"),
        "open" => (318, 317, 309, 16, "open_prefix"),
        "incomplete" => (535, 535, 524, 20, "incomplete"),
        _ => bail!("unexpected proof cohort"),
    };
    ensure!(
        rows.len() == count
            && index["samples"] == count
            && index["status"] == status
            && index["name"] == "latents.parquet"
            && index["sha256"] == sha(&fs::read(&data)?)
            && index["bytes"] == data.metadata()?.len()
            && index["registration"] == registration
            && registration["source"] == input["registration"]
            && registration["source_manifest_sha256"] == source.manifest_sha256
            && registration["format"] == "emo.hud-latents.parquet.v1"
            && registration["passes"] == 1
            && index["first_revision"] == 2
            && index["last_revision"] == count + 1
            && index["first_tick"] == 1
            && index["last_tick"] == count
            && index["origin_ms"] == rows[0]["origin_ms"]
            && index["first_capture_ms"] == rows[0]["capture_ms"]
            && index["last_capture_ms"] == rows[count - 1]["capture_ms"]
            && index["last_commit_ack_ms"] == rows[count - 1]["commit_ack_ms"],
        "wrong manifest, model, range or sample count"
    );
    let mut n = 0;
    let mut updates = [0usize; 3];
    let mut last_clock = [0usize; 3];
    let mut previous: Option<Value> = None;
    let mut ended = false;
    for part in input["parts"].as_array().context("missing parts")? {
        let file = source
            .source
            .join(part["name"].as_str().context("part name")?);
        ensure!(
            sha(&fs::read(&file)?) == part["sha256"],
            "input part changed"
        );
        let reader = SerializedFileReader::new(File::open(file)?)?;
        for raw in reader.get_row_iter(None)? {
            let row = raw?;
            let bytes = row.get_bytes(5)?.data();
            let state: Value = serde_json::from_slice(bytes)?;
            let revision = row.get_long(2)? as usize;
            let hash = sha(bytes);
            if revision == 1 {
                ensure!(
                    index["birth"]["revision"] == 1
                        && index["birth"]["commit_id"] == row.get_string(4)?.as_str()
                        && index["birth"]["state_sha256"] == hash
                        && index["birth"]["snapshot_sha256"] == state["snapshot_sha256"]
                        && registration["identity"] == state["identity"],
                    "wrong origin"
                );
                continue;
            }
            if row.get_string(4)? == "end" {
                ensure!(
                    n == count
                        && index["end"]["state"] == state
                        && index["end"]["revision"] == revision
                        && index["end"]["commit_id"] == "end"
                        && index["end"]["state_sha256"] == hash
                        && rows[count - 1]["commit_ack_ms"] == state["last_commit_ack_ms"],
                    "terminal mismatch"
                );
                ended = true;
                continue;
            }
            let r = rows.get(n).context("missing derived sample")?;
            let tick = n + 1;
            let s: Value = serde_json::from_str(state["snapshot"].as_str().context("snapshot")?)?;
            let sample = &s["previous"];
            let refs: Value = serde_json::from_str(row.get_string(7)?)?;
            let carriers = sample["new_carriers"]
                .as_array()
                .context("carrier count")?
                .len();
            let prev_ack = if n == 0 {
                &index["birth"]["commit_ack_ms"]
            } else {
                &rows[n - 1]["commit_ack_ms"]
            };
            ensure!(
                r["revision"] == revision
                    && revision == tick + 1
                    && r["tick"] == tick
                    && state["tick"] == tick
                    && r["sample_id"] == sample["sample_id"]
                    && r["state_sha256"] == hash
                    && r["source_chain"] == s["source_chain"]
                    && r["input_sha256"] == s["input_sha256"]
                    && r["wake_ms"] == sample["timing"]["wake_ms"]
                    && r["ecs_acquired_ms"] == sample["timing"]["ecs_acquired_ms"]
                    && r["received_unix_us"] == refs[0]["received_unix_us"]
                    && r["origin_ms"] == sample["origin_ms"]
                    && r["carrier_packet"] == sample["carrier"][0]
                    && r["carrier_ms"] == sample["carrier"][1]
                    && r["held_carrier"] == (carriers == 0)
                    && r["new_carriers"] == carriers
                    && r["watermark"] == sample["watermark"]
                    && *prev_ack == state["previous_commit_ack_ms"]
                    && ["tf", "tm", "ts"].iter().all(|k| r[*k] == "FLOAT[]"),
                "sample or acknowledgment mismatch at tick {tick}"
            );
            for field in [
                "source_sha256",
                "snapshot_sha256",
                "capture_ms",
                "read_ms",
                "model_started_ms",
                "model_finished_ms",
            ] {
                ensure!(r[field] == state[field], "different {field} at tick {tick}");
            }
            let h = &s["forward"]["h"];
            for (i, (name, period, dim)) in
                [("fast", 1, 512), ("mid", 10, 1024), ("slow", 600, 512)]
                    .into_iter()
                    .enumerate()
            {
                compare_group(&r[name], &h[i], dim)
                    .with_context(|| format!("{name} at tick {tick}"))?;
                let changed = tick % period == 0;
                if changed {
                    updates[i] += 1;
                    last_clock[i] = tick * 100;
                } else if let Some(prior) = &previous {
                    ensure!(h[i] == prior[i], "changed held {name}");
                }
                ensure!(
                    r[format!("{name}_updated")] == changed
                        && r[format!("{name}_updates")] == updates[i]
                        && r[format!("{name}_last_update_ms")] == last_clock[i]
                        && s["group_updates"][i] == updates[i]
                        && s["logical_last_update_ms"][i] == last_clock[i],
                    "clock mismatch"
                );
            }
            previous = Some(h.clone());
            n += 1;
        }
    }
    ensure!(
        n == count
            && ended == (case != "open")
            && index["end"].is_null() == !ended
            && rows.iter().filter(|r| r["commit_ack_ms"].is_i64()).count() == known
            && rows[count - 1]
                .get("commit_ack_ms")
                .is_some_and(|x| x.is_null() == !ended)
            && rows.iter().filter(|r| r["held_carrier"] == true).count() == held
            && rows
                .iter()
                .filter_map(|r| r["new_carriers"].as_u64())
                .sum::<u64>()
                == carriers,
        "incomplete comparison"
    );
    let bytes =
        fs::read_dir(out)?.try_fold(0u64, |sum, entry| entry?.metadata().map(|m| sum + m.len()))?;
    Ok(
        json!({"status":status,"samples":n,"matched_f32_bits":n*2048,"updates":updates,"known_acks":known,
        "held_carrier_samples":held,"new_carriers":carriers,"parquet_bytes":index["bytes"],"total_bytes":bytes,
        "derive_ms":receipt["derive_ms"],"duckdb_read_ms":duck_ms,"audit_ms":started.elapsed().as_millis()}),
    )
}
