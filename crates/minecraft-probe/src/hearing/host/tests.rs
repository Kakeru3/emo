//! Exercise real queue boundaries and component loss inside the private App.
use super::*;
use crate::hearing::{initial, sound, sync, terrain};
use azalea::{
    InGameState, Vec3,
    account::Account,
    core::entity_id::MinecraftEntityId,
    entity::{
        ActiveEffects, Dead, EntityUuid, LocalEntity, LookDirection, Physics, PlayerAbilities,
        Pose, Position, inventory::Inventory, metadata::Health,
    },
    local_player::{Hunger, PermissionLevel},
    protocol::packets::game::ServerboundKeepAlive,
    registry::{
        builtin::{ItemKind, MobEffect},
        item::{ItemStack, ItemStackData},
    },
    world::WorldName,
};
use subject::Status;

fn ready() -> Result<(App, Entity)> {
    let (mut app, actor) = setup();
    register(app.world_mut(), actor)?;
    Ok((app, actor))
}

fn complete() -> Result<(App, Entity)> {
    let (mut app, actor) = ready()?;
    let mut first = initial(terrain(false)?)?;
    first.push(sync(100));
    first.push(P::Sound(sound::bell([5.5, 65.5, 9.5], 1)?));
    for batch in [first, vec![sync(102)], vec![sync(104)]] {
        feed(&mut app, actor, batch)?;
    }
    Ok((app, actor))
}

fn write(w: &mut World, entity: Entity, packet: P) {
    w.write_message(Incoming {
        entity,
        packet: Arc::new(packet),
    })
    .unwrap();
}

#[test]
fn refuse_late_cleared_and_repeated_registration() -> Result<()> {
    for cleared in [false, true] {
        let (mut app, id) = setup();
        let w = app.world_mut();
        write(w, id, sync(100));
        if cleared {
            w.resource_mut::<Messages<Incoming>>().clear();
        }
        assert!(register(w, id).is_err());
        assert!(close(w).is_err());
    }
    let (mut app, id) = complete()?;
    assert!(register(app.world_mut(), id).is_err());
    assert!(close(app.world_mut()).is_err());
    Ok(())
}

#[test]
fn reject_another_ecs_destination_and_reader_gap() -> Result<()> {
    for gap in [false, true] {
        let (mut app, id) = ready()?;
        let w = app.world_mut();
        if gap {
            write(w, id, sync(100));
            w.resource_mut::<Messages<Incoming>>().clear();
            write(w, id, sync(102));
        } else {
            let stranger = w.spawn_empty().id();
            write(w, stranger, sync(100));
        }
        app.update();
        let journal = app.world().resource::<Journal>();
        assert!(journal.invalid);
        assert_eq!(journal.received(), 0);
    }
    Ok(())
}

#[test]
fn exclusive_queue_tail_and_one_shot_consumption() -> Result<()> {
    let (mut app, id) = complete()?;
    let w = app.world_mut();
    assert_eq!(queue_high(w)?, 11);
    write(w, id, sync(104));
    assert_eq!(queue_high(w)?, 12);
    assert_eq!(w.resource::<Journal>().received(), 11);
    assert!(close(w).is_err());
    assert!(close(w).is_err());
    assert!(register(w, id).is_err());

    let (mut app, id) = complete()?;
    assert_eq!(close(app.world_mut())?.received(), 11);
    assert!(close(app.world_mut()).is_err());
    assert!(register(app.world_mut(), id).is_err());
    Ok(())
}

#[test]
fn any_transmission_or_explicit_host_loss_is_terminal() -> Result<()> {
    let (mut app, id) = complete()?;
    let w = app.world_mut();
    w.trigger(SendGamePacketEvent::new(id, ServerboundKeepAlive { id: 9 }));
    assert_eq!(w.resource::<Journal>().sent, 1);
    assert!(close(w).is_err());

    let (mut app, _) = complete()?;
    app.world_mut().trigger(Lost);
    assert!(close(app.world_mut()).is_err());
    Ok(())
}

#[test]
fn check_independent_ecs_before_registration() {
    // Every control starts before registration. A change-tick comparison
    // alone therefore cannot account for rejecting a mismatched value.
    let reject = |change: fn(&mut World, Entity)| {
        let (mut app, id) = setup();
        change(app.world_mut(), id);
        assert!(register(app.world_mut(), id).is_err());
    };
    reject(|w, e| {
        w.entity_mut(e).remove::<LocalEntity>();
    });
    reject(|w, e| {
        w.entity_mut(e).remove::<InGameState>();
    });
    reject(|w, _| {
        w.spawn(LocalEntity);
    });
    reject(|w, e| {
        w.entity_mut(e).insert(Account::offline("Other"));
    });
    reject(|w, e| {
        w.entity_mut(e)
            .insert(EntityUuid::new(Account::offline("Other").uuid()));
    });
    reject(|w, e| {
        w.entity_mut(e).insert(MinecraftEntityId(72));
    });
    reject(|w, e| {
        w.entity_mut(e).insert(WorldName::new("minecraft:the_end"));
    });
    reject(|w, e| {
        w.entity_mut(e).insert(PermissionLevel(1));
    });
    reject(|w, e| w.get_mut::<PlayerAbilities>(e).unwrap().can_fly = true);
    reject(|w, e| {
        w.entity_mut(e).insert(Dead);
    });
    reject(|w, e| {
        w.entity_mut(e).insert(Health(19.));
    });
    reject(|w, e| {
        w.entity_mut(e).insert(Hunger::default());
    });
    reject(|w, e| w.get_mut::<Hunger>(e).unwrap().food = 19);
    reject(|w, e| w.get_mut::<Physics>(e).unwrap().set_on_ground(false));
    reject(|w, e| w.get_mut::<Physics>(e).unwrap().velocity.y = 0.1);
    reject(|w, e| w.get_mut::<Physics>(e).unwrap().x_acceleration = 1.);
    reject(|w, e| {
        w.entity_mut(e).insert(Position::new(Vec3::ZERO));
    });
    reject(|w, e| {
        w.entity_mut(e).insert(Pose::Crouching);
    });
    reject(|w, e| {
        w.entity_mut(e).insert(LookDirection::new(5., 0.));
    });
    reject(|w, e| {
        w.get_mut::<ActiveEffects>(e)
            .unwrap()
            .insert(MobEffect::Blindness, Default::default());
    });
    reject(|w, e| {
        w.entity_mut(e).remove::<Inventory>();
    });
    reject(|w, e| w.get_mut::<Inventory>(e).unwrap().id = 1);
    reject(|w, e| w.get_mut::<Inventory>(e).unwrap().state_id = 0);
    reject(|w, e| w.get_mut::<Inventory>(e).unwrap().carried = ItemStack::new(ItemKind::Apple, 1));
    reject(|w, e| {
        let mut inv = w.get_mut::<Inventory>(e).unwrap();
        *inv.inventory_menu.slot_mut(45).unwrap() =
            ItemStack::Present(ItemStackData::new(ItemKind::Air, 1));
    });
    reject(|w, e| {
        w.entity_mut(e).remove::<Status>();
    });
    reject(|w, e| w.get_mut::<Status>(e).unwrap().active = false);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().hurt_recently = true);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().vision_restricted = true);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().body = 2);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().login = 2);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().connection = 2);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().world.1 = 2);
    reject(|w, e| w.get_mut::<Status>(e).unwrap().source_boot = "boot2");
    reject(|w, e| w.get_mut::<Status>(e).unwrap().identity[0] = "Other");
}

#[test]
fn detect_recovery_between_cuts_and_mixed_epochs() -> Result<()> {
    let (mut app, id) = ready()?;
    let w = app.world_mut();
    w.get_mut::<Health>(id).unwrap().0 = 0.;
    w.get_mut::<Health>(id).unwrap().0 = 20.;
    assert!(feed(&mut app, id, vec![sync(100)]).is_err());
    assert!(app.world().resource::<Journal>().invalid);

    let (mut app, id) = complete()?;
    app.world_mut().get_mut::<Status>(id).unwrap().body = 2;
    assert!(close(app.world_mut()).is_err());

    let (mut app, id) = complete()?;
    let w = app.world_mut();
    w.get_mut::<Status>(id).unwrap().login = 2;
    w.get_mut::<Status>(id).unwrap().login = 1;
    assert!(close(w).is_err());
    Ok(())
}

#[test]
fn replay_rechecks_ids_destinations_batches_and_cuts() -> Result<()> {
    let (mut app, _) = complete()?;
    let stranger = app.world_mut().spawn_empty().id();
    let mut journal = close(app.world_mut())?;
    journal.rows[8].batch = 1;
    assert!(journal.batches().is_err());
    journal.rows[8].batch = 0;
    journal.rows[8].seq = 8;
    assert!(journal.batches().is_err());
    journal.rows[8].seq = 9;
    journal.cuts[1].high = 9;
    assert!(journal.batches().is_err());
    journal.cuts[1].high = 10;
    journal.batches()?;
    journal.rows[8].destination = stranger;
    assert!(journal.batches().is_err());
    Ok(())
}

#[test]
fn transient_death_marker_cannot_be_removed_to_restore_the_window() -> Result<()> {
    let (mut app, id) = complete()?;
    let w = app.world_mut();
    w.entity_mut(id).insert(Dead).remove::<Dead>();
    assert!(close(w).is_err());
    Ok(())
}

#[test]
fn independent_reader_limit_even_if_a_producer_overfills_the_queue() -> Result<()> {
    use azalea::protocol::packets::game::{ClientboundAddEntity, ClientboundRotateHead};
    use azalea::registry::builtin::EntityKind;
    let (mut app, actor) = ready()?;
    let mut first = initial(terrain(false)?)?;
    first.push(sync(100));
    let id = MinecraftEntityId(831);
    first.push(P::AddEntity(ClientboundAddEntity {
        id,
        uuid: Account::offline("Other").uuid(),
        entity_type: EntityKind::Player,
        position: Vec3::new(4.75, 64.125, 9.),
        movement: Default::default(),
        x_rot: 0,
        y_rot: 0,
        y_head_rot: 0,
        data: 0,
    }));
    feed(&mut app, actor, first)?;
    feed(&mut app, actor, vec![sync(102)])?;
    let w = app.world_mut();
    write(w, actor, sync(104));
    for _ in queue_high(w)?..4097 {
        write(
            w,
            actor,
            P::RotateHead(ClientboundRotateHead {
                entity_id: id,
                y_head_rot: 1,
            }),
        );
    }
    app.update();
    assert_eq!(queue_high(app.world())?, 4097);
    assert_eq!(app.world().resource::<Journal>().received(), 4096);
    assert!(app.world().resource::<Journal>().invalid);
    assert!(close(app.world_mut()).is_err());
    Ok(())
}

#[test]
fn replay_checks_the_original_sound_body_even_when_only_seed_changes() -> Result<()> {
    let (mut app, _) = complete()?;
    let mut journal = close(app.world_mut())?;
    let body = journal.rows[8].sound_body.as_mut().unwrap();
    assert_eq!(body.len(), 31);
    body[30] ^= 1;
    assert!(journal.batches().is_err());
    Ok(())
}
