use super::*;
use crate::hearing::sound::bell;

const EXPECTED_POLICY: &str =
    "sha256:1a1b15f8515d2c278f84708a5be0f08d572db6a358691dbb24e8432313e1163f";

fn parse(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn face(position: [i32; 3]) -> Cell {
    Cell {
        position,
        material: "stone".into(),
        sample_hits: 23,
    }
}

#[test]
fn frame_has_only_projected_surface_body_and_absolute_slots() {
    assert_eq!(policy_digest(), EXPECTED_POLICY);
    let (bundle, mapping) = render(&[], &[face([5, 65, 7])]).unwrap();
    assert!(mapping.is_empty() && bundle.sounds.is_empty());
    let frame = parse(&bundle.frame);
    assert_eq!(frame["perception_policy_digest"], EXPECTED_POLICY);
    assert_eq!(
        frame["source"],
        json!({
            "source_id": "vision", "source_boot_id": "boot1", "source_seq": 1
        })
    );
    assert_eq!(frame["sensor_sequence"], 1);
    assert_eq!(frame["record_id"], "vision.boot1.1");
    assert_eq!(frame["audible_event_refs"], json!([]));
    assert_eq!(frame["entities"], json!([]));
    assert_eq!(
        frame["visible_cells"],
        json!([{
            "source_event_id": "sight.boot1.1", "material": "stone",
            "position": {"x": 5, "y": 65, "z": 7, "dimension": "minecraft:overworld"}
        }])
    );
    assert_eq!(
        frame["body"],
        json!({
            "normalization_profile_id": "java777.points20.v1",
            "health_fraction": 1.0, "nutrition_fraction": 1.0,
            "satiety_fraction": null, "air_fraction": null,
            "grounded": true, "hurt_recently": false, "alive": true,
            "position": {"x": 5.5, "y": 64.0, "z": 2.5, "dimension": "minecraft:overworld"}
        })
    );
    let inventory = &frame["own_inventory"];
    assert_eq!(inventory["inventory_id"], "own.HearingResident");
    assert_eq!(inventory["owner_ref"], "HearingResident");
    assert_eq!(inventory["slot_layout_id"], "java.777.player_menu");
    assert_eq!(inventory["visibility"], "own_body");
    assert!(inventory["observed_complete"] == true);
    assert_eq!(inventory["revision"], 1);
    let slots = inventory["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 46);
    for (i, slot) in slots.iter().enumerate() {
        assert_eq!(
            *slot,
            json!({
                "slot_id": format!("slot.{i}"), "item_ref": null,
                "quantity": 0, "component_digest": null
            })
        );
    }
}

#[test]
fn each_accepted_sound_uses_its_reception_clock_and_projected_sequence() {
    let u = bell([5.5, 65.5, 3.5], 11).unwrap();
    let e = bell([5.5, 65.5, 9.5], 22).unwrap();
    let far = bell([12.5, 65.5, 9.5], 33).unwrap();
    let sounds = [
        (100, far.clone()),
        (100, u),
        (100, e.clone()),
        (102, far),
        (102, e.clone()),
        (104, e),
    ];
    let (bundle, mapping) = render(&sounds, &[]).unwrap();
    assert_eq!(mapping, [None, Some(1), Some(2), None, Some(3), Some(4)]);
    assert_eq!(bundle.sounds.len(), 4);
    let frame = parse(&bundle.frame);
    assert_eq!(
        frame["audible_event_refs"],
        json!([
            "hearing.boot1.1",
            "hearing.boot1.2",
            "hearing.boot1.3",
            "hearing.boot1.4"
        ])
    );
    for (i, tick, ms, step, sim, at) in [
        (0, 100, 5000, 0, 0, "2026-12-21T00:00:00.000Z"),
        (1, 100, 5000, 0, 0, "2026-12-21T00:00:00.000Z"),
        (2, 102, 5100, 1, 100, "2026-12-21T00:00:00.100Z"),
        (3, 104, 5200, 2, 200, "2026-12-21T00:00:00.200Z"),
    ] {
        let row = parse(&bundle.sounds[i]);
        assert_eq!(row["record_id"], frame["audible_event_refs"][i]);
        assert_eq!(
            row["source"],
            json!({
                "source_id": "hearing", "source_boot_id": "boot1", "source_seq": i+1
            })
        );
        assert_eq!(row["identity"], frame["identity"]);
        assert_eq!(row["perception_policy_digest"], EXPECTED_POLICY);
        assert_eq!(
            row["observation_evidence_ids"],
            json!([format!("cue.boot1.{}", i + 1)])
        );
        assert_eq!(
            row["clock"],
            json!({
                "world_id": "hearing", "world_epoch": 1, "world_boot_id": "world1",
                "game_tick": tick, "world_sim_time_ms": ms,
                "core_step": step, "sim_time_ms": sim, "received_at": at
            })
        );
        if tick == 104 {
            assert_eq!(row["clock"], frame["clock"]);
        }
        let location = if i == 0 {
            json!({"location_quality": "unknown", "position": null, "position_error_radius_blocks": null})
        } else {
            json!({
                "location_quality": "estimated", "position_error_radius_blocks": 4,
                "position": {"x": 6.0625, "y": 66.0625, "z": 10.0625, "dimension": "minecraft:overworld"}
            })
        };
        assert_eq!(
            row["payload"],
            json!({
                "type": "sound", "sound_kind": "bell", "confidence": 0.5,
                "perceived_location": location
            })
        );
    }
}

#[test]
fn invalid_or_reversed_clock_and_invalid_far_sound_void_the_window() {
    let heard = bell([5.5, 65.5, 9.5], 1).unwrap();
    let mut far = bell([12.5, 65.5, 9.5], 2).unwrap();
    for tick in [0, 100, 103, 106, u64::MAX] {
        assert!(render(&[(102, heard.clone()), (tick, far.clone())], &[]).is_err());
    }
    far.volume = 1.0;
    assert!(render(&[(100, heard), (102, far)], &[]).is_err());
}

#[test]
fn complete_sound_sequence_or_no_bundle() {
    let item = (100, bell([5.5, 65.5, 9.5], 1).unwrap());
    for n in [32, 33, 64] {
        let (bundle, mapping) = render(&vec![item.clone(); n], &[]).unwrap();
        assert_eq!(bundle.sounds.len(), n);
        let frame = parse(&bundle.frame);
        assert_eq!(frame["audible_event_refs"].as_array().unwrap().len(), n);
        for (i, raw) in bundle.sounds.iter().enumerate() {
            let row = parse(raw);
            assert_eq!(row["source"]["source_seq"], i + 1);
            assert_eq!(frame["audible_event_refs"][i], row["record_id"]);
        }
        assert_eq!(mapping, (1..=n).map(Some).collect::<Vec<_>>());
    }
    assert!(render(&vec![item; 65], &[]).is_err());
}

#[test]
fn distinct_visible_surfaces_and_serialized_size_at_limits() {
    let mut cells: Vec<_> = (0..4096)
        .map(|i| face([i / 256, 64 + i / 16 % 16, i % 16]))
        .collect();
    let (bundle, _) = render(&[], &cells).unwrap();
    assert_eq!(
        parse(&bundle.frame)["visible_cells"]
            .as_array()
            .unwrap()
            .len(),
        4096
    );
    cells.push(face([16, 64, 0]));
    assert!(render(&[], &cells).is_err());
    assert!(render(&[], &[face([5, 65, 7]), face([5, 65, 7])]).is_err());
    // JSON の引用符も原文の長さに含める。
    let limit = 1024 * 1024;
    assert_eq!(
        bytes(Value::String("a".repeat(limit - 2))).unwrap().len(),
        limit
    );
    assert!(bytes(Value::String("a".repeat(limit - 1))).is_err());
}

#[test]
fn compact_utf8_with_sorted_nested_keys_and_unchanged_array_order() {
    let value = json!({"z": [{"b": 2, "a": 1}, 0], "a": "鐘"});
    assert_eq!(
        bytes(value).unwrap(),
        r#"{"a":"鐘","z":[{"a":1,"b":2},0]}"#.as_bytes()
    );
}
