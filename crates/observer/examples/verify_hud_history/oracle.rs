use super::*;

fn rows(file: &Path, cols: &str, order: &str) -> Result<Vec<Value>> {
    let path = file.to_str().context("UTF-8 path")?.replace('\'', "''");
    let sql = format!("SELECT {cols} FROM read_parquet('{path}') ORDER BY {order}");
    let result = Command::new(env::var("EMO_DUCKDB")?)
        .args(["-init", "/dev/null", "-json", "-c", &sql])
        .output()?;
    ensure!(
        result.status.success(),
        "DuckDB {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(serde_json::from_slice(&result.stdout)?)
}
fn array(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array().context("expected array")?)
}
fn from_str(v: &Value) -> Result<Value> {
    Ok(serde_json::from_str(v.as_str().context("JSON field")?)?)
}
fn number(v: &Value) -> Result<f32> {
    Ok(v.to_string().parse()?)
}

fn check_step(s: &Value, r: &Value, frame: &Value, state: &Value, t: usize) -> Result<()> {
    let snapshot = from_str(&state["snapshot"])?;
    let sample = &snapshot["previous"];
    let refs = from_str(&frame["applied_refs_json"])?;
    ensure!(
        s["tick"] == t
            && state["tick"] == t
            && s["revision"] == t + 1
            && frame["revision"] == t + 1
            && s["commit_id"] == frame["commit_id"]
            && s["state_sha256"] == sha(frame["raw"].as_str().context("state_bytes")?.as_bytes())
            && s["applied"] == refs[0]
            && array(&refs)?.len() == 1
            && s["received_unix_us"] == refs[0]["received_unix_us"]
            && s["slot_reads"] == snapshot["slot_reads"]
            && s["input_bits"] == snapshot["input_bits"]
            && array(&s["input_bits"])?.len() == 512
            && s["source_chain"] == snapshot["source_chain"]
            && s["input_sha256"] == snapshot["input_sha256"]
            && s["group_updates"] == snapshot["group_updates"]
            && s["logical_last_update_ms"] == snapshot["logical_last_update_ms"],
        "origin at tick {t}"
    );
    for key in [
        "sample_id",
        "carrier",
        "new_carriers",
        "watermark",
        "capture_ms",
        "origin_ms",
    ] {
        ensure!(s[key] == sample[key], "{key} from sample {t}");
    }
    for key in [
        "source_sha256",
        "snapshot_sha256",
        "read_ms",
        "model_started_ms",
        "model_finished_ms",
    ] {
        ensure!(s[key] == state[key], "{key} from frame {t}");
    }
    let incoming = array(&s["new_carriers"])?.len();
    ensure!(
        s["wake_ms"] == sample["timing"]["wake_ms"]
            && s["ecs_acquired_ms"] == sample["timing"]["ecs_acquired_ms"]
            && r["new_carriers"] == incoming
            && r["held_carrier"] == (incoming == 0)
            && r["carrier_packet"] == sample["carrier"][0]
            && r["carrier_ms"] == sample["carrier"][1]
    );
    for key in [
        "tick",
        "revision",
        "sample_id",
        "origin_ms",
        "wake_ms",
        "ecs_acquired_ms",
        "capture_ms",
        "read_ms",
        "model_started_ms",
        "model_finished_ms",
        "commit_ack_ms",
        "received_unix_us",
        "watermark",
        "source_sha256",
        "state_sha256",
        "snapshot_sha256",
        "input_sha256",
        "source_chain",
    ] {
        ensure!(
            r.get(key).is_some() && s.get(key) == r.get(key),
            "{key} from view {t}"
        );
    }
    ensure!(array(&s["latent_bits"])?.len() == 3);
    for (g, (name, width, p)) in [("fast", 512, 1), ("mid", 1024, 10), ("slow", 512, 600)]
        .into_iter()
        .enumerate()
    {
        ensure!(
            s["updated"][g] == t.is_multiple_of(p)
                && r[format!("{name}_updated")] == s["updated"][g]
                && r[format!("{name}_updates")] == s["group_updates"][g]
                && r[format!("{name}_last_update_ms")] == s["logical_last_update_ms"][g]
        );
        let expected = array(&snapshot["forward"]["h"][g])?;
        let downloaded = array(&s["latent_bits"][g])?;
        let column = r[name]
            .as_str()
            .and_then(|s| s.strip_prefix('['))
            .and_then(|s| s.strip_suffix(']'))
            .context("FLOAT[]")?;
        let mut values = column.split(',');
        ensure!(expected.len() == width && downloaded.len() == width);
        for j in 0..width {
            let bits = number(&expected[j])?.to_bits();
            let view = values.next().context("short list")?.trim().parse::<f32>()?;
            ensure!(
                bits == view.to_bits() && downloaded[j] == bits,
                "coordinate mismatch at {t} {name} {j}"
            );
        }
        ensure!(values.next().is_none());
    }
    Ok(())
}

pub(super) fn compare(
    case: &str,
    source: &Path,
    manifest: &Value,
    view: &Path,
    index: &Value,
    doc: &Value,
) -> Result<Value> {
    let (n, acks, held, status) = match case {
        "complete" => (620, 620, 609, "complete"),
        "open" => (318, 317, 309, "open_prefix"),
        "incomplete" => (535, 535, 524, "incomplete"),
        _ => bail!("unknown cohort"),
    };
    let reg = &index["registration"];
    let data = view.join("latents.parquet");
    ensure!(
        index["name"] == "latents.parquet"
            && index["bytes"] == data.metadata()?.len()
            && index["sha256"] == sha(&fs::read(&data)?)
            && reg == &serde_json::from_slice::<Value>(&fs::read(view.join("registration.json"))?)?
            && reg["format"] == "emo.hud-latents.parquet.v1"
            && reg["source_manifest_sha256"] == sha(&fs::read(source.join("manifest.json"))?)
            && doc["format"] == "emo.hud-history.v1"
            && doc["source_manifest_sha256"] == reg["source_manifest_sha256"]
            && doc["source"] == reg["source"]
            && doc["source"] == manifest["registration"]
            && doc["identity"] == reg["identity"]
            && doc["passes"] == 1
            && doc["value_scale"] == reg["value_scale"]
            && doc["samples"] == n
            && index["samples"] == n
            && doc["birth"] == index["birth"]
            && doc["status"] == status
            && index["status"] == status
            && doc["end"].is_null() == (case == "open"),
        "manifest mismatch"
    );
    let steps = array(&doc["steps"])?;
    let derived = rows(
        &data,
        "* EXCLUDE(fast,mid,slow), fast::VARCHAR AS fast, mid::VARCHAR AS mid, slow::VARCHAR AS slow",
        "tick",
    )?;
    ensure!(steps.len() == n && derived.len() == n);
    let mut count = 0;
    let mut seen = 0;
    for part in array(&manifest["parts"])? {
        let name = part["name"].as_str().context("part name")?;
        let path = source.join(name);
        ensure!(
            name.starts_with("part-")
                && !name.contains('/')
                && part["bytes"] == path.metadata()?.len()
                && part["sha256"] == sha(&fs::read(&path)?)
        );
        for frame in rows(
            &path,
            "revision,commit_id,decode(state_bytes) AS raw,applied_refs_json",
            "revision",
        )? {
            let state = from_str(&frame["raw"])?;
            seen += 1;
            if seen == 1 {
                ensure!(
                    state["identity"] == doc["identity"]
                        && frame["commit_id"] == "birth"
                        && doc["birth"]["state_sha256"]
                            == sha(frame["raw"].as_str().unwrap().as_bytes())
                );
            } else if frame["commit_id"] == "end" {
                ensure!(
                    doc["end"]["revision"] == frame["revision"]
                        && doc["end"]["commit_id"] == "end"
                        && doc["end"]["state_sha256"]
                            == sha(frame["raw"].as_str().unwrap().as_bytes())
                        && doc["end"]["completed"] == state["completed"]
                        && doc["end"]["unapplied_tick"] == state["unapplied"]["tick"]
                        && steps[n - 1]["commit_ack_ms"] == state["last_commit_ack_ms"]
                );
            } else {
                let prior = if count == 0 {
                    &doc["birth"]
                } else {
                    &steps[count - 1]
                };
                ensure!(prior["commit_ack_ms"] == state["previous_commit_ack_ms"]);
                check_step(&steps[count], &derived[count], &frame, &state, count + 1)?;
                count += 1;
            }
        }
    }
    ensure!(
        count == n
            && seen == n + 1 + usize::from(case != "open")
            && steps.iter().filter(|s| s["commit_ack_ms"].is_u64()).count() == acks
            && steps
                .iter()
                .filter(|s| s["new_carriers"] == json!([]))
                .count()
                == held
            && steps
                .iter()
                .all(|s| s["wake_ms"].is_null() == (case == "incomplete")
                    && s["ecs_acquired_ms"].is_null() == (case == "incomplete"))
    );
    Ok(
        json!({"status":status,"samples":count,"matched_latent_bits":count*2048,
        "matched_input_bits":count*512,"held":held,"responses":acks}),
    )
}
