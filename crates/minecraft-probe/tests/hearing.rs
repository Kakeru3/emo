//! Offline end-to-end controls, independent of the administration CLI.
use azalea::{
    BlockPos,
    block::BlockState,
    buf::AzBuf,
    core::position::ChunkBlockPos,
    protocol::{
        common::optional_nbt_tag::OptionalNbtCompound,
        packets::game::{
            ClientboundGamePacket as Packet, ClientboundLevelChunkWithLight as ChunkPacket,
            c_level_chunk_with_light::BlockEntity,
        },
    },
    registry::builtin::{BlockEntityKind, BlockKind},
    world::Chunk,
};
use emo_minecraft_probe::{
    hearing::{Bundle, Capture, capture, initial, sound, sync, terrain},
    hud::hash,
    volume_sight::{Visibility, classify},
};
use eyre::Result;
use serde_json::{Value, json};
use std::io::Cursor;

#[path = "hearing/mutations.rs"]
mod mutations;

const E: [f64; 3] = [5.5, 65.5, 9.5];
const U: [f64; 3] = [5.5, 65.5, 3.5];
const F: [f64; 3] = [12.5, 65.5, 9.5];

fn ring(position: [f64; 3], seed: u64) -> Result<Packet> {
    let bytes = sound::encode(&sound::bell(position, seed)?)?;
    Ok(Packet::Sound(sound::decode(119, &bytes)?))
}

fn collect(chunk: ChunkPacket, events: Vec<Packet>) -> Result<Capture> {
    let mut first = initial(chunk)?;
    first.push(sync(100));
    first.extend(events);
    let count = first.len() + 2;
    let sample = capture([first, vec![sync(102)], vec![sync(104)]])?;
    assert_eq!(sample.received(), count);
    assert_eq!(sample.sent(), 0);
    sample.verify(sample.published())?;
    Ok(sample)
}

fn take(events: Vec<Packet>) -> Result<Capture> {
    collect(terrain(false)?, events)
}

fn value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn hashes(bundle: &Bundle) -> Vec<String> {
    bundle
        .sounds
        .iter()
        .chain([&bundle.frame])
        .map(|b| hash(b))
        .collect()
}

fn same(original: &Capture, other: &Capture) -> Result<()> {
    assert_eq!(original.published(), other.published());
    assert_eq!(hashes(original.published()), hashes(other.published()));
    original.verify(other.published())?;
    other.verify(original.published())
}

#[test]
fn wall_floor_and_chest_are_in_the_received_fixture() -> Result<()> {
    let packet = terrain(false)?;
    assert_eq!(
        classify(
            Some(&packet),
            [5.5, 65.6, 2.5],
            0.,
            0.,
            Some(false),
            [4.25, 64.1, 8.1],
            [6.75, 66.25, 10.9]
        ),
        Visibility::Occluded
    );
    let mut raw = Cursor::new(&packet.chunk_data.buffer[..]);
    let chunk = Chunk::read_with_dimension_height(Default::default(), &mut raw, 384, -64, &[])?;
    for x in 0..16 {
        for z in 0..16 {
            for y in 63..=67 {
                let block = match (x, y, z) {
                    (_, 63, _) | (_, 64..=66, 7) => BlockKind::Stone,
                    (9, 65, 10) => BlockKind::Chest,
                    _ => BlockKind::Air,
                };
                let pos = ChunkBlockPos::from(BlockPos::new(x, y, z));
                assert_eq!(
                    chunk.get_block_state(&pos, -64),
                    Some(BlockState::from(block))
                );
            }
        }
    }
    // Every segment to any point of the chest intersects the wall at z=7.
    // Endpoints bound both numerators and the positive denominator.
    for x in [9., 10.] {
        for y in [65., 66.] {
            for z in [10., 11.] {
                let t = (7. - 2.5) / (z - 2.5);
                assert!((0.0..16.0).contains(&(5.5 + t * (x - 5.5))));
                assert!((64.0..67.0).contains(&(65.6 + t * (y - 65.6))));
            }
        }
    }
    for gold in [false, true] {
        let c = collect(terrain(gold)?, vec![])?;
        let f = value(&c.published().frame);
        let cells = f["visible_cells"].as_array().unwrap();
        let front = cells
            .iter()
            .find(|v| {
                let p = &v["position"];
                p["x"] == 5 && p["y"] == 65 && p["z"] == 7
            })
            .unwrap();
        assert_eq!(front["material"], if gold { "gold_block" } else { "stone" });
        assert!(
            cells
                .iter()
                .all(|v| v["position"]["z"].as_i64().unwrap() <= 7)
        );
    }
    Ok(())
}

fn tagged(count: u8) -> Result<ChunkPacket> {
    // Network NBT has an unnamed compound, one private byte named "n" and an end tag.
    let body = [10, 1, 0, 1, b'n', count, 0];
    let mut cursor = Cursor::new(&body[..]);
    let tag = OptionalNbtCompound::azalea_read(Default::default(), &mut cursor)?;
    assert_eq!(cursor.position(), 7);
    assert!(tag.0.is_some());
    let mut bytes = Vec::new();
    tag.azalea_write(Default::default(), &mut bytes)?;
    assert_eq!(bytes, body);
    let mut packet = terrain(false)?;
    packet.chunk_data.block_entities.push(BlockEntity {
        packed_xz: 0x9a,
        y: 65,
        kind: BlockEntityKind::Chest,
        tag,
    });
    Ok(packet)
}

#[test]
fn changing_only_an_unopened_chest_tag_is_unobservable() -> Result<()> {
    for sounds in [vec![], vec![ring(E, 11)?]] {
        let first = tagged(1)?;
        let second = tagged(3)?;
        assert_ne!(
            first.chunk_data.block_entities,
            second.chunk_data.block_entities
        );
        assert_eq!(first.chunk_data.buffer, second.chunk_data.buffer);
        assert_eq!(first.light_data, second.light_data);
        let original = take(sounds.clone())?;
        same(&original, &collect(first, sounds.clone())?)?;
        same(&original, &collect(second, sounds)?)?;
    }
    Ok(())
}

#[test]
fn seed_position_endpoints_and_filtered_insertions_are_independent() -> Result<()> {
    let bell = ring(E, 3)?;
    let base = take(vec![bell.clone()])?;
    for event in [
        ring(E, 4)?,
        ring([4., 64., 8.], 3)?,
        ring([7.875, 67.875, 11.875], 3)?,
    ] {
        assert_ne!(event, bell);
        same(&base, &take(vec![event])?)?;
    }
    let near = ring(U, 19)?;
    let far = ring(F, 2)?;
    let baseline = take(vec![bell.clone(), near.clone()])?;
    let inserted = take(vec![far.clone(), bell, far.clone(), near, far])?;
    assert_eq!(inserted.received(), baseline.received() + 3);
    same(&baseline, &inserted)
}

#[test]
fn truncate_at_server_then_floor_at_negative_and_positive_cell_edges() -> Result<()> {
    for (input, grid, q) in [
        (-0.24, -1, Some(-1.9375)),
        (-4., -32, Some(-1.9375)),
        (-4.125, -33, None),
        (3.875, 31, Some(2.0625)),
        (4., 32, Some(6.0625)),
    ] {
        let event = ring([input, 65.5, 5.5], 23)?;
        assert!(matches!(&event,Packet::Sound(s) if s.x==grid));
        let sample = take(vec![event])?;
        if let Some(x) = q {
            assert_eq!(sample.published().sounds.len(), 1);
            let sound = value(&sample.published().sounds[0]);
            assert_eq!(
                sound["payload"]["perceived_location"]["position"],
                json!({"dimension":"minecraft:overworld","x":x,"y":66.0625,"z":6.0625})
            );
        } else {
            same(&sample, &take(vec![])?)?;
        }
    }
    Ok(())
}

#[test]
fn identical_same_tick_sounds_keep_all_ids_through_sixty_four() -> Result<()> {
    let bell = ring(E, 0x8000_0000_0000_0001)?;
    for n in [2, 32, 33, 64] {
        let sample = take(vec![bell.clone(); n])?;
        let bundle = sample.published();
        let frame = value(&bundle.frame);
        let refs = frame["audible_event_refs"].as_array().unwrap();
        assert_eq!((bundle.sounds.len(), refs.len()), (n, n));
        for (i, bytes) in bundle.sounds.iter().enumerate() {
            let event = value(bytes);
            assert_eq!(refs[i], format!("hearing.boot1.{}", i + 1));
            assert_eq!(event["record_id"], refs[i]);
            assert_eq!(event["source"]["source_seq"], i + 1);
            assert_eq!(event["clock"]["game_tick"], 100);
            assert_eq!(
                event["observation_evidence_ids"],
                json!([format!("cue.boot1.{}", i + 1)])
            );
        }
    }
    let mut first = initial(terrain(false)?)?;
    first.push(sync(100));
    first.extend(vec![bell; 65]);
    assert!(capture([first, vec![sync(102)], vec![sync(104)]]).is_err());
    Ok(())
}
