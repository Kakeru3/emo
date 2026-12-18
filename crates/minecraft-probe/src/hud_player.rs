//! A single ordinary main-hand UseItem on an actual crosshair miss.
use super::*;
use azalea::{
    buf::{AzBuf, Ctx},
    core::game_type::GameMode,
    ecs::{entity::Entity, prelude::On, world::World},
    entity::inventory::Inventory,
    interact::{BlockStatePredictionHandler, pick::HitResultComponent},
    packet::game::SendGamePacketEvent,
    protocol::packets::game::{
        ServerboundGamePacket, ServerboundUseItem, s_interact::InteractionHand,
    },
    registry::item::components::EquipmentSlot,
    world::WorldName,
};
use emo_minecraft_probe::hud::arm::Arm;
use emo_minecraft_probe::hud::{ACTOR, Hud, OP, Stack, hash};
use std::io::{BufRead, Write};

#[derive(Default, Resource)]
pub(super) struct Output(BTreeMap<Entity, (u64, ServerboundUseItem)>);
pub(super) fn sent(event: On<SendGamePacketEvent>, mut out: ResMut<Output>) {
    if let ServerboundGamePacket::UseItem(p) = &event.packet {
        let n = out.0.get(&event.sent_by).map_or(1, |(n, _)| n + 1);
        out.0.insert(event.sent_by, (n, p.clone()));
    }
}
pub(super) fn stack(slot: u8, s: &ItemStack, packet: u64) -> Stack {
    Stack {
        slot,
        kind: s.is_present().then(|| s.kind().to_string()),
        count: s.count(),
        vanilla_patch: s.component_patch().is_empty(),
        packet,
    }
}
pub(super) fn sample(w: &World, entity: Entity, session: &str) -> Result<Hud> {
    sample_for(w, entity, session, ACTOR)
}
pub(super) fn sample_for(w: &World, entity: Entity, session: &str, actor: &str) -> Result<Hud> {
    let a = w.entity(entity);
    let r = w.resource::<Receiver>();
    let inv = a.get::<Inventory>();
    let slots = r.slots.as_ref().and(r.hud_stacks.as_ref());
    let main = inv
        .filter(|i| i.selected_hotbar_slot < 9)
        .and_then(|i| slots?.get(usize::from(36 + i.selected_hotbar_slot)))
        .cloned();
    let off = slots.and_then(|v| v.get(45)).cloned();
    let matching = inv
        .zip(main.as_ref())
        .zip(off.as_ref())
        .is_some_and(|((i, m), o)| {
            stack(m.slot, i.held_item(), m.packet) == *m
                && i.get_equipment(EquipmentSlot::Offhand)
                    .is_some_and(|s| stack(45, s, o.packet) == *o)
        });
    let transfer=std::env::var("EMO_HUD_WORLD").ok().map(|world|{
        let profile=a.get::<azalea::player::GameProfileComponent>();
        json!({"world_incarnation":world,"host_boot":std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|s|s.trim().to_owned()),
            "login_profile_name":profile.map(|p|&p.name),"login_profile_uuid":profile.map(|p|p.uuid.to_string()),"entity_uuid":a.get::<azalea::entity::EntityUuid>().map(|u|u.to_string()),
            "login_received_ms":r.hud_login_ms,"carrier_received_ms":r.hud_carrier_ms,"writer_epoch":std::env::var("EMO_HUD_EPOCH").ok().and_then(|e|e.parse::<i64>().ok()),"scope":std::env::var("EMO_HUD_SCOPE").ok()})
    });
    Ok(Hud {
        transfer,
        session: session.into(),
        actor: actor.into(),
        world: a.get::<WorldName>().map(ToString::to_string),
        entity: r.actor,
        login: r.hud_login,
        generation: r.body.generation(),
        normal: r.body.normal(1),
        known_death: r.body.currently_dead(),
        survival: a.get::<GameMode>() == Some(&GameMode::Survival),
        stamp_ms: crate::lifecycle_clock::millis()?,
        watermark: r.seq,
        hp: r.absolute_health.map(|(p, h, _)| (p, h)),
        hud: r.health,
        food_changed: r.food_changed,
        sky: a.get::<HitResultComponent>().map(|v| v.miss()),
        reach: a.get::<azalea::entity::Attributes>().map(|a| {
            [
                a.block_interaction_range.calculate(),
                a.entity_interaction_range.calculate(),
            ]
        }),
        inventory: r.absolute_inventory,
        own_menu: inv
            .is_some_and(|i| i.id == 0 && i.container_menu.is_none() && i.carried.is_empty()),
        main,
        offhand: off,
        hands_match_ecs: matching,
        ordinary_use_signals: r.hud_usage.iter().cloned().collect(),
    })
}
fn report(key: &str, value: &Value) -> Result<()> {
    println!("{}", json!({key:value}));
    std::io::stdout().flush()?;
    Ok(())
}
pub(super) async fn run(bot: &Client, account: &str, mode: &str, session: &str) -> Result<Value> {
    ensure!(account == ACTOR, "wrong HUD fixture actor");
    let observe = || sample(&bot.ecs.read(), bot.entity, session);
    if mode == "_hud-deadline" {
        let origin: u64 = std::env::var("EMO_HUD_ORIGIN")?.parse()?;
        let target = origin
            .checked_add(30020)
            .ok_or_else(|| eyre!("clock overflow"))?;
        let wait = target.saturating_sub(crate::lifecycle_clock::millis()?);
        ensure!(wait <= 30100, "invalid measurement clock");
        sleep(Duration::from_millis(wait)).await;
        let end = target + 800;
        loop {
            let h = observe()?;
            if h.hud.is_some() || h.stamp_ms >= end {
                return Ok(json!({"endpoint":h}));
            }
            sleep(Duration::from_millis(2)).await;
        }
    }
    if mode == "_hud-read" {
        return Ok(json!({"cold":observe()?}));
    }
    bot.set_direction(0., -85.)?;
    if let Some(slot) = {
        let w = bot.ecs.read();
        w.resource::<Receiver>()
            .hud_stacks
            .as_ref()
            .and_then(|slots| {
                slots
                    .get(36..45)?
                    .iter()
                    .find(|s| s.kind.as_deref() == Some("minecraft:apple"))
                    .map(|s| s.slot - 36)
            })
    } {
        bot.set_selected_hotbar_slot(slot);
    }
    sleep(Duration::from_millis(300)).await;
    let pre = observe()?;
    report("pre", &json!(pre))?;
    let scope = std::env::var("EMO_HUD_SCOPE")?;
    let epoch = std::env::var("EMO_HUD_EPOCH")?.parse::<i64>()?;
    let arm = Arm::scope(&scope);
    let allows = |h: &Hud| match arm {
        Some(arm) => arm.permits_use() && arm.origin_failure(h, &scope, epoch).is_none(),
        None => h.transfer.is_none(),
    };
    if !allows(&pre) || pre.eligibility() != "eligible" {
        let w = bot.ecs.read();
        let count = w
            .resource::<Output>()
            .0
            .get(&bot.entity)
            .map_or(0, |(n, _)| *n);
        ensure!(count == 0, "unexpected use during denied selection");
        if arm.is_none() {
            return Ok(json!({"precondition_denied":pre.eligibility(),"use_packets":count}));
        }
        return Ok(
            json!({"precondition_denied":pre.eligibility(),"use_packets":count,
            "no_use":{"format":"hud-transfer.no-use.v1","scope":scope,"writer_epoch":epoch,"session":session,"watermark":pre.watermark,
            "origin_sha256":hash(&serde_json::to_vec(&json!(pre))?),"use_packets":count}}),
        );
    }
    let expiry = pre.stamp_ms + 4000;
    let intent = json!({"format":"hud.use.v1","actor":ACTOR,"scope":std::env::var("EMO_HUD_SCOPE")?,"writer_epoch":std::env::var("EMO_HUD_EPOCH")?.parse::<i64>()?,
        "id":OP,"session":session,"generation":pre.generation,"from":"hud.pre","pre_sha256":hash(&serde_json::to_vec(&json!(pre))?), "expiry_ms":expiry });
    report("intent", &intent)?;
    let claim = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map(|_| line)
    })
    .await??;
    ensure!(
        claim.trim_end() == serde_json::to_string(&intent)?,
        "different durable claim"
    );
    let mut permit = respawn_permit::Authority::inherited()?;
    let physical = issue(bot, session, &pre, &intent, &mut permit, &allows)?;
    report("physical", &physical)?;
    // The normal continuous use stays active. Never retry, release early,
    // change hands, or dispatch another action during this observation window.
    sleep(Duration::from_millis(4800)).await;
    let after = observe()?;
    Ok(json!({"post":after}))
}

fn issue(
    bot: &Client,
    session: &str,
    pre: &Hud,
    intent: &Value,
    permit: &mut respawn_permit::Authority,
    allows: &dyn Fn(&Hud) -> bool,
) -> Result<Value> {
    let expiry = intent["expiry_ms"]
        .as_u64()
        .ok_or_else(|| eyre!("no original deadline"))?;
    permit.execute("id",intent,|until|{
        let mut w=bot.ecs.write();
        let h=sample(&w,bot.entity,session)?;
        ensure!(allows(&h) && pre.same_body(&h) && h.eligibility()=="eligible" && h.main==pre.main && h.offhand==pre.offhand && h.food()==pre.food(),"changed ordinary preconditions");
        let look=w.get::<LookDirection>(bot.entity).ok_or_else(||eyre!("missing look"))?;
        let (x_rot,y_rot)=(look.x_rot(),look.y_rot());
        let seq=w.get_mut::<BlockStatePredictionHandler>(bot.entity).ok_or_else(||eyre!("missing prediction sequence"))?.start_predicting();
        let packet=ServerboundUseItem{hand:InteractionHand::MainHand,seq,x_rot,y_rot};
        let mut bytes=vec![];
        packet.azalea_write(Ctx::default(),&mut bytes)?;
        let now=crate::lifecycle_clock::millis()?;
        ensure!(now<expiry.min(until),"authorization expired");
        w.trigger(SendGamePacketEvent::new(bot.entity,packet.clone()));
        ensure!(w.resource::<Output>().0.get(&bot.entity)==Some(&(1,packet)),"single air use was not locally enqueued");
        Ok(json!({"kind":"ordinary.use_item_air","actor":ACTOR,"operation":intent,"own_at_enqueue":h,"enqueue_ms":now,"downlink_lower_bound":h.watermark,"outgoing_ordinal":1,"hand":"main","sequence":seq,"x_rot":x_rot,"y_rot":y_rot,"protocol":777,"packet_body":bytes}))
    })
}

#[path = "decision_player.rs"]
mod decision_player;
/// A read-only sampling session. Socket output is consumed by a separate Core process.
pub(super) async fn continuous(
    bot: &Client,
    actor: &str,
    session: &str,
    decision_study: bool,
) -> Result<Value> {
    ensure!(actor == ACTOR, "wrong ordinary actor");
    let action = if decision_study {
        Some(decision_player::start(bot, session).await?)
    } else {
        None
    };
    let end = crate::lifecycle_clock::millis()? + 8000;
    let initial = loop {
        let h = sample(&bot.ecs.read(), bot.entity, session)?;
        if h.food().is_some()
            && h.survival
            && h.transfer.as_ref().is_some_and(|v| {
                v["login_profile_name"] == actor
                    && v["login_profile_uuid"].is_string()
                    && v["login_profile_uuid"] == v["entity_uuid"]
            })
        {
            break h;
        }
        ensure!(
            crate::lifecycle_clock::millis()? < end,
            "resident not ready"
        );
        sleep(Duration::from_millis(15)).await;
    };
    let bot = bot.clone();
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Cancel(Arc<AtomicBool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let cancel = Cancel(Arc::new(AtomicBool::new(false)));
    let stopped = cancel.0.clone();
    let output = tokio::task::spawn_blocking(move || -> Result<Value> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Value>(8);
        let writer = std::thread::Builder::new()
            .name("hud-source-output".into())
            .spawn(move || -> std::io::Result<()> {
                let mut out = std::io::BufWriter::new(std::io::stdout().lock());
                for row in rx {
                    serde_json::to_writer(&mut out, &row)?;
                    writeln!(out)?;
                    out.flush()?;
                }
                Ok(())
            })?;
        let result = timed_capture(&bot, &initial, &stopped, &tx, action.as_ref());
        drop(tx);
        writer
            .join()
            .map_err(|_| eyre!("source publisher panicked"))??;
        result
    })
    .await??;
    drop(cancel);
    Ok(output)
}
fn timed_capture(
    bot: &Client,
    initial: &Hud,
    stopped: &std::sync::atomic::AtomicBool,
    tx: &std::sync::mpsc::SyncSender<Value>,
    action: Option<&decision_player::Capture>,
) -> Result<Value> {
    let meta = initial
        .transfer
        .as_ref()
        .ok_or_else(|| eyre!("no scoped identity"))?;
    let origin = initial.stamp_ms;
    let mut previous = None;
    let extent = if action.is_some() { 930 } else { 620 };
    for tick in 1u64..=extent {
        let due = origin + 100 * tick;
        std::thread::sleep(Duration::from_millis(
            due.saturating_sub(crate::lifecycle_clock::millis()?),
        ));
        let wake = crate::lifecycle_clock::millis()?;
        ensure!(
            !stopped.load(std::sync::atomic::Ordering::Acquire),
            "closed capture"
        );
        let (lock, stamp, watermark, hp, latest, new, valid, extra) = {
            let w = bot.ecs.read();
            let lock = crate::lifecycle_clock::millis()?;
            let a = w.entity(bot.entity);
            let r = w.resource::<Receiver>();
            let latest = r
                .continuous_receipts
                .back()
                .copied()
                .ok_or_else(|| eyre!("missing carrier"))?;
            let new = if let Some(old) = previous {
                ensure!(r.lost_through <= old, "capture lost carrier packets");
                r.continuous_receipts
                    .iter()
                    .filter(|c| c.0 > old)
                    .copied()
                    .collect::<Vec<_>>()
            } else {
                vec![latest]
            };
            let profile = a.get::<azalea::player::GameProfileComponent>();
            let valid = r.actor == initial.entity
                && r.hud_login == initial.login
                && r.body.normal(initial.generation)
                && !r.body.currently_dead()
                && a.get::<GameMode>() == Some(&GameMode::Survival)
                && a.get::<WorldName>()
                    .is_some_and(|n| n.to_string() == "minecraft:overworld")
                && profile.is_some_and(|p| {
                    p.name == ACTOR
                        && meta["entity_uuid"] == p.uuid.to_string()
                        && a.get::<azalea::entity::EntityUuid>()
                            .is_some_and(|u| **u == p.uuid)
                })
                && r.absolute_health
                    .is_some_and(|(_, h, _)| h.is_finite() && h > 0.)
                && r.health.is_some_and(|(seq, h, n, _)| {
                    seq == latest.0 && h.is_finite() && h > 0. && n <= 20
                });
            let extra = action
                .map(|act| act.capture(&w, bot.entity, initial, tick))
                .transpose()?;
            let stamp = extra
                .as_ref()
                .and_then(|v| v["hud"]["stamp_ms"].as_u64())
                .unwrap_or(crate::lifecycle_clock::millis()?);
            (
                lock,
                stamp,
                r.seq,
                r.absolute_health.map(|(seq, h, _)| (seq, h)),
                latest,
                new,
                valid,
                extra,
            )
        };
        let timing = json!({"wake_ms":wake,"ecs_acquired_ms":lock,"capture_ms":stamp});
        if stamp < due || stamp >= due + 100 || !valid {
            let why = if !valid {
                "living_identity_or_body_changed"
            } else {
                "physical_cell_missed"
            };
            return Ok(
                json!({"capture_stopped":why,"expected_tick":tick,"due_ms":due,"origin_ms":origin,"timing":timing,"session":initial.session,"watermark":watermark,
                "thread_schedstat":std::fs::read_to_string("/proc/thread-self/schedstat").ok()}),
            );
        }
        let row = json!({"format":"ordinary.hud.cycle.v1","tick":tick,"sample_id":format!("hud.{tick}"),"scope":meta["scope"],"epoch":meta["writer_epoch"],
            "world_incarnation":meta["world_incarnation"],"host_boot":meta["host_boot"],"actor":ACTOR,"uuid":meta["entity_uuid"],"session":initial.session,"entity":initial.entity,
            "login_packet":initial.login,"generation":initial.generation,"living":true,"survival":true,"own_hp":hp,
            "origin_ms":origin,"capture_ms":stamp,"watermark":watermark,"carrier":latest,"new_carriers":new,"timing":timing});
        let row = if let Some(extra) = extra {
            json!({"format":"decision.ordinary.v1","cycle":row,"person":extra})
        } else {
            row
        };
        if tx.try_send(row).is_err() {
            return Ok(
                json!({"capture_stopped":"source_output_backlog","expected_tick":tick,"due_ms":due,"origin_ms":origin,"timing":timing,"session":initial.session,"watermark":watermark}),
            );
        }
        previous = Some(watermark);
    }
    Ok(json!({"capture_finished":extent,"origin_ms":origin,"session":initial.session}))
}
