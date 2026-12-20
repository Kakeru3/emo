//! The independent current actor. The packet reducer never writes these values.
use super::*;
use azalea::{
    InGameState,
    account::Account,
    connection::RawConnection,
    core::{entity_id::MinecraftEntityId, game_type::GameMode},
    ecs::prelude::{Component, DetectChanges},
    entity::{
        Attributes, Dead, EntityUuid, LocalEntity, LookDirection, Physics, PlayerAbilities,
        Position,
        inventory::Inventory,
        metadata::{AbstractLivingUsingItem, Health},
    },
    interact::pick::HitResultComponent,
    inventory::Menu,
    local_player::{Hunger, PermissionLevel},
    player::GameProfileComponent,
    protocol::packets::ConnectionProtocol,
    world::WorldName,
};
use decoded::{Pose, Powers, Stack};

/// Host-side current identity and observations not supplied by vanilla
/// components. Missing or stale host observations must be withdrawn.
#[derive(Component, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub generation: u64,
    pub connection: String,
    pub login: String,
    pub owner: String,
    pub body: String,
    pub inventory: String,
    pub goal: String,
    pub goal_revision: u64,
    pub active: bool,
    pub hazard: bool,
    pub hurt_recently: bool,
    pub competing: bool,
}

// Only the disconnected App can use this in place of RawConnection and
// HitResultComponent. Never switch observation modes during a session.
#[derive(Component)]
pub(super) struct Offline {
    pub connected: bool,
    pub miss: bool,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Current {
    pub status: Status,
    pub account: String,
    profile_uuid: String,
    uuid: String,
    pub entity: i32,
    ecs: String,
    pub dimension: String,
    pub pose: Pose,
    pub grounded: bool,
    pub survival: bool,
    pub dead: bool,
    pub hp_bits: u32,
    pub food: u32,
    pub saturation_bits: u32,
    pub permission: u8,
    pub powers: Powers,
    pub miss: bool,
    pub reach: [f64; 2],
    using_item: bool,
    pub hotbar: u8,
    menu: i32,
    container_open: bool,
    pointer: Stack,
    pub state: u32,
    pub slots: Vec<Stack>,
    connected: bool,
    pub synthetic: bool,
    // Includes changes followed by restoration between cuts in the
    // disconnected App. Trusted live losses also go through invalidate().
    changes: std::collections::BTreeMap<String, u32>,
}

impl Current {
    pub(super) fn read(w: &World, entity: Entity, synthetic: bool) -> Result<Self> {
        let a = w.get_entity(entity)?;
        let mut changes = std::collections::BTreeMap::new();
        macro_rules! required {
            ($t:ty) => {{
                let value = a
                    .get_ref::<$t>()
                    .ok_or_else(|| eyre!("missing ECS {}", stringify!($t)))?;
                changes.insert(stringify!($t).into(), value.last_changed().get());
                value.into_inner()
            }};
        }
        ensure!(
            a.contains::<LocalEntity>() && a.contains::<InGameState>(),
            "not a local player"
        );
        let (connected, miss) = if synthetic {
            let offline = required!(Offline);
            ensure!(
                !a.contains::<RawConnection>() && !a.contains::<HitResultComponent>(),
                "mixed acquisition"
            );
            (offline.connected, offline.miss)
        } else {
            ensure!(!a.contains::<Offline>(), "synthetic substitute");
            let connection = required!(RawConnection);
            (
                connection.is_alive() && connection.state == ConnectionProtocol::Game,
                required!(HitResultComponent).miss(),
            )
        };
        let profile = required!(GameProfileComponent);
        let pos = required!(Position);
        let look = required!(LookDirection);
        let powers = required!(PlayerAbilities);
        let ranges = required!(Attributes);
        let hunger = required!(Hunger);
        let inv = required!(Inventory);
        ensure!(
            matches!(inv.inventory_menu.as_ref(), Menu::Player(_)),
            "wrong layout"
        );
        let slots = (0..46)
            .map(|i| {
                let item = inv
                    .inventory_menu
                    .slot(i)
                    .ok_or_else(|| eyre!("missing ECS slot {i}"))?;
                Stack::decode(item)
            })
            .collect::<Result<_>>()?;
        let status = required!(Status);
        Ok(Self {
            status: status.clone(),
            account: profile.name.clone(),
            profile_uuid: profile.uuid.to_string(),
            uuid: required!(EntityUuid).to_string(),
            entity: required!(MinecraftEntityId).0,
            ecs: entity.to_bits().to_string(),
            dimension: required!(WorldName).to_string(),
            pose: Pose {
                pos: [pos.x, pos.y, pos.z],
                look: [look.y_rot(), look.x_rot()],
            },
            grounded: required!(Physics).on_ground(),
            survival: *required!(GameMode) == GameMode::Survival,
            dead: a.contains::<Dead>(),
            hp_bits: required!(Health).0.to_bits(),
            food: hunger.food,
            saturation_bits: hunger.saturation.to_bits(),
            permission: required!(PermissionLevel).0,
            powers: Powers {
                flags: [
                    powers.invulnerable,
                    powers.flying,
                    powers.can_fly,
                    powers.instant_break,
                ],
                flight_bits: powers.flying_speed.to_bits(),
                walk_bits: powers.walking_speed.to_bits(),
            },
            miss,
            reach: [
                ranges.block_interaction_range.calculate(),
                ranges.entity_interaction_range.calculate(),
            ],
            using_item: required!(AbstractLivingUsingItem).0,
            hotbar: inv.selected_hotbar_slot,
            menu: inv.id,
            container_open: inv.container_menu.is_some() || inv.container_menu_title.is_some(),
            pointer: Stack::decode(&inv.carried)?,
            state: inv.state_id,
            slots,
            connected,
            synthetic,
            changes,
        })
    }

    pub(super) fn check(&self, cfg: &Value) -> Result<()> {
        let b = &cfg["binding"];
        let s = &self.status;
        ensure!(
            self.changes.contains_key("Offline") == self.synthetic
                && self.connected
                && self.account == hud::ACTOR
                && self.uuid == self.profile_uuid
                && self.uuid == Account::offline(hud::ACTOR).uuid().to_string()
                && self.dimension == WORLD
                && self.entity > 0
                && cfg["entity"] == self.entity
                && cfg["ecs"] == self.ecs
                && s.generation == 1
                && b["epochs"][1] == s.generation
                && b["connection"] == s.connection
                && b["login"] == s.login
                && b["body"] == s.body
                && b["agent"] == s.owner
                && cfg["inventory"] == s.inventory
                && cfg["goal"] == s.goal
                && cfg["goal_revision"] == s.goal_revision
                && s.active,
            "actor, incarnation, inventory or goal lost"
        );
        ensure!(
            self.survival
                && self.permission == 0
                && self.powers.ordinary()
                && !self.dead
                && self.grounded
                && !s.hazard
                && !s.hurt_recently
                && !self.using_item
                && !s.competing
                && self.miss
                && self.reach == [4.5, 3.0]
                && self.menu == 0
                && !self.container_open
                && self.pointer == Stack::Empty
                && self.slots.len() == 46,
            "outside ordinary use profile"
        );
        Ok(())
    }
}
