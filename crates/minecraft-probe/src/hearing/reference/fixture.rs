//! Private stimulus. Only packets cross from here into the receiver.
use super::super::{initial, sound, sync, terrain};
use crate::volume_sight::{Visibility, classify};
use azalea::{
    Vec3,
    account::Account,
    core::{delta::LpVec3, entity_id::MinecraftEntityId},
    protocol::packets::game::{
        ClientboundAddEntity, ClientboundGamePacket as Packet, ClientboundRotateHead,
    },
    registry::builtin::EntityKind,
};
use eyre::{Result, ensure};

const WIRE: [u8; 31] = [
    0xa8, 1, 4, 0, 0, 0, 44, 0, 0, 2, 12, 0, 0, 0, 76, 64, 0, 0, 0, 63, 128, 0, 0, 128, 0, 0, 0, 0,
    0, 0, 1,
];

#[derive(Clone, Copy)]
pub(super) struct Ring {
    pub tick: u64,
    pub grid: [i32; 3],
    seed: u64,
}

const BELL: Ring = Ring {
    tick: 100,
    grid: [44, 524, 76],
    seed: 0x8000_0000_0000_0001,
};
const NEAR: Ring = Ring {
    grid: [44, 524, 28],
    ..BELL
};

impl Ring {
    fn packet(self) -> Result<Packet> {
        let body = sound::encode(&sound::bell(
            self.grid.map(|r| f64::from(r) / 8.),
            self.seed,
        )?)?;
        // Independent big-endian body for this fixed holder and category.
        let mut expected = WIRE;
        for (dst, n) in expected[3..15]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.grid)
        {
            dst.copy_from_slice(&n.to_be_bytes());
        }
        expected[23..].copy_from_slice(&self.seed.to_be_bytes());
        ensure!(body == expected, "wire");
        let decoded = sound::decode(119, &body)?;
        ensure!(
            [decoded.x, decoded.y, decoded.z] == self.grid && decoded.seed == self.seed,
            "decode"
        );
        Ok(Packet::Sound(decoded))
    }
}

// This world fact never enters the unopened chest's packet. Separate tests
// also inject private tags into actual chunk packets to exercise the boundary.
#[derive(PartialEq, Debug)]
pub(super) struct Chest {
    position: [i32; 3],
    item: &'static str,
    count: u8,
}

pub(super) struct Window {
    pub name: &'static str,
    pub gold: bool,
    pub chest: Chest,
    pub rings: &'static [Ring],
    pub batches: [Vec<Packet>; 3],
}

fn window(name: &'static str, variant: u8, rings: &'static [Ring]) -> Result<Window> {
    let gold = name == "V";
    let chunk = terrain(gold)?;
    if !gold {
        ensure!(
            classify(
                Some(&chunk),
                [5.5, 65.6, 2.5],
                0.,
                0.,
                Some(false),
                [4.25, 64.1, 8.1],
                [6.75, 66.25, 10.9]
            ) == Visibility::Occluded,
            "occlusion"
        );
    }
    let chest = Chest {
        position: [9, 65, 10],
        item: "minecraft:apple",
        count: if variant & 2 == 0 { 1 } else { 3 },
    };
    let mut first = initial(chunk)?;
    first.push(sync(100));
    let changed = variant & 1 != 0;
    let (id, account, x, z) = if changed {
        (832, "PrivatePeerB", 6.25, 10.)
    } else {
        (831, "PrivatePeerA", 4.75, 9.)
    };
    let id = MinecraftEntityId(id);
    first.push(Packet::AddEntity(ClientboundAddEntity {
        id,
        uuid: Account::offline(account).uuid(),
        entity_type: EntityKind::Player,
        position: Vec3::new(x, 64.125, z),
        movement: LpVec3::Zero,
        x_rot: 0,
        y_rot: 0,
        y_head_rot: 0,
        data: 0,
    }));
    if changed {
        first.push(Packet::RotateHead(ClientboundRotateHead {
            entity_id: id,
            y_head_rot: 16,
        }));
    }
    let mut batches = [first, vec![sync(102)], vec![sync(104)]];
    for ring in rings {
        let i = match ring.tick {
            100 => 0,
            102 => 1,
            _ => eyre::bail!("tick"),
        };
        batches[i].push(ring.packet()?);
    }
    Ok(Window {
        name,
        gold,
        chest,
        rings,
        batches,
    })
}

pub(super) fn controls() -> Result<[Window; 16]> {
    Ok([
        window("S0", 0, &[])?,
        window("S1", 1, &[])?,
        window("S2", 2, &[])?,
        window("S3", 3, &[])?,
        window("E0", 0, &[BELL])?,
        window("E1", 1, &[BELL])?,
        window("E2", 2, &[BELL])?,
        window("E3", 3, &[BELL])?,
        window(
            "Q1",
            0,
            &[Ring {
                grid: [35, 524, 75],
                seed: 7,
                ..BELL
            }],
        )?,
        window(
            "Q2",
            0,
            &[Ring {
                grid: [53, 513, 86],
                seed: 8,
                ..BELL
            }],
        )?,
        window("U", 0, &[NEAR])?,
        window(
            "F",
            0,
            &[Ring {
                grid: [100, 524, 76],
                ..BELL
            }],
        )?,
        window(
            "D",
            0,
            &[Ring {
                grid: [68, 524, 76],
                ..BELL
            }],
        )?,
        window("V", 0, &[])?,
        window("T", 0, &[BELL, Ring { tick: 102, ..BELL }])?,
        window("J", 0, &[NEAR, BELL])?,
    ])
}

// Check that both factorial controls really differ upstream. Packet counts
// are checked again against the receiver's measured queue before reporting.
pub(super) fn alternatives(windows: &[Window; 16]) -> Result<()> {
    for group in windows[..8].as_chunks::<4>().0 {
        let a = &group[0];
        let b = &group[1];
        ensure!(
            a.chest == b.chest && group[2].chest == group[3].chest && a.chest != group[2].chest,
            "storage"
        );
        ensure!(
            a.batches == group[2].batches && b.batches == group[3].batches,
            "private input"
        );
        let peer = |w: &Window| {
            w.batches[0].iter().find_map(|p| match p {
                Packet::AddEntity(e) => Some(e.clone()),
                _ => None,
            })
        };
        let (Some(x), Some(y)) = (peer(a), peer(b)) else {
            eyre::bail!("peer")
        };
        ensure!(
            x.uuid != y.uuid
                && x.id != y.id
                && x.position != y.position
                && x.entity_type == EntityKind::Player
                && y.entity_type == EntityKind::Player,
            "peer"
        );
        ensure!(
            b.batches[0].len() == a.batches[0].len() + 1
                && b.batches[0]
                    .iter()
                    .any(|p| matches!(p, Packet::RotateHead(r) if r.entity_id==y.id)),
            "extra receipt"
        );
    }
    Ok(())
}
