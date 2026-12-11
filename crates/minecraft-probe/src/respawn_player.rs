//! Normal player commands and packet-local body generations.
use super::*;
use azalea::respawn::PerformRespawnEvent;
use serde::Deserialize;
use std::io::{BufRead, Write};

#[derive(Default, Resource)]
pub(super) struct Outgoing(BTreeMap<azalea::ecs::entity::Entity, u64>);
pub(super) fn count_outgoing(
    event: azalea::ecs::prelude::On<azalea::packet::game::SendGamePacketEvent>,
    mut counts: ResMut<Outgoing>,
) {
    use azalea::protocol::packets::game::{ServerboundGamePacket, s_client_command::Action};
    if matches!(&event.packet,ServerboundGamePacket::ClientCommand(p) if p.action==Action::PerformRespawn)
    {
        *counts.0.entry(event.sent_by).or_default() += 1;
    }
}
#[derive(Clone, Debug)]
pub(super) struct Body {
    epoch: u64,
    death_seq: Option<u64>,
    respawn_seq: Option<u64>,
    requested: bool,
    deadline: Option<u64>,
    released: bool,
    look_deadline: Option<u64>,
    look_sent: bool,
}
impl Default for Body {
    fn default() -> Self {
        Self {
            epoch: 1,
            death_seq: None,
            respawn_seq: None,
            requested: false,
            deadline: None,
            released: true,
            look_deadline: None,
            look_sent: false,
        }
    }
}
impl Body {
    pub(super) fn currently_dead(&self) -> bool {
        self.death_seq.is_some() && self.respawn_seq.is_none()
    }
    pub(super) fn generation(&self) -> u64 {
        self.epoch
    }
    pub(super) fn gap(&mut self) {
        self.epoch += 1;
        self.death_seq = None;
        self.respawn_seq = None;
        self.deadline = None;
        self.requested = true;
        self.released = false;
    }
    pub(super) fn death(&mut self, seq: u64) {
        if self.death_seq.is_none() || self.respawn_seq.is_some() {
            self.epoch += 1;
            self.death_seq = Some(seq);
            self.respawn_seq = None;
            self.requested = false;
            self.deadline = None;
            self.look_sent = false;
            self.look_deadline = None;
            self.released = false;
        }
    }
    pub(super) fn respawn(&mut self, seq: u64) {
        if self.death_seq.is_some() && self.respawn_seq.is_none() {
            self.epoch += 1;
            self.respawn_seq = Some(seq);
            self.released = false;
        } else {
            // A dimension transition or unexplained second respawn invalidates the
            // preceding body but cannot authorize a local resurrection request.
            self.gap();
        }
    }
    pub(super) fn normal(&self, epoch: u64) -> bool {
        self.epoch == epoch && self.released
    }
    fn may_request(&self, epoch: u64, death: u64) -> bool {
        self.epoch == epoch
            && self.death_seq == Some(death)
            && self.respawn_seq.is_none()
            && !self.requested
    }
}
fn resynced(r: &Receiver) -> bool {
    r.body.respawn_seq.is_some_and(|respawn| {
        r.absolute_pos.is_some_and(|(seq, _)| seq > respawn)
            && r.absolute_health
                .is_some_and(|(seq, h, _)| seq > respawn && h.is_finite() && h > 0.)
            && r.absolute_inventory.is_some_and(|seq| seq > respawn)
            && r.slots.is_some()
    })
}
fn snapshot(r: &Receiver, account: &str, session: &str) -> Value {
    json!({"actor":account,"source_session":session,"epoch":r.body.epoch,"death_seq":r.body.death_seq,"death_event_id":r.body.death_seq.map(|n|format!("{session}.death.{n}")),"respawn_seq":r.body.respawn_seq,"enqueued":r.body.requested,"grant_deadline":r.body.deadline,"look_deadline":r.body.look_deadline,"normal_admitted":r.body.normal(r.body.epoch),"resynced":resynced(r),"absolute_pos":r.absolute_pos,"health":r.health,"absolute_health":r.absolute_health,"absolute_inventory_seq":r.absolute_inventory,"inventory_seq":r.inventory_seq,"slots":r.slots,"packet_seq":r.seq,"game_time":r.game_time,"monotonic_ms":crate::lifecycle_clock::millis().ok()})
}
#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Request {
    #[serde(rename = "observe")]
    Observe,
    #[serde(rename = "prepare")]
    Prepare,
    #[serde(rename = "prepare_look")]
    PrepareLook,
    #[serde(rename = "normal")]
    Normal { epoch: u64 },
    #[serde(rename = "release")]
    Release {
        epoch: u64,
        death_event_id: String,
        session: String,
    },
    #[serde(rename = "dispatch")]
    Dispatch {
        intent: Value,
        session: String,
        deadline_monotonic_ms: u64,
    },
    #[serde(rename = "quit")]
    Quit,
}
fn output(v: &Value) -> Result<()> {
    println!("{v}");
    std::io::stdout().flush()?;
    Ok(())
}
fn dispatch(
    bot: &Client,
    account: &str,
    session: &str,
    branch: &str,
    writer: u64,
    req: &Request,
    permit_until: Option<u64>,
) -> Result<Value> {
    let mut ecs = bot.ecs.write();
    let mut r = ecs.resource_mut::<Receiver>();
    match req {
        Request::Observe => {}
        Request::Prepare => {
            ensure!(
                r.body.death_seq.is_some() && r.body.respawn_seq.is_none() && !r.body.requested,
                "no unclaimed current death"
            );
            r.body
                .deadline
                .get_or_insert(crate::lifecycle_clock::millis()? + 10_000);
        }
        Request::PrepareLook => {
            ensure!(
                r.body.normal(r.body.epoch) && resynced(&r) && !r.body.look_sent,
                "normal body unavailable"
            );
            r.body
                .look_deadline
                .get_or_insert(crate::lifecycle_clock::millis()? + 10_000);
        }
        Request::Normal { epoch } => {
            ensure!(r.body.normal(*epoch), "current body rejects normal action")
        }
        Request::Release {
            epoch,
            death_event_id,
            session: expected,
        } => {
            ensure!(
                expected == session
                    && *epoch == r.body.epoch
                    && r.body
                        .death_seq
                        .is_some_and(|n| *death_event_id == format!("{session}.death.{n}"))
                    && r.body.requested
                    && resynced(&r),
                "missing current absolute body observations"
            );
            r.body.released = true;
        }
        Request::Dispatch {
            intent: i,
            session: expected,
            deadline_monotonic_ms,
        } => {
            let permit_until =
                permit_until.ok_or_else(|| eyre!("missing current writer permit"))?;
            let epoch = i["embodiment_epoch"]
                .as_u64()
                .ok_or_else(|| eyre!("missing body epoch"))?;
            if i["command"]["type"] == "look_at" {
                let (seq, pos) = r
                    .absolute_pos
                    .ok_or_else(|| eyre!("current position unknown"))?;
                ensure!(
                    expected == session
                        && r.body.normal(epoch)
                        && resynced(&r)
                        && !r.body.look_sent
                        && i["identity"]["agent_id"] == account
                        && i["identity"]["branch_id"] == branch
                        && i["state"]["writer_epoch"] == writer
                        && i["action_id"] == format!("look.{epoch}")
                        && i["step_id"] == format!("step.look.{epoch}")
                        && i["command"]["position"]
                            == json!({"dimension":"minecraft:overworld","x":pos[0]+2.,"y":pos[1]+1.62,"z":pos[2]})
                        && r.body.look_deadline == Some(*deadline_monotonic_ms),
                    "normal look rejected"
                );
                let tick = r.game_time.ok_or_else(|| eyre!("world tick unknown"))?;
                ensure!(
                    i["not_before_game_tick"]
                        .as_u64()
                        .is_some_and(|t| t <= tick)
                        && i["expires_game_tick"].as_u64().is_some_and(|t| t >= tick),
                    "normal look tick expired"
                );
                // Use the standard player rotation packet and the same two
                // physics flags Azalea's movement sender uses. Anchor the
                // requested target to the observed location, not a global map.
                let target = azalea::core::position::Vec3::new(pos[0] + 2., pos[1] + 1.62, pos[2]);
                let actor = ecs.entity(bot.entity);
                let feet = actor
                    .get::<Position>()
                    .ok_or_else(|| eyre!("no local body position"))?;
                let dimensions = actor
                    .get::<EntityDimensions>()
                    .ok_or_else(|| eyre!("no own dimensions"))?;
                let physics = actor
                    .get::<Physics>()
                    .ok_or_else(|| eyre!("no own physics"))?;
                let direction = azalea::bot::direction_looking_at(
                    feet.up(f64::from(dimensions.eye_height)),
                    target,
                );
                let packet =
                    azalea::protocol::packets::game::s_move_player_rot::ServerboundMovePlayerRot {
                        look_direction: direction,
                        flags: azalea::protocol::common::movements::MoveFlags {
                            on_ground: physics.on_ground(),
                            horizontal_collision: physics.horizontal_collision,
                        },
                    };
                let mut actor = ecs.entity_mut(bot.entity);
                let mut look = actor
                    .get_mut::<LookDirection>()
                    .ok_or_else(|| eyre!("no own look"))?;
                ensure!(
                    crate::lifecycle_clock::millis()? < permit_until.min(*deadline_monotonic_ms),
                    "normal look expired"
                );
                look.update(direction);
                ecs.commands()
                    .trigger(azalea::packet::game::SendGamePacketEvent::new(
                        bot.entity, packet,
                    ));
                ecs.resource_mut::<Receiver>().body.look_sent = true;
                return Ok(
                    json!({"enqueued_once":i["action_id"],"position_packet_seq":seq,"expected_yaw":direction.y_rot(),"expected_pitch":direction.x_rot()}),
                );
            }
            let death = r
                .body
                .death_seq
                .ok_or_else(|| eyre!("current body has no death"))?;
            let id = format!("{session}.death.{death}");
            let tick = r
                .game_time
                .ok_or_else(|| eyre!("missing current world time"))?;
            ensure!(
                expected == session
                    && i["kind"] == "action_intent"
                    && i["identity"]["agent_id"] == account
                    && i["identity"]["branch_id"] == branch
                    && i["state"]["writer_epoch"] == writer
                    && i["command"]
                        == json!({"type":"respawn","dead_embodiment_epoch":epoch,"death_event_id":id})
                    && i["action_id"] == format!("respawn.{epoch}")
                    && i["step_id"] == format!("step.respawn.{epoch}")
                    && r.body.may_request(epoch, death),
                "respawn rejected for state, scope, event or generation"
            );
            ensure!(
                i["not_before_game_tick"]
                    .as_u64()
                    .is_some_and(|n| n <= tick)
                    && i["expires_game_tick"].as_u64().is_some_and(|n| n >= tick)
                    && r.body.deadline == Some(*deadline_monotonic_ms)
                    && crate::lifecycle_clock::millis()? < permit_until.min(*deadline_monotonic_ms),
                "respawn authorization expired"
            );
            let entity = bot.entity;
            ecs.write_message(PerformRespawnEvent { entity })
                .ok_or_else(|| eyre!("normal respawn queue unavailable"))?;
            ecs.resource_mut::<Receiver>().body.requested = true;
            return Ok(json!({"enqueued_once":i["action_id"],"death_event_id":id}));
        }
        Request::Quit => {}
    }
    let mut v = snapshot(&r, account, session);
    v["outbound_respawn_packets"] = json!(
        ecs.resource::<Outgoing>()
            .0
            .get(&bot.entity)
            .copied()
            .unwrap_or_default()
    );
    Ok(v)
}
pub(super) async fn run(
    bot: &Client,
    account: &str,
    session: &str,
    rx: &mut mpsc::UnboundedReceiver<(Client, Event)>,
) -> Result<Value> {
    let branch = std::env::var("EMO_ACTION_BRANCH")?;
    let writer = std::env::var("EMO_ACTION_WRITER_EPOCH")?.parse()?;
    let mut authority = respawn_permit::Authority::inherited()?;
    let (tx, mut input) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                break;
            };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    output(&json!({"ready":true,"session":session}))?;
    loop {
        tokio::select! {
            ev=rx.recv()=>{match ev{Some((_,Event::Death(_)|Event::Spawn|Event::Login))=>{},_=>return Err(eyre!("player disconnected"))}}
            raw=input.recv()=>{let Some(raw)=raw else{break;};let req:Request=serde_json::from_str(&raw)?;
                if matches!(req,Request::Quit){break;}
                let result=match &req {
                    Request::Dispatch { intent, .. } => authority.execute("action_id",intent, |until| dispatch(bot,account,session,&branch,writer,&req,Some(until))),
                    _ => dispatch(bot,account,session,&branch,writer,&req,None),
                };
                match result {Ok(v)=>output(&json!({"ok":v}))?,Err(e)=>output(&json!({"rejected":e.to_string()}))?}
            }
        }
    }
    Ok(json!({"closed":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_three_absolute_carriers_must_be_newer_than_the_respawn() {
        use azalea::{
            core::entity_id::MinecraftEntityId,
            entity::{EntityDataItem, EntityDataValue, EntityMetadataItems},
            protocol::packets::game::c_set_entity_data::ClientboundSetEntityData,
        };
        let mut r = Receiver {
            actor: Some(6),
            ..Default::default()
        };
        r.body.death(2);
        r.body.respawn(3);
        r.seq = 4;
        r.absolute_pos = Some((4, [1., 60., 1.]));
        r.absolute_inventory = Some(4);
        r.slots = Some(vec![Value::Null; 46]);
        let meta = |id, index, h| {
            P::SetEntityData(ClientboundSetEntityData {
                id: MinecraftEntityId(id),
                packed_items: EntityMetadataItems(vec![EntityDataItem {
                    index,
                    value: EntityDataValue::Float(h),
                }]),
            })
        };
        ingest(&mut r, &meta(7, 9, 20.));
        ingest(&mut r, &meta(6, 10, 20.));
        assert!(!resynced(&r));
        ingest(&mut r, &meta(6, 9, 20.));
        assert!(resynced(&r));
        assert_eq!(r.absolute_health, Some((7, 20., "own_living_metadata_9")));
        r.absolute_pos = Some((3, [1., 60., 1.]));
        assert!(!resynced(&r));
        r.absolute_pos = Some((4, [1., 60., 1.]));
        r.absolute_inventory = Some(3);
        assert!(!resynced(&r));
        r.absolute_inventory = Some(4);
        r.slots = None;
        assert!(!resynced(&r));
        r.body.gap();
        assert!(!r.body.normal(1));
        assert!(!r.body.normal(r.body.epoch));
        assert!(!r.body.may_request(r.body.epoch, 2));
    }
    #[test]
    fn unexplained_respawn_invalidates_the_old_epoch_without_permitting_a_request() {
        let mut body = Body::default();
        body.respawn(8);
        assert!(!body.normal(1));
        assert!(!body.normal(body.epoch));
        assert!(!body.may_request(body.epoch, 8));
    }
    #[test]
    fn one_request_per_observed_death_and_old_leases_stay_fenced() {
        let mut b = Body::default();
        assert!(b.normal(1));
        assert!(!b.may_request(1, 9));
        b.death(9);
        b.death(10);
        assert_eq!(b.epoch, 2);
        assert!(!b.normal(1));
        assert!(!b.normal(2));
        assert!(b.may_request(2, 9));
        assert!(!b.may_request(2, 10));
        b.requested = true;
        assert!(!b.may_request(2, 9));
        b.respawn(20);
        assert!(!b.normal(3));
        assert!(!b.may_request(2, 9));
        b.released = true;
        assert!(b.normal(3));
        assert!(!b.normal(1));
    }
}
