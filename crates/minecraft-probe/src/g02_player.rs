//! One fixed ordinary food action or read-only observation on a fresh private
//! G02 fixture. Only the account's own received packets enter these samples.
use super::*;
use azalea::{
    core::{direction::Direction, position::BlockPos},
    entity::inventory::Inventory,
    interact::BlockStatePredictionHandler,
    packet::game::SendGamePacketEvent,
    protocol::packets::game::{
        ServerboundPlayerAction, ServerboundUseItem, s_interact::InteractionHand,
        s_player_action::Action,
    },
};
use std::io::{BufRead, Read, Write};

#[path = "g02_clock.rs"]
mod clock;
#[derive(Default, Resource)]
struct Actions(Vec<Value>);

fn observe_action(
    event: azalea::ecs::prelude::On<SendGamePacketEvent>,
    mut actions: ResMut<Actions>,
) {
    use azalea::protocol::packets::game::ServerboundGamePacket as Packet;
    let packet = match &event.packet {
        Packet::UseItem(p) => json!({"packet":"use_item","hand":format!("{:?}",p.hand),"seq":p.seq,
            "x_rot":p.x_rot,"y_rot":p.y_rot}),
        Packet::PlayerAction(p) if matches!(p.action, Action::DropAllItems | Action::DropItem) => {
            json!({"packet":"player_action","action":format!("{:?}",p.action),"seq":p.seq,
                "pos":[p.pos.x,p.pos.y,p.pos.z],"direction":format!("{:?}",p.direction)})
        }
        _ => return,
    };
    actions.0.push(packet);
}
fn sample(r: &Receiver, account: &str, session: &str) -> Value {
    json!({"owner":account,"source_session":session,"watermark":r.seq,
        "absolute_packet":r.absolute_inventory,"login_packet":r.hud_login,"entity_id":r.actor,"body_generation":r.body.generation(),
        "normal_body":r.body.normal(1) && !r.body.currently_dead(),"health":r.health.map(|(_,h,_,_)|h),
        "slot_packets":r.hud_stacks.as_ref().map(|s|s.iter().map(|s|s.packet).collect::<Vec<_>>()),"food":r.health.map(|(seq,_,food,_)|json!({"packet":seq,"points":food})),
        "inventory":{"inventory_id":format!("own.{account}"),"owner_ref":account,"visibility":"own_body",
        "revision":r.inventory_seq.unwrap_or(0),"observed_complete":r.slots.is_some(),
        "slot_layout_id":"java.777.player_menu","slots":r.slots.as_deref().unwrap_or_default()},
        "own_events":r.events,"vanilla_stacks":r.hud_stacks.as_ref().map(|slots|slots.iter().all(|s|s.vanilla_patch))})
}
fn emit(tag: &str, v: &Value) -> Result<()> {
    println!("{}", json!({"stage":tag,"clock":clock::stamp()?,"value":v}));
    std::io::stdout().flush()?;
    Ok(())
}
async fn read() -> Result<Value> {
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().take(65537).read_line(&mut line)?;
        ensure!(
            line.ends_with('\n') && line.len() <= 65536,
            "missing or oversized controller message"
        );
        Ok(serde_json::from_str(&line)?)
    })
    .await?
}
fn eligible_slot(own: &Value, expected: u64) -> Result<u8> {
    ensure!(
        own["inventory"]["observed_complete"] == true && own["vanilla_stacks"] == true,
        "own 46-slot inventory unavailable"
    );
    let slots = own["inventory"]["slots"]
        .as_array()
        .ok_or_else(|| eyre!("missing slots"))?;
    let matches: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s["item_ref"]
                .as_str()
                .is_some_and(|x| x.trim_start_matches("minecraft:") == "apple")
        })
        .collect();
    ensure!(matches.len() == 1, "expected one apple stack");
    let (slot, s) = matches[0];
    ensure!(
        (36..45).contains(&slot) && s["quantity"] == expected,
        "wrong current hotbar quantity"
    );
    Ok((slot - 36) as u8)
}
pub(super) async fn run(bot: &Client, account: &str, mode: &str, session: &str) -> Result<Value> {
    let phase = mode
        .strip_prefix("_g02-")
        .ok_or_else(|| eyre!("G02 phase"))?;
    ensure!(
        match phase {
            "supply" | "receive" => account == "G02Partner",
            "take" | "eat" | "drop" => account == "G02Resident",
            "absolute" => matches!(account, "G02Resident" | "G02Partner"),
            _ => false,
        },
        "unregistered G02 actor/phase"
    );
    {
        let mut w = bot.ecs.write();
        w.init_resource::<Actions>();
        w.add_observer(observe_action);
        w.flush();
        let actor = w.entity(bot.entity);
        let profile = actor
            .get::<azalea::player::GameProfileComponent>()
            .ok_or_else(|| eyre!("missing login profile"))?;
        emit(
            "connected",
            &json!({"actor":account,"session":session,"uuid":profile.uuid.to_string(),"profile_name":profile.name,
            "world":actor.get::<azalea::world::WorldName>().map(ToString::to_string),
            "survival":actor.get::<azalea::core::game_type::GameMode>()==Some(&azalea::core::game_type::GameMode::Survival),
            "clock_domain":crate::lifecycle_clock::domain()?}),
        )?;
    }
    let now = || sample(bot.ecs.read().resource::<Receiver>(), account, session);
    let before = timeout(Duration::from_secs(8), async {
        loop {
            let v = now();
            if v["inventory"]["observed_complete"] == true
                && v["absolute_packet"].as_u64().is_some()
                && v["food"]["points"].as_u64().is_some()
            {
                break v;
            }
            sleep(Duration::from_millis(45)).await;
        }
    })
    .await?;
    emit("ready", &before)?;
    if matches!(phase, "take" | "receive") {
        let n = if phase == "take" { 3 } else { 1 };
        let start = before["watermark"].as_u64().unwrap();
        let pickup = timeout(Duration::from_secs(18), async {
            loop {
                let v = now();
                if v["own_events"].as_array().is_some_and(|events| {
                    events.iter().any(|e| {
                        e["kind"] == "own_item_pickup"
                            && e["client_packet_seq"].as_u64().is_some_and(|t| t > start)
                            && e["amount"] == n
                    })
                }) {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        if pickup.is_err() {
            emit("pickup_not_observed", &now())?;
        }
        pickup?;
        sleep(Duration::from_millis(130)).await;
        emit("received", &now())?;
    } else if phase != "absolute" {
        let quantity = if phase == "drop" { 2 } else { 3 };
        let index = eligible_slot(&before, quantity)?;
        bot.set_selected_hotbar_slot(index);
        bot.set_direction(
            if phase == "supply" { -90. } else { 90. },
            if phase == "eat" { -45. } else { 0. },
        )?;
        sleep(Duration::from_millis(250)).await;
        let branch = std::env::var("EMO_G02_BRANCH")?;
        ensure!(branch.starts_with("g02-"), "invalid private G02 scope");
        let expires = crate::lifecycle_clock::millis()?
            .checked_add(8000)
            .ok_or_else(|| eyre!("clock"))?;
        let proposed = json!({"profile":"private.g02.v2","actor":account,"branch":branch,"verb":phase,"step_id":if phase=="drop"{"transfer"}else{phase},"session":session,
            "revision":before["inventory"]["revision"],"quantity":quantity,"slot":index,"expires_ms":expires});
        emit("proposal", &proposed)?;
        ensure!(read().await? == proposed, "wrong committed action bytes");
        let mut permit = respawn_permit::Authority::inherited()?;
        let evidence = permit.execute("step_id", &proposed, |deadline| {
            let admitted=clock::stamp()?;
            let mut w = bot.ecs.write();
            let r = w.resource::<Receiver>();
            let current = sample(r, account, session);
            ensure!(
                !r.body.currently_dead()
                    && r.body.generation() == 1
                    && current["inventory"]["revision"] == proposed["revision"]
                    && eligible_slot(&current, quantity)? == index
                    && w.get::<Inventory>(bot.entity)
                        .is_some_and(|inv| inv.id == 0 && inv.selected_hotbar_slot == index),
                "changed ordinary input preconditions"
            );
            ensure!(
                crate::lifecycle_clock::millis()? < expires.min(deadline),
                "expired G02 claim"
            );
            ensure!(w.resource::<Actions>().0.is_empty(),"prior food dispatch");
            if phase == "eat" {
                ensure!(
                    current["food"]["points"].as_u64().is_some_and(|v| v < 20),
                    "full or unknown nutrition"
                );
                let facing = w
                    .get::<LookDirection>(bot.entity)
                    .ok_or_else(|| eyre!("orientation"))?;
                let (x_rot, y_rot) = (facing.x_rot(), facing.y_rot());
                let seq = w
                    .get_mut::<BlockStatePredictionHandler>(bot.entity)
                    .ok_or_else(|| eyre!("prediction sequence"))?
                    .start_predicting();
                w.trigger(SendGamePacketEvent::new(
                    bot.entity,
                    ServerboundUseItem {
                        hand: InteractionHand::MainHand,
                        seq,
                        x_rot,
                        y_rot,
                    },
                ));
            } else {
                let action = if phase == "supply" {
                    Action::DropAllItems
                } else {
                    Action::DropItem
                };
                w.trigger(SendGamePacketEvent::new(
                    bot.entity,
                    ServerboundPlayerAction {
                        action,
                        pos: BlockPos::new(0, 0, 0),
                        direction: Direction::Down,
                        seq: 0,
                    },
                ));
            }
            let packets=&w.resource::<Actions>().0;
            ensure!(packets.len()==1, "ambiguous local food enqueue");
            Ok(json!({"permit_received":admitted,"deadline_ms":deadline,"packet":packets[0],"dispatch_clock":clock::stamp()?,
                "session":session,"step_id":proposed["step_id"],"selected_hotbar_slot":index,"before_send":current}))
        })?;
        emit("enqueue", &evidence)?;
        emit("sent", &proposed)?;
        sleep(Duration::from_millis(if phase == "eat" {
            4200
        } else {
            1500
        }))
        .await;
        emit("after", &now())?;
    }
    ensure!(read().await? == json!("leave"), "normal logout handshake");
    Ok(
        json!({"ordinary_logout_requested":true,"actor":account,"session":session,"clock":clock::stamp()?,
        "outgoing_food_packets":bot.ecs.read().resource::<Actions>().0}),
    )
}
