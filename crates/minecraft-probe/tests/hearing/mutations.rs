//! Even a self-consistent copy is only a candidate. The actual receiver
//! still holds the original evidence and checks the complete publication.
use super::*;

fn reject(sample: &Capture, copy: Bundle) {
    let digests = hashes(&copy);
    assert_ne!(digests, hashes(sample.published()));
    // Even hashes independently recomputed on each tampered record
    // pass a copy-local integrity check. They are absent from the trust API.
    for (raw, digest) in copy.sounds.iter().chain([&copy.frame]).zip(digests) {
        use sha2::{Digest, Sha256};
        assert_eq!(digest.len(), 64);
        let bytes = Sha256::digest(raw);
        for (pair, byte) in digest
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .zip(bytes.iter())
        {
            assert_eq!(
                u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap(),
                *byte
            );
        }
    }
    assert!(sample.verify(&copy).is_err());
    sample.verify(sample.published()).unwrap();
}

fn edit(bytes: &mut Vec<u8>, pointer: &str, replacement: Value) {
    let mut record = value(bytes);
    let field = record.pointer_mut(pointer).unwrap();
    assert_ne!(*field, replacement);
    *field = replacement;
    record.sort_all_objects();
    *bytes = serde_json::to_vec(&record).unwrap();
}

#[test]
fn rehashed_sound_and_evidence_changes_are_rejected() -> Result<()> {
    let bell = ring(E, 12)?;
    let Packet::Sound(raw) = &bell else {
        unreachable!()
    };
    let private_hash = format!("sha256:{}", hash(&sound::encode(raw)?));
    let sample = take(vec![bell, ring(U, 42)?])?;
    let original = sample.published();
    for (path, v) in [
        ("/schema_version", json!(1)),
        ("/kind", json!("other")),
        ("/record_id", json!("hearing.boot1.2")),
        ("/identity/agent_id", json!("Peer")),
        ("/identity/branch_id", json!("fork")),
        ("/identity/run_id", json!("run2")),
        ("/source/source_id", json!("vision")),
        ("/source/source_boot_id", json!("boot2")),
        ("/source/source_seq", json!(2)),
        ("/clock/world_id", json!("nether")),
        ("/clock/world_epoch", json!(2)),
        ("/clock/world_boot_id", json!("world2")),
        ("/clock/game_tick", json!(102)),
        ("/clock/world_sim_time_ms", json!(5100)),
        ("/clock/core_step", json!(1)),
        ("/clock/sim_time_ms", json!(100)),
        ("/clock/received_at", json!("2026-12-21T00:00:00.100Z")),
        ("/clock", value(&original.frame)["clock"].clone()),
        ("/observation_evidence_ids", json!([])),
        ("/observation_evidence_ids/0", json!("cue.boot1.2")),
        ("/perception_policy_digest", json!(private_hash)),
        ("/payload/confidence", json!(1.0)),
        ("/payload/sound_kind", json!("other")),
        (
            "/payload/perceived_location/location_quality",
            json!("observed"),
        ),
        (
            "/payload/perceived_location/position_error_radius_blocks",
            json!(0),
        ),
        (
            "/payload/perceived_location/position",
            json!({"x":5.5,"y":65.5,"z":9.5,"dimension":"minecraft:overworld"}),
        ),
    ] {
        let mut copy = original.clone();
        edit(&mut copy.sounds[0], path, v);
        reject(&sample, copy);
    }
    let mut copy = original.clone();
    copy.sounds[0].push(b' ');
    reject(&sample, copy);
    let mut copy = original.clone();
    copy.sounds.swap(0, 1);
    reject(&sample, copy);
    let mut copy = original.clone();
    copy.sounds[1] = copy.sounds[0].clone();
    reject(&sample, copy);
    // A coherent truncation is valid in a different window.
    let shorter = take(vec![ring(E, 12)?])?;
    reject(&sample, shorter.published().clone());
    Ok(())
}

#[test]
fn frame_metadata_body_surfaces_and_references_are_bound_to_this_window() -> Result<()> {
    let sample = take(vec![ring(E, 2)?, ring(U, 1)?])?;
    for (path, v) in [
        ("/identity/agent_id", json!("Peer")),
        ("/source/source_boot_id", json!("boot2")),
        ("/clock/world_boot_id", json!("world2")),
        ("/sensor_sequence", json!(2)),
        (
            "/perception_policy_digest",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("/audible_event_refs", json!(["hearing.boot1.1"])),
        (
            "/audible_event_refs",
            json!(["hearing.boot1.1", "hearing.boot1.1"]),
        ),
        (
            "/audible_event_refs",
            json!(["hearing.boot1.2", "hearing.boot1.1"]),
        ),
        ("/audible_event_refs/0", json!("hearing.boot1.3")),
        ("/body/health_fraction", json!(0.5)),
        ("/own_inventory/slots/0/quantity", json!(1)),
        ("/visible_cells/0/source_event_id", json!("sight.boot1.2")),
        ("/visible_cells/0/material", json!("gold_block")),
    ] {
        let mut copy = sample.published().clone();
        edit(&mut copy.frame, path, v);
        reject(&sample, copy);
    }
    let mut copy = sample.published().clone();
    copy.frame.push(b'\n');
    reject(&sample, copy);
    let reversed = take(vec![ring(U, 1)?, ring(E, 2)?])?;
    reject(&sample, reversed.published().clone());
    Ok(())
}
