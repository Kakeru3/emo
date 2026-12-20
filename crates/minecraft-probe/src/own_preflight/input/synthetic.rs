//! A networkless App. Supply the game-side initial conditions twice, once
//! to the independent ECS and once as normal clientbound messages. There
//! is no system here that fills ECS components from the packet reducer.
use super::*;
use azalea::{
    Identifier, InGameState, Vec3,
    account::Account,
    auth::game_profile::GameProfile,
    core::{entity_id::MinecraftEntityId as Id, game_type::GameMode},
    entity::{
        Attributes, EntityDataItem, EntityDataValue, EntityMetadataItems, EntityUuid, LocalEntity,
        LookDirection, Physics, PlayerAbilities, Position,
        inventory::Inventory,
        metadata::{AbstractLivingUsingItem, Health},
    },
    local_player::{Hunger, PermissionLevel},
    player::GameProfileComponent,
    protocol::{
        common::movements::PositionMoveRotation,
        packets::{PROTOCOL_VERSION, common::CommonPlayerSpawnInfo, game::*},
    },
    registry::{
        builtin::{EntityKind, ItemKind},
        data::{DimensionKind, WorldClock},
        item::ItemStack,
    },
    world::WorldName,
};
use std::sync::Arc;

const ENTITY: i32 = 71;
const STATE: u32 = 37;

fn actor(app: &mut App, food: u32) -> Result<Entity> {
    let uuid = Account::offline(hud::ACTOR).uuid();
    let mut physics = Physics::default();
    physics.set_on_ground(true);
    let mut inventory = Inventory {
        state_id: STATE,
        ..Default::default()
    };
    let hand = inventory
        .inventory_menu
        .slot_mut(36)
        .ok_or_else(|| eyre!("ECS layout"))?;
    *hand = ItemStack::new(ItemKind::Apple, 3);
    // Check the pinned defaults before the timed run.
    decoded::Stack::decode(hand)?;
    let mut actor = app.world_mut().spawn((
        Id(ENTITY),
        LocalEntity,
        InGameState,
        WorldName::new(WORLD),
        EntityUuid::new(uuid),
        GameProfileComponent(GameProfile::new(uuid, hud::ACTOR.into())),
        GameMode::Survival,
        PermissionLevel(0),
        PlayerAbilities {
            flying_speed: 0.05,
            walking_speed: 0.1,
            ..Default::default()
        },
    ));
    actor.insert((
        physics,
        Position::new(Vec3::new(0.5, 64.0, 0.5)),
        LookDirection::new(0.0, -24.0),
        Attributes::new(EntityKind::Player),
        AbstractLivingUsingItem(false),
        Health(20.0),
        Hunger {
            food,
            saturation: 0.0,
        },
        inventory,
        subject::Offline {
            connected: true,
            miss: true,
        },
    ));
    Ok(actor.id())
}

pub(super) fn time(g: u64, key: Option<WorldClock>) -> Incoming {
    let mut packet = ClientboundSetTime {
        game_time: g,
        clock_updates: Default::default(),
    };
    if let Some(clock) = key {
        packet.clock_updates.insert(
            clock,
            c_set_time::ClockState {
                total_ticks: g,
                partial_tick: 0.0,
                rate: 1.0,
            },
        );
    }
    Incoming::SetTime(packet)
}

pub(super) fn health(food: u32) -> Incoming {
    Incoming::SetHealth(ClientboundSetHealth {
        health: 20.0,
        food,
        saturation: 0.0,
    })
}

pub(super) fn content() -> Incoming {
    let mut items = vec![ItemStack::Empty; 46];
    items[36] = ItemStack::new(ItemKind::Apple, 3);
    Incoming::ContainerSetContent(ClientboundContainerSetContent {
        container_id: 0,
        state_id: STATE,
        items,
        carried_item: ItemStack::Empty,
    })
}

pub(super) fn other(id: u64) -> Incoming {
    Incoming::KeepAlive(ClientboundKeepAlive { id })
}

pub(super) fn initial(food: u32) -> Vec<Incoming> {
    vec![
        Incoming::Login(ClientboundLogin {
            entity_id: Id(ENTITY),
            hardcore: false,
            levels: vec![Identifier::new(WORLD)],
            max_players: 1,
            chunk_radius: 3,
            simulation_distance: 3,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            online_mode: false,
            enforces_secure_chat: false,
            common: CommonPlayerSpawnInfo {
                dimension_type: DimensionKind::Overworld,
                dimension: Identifier::new(WORLD),
                seed: 0,
                game_type: GameMode::Survival,
                previous_game_type: None.into(),
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
        }),
        Incoming::TickingState(ClientboundTickingState {
            tick_rate: 20.0,
            is_frozen: false,
        }),
        Incoming::TickingStep(ClientboundTickingStep { tick_steps: 0 }),
        time(18, Some(WorldClock::Overworld)),
        Incoming::PlayerPosition(ClientboundPlayerPosition {
            id: 1,
            change: PositionMoveRotation {
                pos: Vec3::new(0.5, 64.0, 0.5),
                delta: Vec3::ZERO,
                look_direction: LookDirection::new(0.0, -24.0),
            },
            relative: Default::default(),
        }),
        Incoming::PlayerAbilities(ClientboundPlayerAbilities {
            flags: c_player_abilities::PlayerAbilitiesFlags {
                invulnerable: false,
                flying: false,
                can_fly: false,
                instant_break: false,
            },
            flying_speed: 0.05,
            walking_speed: 0.1,
        }),
        Incoming::EntityEvent(ClientboundEntityEvent {
            entity_id: Id(ENTITY),
            event_id: 24,
        }),
        Incoming::SetEntityData(ClientboundSetEntityData {
            id: Id(ENTITY),
            packed_items: EntityMetadataItems(vec![
                EntityDataItem {
                    index: 8,
                    value: EntityDataValue::Byte(0),
                },
                EntityDataItem {
                    index: 9,
                    value: EntityDataValue::Float(20.0),
                },
            ]),
        }),
        health(food),
        Incoming::SetHeldSlot(ClientboundSetHeldSlot { slot: 0 }),
        content(),
        time(19, None),
    ]
}

pub struct Collector {
    pub(super) app: Box<App>,
    pub(super) id: Entity,
    food: u32,
    closed: bool,
}

impl Collector {
    pub fn synthetic(food: u32) -> Result<Self> {
        ensure!(PROTOCOL_VERSION == 777 && food <= 20, "unsupported profile");
        let mut app = Box::new(App::new());
        let id = actor(&mut app, food)?;
        Ok(Self {
            app,
            id,
            food,
            closed: false,
        })
    }

    pub fn ecs(&self) -> String {
        self.id.to_bits().to_string()
    }

    pub(super) fn register(&mut self, cfg: &Value, actual: &Value) -> Result<()> {
        ensure!(!self.closed, "collector consumed");
        self.closed = true;
        ensure!(cfg == actual, "activation mismatch");
        let b = &actual["binding"];
        let status = Status {
            generation: 1,
            connection: text(&b["connection"])?.into(),
            login: text(&b["login"])?.into(),
            owner: text(&b["agent"])?.into(),
            body: text(&b["body"])?.into(),
            inventory: text(&actual["inventory"])?.into(),
            goal: text(&actual["goal"])?.into(),
            goal_revision: 1,
            active: true,
            hazard: false,
            hurt_recently: false,
            competing: false,
        };
        install(&mut self.app, self.id, cfg, true)?;
        self.app.world_mut().entity_mut(self.id).insert(status);
        self.closed = false;
        Ok(())
    }

    pub(super) fn feed(&mut self, packets: Vec<Incoming>) -> Result<()> {
        ensure!(!self.closed, "collector consumed");
        let w = self.app.world_mut();
        let intake = w
            .get_resource::<Intake>()
            .ok_or_else(|| eyre!("missing registration"))?;
        intake.healthy()?;
        ensure!(intake.history.phase < 3, "collector sealed");
        for packet in packets {
            w.write_message(ReceiveGamePacketEvent {
                entity: self.id,
                packet: Arc::new(packet),
            })
            .ok_or_else(|| eyre!("missing receive queue"))?;
        }
        self.app.update();
        self.app.world().resource::<Intake>().healthy()
    }

    fn run(&mut self, packets: Vec<Incoming>, actual: &Value, phase: u64) -> Result<Value> {
        let result = self.feed(packets).and_then(|()| {
            let w = self.app.world_mut();
            ensure!(
                w.resource::<Intake>().history.phase == phase,
                "collector order"
            );
            sample(w, actual)
        });
        self.closed = result.is_err() || phase == 2;
        result
    }

    /// Call after the host has reached L + 950 ms. The clock verifier
    /// independently decides whether each receipt was possible.
    pub fn j(&mut self, cfg: &Value, actual: &Value) -> Result<Value> {
        self.register(cfg, actual)?;
        self.run(initial(self.food), actual, 0)
    }

    pub fn p(&mut self, actual: &Value) -> Result<Value> {
        self.run(vec![other(1)], actual, 1)
    }

    /// Call only after the positive commit reply, independent read and
    /// observation of L + 1950 ms. Does not invoke the verifier or send.
    pub fn d(&mut self, actual: &Value) -> Result<Value> {
        self.run(vec![time(39, None), other(2)], actual, 2)
    }
}
