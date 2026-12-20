//! The complete allowed startup prefix, before the first clock anchor.
use super::super::{SELF_ID, WORLD, host::Receipt};
use azalea::{
    Identifier, Vec3,
    core::{entity_id::MinecraftEntityId as Id, game_type::GameMode},
    entity::LookDirection,
    protocol::{
        common::movements::PositionMoveRotation,
        packets::{
            PROTOCOL_VERSION, VERSION_NAME,
            common::CommonPlayerSpawnInfo,
            game::{ClientboundGamePacket as P, *},
        },
    },
    registry::{data::DimensionKind, item::ItemStack},
};
use eyre::{Result, ensure, eyre};

fn profile() -> Result<Vec<P>> {
    ensure!(
        PROTOCOL_VERSION == 777 && VERSION_NAME == "26.3",
        "game version"
    );
    Ok(vec![
        P::Login(ClientboundLogin {
            entity_id: Id(SELF_ID),
            hardcore: false,
            levels: vec![Identifier::new(WORLD)],
            max_players: 2,
            chunk_radius: 3,
            simulation_distance: 3,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            online_mode: false,
            enforces_secure_chat: false,
            common: CommonPlayerSpawnInfo {
                dimension_type: DimensionKind::Overworld,
                dimension: Identifier::new(WORLD),
                seed: 0,
                game_type: GameMode::Survival,
                previous_game_type: None.into(),
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
        }),
        P::TickingState(ClientboundTickingState {
            tick_rate: 20.,
            is_frozen: false,
        }),
        P::TickingStep(ClientboundTickingStep { tick_steps: 0 }),
        P::PlayerPosition(ClientboundPlayerPosition {
            id: 1,
            change: PositionMoveRotation {
                pos: Vec3::new(5.5, 64., 2.5),
                delta: Vec3::ZERO,
                look_direction: LookDirection::new(0., 0.),
            },
            relative: Default::default(),
        }),
        P::SetHealth(ClientboundSetHealth {
            health: 20.,
            food: 20,
            saturation: 0.,
        }),
        P::ContainerSetContent(ClientboundContainerSetContent {
            container_id: 0,
            state_id: 1,
            items: vec![ItemStack::Empty; 46],
            carried_item: ItemStack::Empty,
        }),
    ])
}

/// The clock is supplied explicitly by the caller in each batch.
pub fn initial(chunk: ClientboundLevelChunkWithLight) -> Result<Vec<P>> {
    let mut packets = profile()?;
    packets.push(P::LevelChunkWithLight(chunk));
    Ok(packets)
}

pub fn sync(game_time: u64) -> P {
    P::SetTime(ClientboundSetTime {
        game_time,
        clock_updates: Default::default(),
    })
}

pub(super) fn check(rows: &[Receipt]) -> Result<(&Receipt, &[Receipt])> {
    let expected = profile()?;
    let (prefix, after) = rows
        .split_at_checked(expected.len())
        .ok_or_else(|| eyre!("missing startup"))?;
    // Compare the actual pinned types including absolute flags, motion, and
    // literal ItemStack::Empty variants. No dynamic registry is re-encoded.
    for (row, required) in prefix.iter().zip(expected) {
        ensure!(*row.packet == required, "unsupported startup");
    }
    after.split_first().ok_or_else(|| eyre!("missing geometry"))
}
