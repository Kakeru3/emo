//! Conservative whole-box sight in one standard Overworld chunk.
//!
//! Java 26.3, protocol 777, Azalea d9735f79. Only ordinary air and a single
//! complete layer of stone can establish a result in the bounding prism.
//! The prism can include cells that no sight line traverses. Such cells,
//! unsupported encodings and uncertain boundaries can cost a definite answer.

use azalea::{
    block::{
        BlockState,
        fluid_state::{FluidKind, FluidState},
    },
    protocol::packets::game::{
        c_level_chunk_with_light::ClientboundLevelChunkWithLight,
        c_light_update::ClientboundLightUpdatePacketData,
    },
    registry::{builtin::BlockKind, data::Biome},
};

const SECTIONS: usize = 24;
const CELLS: usize = 16 * 16 * 16;

/// Geometric evidence only. No inference about the contents of the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// The whole box is lit and every segment to it passes through known air.
    Clear,
    /// A lit, uninterrupted stone face separates the eye from the whole box.
    Occluded,
    /// Includes partial visibility, insufficient light and missing evidence.
    Unknown,
}

/// Classify a closed candidate box in world coordinates from the observer's eye.
/// Angles are in degrees (yaw zero faces +Z, yaw 90 faces -X, negative pitch
/// looks up). Only `Some(false)` establishes unrestricted vision.
///
/// A definite answer requires the entire box within a 100° by 70° field
/// of view and 32 blocks. Each touched target cell needs block light of
/// at least 8, as does the air against the near face of an occluding wall.
/// Sky light cannot substitute for block light. Only single values and
/// local palettes are supported, with the standard Overworld height and
/// biome registry size.
///
/// The caller must validate the observer's pose and vision, candidate bounds
/// and full packet from the observer's own receipts for the same connection,
/// world, dimension, body generation and observation instant. Terrain or light
/// updates, chunk discard, missing data, reconnection or generation changes
/// invalidate the receipt. Pass `None` until a valid complete packet arrives.
/// This function cannot authenticate receipts, prove freshness or establish a
/// common server revision. It does not establish presence, identity or action.
pub fn classify(
    packet: Option<&ClientboundLevelChunkWithLight>,
    eye: [f64; 3],
    yaw: f64,
    pitch: f64,
    vision_restricted: Option<bool>,
    lower: [f64; 3],
    upper: [f64; 3],
) -> Visibility {
    let (Some(packet), Some(false)) = (packet, vision_restricted) else {
        return Visibility::Unknown;
    };

    // Bound every component before rounding, subtracting or iterating cells.
    let valid = |[x, y, z]: [f64; 3]| {
        let horizontal = -30_000_000.0..30_000_000.0;
        horizontal.contains(&x) && horizontal.contains(&z) && (-64.0..320.0).contains(&y)
    };
    if ![eye, lower, upper].into_iter().all(valid)
        || !(0..3).all(|i| lower[i] < upper[i])
        || !in_view(eye, yaw, pitch, lower, upper)
    {
        return Visibility::Unknown;
    }

    // Convexity puts every eye-to-box segment inside this prism. Round
    // outwards even at exact grid planes to include *both* touching cells.
    let prism = Cells::cover(
        std::array::from_fn(|i| eye[i].min(lower[i])),
        std::array::from_fn(|i| eye[i].max(upper[i])),
    );
    let in_chunk = |[x, y, z]: [i32; 3]| {
        x.div_euclid(16) == packet.x && z.div_euclid(16) == packet.z && (-64..320).contains(&y)
    };
    if !in_chunk(prism.min) || !in_chunk(prism.max) {
        return Visibility::Unknown;
    }

    let Some(light) = BlockLight::read(&packet.light_data) else {
        return Visibility::Unknown;
    };
    if !Cells::cover(lower, upper).iter().all(|p| light.lit(p)) {
        return Visibility::Unknown;
    }
    let Some(blocks) = terrain(&packet.chunk_data.buffer) else {
        return Visibility::Unknown;
    };
    let block = |p| blocks[index(p)];
    let Some(first) = prism.iter().find(|&p| !block(p).is_air()) else {
        return Visibility::Clear;
    };

    // A single complete wall must contain the first non-air cell. Try both
    // horizontal normals. Strict separation forces every segment to traverse
    // the layer, and every other cell (including the target) must be air.
    let stone = BlockState::from(BlockKind::Stone);
    for axis in [0, 2] {
        let plane = first[axis];
        let start = f64::from(plane);
        let end = start + 1.0;
        let front = if eye[axis] < start && end < lower[axis] {
            plane - 1
        } else if upper[axis] < start && end < eye[axis] {
            plane + 1
        } else {
            continue;
        };
        if prism.iter().all(|p| {
            if p[axis] == plane {
                block(p) == stone
            } else {
                block(p).is_air() && (p[axis] != front || light.lit(p))
            }
        }) {
            return Visibility::Occluded;
        }
    }
    Visibility::Unknown
}

fn in_view(eye: [f64; 3], yaw: f64, pitch: f64, lo: [f64; 3], hi: [f64; 3]) -> bool {
    // Keep rounding margins *inside* the limits, in degrees and blocks.
    // Exclude yaw magnitudes where even f64 spacing approaches that margin.
    const MARGIN: f64 = 1e-7;
    if !(-90.0..=90.0).contains(&pitch) || !yaw.is_finite() || yaw.abs() * f64::EPSILON >= MARGIN {
        return false;
    }
    let yaw = yaw.rem_euclid(360.0);
    let nearest = |i: usize| eye[i] - eye[i].clamp(lo[i], hi[i]);
    let near = nearest(0).hypot(nearest(2));
    // Also rejects boxes containing the eye or crossing its vertical axis.
    if near <= MARGIN {
        return false;
    }

    // The 100-degree horizontal wedge is convex, so it contains the whole
    // horizontal rectangle iff it contains its four corners.
    let mut far: f64 = 0.0;
    for x in [lo[0], hi[0]] {
        for z in [lo[2], hi[2]] {
            let dx = x - eye[0];
            let dz = z - eye[2];
            let bearing = (-dx).atan2(dz).to_degrees();
            let offset = (bearing - yaw + 180.0).rem_euclid(360.0) - 180.0;
            if offset.abs() >= 50.0 - MARGIN {
                return false;
            }
            far = far.max(dx.hypot(dz));
        }
    }

    // For positive horizontal radius, pitch is monotone in height, and
    // monotone in radius at each fixed height. The nearest point can be
    // inside an edge. The farthest horizontal distance occurs at a corner.
    [lo[1], hi[1]].into_iter().all(|y| {
        let dy = eye[1] - y;
        dy.hypot(far) < 32.0 - MARGIN
            && [near, far]
                .into_iter()
                .all(|r| (dy.atan2(r).to_degrees() - pitch).abs() < 35.0 - MARGIN)
    })
}

#[derive(Clone, Copy)]
struct Cells {
    min: [i32; 3],
    max: [i32; 3],
}

impl Cells {
    fn cover(lo: [f64; 3], hi: [f64; 3]) -> Self {
        Self {
            min: lo.map(|v| v.ceil() as i32 - 1),
            max: hi.map(|v| v.floor() as i32),
        }
    }

    fn iter(self) -> impl Iterator<Item = [i32; 3]> {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        (y0..=y1).flat_map(move |y| (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| [x, y, z])))
    }
}

// Called only within the checked prism. Azalea packs X fastest, then Z and Y.
fn index([x, y, z]: [i32; 3]) -> usize {
    ((y + 64) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize
}

struct BlockLight<'a> {
    mask: u32,
    empty: u32,
    rows: &'a [Box<[u8]>],
}

impl<'a> BlockLight<'a> {
    fn read(light: &'a ClientboundLightUpdatePacketData) -> Option<Self> {
        // Azalea BitSet numbers the low bit first in each successive byte.
        // The Overworld includes one extra light section at either end.
        let mask = |data: &[u8]| {
            let mut bytes = [0; 8];
            bytes.get_mut(..data.len())?.copy_from_slice(data);
            let bits = u64::from_le_bytes(bytes);
            (bits >> (SECTIONS + 2) == 0).then_some(bits as u32)
        };
        let empty = mask(&light.empty_block_y_mask.data)?;
        let mask = mask(&light.block_y_mask.data)?;
        let rows = &light.block_updates;
        if mask & empty != 0
            || rows.len() != mask.count_ones() as usize
            || rows.iter().any(|row| row.len() != CELLS / 2)
        {
            return None;
        }
        Some(Self { mask, empty, rows })
    }

    fn level(&self, p: [i32; 3]) -> Option<u8> {
        let i = index(p);
        let bit = 1 << (i / CELLS + 1);
        if self.empty & bit != 0 {
            return Some(0);
        }
        if self.mask & bit == 0 {
            return None;
        }
        let rank = (self.mask & (bit - 1)).count_ones() as usize;
        let pair = self.rows[rank][i % CELLS / 2];
        Some((pair >> (4 * (i % 2))) & 15)
    }

    fn lit(&self, p: [i32; 3]) -> bool {
        self.level(p).is_some_and(|value| value >= 8)
    }
}

// The pinned Palette reader may default unresolved states or indices to air.
// Read its bounded subset directly, including both section counts and biome
// storage. A section uses at most 4096 packed block bytes, 256 three-byte
// state IDs, 32 packed biome bytes, 8 biome IDs and small headers.
fn terrain(mut bytes: &[u8]) -> Option<Vec<BlockState>> {
    if !(8 * SECTIONS..=5 * 1024 * SECTIONS).contains(&bytes.len()) {
        return None;
    }
    let mut blocks = vec![BlockState::AIR; SECTIONS * CELLS];
    for section in blocks.as_chunks_mut::<CELLS>().0 {
        let count = u16::from_be_bytes(take(&mut bytes)?);
        let fluids = u16::from_be_bytes(take(&mut bytes)?);
        if usize::from(count) > CELLS || fluids > count {
            return None;
        }
        container(&mut bytes, section, 8, |id| BlockState::try_from(id).ok())?;
        // Standard registry size only. No biome identity is needed for sight.
        container(&mut bytes, &mut [0; 64], 3, |id| {
            (usize::from(id) < Biome::ALL.len()).then_some(id)
        })?;

        let mut occupied = 0;
        let mut wet = 0;
        for &state in section.iter() {
            if matches!(
                BlockKind::from(state),
                BlockKind::Air | BlockKind::CaveAir | BlockKind::VoidAir
            ) {
                continue;
            }
            occupied += 1;
            wet += u16::from(FluidState::from(state).kind != FluidKind::Empty);
        }
        if (occupied, wet) != (count, fluids) {
            return None;
        }
    }
    bytes.is_empty().then_some(blocks)
}

// Support single values and local palettes (1..=8 block bits, 1..=3 biome
// bits). Protocol 777 has no separate word count. Each big-endian word
// contains floor(64 / bits) whole indices starting at its least significant bit.
fn container<T: Copy + Eq>(
    bytes: &mut &[u8],
    output: &mut [T],
    max_bits: usize,
    decode: impl Fn(u16) -> Option<T>,
) -> Option<()> {
    let bits = usize::from(take::<1>(bytes)?[0]);
    if bits == 0 {
        output.fill(decode(small_varint(bytes)?)?);
        return Some(());
    }
    if bits > max_bits {
        return None;
    }
    let len = usize::from(small_varint(bytes)?);
    if !(1..=1 << bits).contains(&len) {
        return None;
    }
    let mut palette = Vec::with_capacity(len);
    for _ in 0..len {
        let value = decode(small_varint(bytes)?)?;
        if palette.contains(&value) {
            return None;
        }
        palette.push(value);
    }
    for group in output.chunks_mut(64 / bits) {
        let mut word = u64::from_be_bytes(take(bytes)?);
        for slot in group {
            *slot = *palette.get((word as usize) & ((1 << bits) - 1))?;
            word >>= bits;
        }
        if word != 0 {
            return None;
        }
    }
    Some(())
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (head, tail) = bytes.split_first_chunk()?;
    *bytes = tail;
    Some(*head)
}

// Every supported ID and length fits in u16. Reject overlong encodings and
// check before narrowing (the pinned BlockState::try_from(u32) truncates).
fn small_varint(bytes: &mut &[u8]) -> Option<u16> {
    let mut value = 0;
    for shift in [0, 7, 14] {
        let byte = take::<1>(bytes)?[0];
        value |= u32::from(byte & 0x7f) << shift;
        if byte < 128 {
            if shift > 0 && byte == 0 {
                return None;
            }
            return u16::try_from(value).ok();
        }
    }
    None
}
