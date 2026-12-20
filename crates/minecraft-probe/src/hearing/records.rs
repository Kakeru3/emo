//! 照合済みの一窓を本人用の v2 原文へ写す。監査用の受信番号や生の音を
//! シリアライズせず、公開する項目だけを構成する。
use super::sound::{self, Location};
use crate::sight::Cell;
use azalea::protocol::packets::game::ClientboundSound as Sound;
use eyre::{Result, ensure, eyre};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ACTOR: &str = "HearingResident";
const POLICY: &str = concat!(
    "emo.hearing.reference.v1|java=26.3/777|azalea=d9735f79bb9837503eb4e72af2090d8c1ed2aee7",
    "|sound=119/167/4/2/1/bell|grid=1/8,4,floor|range=max_corner<=12",
    "|location=same:unknown,else:estimated+33/16,r4|confidence=1/2|eye=5.5,65.6,2.5",
    "|sight=own:100/70/32|body=java777.points20.v1|inventory=java.777.player_menu:own_body",
    "|clock=20Hz/100ms|ids=projected-v1"
);

pub fn policy_digest() -> String {
    let hex: String = Sha256::digest(POLICY.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// 本人に渡すのはこの列と末尾の frame だけ。各要素は独立の UTF-8 JSON。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bundle {
    pub sounds: Vec<Vec<u8>>,
    pub frame: Vec<u8>,
}

fn bytes(mut record: Value) -> Result<Vec<u8>> {
    // 生成時に限り、入れ子も辞書順に固定する。配列の受信順は保つ。
    record.sort_all_objects();
    let raw = serde_json::to_vec(&record).map_err(|_| eyre!("record encoding failed"))?;
    ensure!(raw.len() <= 1_048_576, "record too large");
    Ok(raw)
}

fn clock(tick: u64) -> Result<Value> {
    ensure!(matches!(tick, 100 | 102 | 104), "invalid hearing clock");
    // 同期値は三通りに限定済み。全時刻は v2 の安全な整数範囲内。
    let step = (tick - 100) / 2;
    let ms = step * 100;
    Ok(json!({
        "world_id": "hearing", "world_epoch": 1, "world_boot_id": "world1",
        "game_tick": tick, "world_sim_time_ms": tick * 50,
        "core_step": step, "sim_time_ms": ms,
        "received_at": format!("2026-12-21T00:00:00.{ms:03}Z")
    }))
}

fn record(kind: &str, stream: &str, seq: usize, clock: Value, digest: &str) -> Value {
    json!({
        "schema_version": 2, "kind": kind, "record_id": format!("{stream}.boot1.{seq}"),
        "identity": {"agent_id": ACTOR, "branch_id": "reference", "run_id": "run1"},
        "source": {"source_id": stream, "source_boot_id": "boot1", "source_seq": seq},
        "clock": clock, "perception_policy_digest": digest
    })
}

fn position<T: Serialize>([x, y, z]: [T; 3]) -> Value {
    json!({"dimension": "minecraft:overworld", "x": x, "y": y, "z": z})
}

fn payload(location: Location) -> Value {
    let perceived = match location {
        Location::Unknown => json!({
            "location_quality": "unknown", "position": null, "position_error_radius_blocks": null
        }),
        Location::Estimated(p) => json!({
            "location_quality": "estimated", "position": position(p), "position_error_radius_blocks": 4
        }),
    };
    json!({"type": "sound", "sound_kind": "bell", "perceived_location": perceived, "confidence": 0.5})
}

fn visible(cells: &[Cell]) -> Result<Value> {
    ensure!(cells.len() <= 4096, "too many surfaces");
    let mut faces = Vec::with_capacity(cells.len());
    let mut previous: Option<[i32; 3]> = None;
    for cell in cells {
        // sight::view の位置順、実際の hit、本 profile の材質だけを認める。
        ensure!(
            previous.is_none_or(|p| p < cell.position)
                && cell.sample_hits > 0
                && matches!(cell.material.as_str(), "stone" | "gold_block"),
            "invalid surface"
        );
        previous = Some(cell.position);
        faces.push(json!({
            "position": position(cell.position), "material": cell.material,
            "source_event_id": "sight.boot1.1"
        }));
    }
    Ok(Value::Array(faces))
}

// 本人の身体・所持品は固定値への完全一致を受信側が確認してからここに来る。
// 欠測や別の profile に対する既定値としては使わない。
// HP と food はともに 20 点。java777.points20.v1 の 20 点満点で正規化済み。
fn body() -> Value {
    json!({
        "health_fraction": 1.0, "nutrition_fraction": 1.0,
        "satiety_fraction": null, "air_fraction": null,
        "alive": true, "grounded": true, "hurt_recently": false,
        "position": position([5.5, 64.0, 2.5]),
        "normalization_profile_id": "java777.points20.v1"
    })
}

fn inventory() -> Value {
    let slots: Vec<_> = (0..46)
        .map(|i| {
            json!({
                "slot_id": format!("slot.{i}"), "item_ref": null,
                "quantity": 0, "component_digest": null
            })
        })
        .collect();
    json!({
        "inventory_id": format!("own.{ACTOR}"), "owner_ref": ACTOR, "visibility": "own_body",
        "revision": 1, "observed_complete": true,
        "slot_layout_id": "java.777.player_menu", "slots": slots
    })
}

/// 受信側が主体・姿勢・時計・地形を検証した固定 profile 専用。
/// 第二戻り値は全入力音から採用後の 1 始まりの連番への対応。信頼側だけに保持する。
pub(super) fn render(
    sounds: &[(u64, Sound)],
    cells: &[Cell],
) -> Result<(Bundle, Vec<Option<usize>>)> {
    ensure!(sounds.len() <= 4096, "too many received sounds");
    let digest = policy_digest();
    let mut frame = record("perception_frame", "vision", 1, clock(104)?, &digest);
    frame["sensor_sequence"] = json!(1);
    frame["visible_cells"] = visible(cells)?;
    frame["entities"] = json!([]);
    frame["body"] = body();
    frame["own_inventory"] = inventory();

    let mut previous = 100;
    let mut mapping = Vec::with_capacity(sounds.len());
    let mut published = Vec::new();
    let mut refs = Vec::new();
    for (tick, sound) in sounds {
        ensure!(*tick >= previous, "hearing clock reversed");
        previous = *tick;
        let received = clock(*tick)?;
        let Some(location) = sound::project(sound)? else {
            mapping.push(None);
            continue;
        };
        // 32 件という後段の周期上限では切らない。窓の 65 件目で全体を失効させる。
        ensure!(published.len() < 64, "too many audible sounds");
        let seq = published.len() + 1;
        let mut observation = record("discrete_observation", "hearing", seq, received, &digest);
        observation["payload"] = payload(location);
        observation["observation_evidence_ids"] = json!([format!("cue.boot1.{seq}")]);
        refs.push(observation["record_id"].clone());
        published.push(bytes(observation)?);
        mapping.push(Some(seq));
    }
    frame["audible_event_refs"] = Value::Array(refs);
    let bundle = Bundle {
        sounds: published,
        frame: bytes(frame)?,
    };
    Ok((bundle, mapping))
}

#[cfg(test)]
mod tests;
