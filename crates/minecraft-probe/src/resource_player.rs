//! Ordinary input for one protocol-777 survival loop. Only the owner has the database.
use super::*;
use azalea::{
    BlockPos,
    client_inventory::ContainerClickEvent,
    core::game_type::GameMode,
    ecs::{entity::Entity, world::World},
    entity::{EntityDataValue, inventory::Inventory},
    interact::pick::HitResultComponent,
    inventory::operations::{QuickMoveClick, SwapClick},
    mining::StartMiningBlockEvent,
    registry::builtin::{EntityKind, ItemKind},
    world::WorldName,
};
use serde::Serialize;
use std::io::{BufRead, Write};

#[derive(Default, Resource)]
pub(super) struct Outgoing(BTreeMap<Entity, [u64; 3]>);
pub(super) fn count_outgoing(
    event: azalea::ecs::prelude::On<azalea::packet::game::SendGamePacketEvent>,
    mut outgoing: ResMut<Outgoing>,
) {
    use azalea::protocol::packets::game::{ServerboundGamePacket as Pkt, s_player_action::Action};
    let index = match &event.packet {
        Pkt::PlayerAction(p) if p.action == Action::StartDestroyBlock => 0,
        Pkt::ContainerClick(p) if p.container_id == 0 && p.slot_num == 1 => 1,
        Pkt::ContainerClick(p) if p.container_id == 0 && p.slot_num == 0 => 2,
        _ => return,
    };
    outgoing.0.entry(event.sent_by).or_default()[index] += 1;
}
fn outgoing(world: &World, entity: Entity) -> Value {
    let [start, grid, take] = world
        .resource::<Outgoing>()
        .0
        .get(&entity)
        .copied()
        .unwrap_or_default();
    json!({"start_destroy":start,"grid_click":grid,"result_click":take})
}
fn enqueue(
    bot: &Client,
    authority: &mut respawn_permit::Authority,
    intent: &Value,
    local: impl FnOnce(u64) -> Result<u64>,
) -> Result<u64> {
    let before = outgoing(&bot.ecs.read(), bot.entity);
    let result = authority.execute("step_id", intent, local);
    if let Err(error) = &result {
        let w = bot.ecs.read();
        output(
            "rejected",
            &json!({"intent":intent,"reason":error.to_string(),"before":before,"after":outgoing(&w,bot.entity),"own":evidence(w.resource::<Receiver>())}),
        )?;
    }
    result
}

#[derive(Debug, Serialize)]
pub(super) struct DropTrace {
    target: [i32; 3],
    air_seq: Option<u64>,
    spawn: Option<(u64, u32)>,
    item_seq: Option<u64>,
    pickup_seq: Option<u64>,
    ambiguous: bool,
}
impl DropTrace {
    pub(super) fn ingest(&mut self, p: &P, seq: u64, actor: Option<i32>) {
        match p {
            P::BlockUpdate(p) if [p.pos.x, p.pos.y, p.pos.z] == self.target => {
                if p.block_state.is_air() {
                    self.air_seq = Some(seq);
                } else {
                    self.air_seq = None;
                }
            }
            P::AddEntity(p)
                if p.entity_type == EntityKind::Item
                    && [p.position.x, p.position.y, p.position.z]
                        .into_iter()
                        .zip(self.target)
                        .all(|(v, t)| v.floor() == f64::from(t)) =>
            {
                self.ambiguous |= self.spawn.is_some();
                self.spawn = u32::try_from(p.id.0).ok().map(|id| (seq, id));
            }
            P::SetEntityData(p)
                if self
                    .spawn
                    .is_some_and(|(_, id)| Some(id) == u32::try_from(p.id.0).ok()) =>
            {
                for v in &p.packed_items.0 {
                    if let EntityDataValue::ItemStack(stack) = &v.value {
                        self.item_seq =
                            (stack.kind() == ItemKind::OakLog && stack.count() == 1).then_some(seq);
                    }
                }
            }
            P::TakeItemEntity(p)
                if Some(p.player_id.0) == actor
                    && p.amount == 1
                    && self.spawn.is_some_and(|(_, id)| id == p.item_id) =>
            {
                self.pickup_seq = Some(seq)
            }
            _ => {}
        }
    }
}
fn present(slot: &Value, item: &str, qty: u64) -> bool {
    slot["item_ref"] == item && slot["quantity"] == qty
}
fn inventory(r: &Receiver) -> Result<&Vec<Value>> {
    r.slots
        .as_ref()
        .filter(|s| s.len() == 46)
        .ok_or_else(|| eyre!("unknown own inventory"))
}
fn source_slot(slots: &[Value]) -> Result<usize> {
    ensure!(
        slots.iter().filter(|s| s["quantity"] != 0).count() == 1,
        "requires exactly one occupied slot in trial"
    );
    (36..45)
        .find(|&i| present(&slots[i], "minecraft:oak_log", 1))
        .ok_or_else(|| eyre!("requires one acquired hotbar log"))
}
fn grid_ready(s: &[Value]) -> bool {
    s.len() == 46
        && present(&s[0], "minecraft:oak_planks", 4)
        && present(&s[1], "minecraft:oak_log", 1)
        && s[2..].iter().all(|v| v["quantity"] == 0)
}
fn ready(world: &World, entity: Entity) -> Result<()> {
    let actor = world.entity(entity);
    let r = world.resource::<Receiver>();
    ensure!(
        r.body.normal(1)
            && r.absolute_health.is_some_and(|(_, h, _)| h > 0.)
            && actor.get::<GameMode>() == Some(&GameMode::Survival)
            && actor
                .get::<Inventory>()
                .is_some_and(|i| i.id == 0 && i.carried.is_empty()),
        "ineligible survival body/menu"
    );
    Ok(())
}
fn evidence(r: &Receiver) -> Value {
    json!({"inventory_revision":r.inventory_seq,"absolute_inventory_packet":r.absolute_inventory,"menu_state":r.menu_state,
        "slots":r.slots.as_ref().map(|s|s.iter().filter(|v|v["quantity"]!=0).collect::<Vec<_>>()), "trace":r.resource_trace})
}
fn output(key: &str, v: &Value) -> Result<()> {
    println!("{}", json!({key:v}));
    std::io::stdout().flush()?;
    Ok(())
}
async fn proposal(account: &str, session: &str, step: &str, input: Value) -> Result<(Value, u64)> {
    let scope = std::env::var("EMO_RESOURCE_SCOPE")?;
    let epoch: u64 = std::env::var("EMO_RESOURCE_EPOCH")?.parse()?;
    ensure!(
        scope.starts_with("resources-") && epoch > 0,
        "invalid fixture scope"
    );
    let deadline = crate::lifecycle_clock::millis()?
        .checked_add(4000)
        .ok_or_else(|| eyre!("clock overflow"))?;
    let intent = json!({"profile":"private_resource.v1","scope":scope,"actor":account,"writer_epoch":epoch,
        "body_epoch":1,"session":session,"step_id":step,"expiry_ms":deadline,"input":input});
    output("intent", &intent)?;
    let claim = tokio::task::spawn_blocking(|| {
        let mut l = String::new();
        std::io::stdin().lock().read_line(&mut l).map(|_| l)
    })
    .await??;
    ensure!(
        claim.trim_end() == serde_json::to_string(&intent)?,
        "claim mismatch"
    );
    Ok((intent, deadline))
}
async fn wait_snapshot(bot: &Client, accept: impl Fn(&Receiver) -> bool) -> Result<Value> {
    for _ in 0..120 {
        {
            let w = bot.ecs.read();
            let r = w.resource::<Receiver>();
            if accept(r) {
                ready(&w, bot.entity)?;
                let mut sample = evidence(r);
                sample["sample_packet"] = json!(r.seq);
                sample["outgoing"] = outgoing(&w, bot.entity);
                return Ok(sample);
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
    let w = bot.ecs.read();
    eyre::bail!(
        "ordinary receipt missing: {}",
        evidence(w.resource::<Receiver>())
    )
}
fn visible_log(world: &World, entity: Entity, account: &str) -> Result<BlockPos> {
    let world_name = world
        .entity(entity)
        .get::<WorldName>()
        .ok_or_else(|| eyre!("world missing"))?;
    let v = frame_from_ecs(world, entity, account, &world_name.to_string())?;
    ensure!(v["vision_restricted"] == false, "vision unavailable");
    let mut logs = v["visible_cells"]
        .as_array()
        .ok_or_else(|| eyre!("missing sight"))?
        .iter()
        .filter(|v| v["material"] == "oak_log");
    let xyz: [i32; 3] = serde_json::from_value(
        logs.next().ok_or_else(|| {
            eyre!(
                "no visible oak log at {} facing {}: {}",
                v["body"]["position"],
                v["body"]["yaw"],
                v["visible_cells"]
            )
        })?["position"]
            .clone(),
    )?;
    ensure!(logs.next().is_none(), "ambiguous log");
    Ok(BlockPos::new(xyz[0], xyz[1], xyz[2]))
}
pub(super) async fn run(bot: &Client, account: &str, mode: &str, session: &str) -> Result<Value> {
    ensure!(account == "ResourcePlayer", "private resource fixture only");
    let mut authority = respawn_permit::Authority::inherited()?;
    if mode == "_resource-break" {
        // Inspect the lit surface underfoot. The player falls one block onto
        // the platform and naturally picks up its drop without a walk command.
        bot.set_direction(0., 80.)?;
        sleep(Duration::from_millis(200)).await;
        let log = visible_log(&bot.ecs.read(), bot.entity, account)?;
        bot.look_at(log.center());
        sleep(Duration::from_millis(250)).await;
        let pre = {
            let w = bot.ecs.read();
            ready(&w, bot.entity)?;
            evidence(w.resource::<Receiver>())
        };
        let xyz = [log.x, log.y, log.z];
        let (intent, deadline) = proposal(
            account,
            session,
            "break",
            json!({"target":xyz,"material":"oak_log","own":pre}),
        )
        .await?;
        let enqueue_packet = enqueue(bot, &mut authority, &intent, |permit_until| {
            let mut w = bot.ecs.write();
            ready(&w, bot.entity)?;
            let r = w.resource::<Receiver>();
            ensure!(
                evidence(r) == pre && inventory(r)?.iter().all(|s| s["quantity"] == 0),
                "requires unchanged empty inventory"
            );
            ensure!(
                visible_log(&w, bot.entity, account)? == log
                    && w.entity(bot.entity)
                        .get::<HitResultComponent>()
                        .and_then(|h| h.as_block_hit_result_if_not_miss())
                        .is_some_and(|h| h.block_pos == log),
                "lost visible crosshair"
            );
            let enqueue_packet = w.resource::<Receiver>().seq;
            w.resource_mut::<Receiver>().resource_trace = Some(DropTrace {
                target: xyz,
                air_seq: None,
                spawn: None,
                item_seq: None,
                pickup_seq: None,
                ambiguous: false,
            });
            ensure!(
                crate::lifecycle_clock::millis()? < deadline.min(permit_until),
                "expired break"
            );
            w.write_message(StartMiningBlockEvent {
                entity: bot.entity,
                position: log,
                force: false,
            })
            .ok_or_else(|| eyre!("mining input absent"))?;
            Ok(enqueue_packet)
        })?;
        output(
            "enqueued",
            &json!({"intent":intent,"packet":enqueue_packet}),
        )?;
        let after = wait_snapshot(bot, |r| {
            r.resource_trace.as_ref().is_some_and(|t| {
                !t.ambiguous
                    && t.air_seq.is_some()
                    && t.item_seq.is_some()
                    && t.pickup_seq.is_some()
            }) && r.slots.as_ref().is_some_and(|s| source_slot(s).is_ok())
        })
        .await?;
        output(
            "receipt",
            &json!({"intent":intent,"enqueue_packet":enqueue_packet,"after":after}),
        )?;
        return Ok(after);
    }
    let pre = {
        let w = bot.ecs.read();
        ready(&w, bot.entity)?;
        evidence(w.resource::<Receiver>())
    };
    let index = {
        let w = bot.ecs.read();
        source_slot(inventory(w.resource::<Receiver>())?)?
    };
    let (intent, deadline) = proposal(
        account,
        session,
        "grid",
        json!({"source_slot":index,"craft_slot":1,"own":pre}),
    )
    .await?;
    let enqueue_packet = enqueue(bot, &mut authority, &intent, |permit_until| {
        let mut w = bot.ecs.write();
        ready(&w, bot.entity)?;
        let r = w.resource::<Receiver>();
        let enqueue_packet = r.seq;
        ensure!(
            evidence(r) == pre && source_slot(inventory(r)?)? == index,
            "grid selection changed"
        );
        let click = ContainerClickEvent {
            entity: bot.entity,
            window_id: 0,
            operation: SwapClick {
                source_slot: 1,
                target_slot: (index - 36) as u8,
            }
            .into(),
        };
        ensure!(
            crate::lifecycle_clock::millis()? < deadline.min(permit_until),
            "grid authorization expired"
        );
        w.trigger(click);
        Ok(enqueue_packet)
    })?;
    output(
        "enqueued",
        &json!({"intent":intent,"packet":enqueue_packet}),
    )?;
    let grid = wait_snapshot(bot, |r| r.slots.as_ref().is_some_and(|s| grid_ready(s))).await?;
    if mode == "_resource-interrupt" {
        eprintln!("grid click reached server; awaiting fixture interruption");
        sleep(Duration::from_secs(15)).await;
        return Err(eyre!("missing designated interruption"));
    }
    output(
        "receipt",
        &json!({"intent":intent,"enqueue_packet":enqueue_packet,"after":grid}),
    )?;
    let (intent, deadline) = proposal(
        account,
        session,
        "take",
        json!({"result_slot":0,"expected":"minecraft:oak_planks","quantity":4,"own":grid}),
    )
    .await?;
    let enqueue_packet = enqueue(bot, &mut authority, &intent, |permit_until| {
        let mut w = bot.ecs.write();
        ready(&w, bot.entity)?;
        let r = w.resource::<Receiver>();
        let enqueue_packet = r.seq;
        ensure!(
            evidence(r)["inventory_revision"] == grid["inventory_revision"]
                && evidence(r)["slots"] == grid["slots"]
                && grid_ready(inventory(r)?),
            "craft result changed"
        );
        let click = ContainerClickEvent {
            entity: bot.entity,
            window_id: 0,
            operation: QuickMoveClick::Left { slot: 0 }.into(),
        };
        ensure!(
            crate::lifecycle_clock::millis()? < deadline.min(permit_until),
            "result authorization expired"
        );
        w.trigger(click);
        Ok(enqueue_packet)
    })?;
    output(
        "enqueued",
        &json!({"intent":intent,"packet":enqueue_packet}),
    )?;
    let after = wait_snapshot(bot, |r| {
        r.slots.as_ref().is_some_and(|s| {
            s[..9].iter().all(|v| v["quantity"] == 0)
                && s[9..45]
                    .iter()
                    .any(|v| present(v, "minecraft:oak_planks", 4))
                && s.iter().all(|v| v["item_ref"] != "minecraft:oak_log")
        })
    })
    .await?;
    output(
        "receipt",
        &json!({"intent":intent,"enqueue_packet":enqueue_packet,"after":after}),
    )?;
    Ok(after)
}
