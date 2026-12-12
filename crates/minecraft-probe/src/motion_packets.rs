//! Packet-facing, per-connection attribution record for the finite G01 trial.
use super::*;
use azalea::protocol::packets::ProtocolPacket;
use std::sync::atomic::{AtomicUsize, Ordering};
use tracing_subscriber::{Layer, layer::SubscriberExt};

static MONITORED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) fn monitored() -> bool {
    MONITORED.load(Ordering::Acquire)
}
static READ_ERRORS: AtomicUsize = AtomicUsize::new(0);
struct ReadErrors(&'static AtomicUsize);
impl<S: tracing::Subscriber> Layer<S> for ReadErrors {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        if meta.target() == "azalea_client::plugins::connection"
            && *meta.level() == tracing::Level::ERROR
        {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// A network read or decode error can occur before a ReceiveGamePacketEvent exists.
// The isolated G01 player has one connection, monitored from before joining.
pub(super) fn monitor_connection() -> Result<()> {
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(ReadErrors(&READ_ERRORS)),
    )?;
    MONITORED.store(true, Ordering::Release);
    Ok(())
}

#[derive(Default, Resource)]
pub(super) struct MotionPackets {
    through: u64,
    login: Vec<Value>,
    updates: Vec<Value>,
    gaps: Vec<[u64; 2]>,
}
impl MotionPackets {
    pub fn gap(&mut self, next: u64, actual: u64) {
        self.gaps.push([next, actual]);
    }
    pub fn observe(&mut self, p: &P, seq: u64, actor: Option<i32>) {
        self.through = seq;
        let local = |id: i32| actor.is_none_or(|a| a == id);
        let record = match p {
            P::Login(l) => {
                self.login.push(json!({"seq":seq,"received_ms":crate::lifecycle_clock::millis().ok(),"entity":l.entity_id.0}));
                return;
            }
            P::PlayerPosition(p) => {
                let v = p.change.pos;
                let d = p.change.delta;
                let look = p.change.look_direction;
                let r = &p.relative;
                json!({"kind":"player_position","teleport_id":p.id,"position":[v.x,v.y,v.z],"delta":[d.x,d.y,d.z],
                    "yaw":look.y_rot(),"pitch":look.x_rot(),"relative":{"x":r.x,"y":r.y,"z":r.z,"yaw":r.y_rot,"pitch":r.x_rot,
                        "delta_x":r.delta_x,"delta_y":r.delta_y,"delta_z":r.delta_z,"rotate_delta":r.rotate_delta}})
            }
            P::PlayerRotation(p) => {
                json!({"kind":"player_rotation","yaw":p.y_rot,"pitch":p.x_rot,"relative_yaw":p.relative_y,"relative_pitch":p.relative_x})
            }
            P::TeleportEntity(p) if local(p.id.0) => {
                let v = p.change.pos;
                let d = p.change.delta;
                let look = p.change.look_direction;
                let r = &p.relative;
                json!({"kind":"own_entity_teleport","entity":p.id.0,"position":[v.x,v.y,v.z],"delta":[d.x,d.y,d.z],
                    "yaw":look.y_rot(),"pitch":look.x_rot(),"relative":{"x":r.x,"y":r.y,"z":r.z,"yaw":r.y_rot,"pitch":r.x_rot,
                        "delta_x":r.delta_x,"delta_y":r.delta_y,"delta_z":r.delta_z,"rotate_delta":r.rotate_delta},"grounded":p.on_ground})
            }
            P::EntityPositionSync(p) if local(p.id.0) => {
                json!({"kind":"own_entity_sync","entity":p.id.0,"packet":format!("{p:?}")})
            }
            P::MoveEntityPos(p) if local(p.entity_id.0) => {
                json!({"kind":"own_entity_move","entity":p.entity_id.0,"packet":format!("{p:?}")})
            }
            P::MoveEntityPosRot(p) if local(p.entity_id.0) => {
                json!({"kind":"own_entity_move_rotate","entity":p.entity_id.0,"yaw_byte":p.look_direction.y_rot,"pitch_byte":p.look_direction.x_rot,"packet":format!("{p:?}")})
            }
            P::MoveEntityRot(p) if local(p.entity_id.0) => {
                let look = LookDirection::from(p.look_direction);
                json!({"kind":"own_entity_rotation","entity":p.entity_id.0,
                   "yaw_byte":p.look_direction.y_rot,"pitch_byte":p.look_direction.x_rot,
                   "yaw":look.y_rot(),"pitch":look.x_rot(),"grounded":p.on_ground})
            }
            P::SetEntityMotion(p) if local(p.id.0) => {
                let v = azalea::Vec3::from(p.delta);
                json!({"kind":"own_entity_velocity","entity":p.id.0,"delta":[v.x,v.y,v.z]})
            }
            P::Explode(p) => {
                let Some(v) = p.player_knockback else { return };
                json!({"kind":"own_explosion_impulse","delta":[v.x,v.y,v.z]})
            }
            P::RotateHead(p) if local(p.entity_id.0) => {
                json!({"kind":"own_head_rotation","entity":p.entity_id.0,"yaw_byte":p.y_head_rot})
            }
            P::SetPassengers(p)
                if local(p.vehicle.0) || p.passengers.iter().any(|id| local(id.0)) =>
            {
                json!({"kind":"own_mount","vehicle":p.vehicle.0})
            }
            P::SetEntityLink(p) if local(p.source_id.0) || local(p.dest_id.0) => {
                json!({"kind":"own_attachment","from":p.source_id.0,"to":p.dest_id.0})
            }
            P::MoveMinecartAlongTrack(p) if local(p.entity_id.0) => {
                json!({"kind":"own_vehicle_path","entity":p.entity_id.0})
            }
            P::RemoveEntities(p) if p.entity_ids.iter().any(|id| local(id.0)) => {
                json!({"kind":"own_body_removed"})
            }
            P::AddEntity(p) if local(p.id.0) => json!({"kind":"own_body_replaced","entity":p.id.0}),
            P::UpdateMobEffect(p) if local(p.entity_id.0) => {
                json!({"kind":"own_effect","entity":p.entity_id.0})
            }
            P::RemoveMobEffect(p) if local(p.entity_id.0) => {
                json!({"kind":"own_effect_removed","entity":p.entity_id.0})
            }
            P::PlayerCombatKill(p) if local(p.player_id.0) => {
                json!({"kind":"own_death","entity":p.player_id.0})
            }
            P::SetEntityData(p) if local(p.id.0) => {
                use azalea::entity::{EntityDataValue as D, Pose};
                let uncertain: Vec<_> = p
                    .packed_items
                    .0
                    .iter()
                    .filter_map(|item| {
                        let ordinary = match (item.index, &item.value) {
                            (0, D::Byte(0))
                            | (5, D::Boolean(false))
                            | (6, D::Pose(Pose::Standing)) => true,
                            (1, D::Int(_))
                            | (2, D::OptionalFormattedText(_))
                            | (3..=4, D::Boolean(_))
                            | (7, D::Int(0))
                            | (8, D::Byte(0))
                            | (10, D::Particles(_))
                            | (11, D::Boolean(_))
                            | (12..=13, D::Int(_))
                            | (14, D::OptionalBlockPos(None))
                            | (15, D::HumanoidArm(_))
                            | (16, D::Byte(_))
                            | (18, D::Int(_))
                            | (19..=20, D::OptionalUnsignedInt(_)) => true,
                            (9, D::Float(health)) => health.is_finite() && *health > 0.,
                            _ => false,
                        };
                        (!ordinary).then_some(item.index)
                    })
                    .collect();
                if uncertain.is_empty() {
                    return;
                }
                json!({"kind":"own_body_metadata","entity":p.id.0,"unclassified_indices":uncertain})
            }
            // The pinned client ignores these timing and status notifications. Only
            // ordinary server time and permission-status updates fit this experiment.
            P::TickingState(p) if p.tick_rate == 20. && !p.is_frozen => return,
            P::TickingStep(p) if p.tick_steps == 0 => return,
            P::EntityEvent(p) if !local(p.entity_id.0) || (24..=28).contains(&p.event_id) => return,
            P::EntityEvent(p) => {
                json!({"kind":"uncertain_body_status","entity":p.entity_id.0,"status":p.event_id})
            }
            P::PlayerAbilities(p) => {
                if !p.flags.flying
                    && !p.flags.can_fly
                    && !p.flags.instant_break
                    && !p.flags.invulnerable
                    && p.walking_speed == 0.1
                {
                    return;
                }
                json!({"kind":"nonstandard_player_abilities","walking_speed":p.walking_speed,"flags":format!("{:?}",p.flags)})
            }
            P::GameEvent(p) => {
                use azalea::protocol::packets::game::c_game_event::EventType;
                if matches!(
                    p.event,
                    EventType::WaitForLevelChunks
                        | EventType::StartRaining
                        | EventType::StopRaining
                        | EventType::RainLevelChange
                        | EventType::ThunderLevelChange
                        | EventType::LimitedCrafting
                        | EventType::ImmediateRespawn
                ) {
                    return;
                }
                json!({"kind":"unsupported_game_event","event":format!("{:?}",p.event),"param":p.param})
            }
            P::SetHealth(p) if !p.health.is_finite() || p.health <= 0. => {
                json!({"kind":"nonliving_body"})
            }
            P::SetCamera(_)
            | P::PlayerLookAt(_)
            | P::MoveVehicle(_)
            | P::Disconnect(_)
            | P::StartConfiguration(_)
            | P::Transfer(_)
            | P::Respawn(_) => {
                json!({"kind":"local_authority_or_look_directive","packet_type":p.name()})
            }
            // These typed packets only reached this arm after their target was excluded.
            P::TeleportEntity(_)
            | P::EntityPositionSync(_)
            | P::MoveEntityPos(_)
            | P::MoveEntityPosRot(_)
            | P::MoveEntityRot(_)
            | P::RotateHead(_)
            | P::SetEntityMotion(_)
            | P::SetPassengers(_)
            | P::SetEntityLink(_)
            | P::MoveMinecartAlongTrack(_)
            | P::RemoveEntities(_)
            | P::AddEntity(_)
            | P::UpdateMobEffect(_)
            | P::RemoveMobEffect(_)
            | P::PlayerCombatKill(_)
            | P::SetEntityData(_) => return,
            // Normal data and no-op carriers of the pinned game implementation.
            P::KeepAlive(_)
            | P::Ping(_)
            | P::PongResponse(_)
            | P::SetTime(_)
            | P::SetHealth(_)
            | P::BundleDelimiter(_)
            | P::ChangeDifficulty(_)
            | P::Commands(_)
            | P::ServerData(_)
            | P::ChunkBatchStart(_)
            | P::ChunkBatchFinished(_)
            | P::SetChunkCacheCenter(_)
            | P::SetChunkCacheRadius(_)
            | P::SetSimulationDistance(_)
            | P::SetDefaultSpawnPosition(_)
            | P::LevelChunkWithLight(_)
            | P::ForgetLevelChunk(_)
            | P::LightUpdate(_)
            | P::BlockUpdate(_)
            | P::SectionBlocksUpdate(_)
            | P::BlockEntityData(_)
            | P::ChunksBiomes(_)
            | P::BlockChangedAck(_)
            | P::LevelEvent(_)
            | P::LevelParticles(_)
            | P::Sound(_)
            | P::SoundEntity(_)
            | P::StopSound(_)
            | P::SetHeldSlot(_)
            | P::SetPlayerInventory(_)
            | P::ContainerSetContent(_)
            | P::ContainerSetSlot(_)
            | P::ContainerSetData(_)
            | P::SetCursorItem(_)
            | P::SetExperience(_)
            | P::SetEquipment(_)
            | P::PlayerInfoUpdate(_)
            | P::PlayerInfoRemove(_)
            | P::TabList(_)
            | P::UpdateTags(_)
            | P::RecipeBookAdd(_)
            | P::RecipeBookSettings(_)
            | P::UpdateRecipes(_)
            | P::UpdateAdvancements(_)
            | P::AwardStats(_)
            | P::InitializeBorder(_)
            | P::SystemChat(_)
            | P::PlayerChat(_)
            | P::DisguisedChat(_)
            | P::ServerLinks(_)
            | P::GameRuleValues(_)
            | P::UpdateAttributes(_) => return,
            _ => json!({"kind":"unclassified_game_packet","packet_type":p.name()}),
        };
        let mut value = record;
        value["local_entity"] = json!(actor);
        value["seq"] = json!(seq);
        value["received_ms"] = json!(crate::lifecycle_clock::millis().ok());
        self.updates.push(value);
    }
    pub fn snapshot(&self) -> Value {
        json!({"profile":"protocol777.motion.v3","through_seq":self.through,"connection_errors":READ_ERRORS.load(Ordering::Relaxed),"login":self.login,"updates":self.updates,"gaps":self.gaps})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::{
        Vec3,
        protocol::{
            common::movements::{PositionMoveRotation, RelativeMovements},
            packets::game::c_player_position::ClientboundPlayerPosition,
        },
    };
    #[test]
    fn received_absolute_and_mixed_corrections_keep_distinct_sequence_payload_and_flags() {
        let mut history = MotionPackets::default();
        let mut packet = ClientboundPlayerPosition {
            id: 9,
            change: PositionMoveRotation {
                pos: Vec3::new(8.5, 200., 3.5),
                delta: Vec3::new(0., 0., 0.),
                look_direction: LookDirection::new(0., 0.),
            },
            relative: RelativeMovements::all_absolute(),
        };
        history.observe(&P::PlayerPosition(packet.clone()), 13, Some(17));
        packet.id = 10;
        packet.relative.z = true;
        packet.relative.delta_y = true;
        packet.relative.x_rot = true;
        packet.change.pos.z = 0.75;
        history.observe(&P::PlayerPosition(packet), 173, Some(17));
        history.gap(180, 181);
        let saved = history.snapshot();
        assert_eq!(saved["updates"][0]["seq"], 13);
        assert_eq!(saved["updates"][0]["relative"]["z"], false);
        let later = &saved["updates"][1];
        assert_eq!(later["seq"], 173);
        assert_eq!(later["teleport_id"], 10);
        assert_eq!(later["position"], json!([8.5, 200., 0.75]));
        assert_eq!(later["relative"]["z"], true);
        assert_eq!(later["relative"]["x"], false);
        assert_eq!(later["relative"]["delta_y"], true);
        assert_eq!(later["relative"]["pitch"], true);
        assert!(
            later["received_ms"].as_u64().unwrap()
                >= saved["updates"][0]["received_ms"].as_u64().unwrap()
        );
        assert_eq!(saved["gaps"], json!([[180, 181]]));
    }
}

#[cfg(test)]
mod native_decoder {
    use super::*;
    use azalea::{
        Vec3,
        core::entity_id::MinecraftEntityId,
        entity::Physics,
        protocol::{
            common::movements::{PositionMoveRotation, RelativeMovements},
            packets::{
                ConnectionProtocol,
                game::{
                    ClientboundMoveEntityRot, ClientboundPlayerPosition,
                    c_move_entity_pos_rot::CompactLookDirection,
                },
            },
        },
        test_utils::prelude::{Simulation, default_login_packet},
    };

    #[test]
    fn upstream_read_errors_are_retained_without_capturing_message_contents() {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(ReadErrors(&NUMBER)),
            || {
                tracing::info!(target: "azalea_client::plugins::connection", "ordinary notification");
                tracing::error!(target: "unrelated", "outside connection");
                tracing::error!(target: "azalea_client::plugins::connection", "decoder stopped before its game event");
            },
        );
        assert_eq!(NUMBER.load(Ordering::Relaxed), 1);
    }
    #[test]
    fn own_and_other_rotation_and_mixed_initial_velocity() {
        let mut sim = Simulation::new(ConnectionProtocol::Game);
        // The simulation already started its App; install the same packet reader
        // as Capture without registering a plugin after its initialization.
        sim.app
            .init_resource::<Receiver>()
            .init_resource::<MotionPackets>()
            .add_systems(Update, receive);
        let login = default_login_packet();
        let actor = login.entity_id;
        sim.receive_packet(login);
        sim.tick();
        let yaw = |sim: &Simulation| sim.component::<LookDirection>().y_rot();
        let journal = |sim: &Simulation| sim.app.world().resource::<MotionPackets>().snapshot();
        assert_eq!(yaw(&sim), 0.);
        let rotation = |entity_id| ClientboundMoveEntityRot {
            entity_id,
            look_direction: CompactLookDirection {
                y_rot: 64,
                x_rot: 0,
            },
            on_ground: true,
        };
        sim.receive_packet(rotation(MinecraftEntityId(actor.0 + 1)));
        sim.tick();
        assert_eq!(yaw(&sim), 0.);
        assert_eq!(journal(&sim)["updates"], json!([]));
        sim.receive_packet(rotation(actor));
        sim.tick();
        assert_eq!(yaw(&sim), 90.);
        let history = journal(&sim);
        let turn = &history["updates"][0];
        assert_eq!(turn["kind"], "own_entity_rotation");
        assert_eq!(turn["entity"], actor.0);
        assert_eq!(turn["local_entity"], actor.0);
        assert_eq!(turn["yaw_byte"], 64);
        assert_eq!(turn["yaw"], 90.);
        assert_eq!(turn["seq"], history["through_seq"]);
        let mut relative = RelativeMovements::all_absolute();
        relative.delta_z = true;
        sim.with_component_mut::<Physics>(|physics| physics.velocity = Vec3::new(0., 0., 0.5));
        sim.receive_packet(ClientboundPlayerPosition {
            id: 2,
            change: PositionMoveRotation {
                pos: Vec3::new(8.5, 200., 3.5),
                delta: Vec3::new(0., 0., 0.1),
                look_direction: LookDirection::new(0., 0.),
            },
            relative,
        });
        sim.tick();
        let mixed = &journal(&sim)["updates"][1];
        assert_eq!(mixed["relative"]["delta_z"], true);
        assert_eq!(mixed["delta"][2], 0.1);
        let velocity = sim.component::<Physics>().velocity.z;
        println!(
            "other yaw=0, local yaw=90, mixed velocity={velocity}, received={}",
            journal(&sim)
        );
        assert!((velocity - 0.6).abs() < 1e-8);
    }
}
