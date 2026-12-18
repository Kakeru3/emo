//! Synthetic protocol 777 packets. Expected results are geometric controls.
use std::sync::Arc;

use azalea::{
    BlockPos,
    block::BlockState,
    buf::AzBuf,
    core::position::ChunkBlockPos,
    protocol::{
        common::bitset::BitSet,
        packets::game::{
            c_level_chunk_with_light::{
                ClientboundLevelChunkPacketData, ClientboundLevelChunkWithLight as Packet,
            },
            c_light_update::ClientboundLightUpdatePacketData as Light,
        },
    },
    registry::builtin::BlockKind,
    world::{BitStorage, Chunk, biome_id::BiomeId, palette::Palette},
};
use emo_minecraft_probe::volume_sight::{
    Visibility::{self, *},
    classify,
};

const EYE: [f64; 3] = [5.5, 65.6, 2.5];
const LO: [f64; 3] = [4.25, 64.1, 8.1];
const HI: [f64; 3] = [6.75, 66.25, 10.9];
const UNRESTRICTED: Option<bool> = Some(false);

fn light(mask: u32, levels: &[u8]) -> Light {
    let rows: Vec<Box<[u8]>> = levels
        .iter()
        .map(|&byte| vec![byte; 2048].into_boxed_slice())
        .collect();
    Light {
        block_y_mask: BitSet {
            data: Box::new(mask.to_le_bytes()),
        },
        block_updates: Arc::new(rows.into_boxed_slice()),
        ..Light::default()
    }
}

fn encode(chunk: Chunk) -> Packet {
    let mut bytes = Vec::new();
    for section in chunk.sections.iter() {
        section
            .azalea_write(Default::default(), &mut bytes)
            .unwrap();
    }
    Packet {
        x: 0,
        z: 0,
        chunk_data: ClientboundLevelChunkPacketData {
            heightmaps: vec![],
            buffer: Arc::new(bytes.into_boxed_slice()),
            block_entities: vec![],
        },
        light_data: light(1 << 9, &[0x88]),
    }
}

fn packet(blocks: impl IntoIterator<Item = ([i32; 3], BlockKind)>) -> Packet {
    let mut chunk = Chunk::default();
    for ([x, y, z], kind) in blocks {
        let pos = ChunkBlockPos::from(BlockPos::new(x, y, z));
        chunk.set_block_state(&pos, kind.into(), -64);
    }
    encode(chunk)
}

fn wall(keep: impl Fn(i32, i32) -> bool) -> Packet {
    let mut cells = Vec::new();
    for x in 4..=6 {
        for y in 64..=66 {
            if keep(x, y) {
                cells.push(([x, y, 7], BlockKind::Stone));
            }
        }
    }
    packet(cells)
}

fn front(p: &Packet) -> Visibility {
    classify(Some(p), EYE, 0.0, 0.0, UNRESTRICTED, LO, HI)
}

#[test]
fn open_full_wall_hole_and_isolated_block() {
    assert_eq!(front(&packet([])), Clear);
    assert_eq!(front(&wall(|_, _| true)), Occluded);
    assert_eq!(front(&wall(|x, y| (x, y) != (5, 65))), Unknown);
    assert_eq!(front(&wall(|x, y| (x, y) == (5, 65))), Unknown);
    assert_eq!(front(&wall(|x, y| (x, y) != (4, 64))), Unknown);
}

#[test]
fn negative_chunk_negative_x_direction_and_wrapped_yaw() {
    let look = |p: &Packet, yaw| {
        classify(
            Some(p),
            [-2.5, 65.6, -10.5],
            yaw,
            0.0,
            UNRESTRICTED,
            [-10.9, 64.1, -11.75],
            [-8.1, 66.25, -9.25],
        )
    };
    let mut clear = packet([]);
    let mut wall =
        packet((-12..=-10).flat_map(|z| (64..=66).map(move |y| ([-8, y, z], BlockKind::Stone))));
    for p in [&mut clear, &mut wall] {
        p.x = -1;
        p.z = -1;
    }
    for yaw in [90.0, -270.0, 810.0] {
        assert_eq!(look(&clear, yaw), Clear);
        assert_eq!(look(&wall, yaw), Occluded);
    }
    assert_eq!(look(&clear, -90.0), Unknown);
    // Observer side is x=-7 (local x=9), z=-11 (local z=5), y=65.
    Arc::make_mut(&mut wall.light_data.block_updates)[0][172] = 0x78;
    assert_eq!(look(&wall, 90.0), Unknown);
}

#[test]
fn bearings_on_opposite_sides_of_the_yaw_seam() {
    let p = packet([]);
    for yaw in [-179.9, 179.9] {
        assert_eq!(
            classify(
                Some(&p),
                [5.5, 65.6, 13.5],
                yaw,
                0.0,
                UNRESTRICTED,
                [4.25, 64.1, 5.1],
                [6.75, 66.25, 7.9],
            ),
            Clear
        );
    }
}

#[test]
fn each_limit_applies_to_the_extremity_even_when_the_center_is_in_view() {
    let mut tall =
        packet((4..=6).flat_map(|x| (34..=66).map(move |y| ([x, y, 7], BlockKind::Stone))));
    tall.light_data = light((1 << 7) | (1 << 8) | (1 << 9), &[0x88; 3]);
    for (p, expected) in [(packet([]), Clear), (tall, Occluded)] {
        let look = |eye, yaw, pitch| classify(Some(&p), eye, yaw, pitch, UNRESTRICTED, LO, HI);
        assert_eq!(look(EYE, 360.0, 0.0), expected);
        assert_eq!(look(EYE, 42.0, 0.0), Unknown); // center 42, near right edge >54
        assert_eq!(look(EYE, 0.0, -25.0), Unknown); // center ~28, near bottom ~40
        // Looking up at the center from just under 32 blocks away.
        assert_eq!(look([5.5, 35.6, 2.5], 0.0, -78.0), expected);
        assert_eq!(look([5.5, 34.5, 2.5], 0.0, -78.0), Unknown);
    }
}

#[test]
fn vertical_extremum_inside_an_edge_escapes_all_eight_corners() {
    // At the upper near edge, atan(3 / 4) > 35 degrees. Even the
    // steepest corners have atan(3 / sqrt(20)) < 35 degrees.
    let p = packet([]);
    let look = |pitch| {
        classify(
            Some(&p),
            EYE,
            0.0,
            pitch,
            UNRESTRICTED,
            [3.5, 68.0, 6.5],
            [7.5, 68.6, 7.5],
        )
    };
    assert_eq!(look(-3.0), Clear);
    assert_eq!(look(0.0), Unknown);
}

#[test]
fn floating_point_limits_are_conservative() {
    let p = packet([]);
    let look = |eye, yaw, pitch| classify(Some(&p), eye, yaw, pitch, UNRESTRICTED, LO, HI);
    let yaw_limit = 50.0 - 1.25_f64.atan2(5.6).to_degrees();
    let pitch_limit = 1.5_f64.atan2(5.6).to_degrees() - 35.0;
    let y_limit = 66.25 - (32.0_f64.powi(2) - 1.25_f64.powi(2) - 8.4_f64.powi(2)).sqrt();
    assert_eq!(look(EYE, yaw_limit - 0.01, 0.0), Clear);
    assert_eq!(look(EYE, 0.0, pitch_limit + 0.01), Clear);
    assert_eq!(look([5.5, y_limit + 0.01, 2.5], 0.0, -78.0), Clear);
    for delta in [-1e-10, 0.0, 1e-10] {
        assert_eq!(look(EYE, yaw_limit + delta, 0.0), Unknown);
        assert_eq!(look(EYE, 0.0, pitch_limit + delta), Unknown);
        assert_eq!(look([5.5, y_limit + delta, 2.5], 0.0, -78.0), Unknown);
    }
}

#[test]
fn receipt_vision_and_numeric_failures_are_unknown() {
    let p = packet([]);
    assert_eq!(classify(None, EYE, 0.0, 0.0, UNRESTRICTED, LO, HI), Unknown);
    for restricted in [None, Some(true)] {
        assert_eq!(
            classify(Some(&p), EYE, 0.0, 0.0, restricted, LO, HI),
            Unknown
        );
    }
    let look = |eye, yaw, pitch, lo, hi| classify(Some(&p), eye, yaw, pitch, UNRESTRICTED, lo, hi);
    for v in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        f64::MIN,
    ] {
        assert_eq!(look(EYE, v, 0.0, LO, HI), Unknown);
        assert_eq!(look(EYE, 0.0, v, LO, HI), Unknown);
        for axis in 0..3 {
            let mut eye = EYE;
            let mut lo = LO;
            let mut hi = HI;
            eye[axis] = v;
            lo[axis] = v;
            hi[axis] = v;
            assert_eq!(look(eye, 0.0, 0.0, LO, HI), Unknown);
            assert_eq!(look(EYE, 0.0, 0.0, lo, HI), Unknown);
            assert_eq!(look(EYE, 0.0, 0.0, LO, hi), Unknown);
        }
    }
    for axis in 0..3 {
        let mut lo = LO;
        lo[axis] = HI[axis];
        assert_eq!(look(EYE, 0.0, 0.0, lo, HI), Unknown);
        lo[axis] += 0.5;
        assert_eq!(look(EYE, 0.0, 0.0, lo, HI), Unknown);
    }
    assert_eq!(look([5.5, 65.6, 9.0], 0.0, 0.0, LO, HI), Unknown);
    assert_eq!(look([5.5, 35.6, 2.5], 0.0, -90.01, LO, HI), Unknown);
    assert_eq!(look([5.5, 94.1, 2.5], 0.0, 90.01, LO, HI), Unknown);
}

#[test]
fn all_touched_cells_must_belong_to_the_packet_and_overworld() {
    let mut p = packet([]);
    p.x = i32::MIN;
    assert_eq!(front(&p), Unknown);
    p.x = 0;
    p.z = 1;
    assert_eq!(front(&p), Unknown);
    p.z = 0;
    let look = |eye, yaw, lo, hi| classify(Some(&p), eye, yaw, 0.0, UNRESTRICTED, lo, hi);
    assert_eq!(look([-0.1, 65.6, 2.5], -40.0, LO, HI), Unknown);
    for x in [-0.01, 0.0] {
        assert_eq!(look(EYE, 0.0, [x, 64.1, 8.1], HI), Unknown);
    }
    assert_eq!(look(EYE, 0.0, [0.01, 64.1, 8.1], HI), Clear);
    let mut p = packet([]);
    p.light_data = light((1 << 1) | (1 << 24), &[0x88, 0x88]);
    let at = |y, lo, hi| {
        classify(
            Some(&p),
            [5.5, y, 2.5],
            0.0,
            0.0,
            UNRESTRICTED,
            [4.25, lo, 8.1],
            [6.75, hi, 10.9],
        )
    };
    assert_eq!(at(-62.5, -63.9, -61.5), Clear);
    assert_eq!(at(-62.5, -64.1, -61.5), Unknown);
    assert_eq!(at(318.5, 317.1, 319.9), Clear);
    assert_eq!(at(318.5, 317.1, 320.0), Unknown);
}

#[test]
fn contact_unsupported_shapes_and_obstructions_in_front_of_a_wall() {
    let blocks = (4..=6).flat_map(|x| (64..=66).map(move |y| ([x, y, 7], BlockKind::Stone)));
    let panes = blocks.clone().map(|(pos, _)| (pos, BlockKind::GlassPane));
    assert_eq!(front(&packet(panes)), Unknown);
    for pos in [[5, 65, 2], [5, 65, 5], [5, 65, 9]] {
        assert_eq!(front(&packet([(pos, BlockKind::Stone)])), Unknown);
        assert_eq!(
            front(&packet(blocks.clone().chain([(pos, BlockKind::Stone)]))),
            Unknown
        );
    }
    let look = |p: &Packet, lo, hi| classify(Some(p), EYE, 0.0, 0.0, UNRESTRICTED, lo, hi);
    // The closed target touches the wall's back face.
    assert_eq!(look(&packet(blocks), [4.25, 64.1, 8.0], HI), Unknown);
    let left = packet([([3, 65, 9], BlockKind::Stone)]);
    assert_eq!(front(&left), Clear);
    assert_eq!(look(&left, [4.0, 64.1, 8.1], HI), Unknown);
    let right = packet([([7, 65, 9], BlockKind::Stone)]);
    assert_eq!(front(&right), Clear);
    assert_eq!(look(&right, LO, [7.0, 66.25, 10.9]), Unknown);
}

#[test]
fn light_rank_and_nibbles_follow_the_packet_not_the_section_number() {
    let mut p = packet([]);
    let cell = |p: &Packet, x: f64| {
        classify(
            Some(p),
            EYE,
            0.0,
            0.0,
            UNRESTRICTED,
            [x + 0.1, 65.1, 8.1],
            [x + 0.9, 65.9, 8.9],
        )
    };
    // Only row 2 (mask bit 9) is lit. Byte 194 covers x=4,5 at y=65,z=8.
    p.light_data = light((1 << 17) | (1 << 9) | (1 << 5) | 1, &[0, 0, 0x88, 0]);
    assert_eq!(front(&p), Clear);
    Arc::make_mut(&mut p.light_data.block_updates)[2][194] = 0x78;
    assert_eq!(cell(&p, 4.0), Clear);
    assert_eq!(cell(&p, 5.0), Unknown);
    Arc::make_mut(&mut p.light_data.block_updates)[2][194] = 0x87;
    assert_eq!(cell(&p, 4.0), Unknown);
    assert_eq!(cell(&p, 5.0), Clear);
}

#[test]
fn require_eight_across_all_target_sections_and_the_wall_front() {
    for mut p in [packet([]), wall(|_, _| true)] {
        // Farthest target corner x=6, y=66, z=10.
        Arc::make_mut(&mut p.light_data.block_updates)[0][339] = 0x87;
        assert_eq!(front(&p), Unknown);
    }
    let mut p = wall(|_, _| true);
    // x=4, y=64, z=6 is next to the wall on the observer's side.
    Arc::make_mut(&mut p.light_data.block_updates)[0][50] = 0x87;
    assert_eq!(front(&p), Unknown);
    let mut p = packet([]);
    let across = |p: &Packet| classify(Some(p), EYE, 0.0, 0.0, UNRESTRICTED, [4.25, 63.9, 8.1], HI);
    p.light_data = light((1 << 8) | (1 << 9), &[0x88, 0x88]);
    assert_eq!(across(&p), Clear);
    p.light_data = light((1 << 8) | (1 << 9), &[0x77, 0x88]);
    assert_eq!(across(&p), Unknown);
    p.light_data = light(1 << 9, &[0x88]);
    assert_eq!(across(&p), Unknown);
    p.light_data.empty_block_y_mask.data = Box::new([0, 1]);
    assert_eq!(across(&p), Unknown);
}

#[test]
fn incomplete_contradictory_or_malformed_block_light_cannot_use_sky() {
    let mut p = packet([]);
    for invalid in [
        light(0, &[]),
        light(1 << 9, &[]),
        light(1 << 9, &[0x88; 2]),
        light((1 << 9) | (1 << 26), &[0x88; 2]),
    ] {
        p.light_data = invalid;
        p.light_data.sky_y_mask.data = Box::new([0, 2]);
        p.light_data.sky_updates = Arc::new(Box::new([vec![0xff; 2048].into_boxed_slice()]));
        assert_eq!(front(&p), Unknown);
    }
    for len in [0, 2047, 2049] {
        p.light_data = light(1 << 9, &[0x88]);
        Arc::make_mut(&mut p.light_data.block_updates)[0] = vec![0x88; len].into_boxed_slice();
        assert_eq!(front(&p), Unknown);
    }
    p.light_data = light(1 << 9, &[0x88]);
    p.light_data.empty_block_y_mask.data = Box::new([0, 2]);
    assert_eq!(front(&p), Unknown);
    p.light_data.empty_block_y_mask.data = vec![0; 65_536].into_boxed_slice();
    assert_eq!(front(&p), Unknown);
}

// Eight bytes per preceding uniform section (two counts, single state and
// single biome). The local section starts at y=64, index 8.
const START: usize = 8 * 8;

fn packed_wall(bits: u8) -> Packet {
    let mut chunk = Chunk::default();
    let section = &mut chunk.sections[8];
    section.block_count = 9;
    section.states.bits_per_entry = bits;
    let states = vec![BlockKind::Stone.into(), BlockState::AIR];
    section.states.palette = if bits <= 4 {
        Palette::Linear(states)
    } else {
        Palette::Hashmap(states)
    };
    let mut storage = BitStorage::new(usize::from(bits), 4096, None).unwrap();
    for i in 0..4096 {
        let x = i % 16;
        let z = i / 16 % 16;
        let y = i / 256;
        let stone = (4..=6).contains(&x) && y < 3 && z == 7;
        storage.set(i, u64::from(!stone));
    }
    section.states.storage = storage;
    encode(chunk)
}

#[test]
fn palette_order_and_invalid_indices_including_outside_the_prism() {
    for bits in 1..=8 {
        assert_eq!(front(&packed_wall(bits)), Occluded, "width {bits}");
    }
    let p = packed_wall(4);
    // First word follows two counts, width, length, stone and air.
    let first = START + 8;
    for index in [0, 256 + 16 * 8 + 5, 4095] {
        let mut broken = p.clone();
        let data = Arc::make_mut(&mut broken.chunk_data.buffer);
        let offset = first + 8 * (index / 16) + 7 - (index % 16) / 2;
        data[offset] |= 2 << (4 * (index % 2));
        assert_eq!(front(&broken), Unknown);
    }
    for (offset, value) in [(4, 255), (5, 0), (5, 17), (7, 1)] {
        let mut broken = p.clone();
        Arc::make_mut(&mut broken.chunk_data.buffer)[START + offset] = value;
        assert_eq!(front(&broken), Unknown);
    }
}

#[test]
fn packed_biome_indices_and_padding_must_also_be_valid() {
    let mut chunk = Chunk::default();
    let biomes = &mut chunk.sections[0].biomes;
    biomes.bits_per_entry = 3;
    biomes.palette = Palette::Linear(vec![BiomeId(0), BiomeId(1)]);
    biomes.storage = BitStorage::new(3, 64, None).unwrap();
    biomes.storage.set(63, 1);
    let p = encode(chunk);
    assert_eq!(front(&p), Clear);
    // Four words after ten header bytes. Only 21 complete indices per word.
    for (offset, value) in [(10, 0x80), (41, 2)] {
        let mut broken = p.clone();
        Arc::make_mut(&mut broken.chunk_data.buffer)[offset] = value;
        assert_eq!(front(&broken), Unknown);
    }
}

#[test]
fn require_exact_sections_counts_and_resolvable_varints() {
    let mut p = packet([]);
    let valid = p.chunk_data.buffer.to_vec();
    assert_eq!(valid.len(), 24 * 8);
    let mut check = |bytes: Vec<u8>| {
        p.chunk_data.buffer = Arc::new(bytes.into_boxed_slice());
        assert_eq!(front(&p), Unknown);
    };
    for len in [
        0,
        START,
        valid.len() - 8,
        valid.len() - 1,
        valid.len() + 1,
        1_000_000,
    ] {
        check(vec![0; len]);
    }
    for (offset, value) in [(0, 255), (1, 1), (3, 1), (4, 9), (6, 4), (7, 127)] {
        let mut broken = valid.clone();
        broken[START + offset] = value;
        check(broken);
    }
    for bad_id in [
        vec![0x80, 0],       // overlong zero
        vec![0xff, 0xff, 3], // outside the pinned state table
        vec![0x80, 0x80, 4], // 65536 would truncate to air
        vec![0xff; 5],
    ] {
        for section in [0, START, 23 * 8] {
            let mut broken = valid.clone();
            broken.splice(section + 5..section + 6, bad_id.clone());
            check(broken);
        }
    }
}
