//! The disconnected host supplies the actor separately. No packet reducer has
//! mutable access to it. A successful read witnesses the entire fixed profile.
use super::super::{NAME, SELF_ID, WORLD};
use azalea::{
    InGameState, Vec3,
    account::Account,
    auth::game_profile::GameProfile,
    connection::RawConnection,
    core::{entity_id::MinecraftEntityId as Id, game_type::GameMode},
    ecs as bevy_ecs,
    ecs::prelude::{Component, DetectChanges, Entity, With, World},
    entity::{
        ActiveEffects, Dead, EntityUuid, LocalEntity, LookDirection, Physics, PlayerAbilities,
        Pose, Position,
        dimensions::EntityDimensions,
        inventory::Inventory,
        metadata::{AbstractLivingUsingItem, Health},
    },
    inventory::Menu,
    local_player::{Hunger, PermissionLevel},
    player::GameProfileComponent,
    registry::{builtin::EntityKind, item::ItemStack},
    world::WorldName,
};
use eyre::{Result, ensure, eyre};

#[derive(Component, Clone, Copy, PartialEq)]
pub(super) struct Status {
    pub connection: u64,
    pub login: u64,
    pub body: u64,
    pub identity: [&'static str; 3],
    pub world: (&'static str, u64, &'static str),
    pub source_boot: &'static str,
    pub active: bool,
    pub hurt_recently: bool,
    pub vision_restricted: bool,
}

const CURRENT: Status = Status {
    connection: 1,
    login: 1,
    body: 1,
    identity: [NAME, "reference", "run1"],
    world: ("hearing", 1, "world1"),
    source_boot: "boot1",
    active: true,
    hurt_recently: false,
    vision_restricted: false,
};
const FEET: Vec3 = Vec3::new(5.5, 64., 2.5);

pub(super) fn spawn(w: &mut World) -> Entity {
    let account = Account::offline(NAME);
    let uuid = account.uuid();
    let mut actor = w.spawn((
        LocalEntity,
        InGameState,
        account,
        EntityUuid::new(uuid),
        GameProfileComponent(GameProfile::new(uuid, NAME.into())),
        Id(SELF_ID),
        WorldName::new(WORLD),
        CURRENT,
        GameMode::Survival,
        PermissionLevel(0),
        PlayerAbilities {
            flying_speed: 0.05,
            walking_speed: 0.1,
            ..Default::default()
        },
    ));
    let dimensions = EntityDimensions::from(EntityKind::Player).eye_height(1.6);
    let mut physics = Physics::new(&dimensions, FEET);
    physics.set_on_ground(true);
    actor.insert((
        Position::new(FEET),
        LookDirection::new(0., 0.),
        Pose::Standing,
        dimensions,
        physics,
        Health(20.),
        Hunger {
            food: 20,
            saturation: 0.,
        },
        ActiveEffects::default(),
        AbstractLivingUsingItem(false),
        Inventory {
            state_id: 1,
            ..Default::default()
        },
    ));
    actor.id()
}

#[derive(PartialEq)]
pub(super) struct Witness {
    pub entity: Entity,
    status: Status,
    feet: Vec3,
    look: LookDirection,
    changes: Vec<u32>,
}

impl Witness {
    pub(super) fn pose(&self) -> Result<([f64; 3], f32, f32)> {
        ensure!(
            self.status == CURRENT && self.feet == FEET && self.look == LookDirection::new(0., 0.),
            "observer binding"
        );
        // Use the policy's exact decimal offset, avoiding f32 widening.
        let eye = self.feet.up(1.6);
        Ok(([eye.x, eye.y, eye.z], self.look.y_rot(), self.look.x_rot()))
    }

    pub(super) fn read(w: &mut World, entity: Entity) -> Result<Self> {
        let mut locals = w.query_filtered::<Entity, With<LocalEntity>>();
        ensure!(locals.single(w).ok() == Some(entity), "local subject");
        let actor = w.get_entity(entity).map_err(|_| eyre!("lost subject"))?;
        ensure!(
            !actor.contains::<RawConnection>() && !actor.contains::<Dead>(),
            "actor state"
        );
        // Retain change ticks so restoring an earlier value between samples
        // cannot hide an observed write to a required component.
        let mut changes = Vec::new();
        macro_rules! get {
            ($t:ty) => {{
                let value = actor
                    .get_ref::<$t>()
                    .ok_or_else(|| eyre!("missing actor component"))?;
                changes.push(value.last_changed().get());
                value.into_inner()
            }};
        }
        get!(LocalEntity);
        get!(InGameState);
        let account = get!(Account);
        let uuid = Account::offline(NAME).uuid();
        let profile = get!(GameProfileComponent);
        ensure!(
            account.username() == NAME
                && account.uuid() == uuid
                && profile.name == NAME
                && profile.uuid == uuid
                && *get!(EntityUuid) == EntityUuid::new(uuid)
                && get!(Id).0 == SELF_ID
                && *get!(WorldName) == WorldName::new(WORLD),
            "actor identity"
        );
        // Login carries game mode. Permission and abilities require ECS evidence.
        let powers = get!(PlayerAbilities);
        ensure!(
            *get!(GameMode) == GameMode::Survival
                && get!(PermissionLevel).0 == 0
                && !powers.invulnerable
                && !powers.flying
                && !powers.can_fly
                && !powers.instant_break
                && powers.flying_speed == 0.05
                && powers.walking_speed == 0.1,
            "actor permissions"
        );
        let hunger = get!(Hunger);
        let dims = get!(EntityDimensions);
        let physics = get!(Physics);
        ensure!(
            *get!(Pose) == Pose::Standing
                && dims.eye_height == 1.6
                && dims.width == 0.6
                && dims.height == 1.8
                && stationary(physics, dims)
                && get!(Health).0 == 20.
                && hunger.food == 20
                && hunger.saturation == 0.
                && get!(ActiveEffects).0.is_empty()
                && !get!(AbstractLivingUsingItem).0,
            "actor body"
        );
        let inv = get!(Inventory);
        ensure!(
            inv.id == 0
                && inv.state_id == 1
                && inv.selected_hotbar_slot == 0
                && inv.container_menu.is_none()
                && inv.container_menu_title.is_none()
                && matches!(inv.carried, ItemStack::Empty)
                && matches!(inv.inventory_menu.as_ref(), Menu::Player(_))
                && (0..46).all(|i| matches!(inv.inventory_menu.slot(i), Some(ItemStack::Empty))),
            "actor inventory"
        );
        let observed = Self {
            entity,
            status: *get!(Status),
            feet: Vec3::from(get!(Position)),
            look: *get!(LookDirection),
            changes,
        };
        observed.pose()?;
        Ok(observed)
    }
}

fn stationary(p: &Physics, dims: &EntityDimensions) -> bool {
    p.on_ground()
        && p.velocity == Vec3::ZERO
        && p.old_position == FEET
        && p.vec_delta_codec.base() == FEET
        && p.bounding_box == dims.make_bounding_box(FEET)
        && [p.x_acceleration, p.y_acceleration, p.z_acceleration] == [0.; 3]
        && !p.has_impulse
        && p.fall_distance == 0.
        && p.water_fluid_height == 0.
        && p.lava_fluid_height == 0.
        && p.remaining_fire_ticks == 0
}
