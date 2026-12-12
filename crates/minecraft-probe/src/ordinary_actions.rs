use super::*;
use azalea::{
    core::{direction::Direction, position::BlockPos},
    ecs::{entity::Entity, world::World},
    entity::inventory::Inventory,
    interact::{StartUseItemEvent, pick::HitResultComponent},
    packet::game::SendGamePacketEvent,
    protocol::packets::game::s_interact::InteractionHand,
    protocol::packets::game::s_player_action::{Action, ServerboundPlayerAction},
    world::WorldName,
};
use std::{
    io::{BufRead, Write},
    time::Instant,
};

fn own_summary(bot: &Client, account: &str) -> Result<Value> {
    let state = frame(bot, account)?;
    let inventory = &state["own_inventory"];
    ensure!(
        inventory["observed_complete"] == true,
        "own inventory incomplete"
    );
    let slots = inventory["slots"]
        .as_array()
        .ok_or_else(|| eyre!("invalid slots"))?;
    let occupied: Vec<_> = slots
        .iter()
        .filter(|s| s["quantity"].as_i64().unwrap_or(0) > 0)
        .collect();
    Ok(
        json!({"account":account,"inventory_id":inventory["inventory_id"],"slot_layout_id":inventory["slot_layout_id"],"revision":inventory["revision"],"occupied":occupied,"own_events":state["own_events"]}),
    )
}

fn hand_slot<'a>(inventory: &'a Value, name: &str) -> Result<(&'a Value, u8)> {
    let slots = inventory["occupied"]
        .as_array()
        .ok_or_else(|| eyre!("invalid inventory"))?;
    for slot in slots {
        let kind = slot["item_ref"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches("minecraft:");
        if kind != name {
            continue;
        }
        let Some(index) = slot["slot_id"]
            .as_str()
            .and_then(|id| id.strip_prefix("slot."))
            .and_then(|n| n.parse::<u8>().ok())
        else {
            continue;
        };
        if (36..45).contains(&index) {
            return Ok((slot, index - 36));
        }
    }
    Err(eyre!("no own {name} in hotbar: {inventory}"))
}

fn visible_again(fresh: &Value, target: &Value) -> bool {
    fresh["vision_restricted"] == false
        && fresh["visible_cells"].as_array().is_some_and(|cells| {
            cells.iter().any(|cell| {
                cell["position"] == target["visible"]["position"]
                    && cell["material"] == target["visible"]["material"]
            })
        })
}

enum PlayerInput {
    Place,
    Drop,
}

fn validate_current(
    ecs: &World,
    entity: Entity,
    account: &str,
    intent: &Value,
    index: u8,
    place: bool,
) -> Result<PlayerInput> {
    ensure!(
        ecs.resource::<Receiver>().body.normal(1),
        "ordinary action fenced by body epoch"
    );
    let actor = ecs.get_entity(entity)?;
    let world = actor
        .get::<WorldName>()
        .ok_or_else(|| eyre!("missing player world"))?;
    let fresh = frame_from_ecs(ecs, entity, account, &world.to_string())?;
    let inv = &fresh["own_inventory"];
    ensure!(
        inv["observed_complete"] == true
            && inv["revision"] == intent["inventory_revision"]
            && inv["slots"].get(36 + usize::from(index)) == Some(&intent["selected"])
            && actor
                .get::<Inventory>()
                .is_some_and(|i| i.selected_hotbar_slot == index),
        "inventory changed before dispatch"
    );
    if !place {
        return Ok(PlayerInput::Drop);
    }
    let target = &intent["target"];
    ensure!(visible_again(&fresh, target), "target no longer visible");
    let hit = actor
        .get::<HitResultComponent>()
        .and_then(|hit| hit.as_block_hit_result_if_not_miss())
        .ok_or_else(|| eyre!("lost crosshair"))?;
    ensure!(
        json!([hit.block_pos.x, hit.block_pos.y, hit.block_pos.z]) == target["visible"]["position"]
            && hit.direction == Direction::North,
        "crosshair changed"
    );
    Ok(PlayerInput::Place)
}

// Called with the client's final ECS write guard. Neither branch re-acquires it.
fn submit(
    ecs: &mut World,
    entity: Entity,
    deadline: Instant,
    validate: impl FnOnce(&World) -> Result<PlayerInput>,
) -> Result<()> {
    let action = validate(ecs)?;
    match action {
        PlayerInput::Place => {
            let event = StartUseItemEvent {
                entity,
                hand: InteractionHand::MainHand,
                force_block: None,
            };
            ensure!(Instant::now() < deadline, "action authorization expired");
            ecs.write_message(event)
                .ok_or_else(|| eyre!("use-item input unavailable"))?;
        }
        PlayerInput::Drop => {
            let event = SendGamePacketEvent::new(
                entity,
                ServerboundPlayerAction {
                    action: Action::DropItem,
                    pos: BlockPos::new(0, 0, 0),
                    direction: Direction::Down,
                    seq: 0,
                },
            );
            // Same command used by Client::write_packet, under our existing guard.
            let mut commands = ecs.commands();
            ensure!(Instant::now() < deadline, "action authorization expired");
            commands.trigger(event);
        }
    }
    Ok(())
}

async fn approve(intent: &Value) -> Result<()> {
    println!("{}", json!({"proposed":intent}));
    std::io::stdout().flush()?;
    let bytes = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        Ok::<_, std::io::Error>(line)
    })
    .await??;
    ensure!(
        bytes.trim_end() == serde_json::to_string(intent)?,
        "claimed intent differs"
    );
    Ok(())
}

pub(super) async fn perform(
    bot: &Client,
    account: &str,
    mode: &str,
    session: &str,
) -> Result<Value> {
    let before = own_summary(bot, account)?;
    if mode == "_inventory" {
        return Ok(json!({"session":session,"inventory":before}));
    }
    if mode == "_receiver" {
        println!(
            "{}",
            json!({"receiver_ready":true,"session":session,"before":before})
        );
        std::io::stdout().flush()?;
        for _ in 0..200 {
            sleep(Duration::from_millis(100)).await;
            if let Ok(after) = own_summary(bot, account)
                && after["occupied"] != before["occupied"]
            {
                return Ok(json!({"session":session,"before":before,"after":after}));
            }
        }
        return Err(eyre!("receiver inventory delta missing"));
    }
    let place = mode == "_place";
    let (selected, index) = hand_slot(&before, if place { "stone" } else { "apple" })?;
    bot.set_selected_hotbar_slot(index);
    let mut target = Value::Null;
    if place {
        let view = frame(bot, account)?;
        let cells = view["visible_cells"]
            .as_array()
            .ok_or_else(|| eyre!("missing sight snapshot"))?;
        let candidates: Vec<_> = cells
            .iter()
            .filter(|c| c["material"] == "glowstone")
            .collect();
        ensure!(candidates.len() == 1, "expected one visible glowstone");
        let pos: [i32; 3] = serde_json::from_value(candidates[0]["position"].clone())?;
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        bot.look_at(block.center());
        sleep(Duration::from_millis(250)).await;
        let hit = bot.hit_result()?;
        let h = hit
            .as_block_hit_result_if_not_miss()
            .ok_or_else(|| eyre!("no crosshair block"))?;
        ensure!(
            h.block_pos == block && h.direction == Direction::North,
            "unexpected crosshair {h:?}"
        );
        target = json!({"visible":candidates[0],"face":"north","expected_placed_at":[pos[0],pos[1],pos[2]-1]});
    } else {
        bot.set_direction(90., 0.)?;
        sleep(Duration::from_millis(250)).await;
    }
    let action_id = std::env::var("EMO_ACTION_ID")?;
    let branch = std::env::var("EMO_ACTION_BRANCH")?;
    let epoch: u64 = std::env::var("EMO_ACTION_WRITER_EPOCH")?.parse()?;
    ensure!(
        account == "ActPlayer" && branch.starts_with("world-actions-"),
        "requires private action fixture"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let intent = json!({"action_id":action_id,"step_id":format!("step.{action_id}"),"fixture":branch,"writer_epoch":epoch,"embodiment_epoch":1,"dispatch_budget_ms":3000,"profile":"private_world_actions.v1","actor":account,"source_session":session,"verb":if place{"place_one_on_visible_face"}else{"drop_one"},"selected":selected,"inventory_revision":before["revision"],"target":target});
    approve(&intent).await?;
    ensure!(
        std::time::Instant::now() < deadline,
        "action authorization expired"
    );
    {
        let mut ecs = bot.ecs.write();
        submit(&mut ecs, bot.entity, deadline, |world| {
            validate_current(world, bot.entity, account, &intent, index, place)
        })?;
    }
    eprintln!("ordinary action dispatched once");
    if mode == "_drop-lost" {
        // End the connection without consulting a post-action inventory or acknowledging the effect.
        sleep(Duration::from_millis(100)).await;
        bot.disconnect();
        return Ok(json!({"status":"UNKNOWN","source_session":session}));
    }
    sleep(Duration::from_secs(2)).await;
    Ok(
        json!({"session":session,"before":before,"after":own_summary(bot,account).ok(),"intent":intent}),
    )
}

// Reuse the same final body, inventory and crosshair validation as a normal fixture placement.
pub(super) fn place_claimed(
    bot: &Client,
    account: &str,
    intent: &Value,
    index: u8,
    deadline: Instant,
) -> Result<()> {
    let mut ecs = bot.ecs.write();
    submit(&mut ecs, bot.entity, deadline, |world| {
        ensure!(
            emo_minecraft_probe::construction_motion::continuous(
                &intent["motion"],
                &world.resource::<MotionPackets>().snapshot(),
                &intent["origin_packet"],
                &json!(world.resource::<Receiver>().seq),
                &json!(world.resource::<Receiver>().actor)
            ),
            "body correction before place"
        );
        validate_current(world, bot.entity, account, intent, index, true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dead_or_replaced_body_refuses_both_ordinary_actions_under_the_ecs_guard() {
        let mut world = World::new();
        world.init_resource::<Receiver>();
        let entity = world.spawn_empty().id();
        world.resource_mut::<Receiver>().body.death(8);
        for after_respawn in [false, true] {
            if after_respawn {
                world.resource_mut::<Receiver>().body.respawn(12);
            }
            for place in [false, true] {
                let result = submit(
                    &mut world,
                    entity,
                    Instant::now() + Duration::from_secs(1),
                    |ecs| validate_current(ecs, entity, "RespawnPlayer", &Value::Null, 0, place),
                );
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("fenced by body epoch")
                );
            }
        }
    }
    #[test]
    fn approval_expiring_during_final_validation_enqueues_neither_input() {
        use azalea::ecs::{message::Messages, observer::On};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let mut world = World::new();
        world.init_resource::<Messages<StartUseItemEvent>>();
        let entity = world.spawn_empty().id();
        let drops = Arc::new(AtomicUsize::new(0));
        let counter = drops.clone();
        world.add_observer(move |_: On<SendGamePacketEvent>| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        world.flush();
        for action in [PlayerInput::Place, PlayerInput::Drop] {
            let deadline = Instant::now() + Duration::from_millis(80);
            let err = submit(&mut world, entity, deadline, |_| {
                // The claim already arrived, and final validation owns the ECS.
                assert!(Instant::now() < deadline);
                while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                    std::thread::sleep(left);
                }
                Ok(action)
            })
            .unwrap_err();
            assert!(err.to_string().contains("authorization expired"));
        }
        world.flush();
        assert_eq!(world.resource::<Messages<StartUseItemEvent>>().len(), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        for action in [PlayerInput::Place, PlayerInput::Drop] {
            submit(
                &mut world,
                entity,
                Instant::now() + Duration::from_secs(3),
                |_| Ok(action),
            )
            .unwrap();
        }
        world.flush();
        assert_eq!(world.resource::<Messages<StartUseItemEvent>>().len(), 1);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
    #[test]
    fn old_target_cannot_authorize_placement_in_restricted_view() {
        let marker = json!({"position":[8,201,8],"material":"glowstone"});
        let target = json!({"visible":marker});
        let mut current = json!({"vision_restricted":false,"visible_cells":[marker]});
        assert!(visible_again(&current, &target));
        current["vision_restricted"] = json!(true);
        assert!(!visible_again(&current, &target));
        current["visible_cells"] = Value::Null;
        assert!(!visible_again(&current, &target));
        current["vision_restricted"] = json!(false);
        assert!(!visible_again(&current, &target));
    }
}
