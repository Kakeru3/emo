use super::*;
use azalea::{
    core::{entity_id::MinecraftEntityId as Id, game_type::GameMode},
    entity::{
        Attributes, Dead, EntityDataItem, EntityDataValue, EntityMetadataItems, PlayerAbilities,
        inventory::Inventory,
        metadata::{AbstractLivingUsingItem, Health},
    },
    local_player::PermissionLevel,
    protocol::packets::game::*,
    registry::{
        builtin::{DataComponentKind, ItemKind},
        data::WorldClock,
        item::{ItemStack, ItemStackData},
    },
};
use synthetic::{content, health, initial, other, time};

fn registered(food: u32) -> Result<(Collector, Value)> {
    let mut c = Collector::synthetic(food)?;
    let cfg = super::super::wire::registration(71, c.id.to_bits(), 1)?;
    c.register(&cfg, &cfg)?;
    Ok((c, cfg))
}

fn through_j() -> Result<(Collector, Value, Value)> {
    let mut c = Collector::synthetic(6)?;
    let cfg = super::super::wire::registration(71, c.id.to_bits(), 1)?;
    let j = c.j(&cfg, &cfg)?;
    Ok((c, cfg, j))
}

fn image(p: &mut Incoming) -> &mut ClientboundContainerSetContent {
    let Incoming::ContainerSetContent(contents) = p else {
        unreachable!()
    };
    contents
}

fn apple(n: i32) -> ItemStack {
    ItemStack::new(ItemKind::Apple, n)
}

fn single(state: u32, slot: u16, item: ItemStack) -> Incoming {
    Incoming::ContainerSetSlot(ClientboundContainerSetSlot {
        container_id: 0,
        state_id: state,
        slot,
        item_stack: item,
    })
}

fn data(index: u8, value: EntityDataValue) -> Incoming {
    Incoming::SetEntityData(ClientboundSetEntityData {
        id: Id(71),
        packed_items: EntityMetadataItems(vec![EntityDataItem { index, value }]),
    })
}

fn read_j(c: &mut Collector, cfg: &Value, packets: Vec<Incoming>) -> Result<Value> {
    c.feed(packets)?;
    sample(c.app.world_mut(), cfg)
}

#[test]
fn a_same_reference_policy_from_received_hud_with_and_without_apple() -> Result<()> {
    for (food, hotbar, n, eligibility, selected) in [
        (6, 0, 3, "eligible", "meal"),
        (20, 0, 3, "full", "observe"),
        (6, 8, 64, "eligible", "meal"),
        (6, 0, 0, "ineligible_hand", "rest"),
        (10, 0, 0, "ineligible_hand", "observe"),
    ] {
        let (mut c, cfg) = registered(food)?;
        let slot = usize::from(hotbar) + 36;
        {
            let mut inv = c.app.world_mut().get_mut::<Inventory>(c.id).unwrap();
            inv.selected_hotbar_slot = hotbar;
            *inv.inventory_menu.slot_mut(36).unwrap() = ItemStack::Empty;
            *inv.inventory_menu.slot_mut(slot).unwrap() = apple(n);
        }
        let mut packets = initial(food);
        packets[9] = Incoming::SetHeldSlot(ClientboundSetHeldSlot {
            slot: u32::from(hotbar),
        });
        let v = image(&mut packets[10]);
        v.items[36] = ItemStack::Empty;
        v.items[slot] = apple(n);
        let j = read_j(&mut c, &cfg, packets)?;
        let h: hud::Hud = serde_json::from_value(j["hud"].clone())?;
        assert_eq!(h.food(), Some(food));
        assert_eq!(h.eligibility(), eligibility);
        let result = hud::decision(&h, false)?;
        assert_eq!(result["choice"]["selected"], selected);
        assert_eq!(result["executed"], false);
        let f = &j["f"];
        let u = &j["u"];
        assert_eq!(f["clock"], u["clock"]);
        assert_eq!(f["clock"]["game_tick"], 19);
        assert_eq!(f["clock"]["world_sim_time_ms"], 950);
        assert_eq!(f["clock"]["core_step"], 0);
        assert_eq!(f["clock"]["sim_time_ms"], 0);
        assert_eq!(f["body"]["nutrition_fraction"], f64::from(food) / 20.0);
        assert_eq!(f["body"]["health_fraction"], 1.0);
        assert!(f["body"]["air_fraction"].is_null());
        assert!(f["body"]["satiety_fraction"].is_null());
        assert_eq!(f["source"]["source_seq"], 2);
        assert_eq!(f["sensor_sequence"], 2);
        assert_eq!(u["source"]["source_seq"], 3);
        assert_ne!(f["record_id"], u["record_id"]);
        assert_eq!(f["own_inventory"], u["inventory"]);
        assert_eq!(u["inventory"]["owner_ref"], cfg["binding"]["agent"]);
        let slots = u["inventory"]["slots"].as_array().unwrap();
        assert_eq!(slots.len(), 46);
        for (i, v) in slots.iter().enumerate() {
            assert_eq!(v["slot_id"], format!("slot.{i}"));
            if i == slot && n > 0 {
                assert_eq!(v["quantity"], n);
                assert_eq!(v["item_ref"], "minecraft:apple");
                assert_eq!(v["component_digest"], digest(decoded::COMPONENTS));
            } else {
                assert_eq!(v["quantity"], 0);
                assert!(v["item_ref"].is_null() && v["component_digest"].is_null());
            }
        }
        assert_eq!(j["facts"]["inventory"][3], slot);
        assert_eq!(j["sent"], 0);
    }
    Ok(())
}

fn rejected(mut packets: Vec<Incoming>) -> Result<()> {
    let (mut c, cfg) = registered(6)?;
    // A compatible trailing packet cannot restore validity.
    packets.push(other(71));
    assert!(read_j(&mut c, &cfg, packets).is_err());
    assert!(sample(c.app.world_mut(), &cfg).is_err());
    Ok(())
}

#[test]
fn a_inventory_layout_patch_quantity_and_version_are_not_empty_fallbacks() -> Result<()> {
    for i in 0..15 {
        let mut packets = initial(6);
        let inv = image(&mut packets[10]);
        match i {
            0 => {
                inv.items.pop();
            }
            1 => inv.items.push(ItemStack::Empty),
            2 => inv.items[9] = apple(2),
            3 => inv.items[45] = apple(1),
            4 => inv.items[36] = ItemStack::new(ItemKind::Stone, 1),
            5 => {
                inv.items[36]
                    .as_present_mut()
                    .unwrap()
                    .component_patch
                    .insert_component(DataComponentKind::CustomName, None);
            }
            6 => inv.items[36] = apple(65),
            7 => inv.items[36] = ItemStack::Present(ItemStackData::new(ItemKind::Apple, 0)),
            8 => inv.items[36] = ItemStack::Present(ItemStackData::new(ItemKind::Apple, -1)),
            9 => inv.items[36] = ItemStack::Present(ItemStackData::new(ItemKind::Air, 1)),
            10 => inv.carried_item = apple(1),
            11 => inv.container_id = 1,
            12 => inv.state_id = 38,
            13 => inv.items.swap(36, 44),
            _ => inv.items[36] = apple(2),
        }
        rejected(packets)?;
    }
    for invalid in [
        single(37, 36, apple(2)),
        single(36, 36, apple(3)),
        single(39, 36, apple(3)),
        single(38, 46, ItemStack::Empty),
        Incoming::SetPlayerInventory(ClientboundSetPlayerInventory {
            slot: 0,
            contents: apple(1),
        }),
        Incoming::SetHeldSlot(ClientboundSetHeldSlot { slot: 9 }),
    ] {
        let mut packets = initial(6);
        packets.push(invalid);
        rejected(packets)?;
    }
    let mut early = initial(6);
    early.insert(10, single(36, 36, apple(3)));
    rejected(early)
}

#[test]
fn a_actor_metadata_death_permissions_and_slot_identity_are_required() -> Result<()> {
    for i in 0..18 {
        let mut packets = initial(6);
        let Incoming::SetEntityData(meta) = &mut packets[7] else {
            unreachable!()
        };
        match i {
            0 => meta.id = Id(72),
            1 => meta.packed_items.0[1].value = EntityDataValue::Float(0.0),
            2 => {
                meta.packed_items.0.pop();
            }
            3 => {
                meta.packed_items.0.remove(0);
            }
            4 => meta.packed_items.0.push(EntityDataItem {
                index: 9,
                value: EntityDataValue::Float(20.0),
            }),
            5 => meta.packed_items.0[1].value = EntityDataValue::Byte(0),
            6 => {
                packets.remove(8);
            }
            7 => {
                packets.remove(9);
            }
            8 => {
                packets.remove(10);
            }
            9 => packets.push(health(21)),
            10 => packets.push(data(8, EntityDataValue::Byte(1))),
            11 => packets.push(data(9, EntityDataValue::Float(f32::NAN))),
            12 => packets.push(Incoming::EntityEvent(ClientboundEntityEvent {
                entity_id: Id(71),
                event_id: 25,
            })),
            13 => packets.push(Incoming::PlayerCombatKill(ClientboundPlayerCombatKill {
                player_id: Id(71),
                message: Default::default(),
            })),
            14 => packets.push(Incoming::Disconnect(ClientboundDisconnect {
                reason: Default::default(),
            })),
            15 => {
                let Incoming::Login(login) = packets[0].clone() else {
                    unreachable!()
                };
                packets.push(Incoming::Respawn(ClientboundRespawn {
                    common: login.common,
                    data_to_keep: 0,
                }));
            }
            16 => packets.push(Incoming::SetHealth(ClientboundSetHealth {
                health: 0.0,
                food: 6,
                saturation: 0.0,
            })),
            _ => packets.push(Incoming::SetHealth(ClientboundSetHealth {
                health: 20.0,
                food: 6,
                saturation: f32::INFINITY,
            })),
        }
        rejected(packets)?;
    }
    Ok(())
}

#[test]
fn a_independent_ecs_must_match_including_unselected_slots() -> Result<()> {
    for i in 0..22 {
        let (mut c, cfg) = registered(6)?;
        let w = c.app.world_mut();
        let id = c.id;
        match i {
            0 => {
                w.entity_mut(id).remove::<Health>();
            }
            1 => w.get_mut::<Health>(id).unwrap().0 = 0.0,
            2 => {
                w.entity_mut(id).insert(Dead);
            }
            3 => w.get_mut::<Status>(id).unwrap().generation += 1,
            4 => w.get_mut::<Status>(id).unwrap().owner = "other".into(),
            5 => w.get_mut::<Status>(id).unwrap().hazard = true,
            6 => w.get_mut::<Status>(id).unwrap().hurt_recently = true,
            7 => w.get_mut::<Status>(id).unwrap().competing = true,
            8 => w.get_mut::<Status>(id).unwrap().active = false,
            9 => w.get_mut::<PermissionLevel>(id).unwrap().0 = 1,
            10 => w.get_mut::<PlayerAbilities>(id).unwrap().can_fly = true,
            11 => *w.get_mut::<GameMode>(id).unwrap() = GameMode::Creative,
            12 => *w.get_mut::<Id>(id).unwrap() = Id(72),
            13 => w.get_mut::<subject::Offline>(id).unwrap().miss = false,
            14 => w.get_mut::<subject::Offline>(id).unwrap().connected = false,
            15 => w.get_mut::<Inventory>(id).unwrap().selected_hotbar_slot = 1,
            16 => {
                *w.get_mut::<Inventory>(id)
                    .unwrap()
                    .inventory_menu
                    .slot_mut(9)
                    .unwrap() = apple(1)
            }
            17 => {
                w.get_mut::<Attributes>(id)
                    .unwrap()
                    .entity_interaction_range
                    .base = 5.0
            }
            18 => w.get_mut::<AbstractLivingUsingItem>(id).unwrap().0 = true,
            19 => w
                .get_mut::<azalea::entity::Physics>(id)
                .unwrap()
                .set_on_ground(false),
            20 => w.get_mut::<azalea::local_player::Hunger>(id).unwrap().food = 10,
            _ => w.get_mut::<Inventory>(id).unwrap().carried = apple(1),
        }
        assert!(read_j(&mut c, &cfg, initial(6)).is_err(), "ECS case {i}");
    }
    Ok(())
}

fn prefix_for(first: u64, high: u64, food: bool, change: bool) -> Result<(Value, Value)> {
    let (mut c, cfg) = registered(6)?;
    let mut packets = initial(6);
    let first_value = packets.remove(if food { 8 } else { 10 });
    while packets.len() < first as usize - 1 {
        packets.push(other(packets.len() as u64));
    }
    packets.push(first_value);
    while packets.len() < high as usize - 1 {
        packets.push(other(packets.len() as u64));
    }
    packets.push(if food {
        health(6)
    } else {
        single(37, 36, apple(3))
    });
    c.feed(packets)?;
    // True upper bound of the earlier receipt prefix. No operation or
    // claim is generated here. This is not a simulated enqueue event.
    let prefix = c.app.world().resource::<Intake>().history.seq;
    assert_eq!(prefix, high);
    if change {
        let changed = if food {
            c.app
                .world_mut()
                .get_mut::<azalea::local_player::Hunger>(c.id)
                .unwrap()
                .food = 10;
            health(10)
        } else {
            let mut inv = c.app.world_mut().get_mut::<Inventory>(c.id).unwrap();
            inv.state_id = 38;
            *inv.inventory_menu.slot_mut(36).unwrap() = apple(2);
            single(38, 36, apple(2))
        };
        c.feed(vec![changed, other(996)])?;
    }
    let j = sample(c.app.world_mut(), &cfg)?;
    let p = c.p(&cfg)?;
    let d = c.d(&cfg)?;
    replay(&cfg, &j, &p, Some(&d))?;
    let field = if food {
        &j["sources"]["food"]
    } else {
        &j["sources"]["slots"][36]
    };
    assert_eq!(j["login_seq"], 1);
    assert_eq!(field["first"], first);
    let revision = if food {
        "body_revision"
    } else {
        "inventory_revision"
    };
    assert_eq!(j["sources"][revision], 1 + u64::from(change));
    assert_eq!(j["sent"], 0);
    assert_eq!(j["received"], j["processed"]);
    assert_eq!(j["processed"], if change { high + 2 } else { high });
    Ok((field.clone(), j))
}

#[test]
fn b_reannouncements_at_194_and_200_preserve_each_original_source() -> Result<()> {
    for (first, high) in [(45, 194), (44, 200)] {
        for food in [true, false] {
            let (v, j) = prefix_for(first, high, food, false)?;
            assert_eq!(v["carrier"], high);
            assert_eq!(v["changed"], first);
            assert!(v["changed"].as_u64().unwrap() <= high);
            if food {
                assert_eq!(j["hud"]["food_changed"], first);
                assert_eq!(j["hud"]["hud"][0], high);
            } else {
                assert_eq!(j["hud"]["inventory"], first);
                assert_eq!(j["hud"]["main"]["packet"], high);
            }
        }
    }
    Ok(())
}

#[test]
fn b_real_change_195_is_after_prefix_194_but_before_196_without_attribution() -> Result<()> {
    for food in [true, false] {
        let (v, j) = prefix_for(45, 194, food, true)?;
        assert_eq!(j["processed"], 196);
        let changed = v["changed"].as_u64().unwrap();
        assert_eq!(changed, 195);
        assert!(194 < changed && changed <= 196);
        assert_eq!(v["carrier"], 195);
        assert_eq!(j["records"][194]["batch"], 2);
        assert_eq!(j["records"][194]["index"], 1);
        assert!(j.get("enqueue").is_none() && j.get("outcome").is_none());
    }
    Ok(())
}

#[test]
fn b_hp_only_other_slot_change_undo_and_full_repost_do_not_move_food_or_hand() -> Result<()> {
    let (mut c, cfg) = registered(6)?;
    let mut packets = initial(6);
    packets.push(data(9, EntityDataValue::Float(19.0)));
    packets.push(Incoming::SetHealth(ClientboundSetHealth {
        health: 19.0,
        food: 6,
        saturation: 0.0,
    }));
    packets.push(single(38, 9, apple(1)));
    packets.push(single(39, 9, ItemStack::Empty));
    let mut full = content();
    image(&mut full).state_id = 40;
    packets.push(full);
    c.app.world_mut().get_mut::<Health>(c.id).unwrap().0 = 19.0;
    c.app
        .world_mut()
        .get_mut::<Inventory>(c.id)
        .unwrap()
        .state_id = 40;
    let j = read_j(&mut c, &cfg, packets)?;
    let src = &j["sources"];
    assert_eq!(src["food"]["changed"], 9);
    assert_eq!(src["food"]["carrier"], 14);
    assert_eq!(src["hp"]["changed"], 13);
    assert_eq!(src["hp"]["carrier"], 14);
    assert_eq!(src["slots"][9]["changed"], 16);
    assert_eq!(src["slots"][36]["changed"], 11);
    assert_eq!(src["slots"][36]["carrier"], 17);
    assert_eq!(src["ui_state"], 40);
    assert_eq!(src["inventory_revision"], 3);
    assert_eq!(src["body_revision"], 2);
    assert_eq!(j["u"]["inventory"]["revision"], 3);
    assert_eq!(j["f"]["body"]["health_fraction"], 0.95);
    let h: hud::Hud = serde_json::from_value(j["hud"].clone())?;
    assert_eq!(h.eligibility(), "eligible");
    Ok(())
}

#[test]
fn b_same_sequence_in_other_connection_cannot_supply_food_or_slot() -> Result<()> {
    let (mut c, cfg, j) = through_j()?;
    let (_, other_cfg, other_j) = through_j()?;
    assert_ne!(
        cfg["binding"]["connection"],
        other_cfg["binding"]["connection"]
    );
    let p = c.p(&cfg)?;
    let d = c.d(&cfg)?;
    replay(&cfg, &j, &p, Some(&d))?;
    for i in [8, 10] {
        let mut mixed = j.clone();
        // Hold times, seq and every value fixed. Only the connection differs.
        mixed["records"][i]["connection"] = other_j["records"][i]["connection"].clone();
        assert!(replay(&cfg, &mixed, &p, Some(&d)).is_err());
    }
    Ok(())
}

#[test]
fn c_one_message_one_receipt_and_only_the_empty_update_gets_a_cursor() -> Result<()> {
    let (mut c, cfg) = registered(6)?;
    let mut packets = initial(6);
    // Same g, different class. Keep all fields including the exact
    // registry key and total_ticks, independently of game_time.
    let Incoming::SetTime(t) = &mut packets[3] else {
        unreachable!()
    };
    t.game_time = 19;
    t.clock_updates.values_mut().next().unwrap().total_ticks = 67;
    let j = read_j(&mut c, &cfg, packets)?;
    let p = c.p(&cfg)?;
    let d = c.d(&cfg)?;
    replay(&cfg, &j, &p, Some(&d))?;
    let rows = &j["rows"];
    assert_eq!(rows.as_array().unwrap().len(), 12);
    for i in 0..12 {
        assert_eq!(rows[i]["seq"], i + 1);
        assert_eq!(rows[i]["batch"], 1);
        assert_eq!(rows[i]["index"], i + 1);
        assert_eq!(rows[i]["at_ns"], j["records"][i]["at_ns"]);
        if i < 11 {
            assert!(rows[i]["cursor"].is_null());
        }
        if (4..11).contains(&i) {
            assert_eq!(rows[i]["packet"], json!(["other"]));
        }
    }
    assert_eq!(
        rows[0]["packet"],
        json!(["login", 71, "minecraft:overworld", true])
    );
    assert_eq!(rows[1]["packet"], json!(["state", 20f32.to_bits(), false]));
    assert_eq!(rows[2]["packet"], json!(["step", 0]));
    assert_eq!(
        rows[3]["packet"],
        json!(["time", 19, [["minecraft:overworld", 67, 0, 1f32.to_bits()]]])
    );
    assert_eq!(rows[11]["packet"], json!(["time", 19, []]));
    assert_eq!(rows[11]["cursor"], 1);
    assert_eq!(cut(&j)["carrier"], json!([12, 19]));
    assert_eq!(cut(&p)["carrier"], json!([12, 19]));
    assert_eq!(p["rows"][0]["facts"], j["facts"]);
    assert_eq!(p["processed"], 13);
    assert_eq!(d["rows"][0]["cursor"], 4);
    assert_eq!(d["rows"][0]["facts"], j["facts"]);
    assert_eq!(cut(&d)["carrier"], json!([14, 39]));
    assert_eq!(d["processed"], 15);
    let cut_d = &d["sample"];
    let oldest = cut_d["oldest"].as_u64().unwrap();
    assert!(oldest > 0);
    assert_eq!(oldest + cut_d["len"].as_u64().unwrap(), 15);
    assert!(c.d(&cfg).is_err());
    Ok(())
}

#[test]
fn c_profile_refuses_bad_login_rate_step_update_key_and_float_bits() -> Result<()> {
    for i in 0..13 {
        let mut packets = initial(6);
        let Incoming::Login(login) = &mut packets[0] else {
            unreachable!()
        };
        match i {
            0 => login.entity_id = Id(72),
            1 => login.common.game_type = GameMode::Creative,
            2 => login.common.dimension = azalea::Identifier::new("third:overworld"),
            3 => packets.push(packets[0].clone()),
            4 => packets.swap(1, 2),
            5 => {
                packets[1] = Incoming::TickingState(ClientboundTickingState {
                    tick_rate: 20.0,
                    is_frozen: true,
                })
            }
            6 => {
                packets[1] = Incoming::TickingState(ClientboundTickingState {
                    tick_rate: 21.0,
                    is_frozen: false,
                })
            }
            7 => {
                packets[2] = Incoming::TickingStep(ClientboundTickingStep {
                    tick_steps: u32::MAX,
                })
            }
            8 => packets[3] = time(18, Some(WorldClock::TheEnd)),
            9 => {
                packets[3] = time(
                    18,
                    Some(WorldClock::Other(Box::new(azalea::Identifier::new(
                        "third:overworld",
                    )))),
                )
            }
            10 => packets[11] = time(18, None),
            11 => {
                let Incoming::SetTime(t) = &mut packets[3] else {
                    unreachable!()
                };
                t.clock_updates.values_mut().next().unwrap().partial_tick = -0.0;
            }
            _ => {
                let Incoming::SetTime(t) = &mut packets[3] else {
                    unreachable!()
                };
                t.clock_updates.values_mut().next().unwrap().rate = f32::NAN;
            }
        }
        rejected(packets)?;
    }
    Ok(())
}

fn enqueue(w: &mut World, actor: Entity, p: Incoming) {
    w.write_message(ReceiveGamePacketEvent {
        entity: actor,
        packet: std::sync::Arc::new(p),
    })
    .unwrap();
}

#[test]
fn c_real_message_ids_and_independent_queue_detect_gaps_foreign_and_unread_tail() -> Result<()> {
    for i in 0..5 {
        let (mut c, cfg) = registered(6)?;
        if i == 0 {
            enqueue(c.app.world_mut(), c.id, other(0));
            c.app
                .world_mut()
                .resource_mut::<Messages<ReceiveGamePacketEvent>>()
                .clear();
            assert!(c.feed(initial(6)).is_err());
        } else {
            c.feed(initial(6))?;
            match i {
                1 => {
                    let other_entity = c.app.world_mut().spawn_empty().id();
                    enqueue(c.app.world_mut(), other_entity, other(1));
                    c.app.update();
                }
                2 => {
                    enqueue(c.app.world_mut(), c.id, other(0));
                    c.app
                        .world_mut()
                        .resource_mut::<Messages<ReceiveGamePacketEvent>>()
                        .clear();
                    assert!(c.feed(vec![other(1)]).is_err());
                }
                3 => enqueue(c.app.world_mut(), c.id, other(1)),
                _ => {
                    enqueue(c.app.world_mut(), c.id, other(0));
                    c.app
                        .world_mut()
                        .resource_mut::<Messages<ReceiveGamePacketEvent>>()
                        .clear();
                }
            }
        }
        assert!(sample(c.app.world_mut(), &cfg).is_err(), "gap or tail {i}");
        assert!(c.feed(vec![other(2)]).is_err());
    }
    Ok(())
}

#[test]
fn c_receipt_limit_is_inclusive_and_never_resets_on_batch_change() -> Result<()> {
    let (mut c, cfg) = registered(6)?;
    c.feed(initial(6))?;
    c.feed((13..=LIMIT).map(other).collect())?;
    assert_eq!(c.app.world().resource::<Intake>().history.seq, LIMIT);
    assert!(c.feed(vec![other(20)]).is_err());
    assert!(sample(c.app.world_mut(), &cfg).is_err());
    Ok(())
}

#[test]
fn c_replay_checks_ties_batches_sources_and_both_clocks_independently() -> Result<()> {
    let (mut c, cfg, j) = through_j()?;
    let p = c.p(&cfg)?;
    let d = c.d(&cfg)?;
    replay(&cfg, &j, &p, Some(&d))?;
    assert!(replay(&cfg, &j, &p, None).is_err());
    let mut tied = j.clone();
    tied["records"][7]["at_ns"] = j["records"][6]["at_ns"].clone();
    tied["rows"][7]["at_ns"] = j["records"][6]["at_ns"].clone();
    replay(&cfg, &tied, &p, Some(&d))?;
    for i in 0..15 {
        let mut bad = tied.clone();
        match i {
            0 => bad["records"][7]["order"] = json!(7),
            1 => bad["records"][7]["index"] = json!(6),
            2 => bad["records"][7]["batch"] = json!(0),
            3 => bad["records"][7]["seq"] = json!(7),
            4 => bad["records"][7]["ecs"] = json!("0"),
            5 => {
                bad["records"][7]["at_ns"] = json!("0");
                bad["rows"][7]["at_ns"] = json!("0");
            }
            6 => bad["sample"]["login_seq"] = json!(2),
            7 => bad["sample"]["carrier"][0] = json!(4),
            8 => bad["sample"]["len"] = json!(11),
            9 => bad["sample"]["actual"]["binding"]["clock"] = json!("different"),
            10 => bad["rows"][3]["cursor"] = json!(1),
            11 => bad["sample"]["utc"] = json!("2026-13-01T00:00:00.123456789Z"),
            12 => bad["sample"]["sent"] = json!(1),
            13 => bad["sample"]["at_ns"] = json!("18446744073709551616"),
            _ => bad["records"][7]["at_ns"] = json!("01"),
        }
        assert!(
            replay(&cfg, &bad, &p, Some(&d)).is_err(),
            "clock mutation {i}"
        );
    }
    Ok(())
}

#[test]
fn cd_other_and_next_period_pass_only_on_the_correct_side_of_selection() -> Result<()> {
    for food in [6, 20] {
        let mut c = Collector::synthetic(food)?;
        let cfg = super::super::wire::registration(71, c.id.to_bits(), 1)?;
        let j = c.j(&cfg, &cfg)?;
        c.feed(vec![health(food), content()])?;
        let p = c.p(&cfg)?;
        let d = c.d(&cfg)?;
        replay(&cfg, &j, &p, Some(&d))?;
        assert_eq!(j["facts"], p["facts"]);
        assert_eq!(p["facts"], d["facts"]);
        assert_eq!(p["hud"]["food_changed"], j["hud"]["food_changed"]);
        assert_eq!(p["hud"]["hud"][0], 13);
        assert_eq!(p["hud"]["main"]["packet"], 14);
        assert_eq!(p["carrier"], j["carrier"]);
        assert_eq!(d["carrier"][1], 39);
        assert!(replay(&cfg, &j, &d, Some(&p)).is_err());
    }
    let (mut c, cfg, _) = through_j()?;
    assert!(c.feed(vec![time(39, None)]).is_err());
    assert!(c.p(&cfg).is_err());
    Ok(())
}

#[test]
fn cd_transient_change_restoration_competition_or_loss_invalidates_both_windows() -> Result<()> {
    for after_p in [false, true] {
        for i in 0..9 {
            let (mut c, cfg, _) = through_j()?;
            if after_p {
                c.p(&cfg)?;
            }
            match i {
                0 => assert!(c.feed(vec![health(10), health(6)]).is_err()),
                1 => assert!(
                    c.feed(vec![single(38, 36, apple(1)), single(39, 36, apple(3))])
                        .is_err()
                ),
                2 => assert!(
                    c.feed(vec![
                        single(38, 45, apple(1)),
                        single(39, 45, ItemStack::Empty)
                    ])
                    .is_err()
                ),
                3 => assert!(
                    c.feed(vec![
                        data(8, EntityDataValue::Byte(1)),
                        data(8, EntityDataValue::Byte(0))
                    ])
                    .is_err()
                ),
                4 => assert!(
                    c.feed(vec![
                        data(9, EntityDataValue::Float(19.0)),
                        data(9, EntityDataValue::Float(20.0))
                    ])
                    .is_err()
                ),
                5 => invalidate(c.app.world_mut())?,
                6 => {
                    c.app.world_mut().increment_change_tick();
                    let mut s = c.app.world_mut().get_mut::<Status>(c.id).unwrap();
                    s.active = false;
                    s.active = true;
                }
                7 => assert!(
                    c.feed(vec![
                        Incoming::SetHeldSlot(ClientboundSetHeldSlot { slot: 1 }),
                        Incoming::SetHeldSlot(ClientboundSetHeldSlot { slot: 0 })
                    ])
                    .is_err()
                ),
                _ => {
                    let mut different = cfg.clone();
                    different["binding"]["world"][2] = json!("other");
                    assert!(sample(c.app.world_mut(), &different).is_err());
                }
            }
            let result = if after_p { c.d(&cfg) } else { c.p(&cfg) };
            assert!(result.is_err(), "transient change {i}, after_p={after_p}");
            assert!(sample(c.app.world_mut(), &cfg).is_err());
        }
    }
    Ok(())
}

#[test]
fn d_reconstruct_f_u_hud_resources_and_current_subject_before_accepting_copies() -> Result<()> {
    let (mut c, cfg, j) = through_j()?;
    let p = c.p(&cfg)?;
    let d = c.d(&cfg)?;
    replay(&cfg, &j, &p, Some(&d))?;
    for i in 0..15 {
        let mut bad = j.clone();
        match i {
            0 => bad["f"]["body"]["nutrition_fraction"] = json!(0.8),
            1 => bad["f"]["identity"]["branch_id"] = json!("other"),
            2 => bad["f"]["source"]["source_seq"] = json!(1),
            3 => bad["f"]["clock"]["core_step"] = json!(1),
            4 => bad["f"]["clock"]["received_at"] = json!("2026-12-20T00:00:00Z"),
            5 => bad["u"]["inventory"]["owner_ref"] = json!("other"),
            6 => bad["u"]["inventory"]["revision"] = json!(37),
            7 => bad["u"]["inventory"]["slots"][9] = j["u"]["inventory"]["slots"][45].clone(),
            8 => {
                bad["u"]["inventory"]["slots"][36]["component_digest"] = json!(digest(b"different"))
            }
            9 => bad["hud"]["food_changed"] = json!(2),
            10 => bad["sources"]["slots"][36]["carrier"] = json!(3),
            11 => bad["sample"]["subject"]["status"]["generation"] = json!(2),
            12 => bad["facts"]["goal"][2] = json!(false),
            13 => bad["sample"]["subject"]["slots"]
                .as_array_mut()
                .unwrap()
                .clear(),
            _ => bad["records"][8]["decoded"]["SetHealth"]["food"] = json!(10),
        }
        assert!(
            replay(&cfg, &bad, &p, Some(&d)).is_err(),
            "replay mutation {i}"
        );
    }
    Ok(())
}

#[test]
fn c_registration_and_mode_are_fixed_before_receiving() -> Result<()> {
    let mut c = Collector::synthetic(6)?;
    let cfg = super::super::wire::registration(71, c.id.to_bits(), 1)?;
    let mut mismatch = cfg.clone();
    mismatch["binding"]["world"][2] = json!("restarted");
    assert!(c.j(&cfg, &mismatch).is_err());
    assert!(c.j(&cfg, &cfg).is_err());

    let (mut c, cfg) = registered(6)?;
    assert!(attach(&mut c.app, c.id, &cfg).is_err());
    assert!(c.feed(initial(6)).is_err());

    let mut c = Collector::synthetic(6)?;
    let cfg = super::super::wire::registration(71, c.id.to_bits(), 1)?;
    attach(&mut c.app, c.id, &cfg)?;
    c.feed(initial(6))?;
    // A disconnected entity must never substitute for a real connection.
    assert!(sample(c.app.world_mut(), &cfg).is_err());
    Ok(())
}
