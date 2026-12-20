//! Independent reference calculation. No calls to the receiver's projection
//! or sight implementation. The scene has just two potential first surfaces.
use super::{POLICY, fixture::Ring};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const DIM: &str = "minecraft:overworld";
const EAR: [i32; 3] = [440, 5248, 200];

// All operands here are small, private fixture values in 1/80 blocks.
pub(super) fn farthest(origin: [i32; 3], ear: [i32; 3]) -> i32 {
    let mut far = 0;
    for corner in 0..8 {
        let mut distance = 0;
        for axis in 0..3 {
            let offset = if corner & (1 << axis) == 0 { 0 } else { 4 };
            distance += (80 * (origin[axis] + offset) - ear[axis]).pow(2);
        }
        far = far.max(distance);
    }
    far
}

fn identity() -> Value {
    json!({"agent_id":"HearingResident","branch_id":"reference","run_id":"run1"})
}

fn clock(tick: u64) -> Value {
    let step = (tick - 100) / 2;
    json!({"world_id":"hearing","world_epoch":1,"world_boot_id":"world1","game_tick":tick,
        "world_sim_time_ms":tick*50,"core_step":step,"sim_time_ms":step*100,
        "received_at":format!("2026-12-21T00:00:00.{step}00Z")})
}

pub(super) fn observation(ring: &Ring, n: usize) -> Option<Value> {
    let origin = ring.grid.map(|r| 4 * (f64::from(r) / 32.).floor() as i32);
    if farthest(origin, EAR) > 921600 {
        return None;
    }
    let location = if (0..3).all(|i| (80 * origin[i]..80 * origin[i] + 320).contains(&EAR[i])) {
        json!({"location_quality":"unknown","position":null,"position_error_radius_blocks":null})
    } else {
        let [x, y, z] = origin.map(|a| f64::from(16 * a + 33) / 16.);
        json!({"location_quality":"estimated","position":{"dimension":DIM,"x":x,"y":y,"z":z},
            "position_error_radius_blocks":4})
    };
    Some(json!({
        "schema_version":2,"kind":"discrete_observation","record_id":format!("hearing.boot1.{n}"),
        "identity":identity(),"clock":clock(ring.tick),
        "source":{"source_id":"hearing","source_boot_id":"boot1","source_seq":n},
        "payload":{"type":"sound","sound_kind":"bell","confidence":0.5,"perceived_location":location},
        "observation_evidence_ids":[format!("cue.boot1.{n}")],"perception_policy_digest":POLICY
    }))
}

// Intersect rays with z=7. At that depth x is always inside the wall's
// width. Downward rays below the wall have already hit the floor at y=64.
// Upward rays above the wall cannot return. No sample hits a voxel edge.
fn positions() -> BTreeSet<[i32; 3]> {
    let mut cells = BTreeSet::new();
    for h in (-50..=50).step_by(2) {
        let bearing = f64::from(h).to_radians();
        let horizontal = 4.5 / bearing.cos();
        for v in (-35..=35).step_by(2) {
            let slope = f64::from(v).to_radians().tan();
            let height = 65.6 - horizontal * slope;
            let x = |d: f64| (5.5 - bearing.sin() * d).floor() as i32;
            if height < 64. {
                let d = 1.6 / slope;
                cells.insert([x(d), 63, (2.5 + bearing.cos() * d).floor() as i32]);
            } else if height < 67. {
                cells.insert([x(horizontal), height.floor() as i32, 7]);
            }
        }
    }
    cells
}

pub(super) fn frame(gold: bool, count: usize) -> Value {
    let visible: Vec<_> = positions().into_iter().map(|[x, y, z]| {
        let material = if gold && [x, y, z] == [5, 65, 7] { "gold_block" } else { "stone" };
        json!({"material":material,"position":{"x":x,"y":y,"z":z,"dimension":DIM},"source_event_id":"sight.boot1.1"})
    }).collect();
    let slots: Vec<_> = (0..46)
        .map(|i| {
            json!({
                "slot_id": format!("slot.{i}"), "item_ref": null,
                "quantity": 0, "component_digest": null
            })
        })
        .collect();
    let refs: Vec<_> = (1..=count).map(|n| format!("hearing.boot1.{n}")).collect();
    json!({
        "schema_version":2,"kind":"perception_frame","record_id":"vision.boot1.1",
        "identity":identity(),"clock":clock(104),"perception_policy_digest":POLICY,
        "source":{"source_id":"vision","source_boot_id":"boot1","source_seq":1},"sensor_sequence":1,
        "body":{"normalization_profile_id":"java777.points20.v1","position":{"x":5.5,"y":64.0,"z":2.5,"dimension":DIM},
          "health_fraction":1.0,"nutrition_fraction":1.0,"satiety_fraction":null,"air_fraction":null,
          "alive":true,"grounded":true,"hurt_recently":false},
        "own_inventory":{"inventory_id":"own.HearingResident","owner_ref":"HearingResident","revision":1,
            "visibility":"own_body","observed_complete":true,"slot_layout_id":"java.777.player_menu","slots":slots},
        "entities":[],"visible_cells":visible,"audible_event_refs":refs
    })
}
