//! First-person evidence from two ordinary survival accounts. No world files or DB in the child.
use super::*;
use azalea::{
    BlockPos,
    core::{direction::Direction, game_type::GameMode},
    player::GameProfileComponent,
};
use std::{io::Write, time::Instant};
#[derive(Clone)]
pub(super) struct Watch {
    pub target: [i32; 3],
    pub updates: Vec<(u64, String, Option<u64>)>,
}
#[derive(Default, Resource)]
pub(super) struct Placements(BTreeMap<azalea::ecs::entity::Entity, Vec<Value>>);
pub(super) fn sent(
    event: azalea::ecs::prelude::On<azalea::packet::game::SendGamePacketEvent>,
    mut out: ResMut<Placements>,
) {
    use azalea::protocol::packets::game::{ServerboundGamePacket, s_interact::InteractionHand};
    if let ServerboundGamePacket::UseItemOn(p) = &event.packet {
        let b = &p.block_hit;
        out.0.entry(event.sent_by).or_default().push(json!({"type":"use_item_on","seq":p.seq,
        "main_hand":p.hand==InteractionHand::MainHand,"support":[b.block_pos.x,b.block_pos.y,b.block_pos.z],"north":b.direction==Direction::North,
        "location":[b.location.x,b.location.y,b.location.z],"inside":b.inside,"world_border":b.world_border,"sent_ms":crate::lifecycle_clock::millis().ok()}));
    }
}
fn emit(tag: &str, data: &Value) -> Result<()> {
    println!("{}", json!({"stage":tag,"value":data}));
    std::io::stdout().flush()?;
    Ok(())
}
async fn read_line() -> Result<String> {
    Ok(tokio::task::spawn_blocking(|| {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).map(|_| s)
    })
    .await??)
}
fn sample(bot: &Client, account: &str, session: &str) -> Result<Value> {
    let world = bot.world_name()?.to_string();
    let ecs = bot.ecs.read();
    let own = ecs.entity(bot.entity);
    let p = own
        .get::<GameProfileComponent>()
        .ok_or_else(|| eyre!("no login identity"))?;
    let uuid = own
        .get::<azalea::entity::EntityUuid>()
        .ok_or_else(|| eyre!("no own UUID"))?;
    let rx = ecs.resource::<Receiver>();
    ensure!(
        p.name == account
            && p.uuid == **uuid
            && rx.body.normal(1)
            && !rx.body.currently_dead()
            && own.get::<GameMode>() == Some(&GameMode::Survival),
        "ineligible observed survival body"
    );
    let frame = frame_from_ecs(&ecs, bot.entity, account, &world)?;
    ensure!(
        frame["body"]["grounded"] == true
            && frame["body"]["vitals"]["health_points"]
                .as_f64()
                .is_some_and(|h| h > 0.)
            && frame["own_inventory"]["observed_complete"] == true
            && rx.absolute_inventory.is_some()
            && frame["vision_restricted"] == false
            && frame["visible_cells"].is_array(),
        "no coherent own sight/inventory/body"
    );
    Ok(
        json!({"scope":std::env::var("EMO_HOME_SCOPE")?,"world":std::env::var("EMO_HOME_WORLD")?,"actor":account,
     "uuid":p.uuid.to_string(),"session":session,"connection_monitored":motion_packets::monitored(),"local_entity":rx.actor,"motion":ecs.resource::<MotionPackets>().snapshot(),"login_packet":rx.hud_login,"absolute_inventory_packet":rx.absolute_inventory,
     "stamp_ms":crate::lifecycle_clock::millis()?,"frame":frame}),
    )
}
fn cell<'a>(v: &'a Value, x: i32, z: i32, kind: &str) -> Result<&'a Value> {
    v["frame"]["visible_cells"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| {
            r["position"] == json!([x, 201, z])
                && r["material"] == kind
                && r["sample_hits"].as_u64().is_some_and(|n| n > 0)
        })
        .ok_or_else(|| eyre!("missing visible {kind} surface at {x},201,{z}"))
}
async fn aimed(bot: &Client, account: &str, session: &str, x: i32) -> Result<Value> {
    let start = sample(bot, account, session)?;
    let _ = cell(&start, x, 8, "glowstone")?;
    bot.look_at(BlockPos::new(x, 201, 8).center());
    sleep(Duration::from_millis(300)).await;
    let at = sample(bot, account, session)?;
    let _ = cell(&at, x, 8, "glowstone")?;
    let hit = bot.hit_result()?;
    let b = hit
        .as_block_hit_result_if_not_miss()
        .ok_or_else(|| eyre!("no visible support face"))?;
    ensure!(
        b.block_pos == BlockPos::new(x, 201, 8) && b.direction == Direction::North,
        "support not the observed front face: {b:?}"
    );
    Ok(at)
}
pub(super) async fn run(bot: &Client, account: &str, mode: &str, session: &str) -> Result<Value> {
    let x = match (mode, account) {
        ("_home-left", "HomePartner") | ("_home-watch", "HomeResident") => 7,
        ("_home-middle", "HomeResident") => 8,
        ("_home-right", "HomeResident") => 9,
        ("_home-read" | "_home-audit-read", "HomeResident" | "HomePartner") => 0,
        _ => return Err(eyre!("unregistered home phase or actor")),
    };
    let baseline = sample(bot, account, session)?;
    emit("login_scene", &baseline)?;
    if x == 0 {
        emit("read", &baseline)?;
        if mode == "_home-audit-read" {
            ensure!(
                read_line().await? == "done\n",
                "missing observation closure"
            );
        }
        return Ok(json!({"finished":mode}));
    }
    let origin = aimed(bot, account, session, x).await?;
    if mode == "_home-watch" {
        let worldpos = [x, 201, 7];
        bot.ecs.write().resource_mut::<Receiver>().home_watch = Some(Watch {
            target: worldpos,
            updates: vec![],
        });
        emit("watching", &origin)?;
        let observed=timeout(Duration::from_secs(28),async {
            loop {
                let trace=bot.ecs.read().resource::<Receiver>().home_watch.clone().ok_or_else(||eyre!("watch lost its connection"))?;
                ensure!(trace.updates.len()<=1,"ambiguous multiple target changes: {:?}",trace.updates);
                let change=trace.updates.first().cloned();
                let hit=bot.hit_result()?;
                if let Some((seq,material,Some(observed_ms)))=change && material.trim_start_matches("minecraft:")=="stone" && seq>origin["frame"]["client_packet_seq"].as_u64().unwrap()
                  && hit.as_block_hit_result_if_not_miss().is_some_and(|r|r.block_pos==BlockPos::new(x,201,7) && r.direction==Direction::North) {
                    let ecs=bot.ecs.read();let r=ecs.resource::<Receiver>();
                    ensure!(r.sight_eligible() && r.body.normal(1) && r.hud_login==origin["login_packet"].as_u64(),"observer lost the original view");
                    break Ok::<_,eyre::Report>(json!({"scope":origin["scope"],"world":origin["world"],"actor":account,"uuid":origin["uuid"],"session":session,
                        "origin":origin,"connection_monitored":motion_packets::monitored(),"local_entity":r.actor,"source":"observed","kind":"watched_visible_face_change","before":[x,201,8],"after":worldpos,"material":"stone",
                        "packet":seq,"observed_ms":observed_ms,"last_packet":r.seq,"motion":ecs.resource::<MotionPackets>().snapshot(),"observed_partner_identity":null}));
                } sleep(Duration::from_millis(40)).await;
            }
        }).await??;
        emit("observed", &observed)?;
        return Ok(json!({"finished":mode}));
    }
    let mut authority = respawn_permit::Authority::inherited()?;
    let inv = &origin["frame"]["own_inventory"];
    let slots = inv["slots"]
        .as_array()
        .ok_or_else(|| eyre!("no inventory"))?;
    let candidates: Vec<_> = slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s["quantity"].as_u64().unwrap_or(0) > 0)
        .collect();
    ensure!(candidates.len() == 1, "requires one occupied hand stack");
    let (idx, selected) = candidates[0];
    ensure!(
        (36..45).contains(&idx) && selected["item_ref"] == "minecraft:stone",
        "not an own stone hotbar slot: {selected}"
    );
    let index = (idx - 36) as u8;
    bot.set_selected_hotbar_slot(index);
    sleep(Duration::from_millis(80)).await;
    let id = match x {
        7 => "fit.left",
        8 => "fit.middle",
        _ => "fit.right",
    };
    let target = json!({"visible":cell(&origin,x,8,"glowstone")?,"face":"north","expected_placed_at":[x,201,7]});
    let expires = crate::lifecycle_clock::millis()? + 4000;
    let intent = json!({"profile":"home.placement.v1","id":id,"scope":origin["scope"],"world":origin["world"],"actor":account,"uuid":origin["uuid"],"session":session,
        "writer_epoch":std::env::var("EMO_HOME_EPOCH")?.parse::<i64>()?,"body_epoch":1,"selected":selected,"inventory_revision":inv["revision"],"target":target,"expiry_ms":expires,
        "motion":origin["motion"],"origin_packet":origin["frame"]["client_packet_seq"]});
    emit("origin", &origin)?;
    emit("intent", &intent)?;
    let from_db = read_line().await?;
    ensure!(
        from_db.trim_end() == serde_json::to_string(&intent)?,
        "different claimed placement"
    );
    let mut receipt=authority.execute("id",&intent,|token_deadline|{
        let remain=expires.min(token_deadline).checked_sub(crate::lifecycle_clock::millis()?).ok_or_else(||eyre!("expired home placement"))?;
        ordinary_actions::place_claimed(bot,account,&intent,index,Instant::now()+Duration::from_millis(remain))?;
        Ok(json!({"intent":intent,"mode":"local_enqueue","stamp_ms":crate::lifecycle_clock::millis()?}))
    })?;
    let packet = timeout(Duration::from_secs(3), async {
        loop {
            if let Some(events) = bot
                .ecs
                .read()
                .resource::<Placements>()
                .0
                .get(&bot.entity)
                .cloned()
            {
                ensure!(events.len() == 1, "unexpected placement packet count");
                break Ok::<_, eyre::Report>(events[0].clone());
            }
            sleep(Duration::from_millis(15)).await;
        }
    })
    .await??;
    ensure!(
        packet["main_hand"] == true
            && packet["north"] == true
            && packet["support"] == json!([x, 201, 8]),
        "different ordinary outgoing packet"
    );
    receipt["outgoing"] = packet;
    emit("enqueued", &receipt)?;
    sleep(Duration::from_millis(750)).await;
    Ok(json!({"finished":mode}))
}
