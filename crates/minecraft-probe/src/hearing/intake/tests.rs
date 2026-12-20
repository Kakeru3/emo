use super::*;
use crate::hearing::{sound, terrain};
use azalea::{
    BlockPos, Identifier, Vec3,
    block::BlockState,
    core::{entity_id::MinecraftEntityId as Id, game_type::GameMode, position::ChunkPos},
    entity::LookDirection,
    protocol::packets::game::*,
    registry::{
        builtin::{ItemKind, MenuKind, MobEffect},
        data::{DimensionKind, WorldClock},
        item::{ItemStack, ItemStackData},
    },
};
use std::sync::Arc;

fn window() -> Result<[Vec<P>; 3]> {
    let mut first = initial(terrain(false)?)?;
    first.push(sync(100));
    let body = sound::encode(&sound::bell([5.5, 65.5, 9.5], 1)?)?;
    first.push(P::Sound(sound::decode(119, &body)?));
    Ok([first, vec![sync(102)], vec![sync(104)]])
}

fn player(id: i32, name: &str) -> P {
    P::AddEntity(ClientboundAddEntity {
        id: Id(id),
        uuid: Account::offline(name).uuid(),
        entity_type: EntityKind::Player,
        position: Vec3::new(4.75, 64.125, 9.),
        movement: Default::default(),
        x_rot: 0,
        y_rot: 0,
        y_head_rot: 0,
        data: 0,
    })
}

fn turn(id: i32) -> P {
    P::RotateHead(ClientboundRotateHead {
        entity_id: Id(id),
        y_head_rot: 4,
    })
}

#[test]
fn enforce_4096_receipts_including_unrelated_player_updates() -> Result<()> {
    let mut packets = window()?;
    packets[0].insert(8, player(831, "Other"));
    let baseline = capture(packets.clone())?;
    assert_eq!(baseline.received(), 12);
    packets[1].extend(std::iter::repeat_with(|| turn(831)).take(4096 - 12));
    let full = capture(packets.clone())?;
    assert_eq!(full.received(), 4096);
    assert_eq!(full.sent(), 0);
    baseline.verify(full.published())?;
    full.verify(baseline.published())?;
    packets[2].push(turn(831));
    assert!(capture(packets).is_err());
    Ok(())
}

#[test]
fn allow_only_other_player_and_its_updates() -> Result<()> {
    for extra in [
        vec![player(71, "Other")],
        vec![player(831, NAME)],
        vec![turn(831)],
        vec![player(831, "Other"), turn(71)],
        vec![player(831, "Other"), turn(832)],
        vec![player(831, "Other"), player(831, "Other")],
    ] {
        let mut packets = window()?;
        packets[1].extend(extra);
        assert!(capture(packets).is_err());
    }
    Ok(())
}

#[test]
fn absolute_startup_required_once_in_order() -> Result<()> {
    for index in 0..=7 {
        let mut missing = window()?;
        missing[0].remove(index);
        assert!(capture(missing).is_err());
        let mut repeated = window()?;
        let packet = repeated[0][index].clone();
        repeated[2].push(packet);
        assert!(capture(repeated).is_err());
        let mut reversed = window()?;
        reversed[0].swap(index, index + 1);
        assert!(capture(reversed).is_err());
    }
    let [first, _, _] = window()?;
    let [
        P::Login(login),
        P::TickingState(rate),
        _,
        P::PlayerPosition(position),
        P::SetHealth(vitals),
        P::ContainerSetContent(menu),
        ..,
    ] = &first[..]
    else {
        bail!("startup shape")
    };
    let reject = |index: usize, packet: P| {
        let mut input = window().unwrap();
        input[0][index] = packet;
        assert!(capture(input).is_err());
    };
    reject(
        0,
        P::Login(ClientboundLogin {
            entity_id: Id(72),
            ..login.clone()
        }),
    );
    let mut changed = login.clone();
    changed.common.dimension = Identifier::new("minecraft:the_nether");
    reject(0, P::Login(changed));
    let mut changed = login.clone();
    changed.common.dimension_type = DimensionKind::TheNether;
    reject(0, P::Login(changed));
    let mut changed = login.clone();
    changed.common.game_type = GameMode::Creative;
    reject(0, P::Login(changed));
    reject(
        1,
        P::TickingState(ClientboundTickingState {
            is_frozen: true,
            ..rate.clone()
        }),
    );
    reject(
        1,
        P::TickingState(ClientboundTickingState {
            tick_rate: 19.,
            ..rate.clone()
        }),
    );
    reject(2, P::TickingStep(ClientboundTickingStep { tick_steps: 1 }));
    let mut relative = position.clone();
    relative.relative.delta_x = true;
    reject(3, P::PlayerPosition(relative));
    let mut changed = position.clone();
    changed.change.delta.z = 1.;
    reject(3, P::PlayerPosition(changed));
    let mut changed = position.clone();
    changed.change.pos.y = 65.;
    reject(3, P::PlayerPosition(changed));
    let mut changed = position.clone();
    changed.change.look_direction = LookDirection::new(0., 1.);
    reject(3, P::PlayerPosition(changed));
    reject(
        4,
        P::SetHealth(ClientboundSetHealth {
            health: 0.,
            ..vitals.clone()
        }),
    );
    reject(
        4,
        P::SetHealth(ClientboundSetHealth {
            food: 19,
            ..vitals.clone()
        }),
    );
    reject(
        4,
        P::SetHealth(ClientboundSetHealth {
            saturation: 5.,
            ..vitals.clone()
        }),
    );
    reject(
        5,
        P::ContainerSetContent(ClientboundContainerSetContent {
            container_id: 1,
            ..menu.clone()
        }),
    );
    for count in [45, 47] {
        reject(
            5,
            P::ContainerSetContent(ClientboundContainerSetContent {
                items: vec![ItemStack::Empty; count],
                ..menu.clone()
            }),
        );
    }
    for stack in [
        ItemStack::new(ItemKind::Apple, 1),
        ItemStack::Present(ItemStackData::new(ItemKind::Apple, 0)),
        ItemStack::Present(ItemStackData::new(ItemKind::Air, 1)),
    ] {
        let mut changed = menu.clone();
        changed.items[45] = stack.clone();
        reject(5, P::ContainerSetContent(changed));
        reject(
            5,
            P::ContainerSetContent(ClientboundContainerSetContent {
                carried_item: stack,
                ..menu.clone()
            }),
        );
    }
    Ok(())
}

#[test]
fn missing_duplicate_backwards_replaced_and_misbatched_clock() -> Result<()> {
    for time in [0, 99, 100, 101, 103, 104, u64::MAX] {
        let mut input = window()?;
        input[1][0] = sync(time);
        assert!(capture(input).is_err());
    }
    let mut input = window()?;
    input[1].push(sync(102));
    assert!(capture(input).is_err());
    let mut input = window()?;
    input[1].clear();
    input[0].push(sync(102));
    assert!(capture(input).is_err());
    let mut input = window()?;
    input[2].clear();
    assert!(capture(input).is_err());
    let mut input = window()?;
    let sound = input[0].pop().unwrap();
    input[1].insert(0, sound);
    assert!(capture(input).is_err());
    let mut input = window()?;
    let P::SetTime(anchor) = &mut input[1][0] else {
        unreachable!()
    };
    anchor.clock_updates.insert(
        WorldClock::Overworld,
        c_set_time::ClockState {
            total_ticks: 102,
            partial_tick: 0.,
            rate: 1.,
        },
    );
    assert!(capture(input).is_err());
    Ok(())
}

#[test]
fn any_unsupported_receipt_after_a_valid_sound_invalidates_everything() -> Result<()> {
    let [first, _, _] = window()?;
    let P::Login(login) = &first[0] else {
        unreachable!()
    };
    let bell = sound::bell([5.5, 65.5, 9.5], 1)?;
    for packet in [
        P::SoundEntity(ClientboundSoundEntity {
            sound: bell.sound.clone(),
            source: bell.source,
            id: Id(831),
            volume: 2.,
            pitch: 1.,
            seed: 1,
        }),
        P::StopSound(ClientboundStopSound {
            source: None,
            name: None,
        }),
        P::Sound(ClientboundSound { volume: 1., ..bell }),
        P::OpenScreen(ClientboundOpenScreen {
            container_id: 1,
            menu_type: MenuKind::Generic9x3,
            title: "chest".into(),
        }),
        P::ContainerSetSlot(ClientboundContainerSetSlot {
            container_id: 0,
            state_id: 2,
            slot: 0,
            item_stack: ItemStack::Empty,
        }),
        P::ForgetLevelChunk(ClientboundForgetLevelChunk {
            pos: ChunkPos::ZERO,
        }),
        P::LightUpdate(ClientboundLightUpdate {
            x: 0,
            z: 0,
            light_data: Default::default(),
        }),
        P::BlockUpdate(ClientboundBlockUpdate {
            pos: BlockPos::new(5, 65, 7),
            block_state: BlockState::AIR,
        }),
        P::SetEntityMotion(ClientboundSetEntityMotion {
            id: Id(SELF_ID),
            delta: Default::default(),
        }),
        P::UpdateMobEffect(ClientboundUpdateMobEffect {
            entity_id: Id(SELF_ID),
            mob_effect: MobEffect::Blindness,
            data: Default::default(),
        }),
        P::HurtAnimation(ClientboundHurtAnimation {
            id: Id(SELF_ID),
            yaw: 0.,
        }),
        P::PlayerCombatKill(ClientboundPlayerCombatKill {
            player_id: Id(SELF_ID),
            message: "dead".into(),
        }),
        P::Respawn(ClientboundRespawn {
            common: login.common.clone(),
            data_to_keep: 0,
        }),
        P::Disconnect(ClientboundDisconnect {
            reason: "end".into(),
        }),
        P::KeepAlive(ClientboundKeepAlive { id: 0 }),
    ] {
        let mut input = window()?;
        input[1].push(packet);
        assert!(capture(input).is_err());
    }
    let mut input = window()?;
    input[1].push(P::SetHealth(ClientboundSetHealth {
        health: 1.,
        food: 20,
        saturation: 0.,
    }));
    input[1].push(first[4].clone());
    assert!(capture(input).is_err());
    Ok(())
}

#[test]
fn surface_comes_from_received_geometry_and_coherent_light() -> Result<()> {
    for (gold, expected) in [(false, "stone"), (true, "gold_block")] {
        let chunk = terrain(gold)?;
        let seen = terrain::view(&chunk, [5.5, 65.6, 2.5], 0., 0.)?;
        assert!(seen.iter().any(|cell| cell.position == [5, 65, 7]
            && cell.material == expected
            && cell.sample_hits > 0));
        assert!(
            seen.iter()
                .all(|cell| cell.position[2] <= 7 && cell.material != "chest")
        );
    }
    let reject = |chunk: ClientboundLevelChunkWithLight| {
        let mut packets = window().unwrap();
        packets[0][6] = P::LevelChunkWithLight(chunk);
        assert!(capture(packets).is_err());
    };
    let mut invalid = terrain(false)?;
    invalid.x = 1;
    reject(invalid);
    let mut invalid = terrain(false)?;
    invalid.chunk_data.buffer = Arc::new(Box::new([]));
    reject(invalid);
    let mut invalid = terrain(false)?;
    Arc::make_mut(&mut invalid.chunk_data.buffer)[0] ^= 1;
    reject(invalid);
    let mut invalid = terrain(false)?;
    invalid.light_data = Default::default();
    reject(invalid);
    let mut invalid = terrain(false)?;
    Arc::make_mut(&mut invalid.light_data.block_updates)[0][0] ^= 1;
    reject(invalid);
    Ok(())
}

#[test]
fn audit_links_cover_skipped_sounds_and_detect_private_mutation() -> Result<()> {
    let mut input = window()?;
    input[1].push(P::Sound(sound::bell([12.5, 65.5, 9.5], 9)?));
    let mut proof = capture(input)?;
    let candidate = proof.published().clone();
    proof.verify(&candidate)?;
    assert_eq!(proof.links.cues.len(), 2);
    assert_eq!(proof.links.cues[0].public_sequence, Some(1));
    assert_eq!(proof.links.cues[1].public_sequence, None);
    assert_eq!(proof.links.cues[1].game_time, 102);
    proof.links.cues[1].public_sequence = Some(2);
    assert!(proof.verify(&candidate).is_err());
    proof.links.cues[1].public_sequence = None;
    proof.links.cues[0].anchor_receipt = 10;
    assert!(proof.verify(&candidate).is_err());
    proof.links.cues[0].anchor_receipt = 8;
    proof.verify(&candidate)?;
    proof.links.policy.clear();
    assert!(proof.verify(&candidate).is_err());
    Ok(())
}
