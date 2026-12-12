//! Private read-only transfer to the loopback HUD viewer. Do not expose the
//! whole snapshot, actor UUID, host, terminal error text or unapplied payload.
use super::*;
use serde::Serialize;

#[derive(Serialize)]
struct Document {
    #[serde(flatten)]
    metadata: Value,
    steps: Vec<Row>,
}
#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    metadata: Value,
    input_bits: Vec<u32>,
    latent_bits: [Vec<u32>; 3],
}

fn row(step: Step) -> Row {
    let s = step.sample;
    let tick = s.tick;
    Row {
        metadata: json!({
            "revision":tick+1, "tick":tick, "commit_id":format!("step.{tick}"),
            "state_sha256":step.state_sha, "snapshot_sha256":step.snapshot_sha,
            "input_sha256":step.input_sha, "source_sha256":step.source_sha,
            "source_chain":step.chain, "applied":step.applied, "slot_reads":step.slot_reads,
            "sample_id":s.sample_id, "watermark":s.watermark, "carrier":s.carrier, "new_carriers":s.new_carriers,
            "origin_ms":s.origin_ms, "wake_ms":s.timing.as_ref().map(|t|t.wake_ms),
            "ecs_acquired_ms":s.timing.map(|t|t.ecs_acquired_ms), "capture_ms":s.capture_ms,
            "read_ms":step.read_ms, "model_started_ms":step.started, "model_finished_ms":step.finished,
            "commit_ack_ms":step.ack, "received_unix_us":step.received_unix_us,
            "group_updates":step.counts, "logical_last_update_ms":step.clocks,
            "updated":decode::PERIOD.map(|p|tick % p == 0)
        }),
        input_bits: step.input_bits,
        latent_bits: step
            .h
            .map(|values| values.into_iter().map(f32::to_bits).collect()),
    }
}

/// Return a complete, verified local observer document or no bytes at all.
pub fn hud_history(source: &Path, pin: &str) -> Result<Vec<u8>> {
    let mut history = History::default();
    let input = verify_with(source, pin, |reg, cols| history.visit(reg, cols))?;
    ensure!(!history.steps.is_empty(), "no committed sample");
    let end = history.end.map(|e| {
        json!({
            "revision":e["revision"], "commit_id":e["commit_id"], "state_sha256":e["state_sha256"],
            "completed":e["state"]["completed"], "unapplied_tick":e["state"]["unapplied"]["tick"]
        })
    });
    let status = match &end {
        None => "open_prefix",
        Some(e) if e["completed"] == true => "complete",
        Some(_) => "incomplete",
    };
    let document = Document {
        metadata: json!({
            "format":"emo.hud-history.v1", "source_manifest_sha256":pin, "source":input.registration,
            "identity":history.identity, "passes":1,
            "value_scale":"stored recurrent state (dimensionless IEEE binary32)",
            "birth":history.birth, "end":end, "status":status, "samples":history.steps.len()
        }),
        steps: history.steps.into_iter().map(row).collect(),
    };
    Ok(serde_json::to_vec(&document)?)
}
