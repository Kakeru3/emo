//! Two exact section and lighting profiles. Block entity contents never enter
//! the surface extractor, even when present in the trusted fixture.
use crate::sight::{self, Cell, Surface};
use azalea::{
    BlockPos,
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
    registry::builtin::{BlockEntityKind, BlockKind},
    world::Chunk,
};
use eyre::{Result, ensure, eyre};
use std::{io::Cursor, sync::Arc};

/// Build the trusted fixture. The gold control replaces one visible stone.
pub fn terrain(gold: bool) -> Result<Packet> {
    let mut chunk = Chunk::default();
    ensure!(chunk.sections.len() == 24, "chunk height");
    let mut put = |x, y, z, kind: BlockKind| {
        let pos = ChunkBlockPos::from(BlockPos::new(x, y, z));
        chunk.set_block_state(&pos, kind.into(), -64);
    };
    for x in 0..16 {
        for z in 0..16 {
            put(x, 63, z, BlockKind::Stone);
        }
        for y in 64..=66 {
            put(x, y, 7, BlockKind::Stone);
        }
    }
    put(9, 65, 10, BlockKind::Chest);
    if gold {
        put(5, 65, 7, BlockKind::GoldBlock);
    }
    let mut bytes = Vec::new();
    for section in chunk.sections.iter() {
        section
            .azalea_write(Default::default(), &mut bytes)
            .map_err(|_| eyre!("section encoding"))?;
    }
    Ok(Packet {
        x: 0,
        z: 0,
        chunk_data: ClientboundLevelChunkPacketData {
            heightmaps: vec![],
            buffer: Arc::new(bytes.into_boxed_slice()),
            block_entities: vec![],
        },
        light_data: Light {
            // y=64 is section 8. The light mask includes a bottom padding row.
            block_y_mask: BitSet {
                data: Box::new((1u32 << 9).to_le_bytes()),
            },
            block_updates: Arc::new(Box::new([vec![0x88; 2048].into_boxed_slice()])),
            ..Light::default()
        },
    })
}

pub(super) fn view(packet: &Packet, eye: [f64; 3], yaw: f32, pitch: f32) -> Result<Vec<Cell>> {
    let data = &packet.chunk_data;
    let wall = terrain(false)?;
    ensure!(
        (packet.x, packet.z) == (0, 0)
            && data.heightmaps.is_empty()
            && packet.light_data == wall.light_data
            && (data.buffer == wall.chunk_data.buffer
                || data.buffer == terrain(true)?.chunk_data.buffer),
        "unsupported terrain or lighting"
    );
    if let [chest] = data.block_entities.as_slice() {
        ensure!(
            chest.kind == BlockEntityKind::Chest && chest.packed_xz == 0x9a && chest.y == 65,
            "block entity"
        );
    } else {
        ensure!(data.block_entities.is_empty(), "block entities");
    }
    let mut raw = Cursor::new(&data.buffer[..]);
    let chunk = Chunk::read_with_dimension_height(Default::default(), &mut raw, 384, -64, &[])
        .map_err(|_| eyre!("section decoding"))?;
    ensure!(
        raw.position() == u64::try_from(data.buffer.len())?,
        "section length"
    );
    let surface = Surface {
        chunk: &chunk,
        light: &packet.light_data,
        origin: (packet.x, packet.z),
    };
    let cells = sight::view(eye, yaw, pitch, &surface);
    ensure!(!cells.is_empty() && cells.len() <= 4096, "surface count");
    Ok(cells)
}
