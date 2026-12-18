//! Only measured, closed intervals can supply a base for another boot.
use super::*;
use reception::Point;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Interval {
    pub a: u64,
    pub z: u64,
    pub step_ms: u64,
    pub base_ms: u64,
}
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .filter(|n| *n <= SAFE)
        .ok_or_else(|| eyre!("world millisecond overflow"))
}
impl Interval {
    pub fn closed(l: &native::Ledger, base_ms: u64) -> Result<Self> {
        ensure!(
            l.closed >= l.stopped
                && l.stopped >= l.opened
                && l.opened > 0
                && l.age == l.ticks
                && l.ticks > 0
                && l.first == 0
                && l.width == 50_000_000,
            "unqualified interval"
        );
        let step_ms = u64::try_from(l.width)? / 1_000_000;
        let s = Self {
            a: l.first.try_into()?,
            z: l.age.try_into()?,
            base_ms,
            step_ms,
        };
        s.at(s.z)?;
        Ok(s)
    }
    pub fn at(self, g: u64) -> Result<u64> {
        ensure!(
            g <= self.z && self.z <= SAFE && self.step_ms > 0,
            "unobserved tick"
        );
        let elapsed = g
            .checked_sub(self.a)
            .and_then(|n| n.checked_mul(self.step_ms))
            .ok_or_else(|| eyre!("tick range or overflow"))?;
        add(self.base_ms, elapsed)
    }
}
fn utc(at: Stamp) -> Result<String> {
    Ok(chrono::DateTime::from_timestamp_millis(at.utc_ms)
        .ok_or_else(|| eyre!("invalid UTC"))?
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}
pub fn inventory(plan: &Plan, point: &Point, interval: Interval) -> Result<Value> {
    let cut = &point.cut;
    let slots=cut.slots.iter().enumerate().map(|(i,_)|json!({"slot_id":format!("slot.{i}"),"item_ref":null,"quantity":0,"component_digest":null})).collect::<Vec<_>>();
    let revision = cut
        .slots
        .iter()
        .map(|s| s.0)
        .max()
        .ok_or_else(|| eyre!("missing revision"))?;
    Ok(json!({
        "schema_version":2,"kind":"inventory_snapshot","record_id":format!("inventory.{}.{}",plan.source,cut.index),
        "identity":{"agent_id":ACTOR,"branch_id":plan.branch,"run_id":plan.run},
        "source":{"source_id":"inventory","source_boot_id":plan.source,"source_seq":cut.index},
        "clock":{"world_id":plan.world,"world_epoch":1,"world_boot_id":plan.boot,"game_tick":cut.game_time,
            "world_sim_time_ms":interval.at(cut.game_time)?,"core_step":0,"sim_time_ms":0,"received_at":utc(point.ingested)?},
        "inventory":{"inventory_id":format!("own.{ACTOR}"),"owner_ref":ACTOR,"visibility":"own_body",
            "revision":revision,"slot_layout_id":"java.777.player_menu","slots":slots,"observed_complete":true},
        "perception_policy_digest":format!("sha256:{}",hash(include_bytes!("player.rs")))
    }))
}

pub fn boundary(a: Interval, end: u64, b: Interval, start: u64) -> Result<Value> {
    let tail = a
        .at(a.z)?
        .checked_sub(a.at(end)?)
        .ok_or_else(|| eyre!("negative A tail"))?;
    let head = b
        .at(start)?
        .checked_sub(b.base_ms)
        .ok_or_else(|| eyre!("negative B head"))?;
    let gap = add(tail, head)?;
    ensure!(
        tail > 0 && head > 0 && b.base_ms == a.at(a.z)? && add(a.at(end)?, gap)? == b.at(start)?,
        "nonpositive or discontinuous restart"
    );
    Ok(json!({"tail_ms":tail,"head_ms":head,"world_delta_ms":gap,"stopped_wall_ms_added":0}))
}
pub fn gap(plan: &Plan, last: &Value, first: &Value) -> Value {
    let clock = &last["clock"];
    json!({
        "schema_version":2,"kind":"observation_gap","record_id":format!("pause.{}",plan.run),
        "identity":first["identity"],"source":{"source_id":"pause","source_boot_id":plan.run,"source_seq":1},
        "clock":first["clock"],"last_observed_game_tick":clock["game_tick"],"last_observed_sim_time_ms":clock["sim_time_ms"],
        "reason":"planned_pause","last_observed_clock":clock,"last_confirmed_source":last["source"],
        "first_available_source":first["source"],"unobserved_events_imported_as_experience":false
    })
}
/// Keep the independently executed contract checker away from the player.
pub fn validate(root: &Path, records: &[Value], contracts: &str, issue: bool) -> Result<()> {
    let bin = setting("CONTRACTS")?;
    let pinned = File::open(&bin)?;
    ensure!(
        digest(&machine::image(&pinned))? == contracts,
        "contract binary changed"
    );
    let dir = root.join("records");
    if issue {
        mkdir(&dir)?;
    }
    ensure!(records.len() == 5, "record count");
    for (name, record) in ["A1", "A2", "gap", "B1", "B2"].iter().zip(records) {
        let path = dir.join(format!("{name}.json"));
        if issue {
            write_new(&path, record)?;
        }
        same(&path, record)?;
        let schema = if *name == "gap" {
            "ObservationGap"
        } else {
            "InventorySnapshot"
        };
        let urn = format!("urn:emotion-ai:contracts:2026-12-08-v2#/$defs/{schema}");
        let output = std::process::Command::new(machine::image(&pinned))
            .env_clear()
            .args(["record", &urn])
            .arg(&path)
            .output()?;
        ensure!(
            output.status.success()
                && output.stdout == format!("valid {urn}\n").as_bytes()
                && output.stderr.is_empty(),
            "contract rejected {name}"
        );
    }
    ensure!(fs::read_dir(dir)?.count() == 5, "unregistered projection");
    Ok(())
}
