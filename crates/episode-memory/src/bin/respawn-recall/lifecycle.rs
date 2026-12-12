//! T05r is a closed, pinned history. Verify the two complete cycles before
//! allowing either historical reference point to release a remembered fact.
use super::{Episode, Query, Result, item_id, require, store::Entry};
use emo_contracts::{Contracts, sha256};
use postgres::Row;
use serde::Deserialize;
use serde_json::{Value, json};

fn number(value: &Value) -> Result<u64> {
    value.as_u64().ok_or_else(|| "missing counter".into())
}

fn inventory(slots: &Value) -> Result<()> {
    let slots = slots.as_array().ok_or("inventory")?;
    require(slots.len() == 46)?;
    for (index, slot) in slots.iter().enumerate() {
        let quantity = number(&slot["quantity"])?;
        let item = slot.get("item_ref").ok_or("missing item")?;
        require(
            slot["slot_id"] == format!("slot.{index}")
                && slot.get("component_digest") == Some(&Value::Null)
                && slot.as_object().is_some_and(|fields| fields.len() == 4)
                && ((item.is_null() && quantity == 0)
                    || (item.as_str().is_some_and(item_id) && quantity > 0)),
        )?;
    }
    Ok(())
}

fn check_absolute(input: &Value, after: u64, dead: bool) -> Result<()> {
    let packet = number(&input["packet_seq"])?;
    require(after < packet)?;
    let health = &input["absolute_health"];
    let pos = &input["absolute_pos"];
    let life = health[1].as_f64().ok_or("health")?;
    let source = if input["epoch"] == 1 {
        require(
            number(&input["health"][0])? == number(&health[0])?
                && input["health"][1].as_f64() == Some(life),
        )?;
        "set_health"
    } else {
        "own_living_metadata_9"
    };
    let inventory_seq = number(&input["absolute_inventory_seq"])?;
    require(
        (after + 1..=packet).contains(&number(&pos[0])?)
            && pos.as_array().is_some_and(|p| p.len() == 2)
            && pos[1].as_array().is_some_and(|xyz| {
                xyz.len() == 3 && xyz.iter().all(|x| x.as_f64().is_some_and(f64::is_finite))
            })
            && (after + 1..=packet).contains(&number(&health[0])?)
            && health[2] == source
            && life.is_finite()
            && if dead { life == 0. } else { life > 0. },
    )?;
    require(
        inventory_seq > after
            && (inventory_seq..=packet).contains(&number(&input["inventory_seq"])?),
    )?;
    inventory(&input["slots"])
}

pub(super) fn verify(history: &[Entry], q: &Query) -> Result<Episode> {
    require(history.len() == 12 && matches!(q.revision, 6 | 12))?;
    let origin = &history[0];
    let first = &origin.input;
    let session = first["source_session"].as_str().ok_or("session")?;
    require(!session.is_empty() && session != q.branch)?;
    let memory = json!({"kind":"observed_episode","source_session":session,
        "own_inventory_before_first_death":first["slots"],"position":first["absolute_pos"],
        "packet_seq":first["packet_seq"]});
    let mut previous = 0;
    let mut elapsed = 0;
    for (i, entry) in history.iter().enumerate() {
        let rev = i + 1;
        let f = &entry.frame;
        let o = &entry.input;
        let stage = i % 6;
        let cycle = i / 6;
        let epoch = [1, 2, 2, 3, 3, 3][stage] + 2 * cycle;
        let phase = [
            "alive",
            "dead",
            "respawn_committed",
            "recovering",
            "resynchronized",
            "alive",
        ][stage];
        let packet = number(&o["packet_seq"])?;
        let time = number(&o["monotonic_ms"])?;
        require(
            f["version"] == 1
                && f["revision"] == rev
                && f["agent"] == q.agent
                && f["branch"] == q.branch
                && f["observation_id"] == format!("obs.{rev}")
                && f["phase"] == phase
                && f["embodiment_epoch"] == epoch
                && o["epoch"] == epoch
                && o["actor"] == q.agent
                && f["source_session"] == session
                && o["source_session"] == session
                && f["retained_memory"] == memory
                && f["death_event_id"] == o["death_event_id"]
                && f.get("scheduled_action").is_some_and(|v| {
                    if matches!(rev, 3 | 7 | 9) {
                        v.is_object()
                    } else {
                        v.is_null()
                    }
                })
                && time > elapsed
                && if stage == 4 {
                    packet == previous
                } else {
                    packet > previous
                },
        )?;
        let recovered = stage >= 3 || rev == 7;
        let sent = cycle + usize::from(stage >= 3);
        require(
            o["normal_admitted"] == matches!(stage, 0 | 5)
                && o["resynced"] == recovered
                && o["enqueued"] == recovered
                && o["outbound_respawn_packets"] == sent,
        )?;
        let after = if rev == 1 {
            require(
                o.get("death_seq") == Some(&Value::Null)
                    && o.get("death_event_id") == Some(&Value::Null)
                    && f.get("death_event_id") == Some(&Value::Null)
                    && o.get("respawn_seq") == Some(&Value::Null),
            )?;
            0
        } else {
            let start = if rev <= 7 { 0 } else { 6 };
            let death = number(&o["death_seq"])?;
            require(
                death == number(&history[start + 1].input["death_seq"])?
                    && death > number(&history[start].input["packet_seq"])?
                    && death <= packet
                    && o["death_event_id"] == format!("{session}.death.{death}"),
            )?;
            if recovered {
                let respawn = number(&o["respawn_seq"])?;
                require(
                    respawn == number(&history[start + 3].input["respawn_seq"])?
                        && respawn > number(&history[start + 2].input["packet_seq"])?
                        && respawn <= packet
                        && o.get("health") == Some(&Value::Null)
                        && (rev == 7 || o.get("game_time") == Some(&Value::Null)),
                )?;
                respawn
            } else {
                require(
                    o.get("respawn_seq") == Some(&Value::Null)
                        && number(&o["health"][0])? == death
                        && o["health"][1].as_f64() == Some(0.)
                        && number(&o["absolute_health"][0])? >= death,
                )?;
                0
            }
        };
        check_absolute(o, after, matches!(stage, 1 | 2))?;
        previous = packet;
        elapsed = time;
    }

    let at = &history[usize::from(q.revision) - 1];
    Ok(Episode {
        retained: at.frame["retained_memory"].clone(),
        provenance: json!({"agent":q.agent,"branch":q.branch,"origin":"observed",
            "source_session":session,"packet_seq":first["packet_seq"],
            "original":{"revision":1,"commit_id":"frame.1","sha256":origin.frame_hash,
                "embodiment_epoch":origin.frame["embodiment_epoch"]},
            "input":{"record_id":origin.frame["observation_id"],"sha256":origin.input_hash,
                "embodiment_epoch":first["epoch"]},
            "reference":{"revision":q.revision,"commit_id":format!("frame.{}",q.revision),
                "sha256":at.frame_hash,"embodiment_epoch":at.frame["embodiment_epoch"]}}),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LookEvidence {
    accepted: Accepted,
    server_rotation: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    ok: Look,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Look {
    enqueued_once: String,
    position_packet_seq: u64,
    expected_yaw: f64,
    expected_pitch: f64,
}

fn look_receipt(data: &[u8], entry: &Entry) -> Result<()> {
    let result: LookEvidence = serde_json::from_slice(data)?;
    let look = result.accepted.ok;
    let prefix = format!(
        "{} has the following entity data: [",
        entry.frame["agent"].as_str().ok_or("agent")?
    );
    let (yaw, pitch) = result
        .server_rotation
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix("f]"))
        .and_then(|s| s.split_once("f, "))
        .ok_or("angles")?;
    let delta = (yaw.parse::<f64>()? - look.expected_yaw + 180.).rem_euclid(360.) - 180.;
    require(
        look.enqueued_once == "look.3"
            && entry.input["absolute_pos"][0] == look.position_packet_seq
            && (look.expected_yaw - 270.).abs() < 0.1
            && look.expected_pitch.abs() < 0.1
            && delta.abs() < 0.1
            && (pitch.parse::<f64>()? - look.expected_pitch).abs() < 0.1,
    )
}

pub(super) fn receipt(
    history: &[Entry],
    rev: usize,
    epoch: Option<i64>,
    data: Option<&[u8]>,
) -> Result<()> {
    match (rev, epoch, data) {
        (3, Some(1), Some(bytes)) => {
            require(sha256(bytes) == format!("sha256:{}", history[3].input_hash))
        }
        (7, Some(1), Some(bytes)) => look_receipt(bytes, &history[6]),
        (9, None, None) => Ok(()), // UNKNOWN, even after absolute state has been reacquired
        _ => Err("receipt".into()),
    }
}

pub(super) fn actions(history: &[Entry], rows: &[Row]) -> Result<()> {
    require(rows.len() == 3)?;
    let contracts = Contracts::new()?;
    for (i, rev) in [3, 7, 9].into_iter().enumerate() {
        let row = &rows[i];
        let entry = &history[rev - 1];
        let f = &entry.frame;
        let o = &entry.input;
        let payload: &[u8] = row.try_get(2)?;
        let id = row.try_get::<_, &str>(1)?;
        require(
            row.try_get::<_, i64>(0)? == rev as i64
                && id == ["respawn.2", "look.3", "respawn.4"][i]
                && sha256(payload) == format!("sha256:{}", row.try_get::<_, &str>(3)?)
                && row.try_get::<_, i64>(4)? == 1
                && row.try_get::<_, i64>(5)? == (i + 1) as i64
                && row.try_get::<_, &str>(6)? == "gateway_boundary",
        )?;
        // T05r writes the identical compact v2 bytes as the last member of the pinned frame.
        let frame_bytes: &[u8] = row.try_get(9)?;
        require(
            frame_bytes
                .strip_suffix(b"}")
                .and_then(|b| b.strip_suffix(payload))
                .is_some_and(|prefix| prefix.ends_with(br#","scheduled_action":"#)),
        )?;
        let action = contracts.validate_record(
            "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent",
            payload,
        )?;
        let identity = &action["identity"];
        let state = &action["state"];
        let source = &action["source"];
        let clock = &action["clock"];
        let command = &action["command"];
        require(
            action == f["scheduled_action"]
                && action["action_id"] == id
                && action["record_id"] == format!("intent.{id}")
                && action["step_id"] == format!("step.{id}")
                && action["parent_intent_id"] == format!("lifecycle.{}", o["epoch"])
                && action["embodiment_epoch"] == o["epoch"]
                && identity["agent_id"] == f["agent"]
                && identity["branch_id"] == f["branch"]
                && identity["run_id"] == f["branch"]
                && state["agent_id"] == f["agent"]
                && state["branch_id"] == f["branch"]
                && state["state_revision"] == rev - 1
                && state["writer_epoch"] == 1
                && state["model_bundle_id"] == "reference.lifecycle"
                && source["source_id"] == "ordinary.lifecycle"
                && source["source_boot_id"] == f["branch"]
                && source["source_seq"] == rev
                && clock["world_id"] == "private.fixture"
                && clock["world_epoch"] == 1
                && clock["world_boot_id"] == f["branch"]
                && clock["game_tick"] == o["game_time"]
                && action["not_before_game_tick"] == o["game_time"]
                && clock["core_step"] == rev - 1,
        )?;
        if rev == 7 {
            let pos = &o["absolute_pos"][1];
            let target = &command["position"];
            require(
                command["type"] == "look_at"
                    && target["dimension"] == "minecraft:overworld"
                    && target["x"].as_f64() == Some(pos[0].as_f64().ok_or("x")? + 2.)
                    && target["y"].as_f64() == Some(pos[1].as_f64().ok_or("y")? + 1.62)
                    && target["z"] == pos[2],
            )?;
        } else {
            require(
                command["type"] == "respawn"
                    && command["death_event_id"] == o["death_event_id"]
                    && command["dead_embodiment_epoch"] == o["epoch"],
            )?;
        }
        receipt(history, rev, row.try_get(7)?, row.try_get(8)?)?;
    }
    Ok(())
}
