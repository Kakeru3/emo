use crate::sight::{self, Surface};
use azalea::{
    JoinOpts, WalkDirection,
    app::{App, Plugin, Update},
    ecs::prelude::{MessageReader, ResMut, Resource},
    entity::{LookDirection, Physics, Position, dimensions::EntityDimensions},
    packet::game::ReceiveGamePacketEvent,
    prelude::*,
    protocol::packets::game::{
        ClientboundGamePacket as P, c_light_update::ClientboundLightUpdatePacketData,
    },
    registry::{builtin::MobEffect, item::ItemStack},
    world::Chunk,
};
use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Cursor,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};
#[derive(Default, Resource)]
struct Receiver {
    home_watch: Option<home_player::Watch>,
    continuous_receipts: VecDeque<(u64, u64, f32, u32, f32)>,
    lost_through: u64,
    hud_login: Option<u64>,
    hud_login_ms: Option<u64>,
    hud_carrier_ms: Option<u64>,
    hud_usage: VecDeque<(u64, String)>,
    food_changed: Option<u64>,
    hud_stacks: Option<Vec<emo_minecraft_probe::hud::Stack>>,
    resource_trace: Option<resource_player::DropTrace>,
    body: respawn_player::Body,
    absolute_pos: Option<(u64, [f64; 3])>,
    absolute_inventory: Option<u64>,
    absolute_health: Option<(u64, f32, &'static str)>,
    seq: u64,
    actor: Option<i32>,
    events: VecDeque<Value>,
    game_time: Option<u64>,
    health: Option<(u64, f32, u32, f32)>,
    vision_effects: u8,
    vision_condition_seq: Option<u64>,
    inventory_seq: Option<u64>,
    menu_state: Option<u32>,
    slots: Option<Vec<Value>>,
    chunks: BTreeMap<(i32, i32), ChunkReceipt>,
}
struct ChunkReceipt {
    seq: u64,
    sections: std::sync::Arc<Box<[u8]>>,
    light: ClientboundLightUpdatePacketData,
}
impl Receiver {
    fn use_signal(&mut self, seq: u64, signal: &str) {
        if self.hud_usage.len() == 16 {
            self.hud_usage.pop_front();
        }
        self.hud_usage.push_back((seq, signal.into()));
    }
    fn sight_eligible(&self) -> bool {
        self.actor.is_some() && self.vision_effects == 0
    }
    fn own_vision_effect(&mut self, effect: MobEffect, active: bool, seq: u64) {
        let bit = match effect {
            MobEffect::Blindness => 1,
            MobEffect::Darkness => 2,
            MobEffect::Nausea => 4,
            _ => return,
        };
        if active {
            self.vision_effects |= bit;
        } else {
            self.vision_effects &= !bit;
        }
        self.vision_condition_seq = Some(seq);
    }
    fn event(&mut self, seq: u64, kind: &str, amount: Option<u32>) {
        if self.events.len() == 32 {
            self.events.pop_front();
        }
        self.events
            .push_back(json!({"client_packet_seq":seq,"kind":kind,"amount":amount}));
    }
}
#[path = "motion_packets.rs"]
mod motion_packets;
use motion_packets::MotionPackets;
struct Capture {
    record_clock: Option<clock_player::Recording>,
    record_use_route: bool,
    record_use_effects: bool,
    record_motion: bool,
    record_home: bool,
}
impl Plugin for Capture {
    fn build(&self, app: &mut App) {
        if let Some(recording) = &self.record_clock {
            clock_player::install(app, recording.clone());
        }
        if self.record_use_route {
            use_player::install(app);
        }
        if self.record_use_effects {
            effects_player::install(app);
        }
        if self.record_home {
            app.init_resource::<home_player::Placements>()
                .add_observer(home_player::sent);
        }
        if self.record_motion {
            app.init_resource::<MotionPackets>();
        }
        app.init_resource::<Receiver>()
            .init_resource::<hud_player::Output>()
            .add_observer(hud_player::sent)
            .init_resource::<resource_player::Outgoing>()
            .add_observer(resource_player::count_outgoing)
            .init_resource::<respawn_player::Outgoing>()
            .add_observer(respawn_player::count_outgoing)
            .add_systems(Update, receive);
    }
}
fn slot(index: usize, item: &ItemStack) -> Value {
    json!({"slot_id":format!("slot.{index}"),"item_ref":if item.count()>0{Some(item.kind().to_string())}else{None},"quantity":item.count(),"component_digest":null})
}
fn receive(
    mut packets: MessageReader<ReceiveGamePacketEvent>,
    mut c: ResMut<Receiver>,
    mut motion: Option<ResMut<MotionPackets>>,
    mut effects: Option<ResMut<effects_player::Trace>>,
    mut clock: Option<ResMut<clock_player::Trace>>,
) {
    if let Some(t) = effects.as_deref_mut() {
        t.begin();
    }
    if let Some(t) = clock.as_deref_mut() {
        t.begin();
    }
    for (event, id) in packets.read_with_id() {
        if let Some(t) = clock.as_deref_mut() {
            t.record(event, id.id as u64 + 1, c.actor);
        }
        if let Some(t) = effects.as_deref_mut() {
            t.record(event.packet.as_ref(), id.id as u64 + 1, c.seq, c.actor);
        }
        if id.id as u64 != c.seq {
            if let Some(journal) = motion.as_deref_mut() {
                journal.gap(c.seq, id.id as u64);
            }
            // A gap invalidates earlier inventory and geometry.
            let mut body = c.body.clone();
            body.gap();
            *c = Receiver {
                body,
                seq: id.id as u64,
                ..Default::default()
            };
        }
        if let Some(journal) = motion.as_deref_mut() {
            journal.observe(event.packet.as_ref(), c.seq + 1, c.actor);
        }
        ingest(&mut c, event.packet.as_ref());
    }
}
fn ingest(c: &mut Receiver, packet: &P) {
    c.seq += 1;
    let seq = c.seq;
    if let Some(trace) = &mut c.resource_trace {
        trace.ingest(packet, seq, c.actor);
    }
    match packet {
        P::Login(p) => {
            let mut body = c.body.clone();
            if c.actor.is_some() {
                body.gap();
            }
            *c = Receiver {
                body,
                seq,
                actor: Some(p.entity_id.0),
                hud_login: Some(seq),
                hud_login_ms: crate::lifecycle_clock::millis().ok(),
                vision_condition_seq: Some(seq),
                ..Default::default()
            };
        }
        P::Respawn(_) => {
            let mut body = c.body.clone();
            body.respawn(seq);
            *c = Receiver {
                seq,
                body,
                actor: c.actor,
                vision_effects: c.vision_effects,
                vision_condition_seq: c.vision_condition_seq,
                ..Default::default()
            };
        }
        P::EntityEvent(p) if Some(p.entity_id.0) == c.actor && p.event_id == 9 => {
            c.use_signal(seq, "own_event_9")
        }
        P::DamageEvent(p) if Some(p.entity_id.0) == c.actor => c.event(seq, "own_damage", None),
        P::HurtAnimation(p) if Some(p.id.0) == c.actor => c.event(seq, "own_hurt_animation", None),
        P::TakeItemEntity(p) if Some(p.player_id.0) == c.actor => {
            c.event(seq, "own_item_pickup", Some(p.amount))
        }
        P::PostEffects(p) => {
            // An absolute list of post-processing pipelines for this client.
            // Their visual transfer functions are outside this ray profile.
            c.vision_effects =
                (c.vision_effects & !8) | if p.post_effects.is_empty() { 0 } else { 8 };
            c.vision_condition_seq = Some(seq);
        }
        P::SetTime(p) => c.game_time = Some(p.game_time),
        P::PlayerCombatKill(p) if c.actor == Some(p.player_id.0) => c.body.death(seq),
        P::PlayerPosition(p) if !p.relative.x && !p.relative.y && !p.relative.z => {
            let v = p.change.pos;
            if [v.x, v.y, v.z].iter().all(|n| n.is_finite()) {
                c.absolute_pos = Some((seq, [v.x, v.y, v.z]));
            }
        }
        P::SetEntityData(p) if c.actor == Some(p.id.0) => {
            // Protocol 777 AbstractLivingEntity metadata index 9 is absolute health.
            for item in &p.packed_items.0 {
                if item.index == 8
                    && let azalea::entity::EntityDataValue::Byte(flags) = item.value
                {
                    c.use_signal(
                        seq,
                        if flags & 1 != 0 {
                            "own_using_item"
                        } else {
                            "own_using_cleared"
                        },
                    );
                }
                if item.index == 9
                    && let azalea::entity::EntityDataValue::Float(h) = item.value
                    && h.is_finite()
                    && h >= 0.
                {
                    c.absolute_health = Some((seq, h, "own_living_metadata_9"));
                    if h == 0. {
                        c.body.death(seq);
                    }
                }
            }
        }
        P::SetHealth(p) => {
            c.hud_carrier_ms = crate::lifecycle_clock::millis().ok();
            if let Some(ms) = c.hud_carrier_ms {
                if c.continuous_receipts.len() == 256 {
                    c.lost_through = c.continuous_receipts.pop_front().unwrap().0;
                }
                c.continuous_receipts
                    .push_back((seq, ms, p.health, p.food, p.saturation));
            }
            if p.health.is_finite() && p.health >= 0. {
                c.absolute_health = Some((seq, p.health, "set_health"));
            }
            if p.health <= 0. {
                c.body.death(seq);
            }
            if c.health.is_none_or(|(_, _, food, _)| food != p.food) {
                c.food_changed = Some(seq);
            }
            c.health = Some((seq, p.health, p.food, p.saturation));
        }
        P::UpdateMobEffect(p) if Some(p.entity_id.0) == c.actor => {
            c.own_vision_effect(p.mob_effect, true, seq)
        }
        P::RemoveMobEffect(p) if Some(p.entity_id.0) == c.actor => {
            c.own_vision_effect(p.effect, false, seq)
        }
        P::ContainerSetContent(p) if p.container_id == 0 => {
            c.hud_stacks = (p.items.len() == 46).then(|| {
                p.items
                    .iter()
                    .enumerate()
                    .map(|(i, s)| hud_player::stack(i as u8, s, seq))
                    .collect()
            });
            c.slots = (p.items.len() == 46).then(|| {
                p.items
                    .iter()
                    .enumerate()
                    .map(|(i, s)| slot(i, s))
                    .collect()
            });
            c.absolute_inventory = c.slots.is_some().then_some(seq);
            c.inventory_seq = Some(seq);
            c.menu_state = Some(p.state_id);
        }
        P::ContainerSetSlot(p) if p.container_id == 0 => {
            if let Some(old) = c
                .hud_stacks
                .as_mut()
                .and_then(|v| v.get_mut(usize::from(p.slot)))
            {
                *old = hud_player::stack(p.slot as u8, &p.item_stack, seq);
            } else {
                c.hud_stacks = None;
            }
            if let Some(s) = &mut c.slots {
                if let Some(old) = s.get_mut(usize::from(p.slot)) {
                    *old = slot(usize::from(p.slot), &p.item_stack);
                } else {
                    c.slots = None;
                }
            }
            c.inventory_seq = Some(seq);
            c.menu_state = Some(p.state_id);
        }
        // These record families use a different slot namespace. Until
        // another absolute own menu snapshot arrives completeness is unknown.
        P::SetPlayerInventory(_) | P::OpenScreen(_) | P::ContainerSetContent(_) => {
            c.slots = None;
            c.inventory_seq = Some(seq);
            c.menu_state = None;
        }
        P::ContainerSetSlot(p) if p.container_id == -2 => {
            c.slots = None;
            c.inventory_seq = Some(seq);
            c.menu_state = None;
        }
        P::LevelChunkWithLight(p) => {
            if c.chunks.len() >= 81 && !c.chunks.contains_key(&(p.x, p.z)) {
                c.chunks.clear();
            }
            c.chunks.insert(
                (p.x, p.z),
                ChunkReceipt {
                    seq,
                    sections: p.chunk_data.buffer.clone(),
                    light: p.light_data.clone(),
                },
            );
        }
        P::BlockUpdate(p) => {
            if let Some(watch) = &mut c.home_watch
                && watch.target == [p.pos.x, p.pos.y, p.pos.z]
            {
                watch.updates.push((
                    seq,
                    p.block_state.to_trait().id().to_owned(),
                    crate::lifecycle_clock::millis().ok(),
                ));
            }
            c.chunks
                .remove(&(p.pos.x.div_euclid(16), p.pos.z.div_euclid(16)));
        }
        P::SectionBlocksUpdate(p) => {
            c.chunks.remove(&(p.section_pos.x, p.section_pos.z));
        }
        P::LightUpdate(p) => {
            c.chunks.remove(&(p.x, p.z));
        }
        P::ForgetLevelChunk(p) => {
            c.chunks.remove(&(p.pos.x, p.pos.z));
        }
        _ => {}
    }
}
#[derive(Clone, Default, Component)]
struct Handle(Option<mpsc::UnboundedSender<(Client, Event)>>);
async fn handle(bot: Client, ev: Event, state: Handle) {
    if matches!(
        ev,
        Event::Spawn
            | Event::Death(_)
            | Event::Login
            | Event::Disconnect(_)
            | Event::ConnectionFailed(_)
    ) && let Some(tx) = state.0
    {
        let _ = tx.send((bot, ev));
    }
}
fn frame(bot: &Client, account: &str) -> Result<Value> {
    let world = bot.world_name()?.to_string();
    frame_from_ecs(&bot.ecs.read(), bot.entity, account, &world)
}
fn frame_from_ecs(
    ecs: &azalea::ecs::world::World,
    entity: azalea::ecs::entity::Entity,
    account: &str,
    world: &str,
) -> Result<Value> {
    ensure!(
        world == "minecraft:overworld",
        "support limited to overworld dimension"
    );
    let actor = ecs.entity(entity);
    let pos = actor
        .get::<Position>()
        .ok_or_else(|| eyre!("no own position"))?;
    let dimensions = actor
        .get::<EntityDimensions>()
        .ok_or_else(|| eyre!("no own dimensions"))?;
    let eye = pos.up(f64::from(dimensions.eye_height));
    let look = actor
        .get::<LookDirection>()
        .ok_or_else(|| eyre!("no own look"))?;
    let physics = actor
        .get::<Physics>()
        .ok_or_else(|| eyre!("no own physics"))?;
    let source = ecs.resource::<Receiver>();
    let origin = (
        (eye.x.floor() as i32).div_euclid(16),
        (eye.z.floor() as i32).div_euclid(16),
    );
    let mut cells = None;
    let mut geometry_seq = None;
    if source.sight_eligible()
        && let Some(packet) = source.chunks.get(&origin)
    {
        let mut raw = Cursor::new(&packet.sections[..]);
        let chunk = Chunk::read_with_dimension_height(
            azalea::buf::Ctx::default(),
            &mut raw,
            384,
            -64,
            &[],
        )?;
        geometry_seq = Some(packet.seq);
        cells = Some(sight::view(
            [eye.x, eye.y, eye.z],
            look.y_rot(),
            look.x_rot(),
            &Surface {
                chunk: &chunk,
                light: &packet.light,
                origin,
            },
        ));
    }
    let body=source.health.map(|(seq,health,food,sat)|json!({"source_packet_seq":seq,"health_points":health,"food_points":food,"saturation_points":sat}));
    Ok(
        json!({"kind":"local_gateway_sample","protocol":777,"dimension":world,"client_packet_seq":source.seq,
        "latest_server_game_tick":source.game_time,"body":{"position":[pos.x,pos.y,pos.z],"eye":[eye.x,eye.y,eye.z],"yaw":look.y_rot(),"pitch":look.x_rot(),"grounded":physics.on_ground(),"vitals":body,"air_fraction":null},
        "own_inventory":{"inventory_id":format!("own.{account}"),"owner_ref":account,"visibility":"own_body","revision":source.inventory_seq.unwrap_or(0),
            "slot_layout_id":"java.777.player_menu","slots":source.slots.as_deref().unwrap_or(&[]),"observed_complete":source.slots.is_some()},
        "vision_condition_packet_seq":source.vision_condition_seq, "vision_restricted":source.actor.map(|_|source.vision_effects!=0),
        "own_events":source.events,"own_menu_state_id":source.menu_state,"sight_source_packet_seq":geometry_seq,"visible_cells":cells,
        "unsupported":{"audible_events":null,"remote_entities":null,"global_snapshot_revision":null}}),
    )
}
#[path = "world_clock/player.rs"]
pub(crate) mod clock_player;
#[path = "use_route/player.rs"]
mod use_player;
pub(crate) use use_player::authorize_route;
#[path = "use_effects/player.rs"]
mod effects_player;
pub(crate) use effects_player::authorize_effects;
#[path = "g02_player.rs"]
mod g02_player;
#[path = "home_player.rs"]
mod home_player;
#[path = "hud_player.rs"]
mod hud_player;
#[path = "movement_player.rs"]
mod movement_player;
#[path = "ordinary_actions.rs"]
mod ordinary_actions;
#[path = "resource_player.rs"]
mod resource_player;
#[path = "respawn_permit.rs"]
mod respawn_permit;
#[path = "respawn_player.rs"]
mod respawn_player;
pub async fn run(port: u16, account: &str, mode: &str) -> Result<Value> {
    if mode.starts_with("_g01-") || mode.starts_with("_home-") {
        motion_packets::monitor_connection()?;
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let client = crate::ordinary_client(mode == "_hud-decision")
        .add_plugins(Capture {
            record_clock: None,
            record_use_route: mode == "_use-route",
            record_use_effects: mode == "_use-effects",
            record_motion: mode.starts_with("_g01-") || mode.starts_with("_home-"),
            record_home: mode.starts_with("_home-"),
        })
        .set_handler(handle)
        .set_state(Handle(Some(tx)))
        .reconnect_after(None)
        .start_with_opts(
            Account::offline(account),
            addr.to_string(),
            JoinOpts::default().custom_socket_addr(addr),
        );
    tokio::pin!(client);
    let controller = async {
        let bot = loop {
            let (bot, e) = rx.recv().await.ok_or_else(|| eyre!("closed"))?;
            match e {
                Event::Spawn => break bot,
                Event::Login => {}
                _ => return Err(eyre!("session interrupted before spawn")),
            }
        };
        eprintln!("gateway spawned");
        let action = async {
            let started = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos();
            let source_session = format!("azalea.{}.{}", std::process::id(), started);
            if mode.starts_with("_g01-") {
                sleep(Duration::from_secs(2)).await;
                return movement_player::run(&bot, account, mode, &source_session).await;
            }
            if mode == "fixture-hold" {
                sleep(Duration::from_secs(16)).await;
                return Ok(json!({"fixture_setup_session":true}));
            }
            if matches!(mode, "_hud-continuous" | "_hud-decision") {
                return hud_player::continuous(
                    &bot,
                    account,
                    &source_session,
                    mode == "_hud-decision",
                )
                .await;
            }
            if mode == "_hud-deadline" {
                return hud_player::run(&bot, account, mode, &source_session).await;
            }
            sleep(Duration::from_secs(2)).await;
            bot.set_direction(0., 0.)?;
            sleep(Duration::from_millis(250)).await;
            if mode == "_use-route" {
                return use_player::run(&bot, &source_session).await;
            }
            if mode == "_use-effects" {
                return effects_player::run(&bot, account, &source_session).await;
            }
            if mode.starts_with("_home-") {
                return home_player::run(&bot, account, mode, &source_session).await;
            }
            if mode == "_sight-switch" {
                let before = frame(&bot, account)?;
                eprintln!("vision baseline sampled");
                let bot = &bot;
                let wait_for = |restricted| async move {
                    timeout(Duration::from_secs(8), async {
                        loop {
                            let matched = {
                                let ecs = bot.ecs.read();
                                let r = ecs.resource::<Receiver>();
                                r.actor.is_some() && (r.vision_effects != 0) == restricted
                            };
                            if matched {
                                return frame(bot, account);
                            }
                            sleep(Duration::from_millis(50)).await;
                        }
                    })
                    .await?
                };
                let first = wait_for(true).await?;
                sleep(Duration::from_secs(1)).await;
                let during = frame(bot, account)?;
                eprintln!("vision restriction sampled");
                let restored = wait_for(false).await?;
                return Ok(
                    json!({"source_session":source_session,"before":before,"restricted":first,"during":during,"restored":restored}),
                );
            }
            if mode.starts_with("_hud-") {
                return hud_player::run(&bot, account, mode, &source_session).await;
            }
            if mode.starts_with("_g02-") {
                return g02_player::run(&bot, account, mode, &source_session).await;
            }
            if mode.starts_with("_resource-") {
                return resource_player::run(&bot, account, mode, &source_session).await;
            }
            if mode != "gateway" {
                return ordinary_actions::perform(&bot, account, mode, &source_session).await;
            }
            let initial = frame(&bot, account)?;
            bot.walk(WalkDirection::Forward);
            sleep(Duration::from_millis(300)).await;
            bot.walk(WalkDirection::None);
            sleep(Duration::from_millis(700)).await;
            let after = frame(&bot, account)?;
            bot.set_direction(180., 0.)?;
            sleep(Duration::from_millis(200)).await;
            let turned = frame(&bot, account)?;
            Ok(
                json!({"mode":"REFERENCE_ONLY","source_session":source_session,"before":initial,"after":after,"turned":turned,"action":"forward_300ms_then_stop_and_turn"}),
            )
        };
        let measurement = if mode == "_respawn-live" {
            let session = format!(
                "azalea.{}.{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            );
            respawn_player::run(&bot, account, &session, &mut rx).await
        } else {
            tokio::select! {res=action=>res,_=rx.recv()=>Err(eyre!("session interrupted during capture"))}
        };
        bot.walk(WalkDirection::None);
        bot.disconnect();
        let _ = timeout(Duration::from_secs(3), async {
            while let Some((_, e)) = rx.recv().await {
                if matches!(e, Event::Disconnect(_)) {
                    break;
                }
            }
        })
        .await;
        bot.exit();
        measurement
    };
    tokio::select! {r=timeout(Duration::from_secs(if mode=="_respawn-live"{120}else if mode=="_hud-continuous"{85}else if mode=="_hud-decision"{120}else{55}),controller)=>r?,e=&mut client=>Err(eyre!("client exited {e:?}"))}
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::core::entity_id::MinecraftEntityId;
    use azalea::protocol::packets::game::{
        c_container_set_content::ClientboundContainerSetContent,
        c_hurt_animation::ClientboundHurtAnimation,
    };
    #[test]
    fn overlapping_own_effects_hide_sight_until_the_last_removal() {
        use azalea::{
            entity::MobEffectData,
            protocol::packets::game::{
                c_remove_mob_effect::ClientboundRemoveMobEffect,
                c_set_health::ClientboundSetHealth,
                c_update_mob_effect::ClientboundUpdateMobEffect,
            },
        };
        let update = |entity, kind| {
            P::UpdateMobEffect(ClientboundUpdateMobEffect {
                entity_id: MinecraftEntityId(entity),
                mob_effect: kind,
                data: MobEffectData {
                    duration: 1,
                    ..Default::default()
                },
            })
        };
        let remove = |entity, kind| {
            P::RemoveMobEffect(ClientboundRemoveMobEffect {
                entity_id: MinecraftEntityId(entity),
                effect: kind,
            })
        };
        let mut c = Receiver {
            actor: Some(3),
            ..Default::default()
        };
        ingest(&mut c, &update(4, MobEffect::Blindness));
        assert!(c.sight_eligible());
        ingest(&mut c, &update(3, MobEffect::Blindness));
        ingest(&mut c, &update(3, MobEffect::Darkness));
        ingest(&mut c, &remove(4, MobEffect::Darkness));
        ingest(&mut c, &remove(3, MobEffect::Blindness));
        assert!(!c.sight_eligible());
        for _ in 0..10 {
            ingest(
                &mut c,
                &P::SetHealth(ClientboundSetHealth {
                    health: 18.,
                    food: 20,
                    saturation: 3.,
                }),
            );
        }
        assert!(!c.sight_eligible());
        assert_eq!(c.vision_condition_seq, Some(5));
        assert_eq!(c.health, Some((15, 18., 20, 3.)));
        ingest(&mut c, &remove(3, MobEffect::Darkness));
        assert!(c.sight_eligible());
        assert_eq!(c.vision_condition_seq, Some(16));
        assert_eq!(c.health.unwrap().0, 15);
        assert!(!Receiver::default().sight_eligible());
    }
    #[test]
    fn own_post_processing_and_status_effects_clear_independently() {
        use azalea::protocol::packets::game::c_post_effects::ClientboundPostEffects;
        let mut c = Receiver {
            actor: Some(3),
            ..Default::default()
        };
        let ids = vec!["minecraft:blur".parse().unwrap()];
        ingest(
            &mut c,
            &P::PostEffects(ClientboundPostEffects { post_effects: ids }),
        );
        assert!(!c.sight_eligible());
        c.own_vision_effect(MobEffect::Blindness, true, 2);
        ingest(
            &mut c,
            &P::PostEffects(ClientboundPostEffects {
                post_effects: vec![],
            }),
        );
        assert!(!c.sight_eligible());
        c.own_vision_effect(MobEffect::Blindness, false, 4);
        assert!(c.sight_eligible());
    }
    #[test]
    fn container_and_foreign_damage_never_become_personal_observation() {
        let mut c = Receiver {
            actor: Some(3),
            ..Default::default()
        };
        let content = |id, len| {
            P::ContainerSetContent(ClientboundContainerSetContent {
                container_id: id,
                state_id: 4,
                items: vec![ItemStack::Empty; len],
                carried_item: ItemStack::Empty,
            })
        };
        ingest(&mut c, &content(0, 46));
        assert_eq!(c.slots.as_ref().unwrap().len(), 46);
        ingest(&mut c, &content(1, 46));
        assert!(c.slots.is_none());
        ingest(&mut c, &content(0, 2));
        assert!(c.slots.is_none());
        let hurt = |n| {
            P::HurtAnimation(ClientboundHurtAnimation {
                id: MinecraftEntityId(n),
                yaw: 0.,
            })
        };
        ingest(&mut c, &hurt(2));
        assert!(c.events.is_empty());
        ingest(&mut c, &hurt(3));
        assert_eq!(c.events.len(), 1);
    }
}
