//! Lossless for the decisions in this profile. These are decoded values,
//! never bytes re-encoded using another connection's dynamic registry.
use super::*;
use azalea::{
    core::game_type::GameMode,
    entity::EntityDataValue,
    registry::{
        builtin::ItemKind,
        item::{
            ItemStack,
            components::{Consumable, Food, ItemUseAnimation, MaxStackSize},
        },
    },
};

pub(super) const APPLE: &str = "minecraft:apple";
// ASCII, no newline. The registry revision fixes the complete default set.
// 0000 = two VarInts in the patch, zero additions then zero removals.
// Quantity has a separate field and does not enter this digest.
pub(super) const COMPONENTS: &[u8] =
    b"java.777|azalea.d9735f79bb9837503eb4e72af2090d8c1ed2aee7|minecraft:apple|defaults|patch.0000";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stack {
    Empty,
    Apple(u8),
}

impl Stack {
    pub(super) fn decode(stack: &ItemStack) -> Result<Self> {
        let ItemStack::Present(s) = stack else {
            return Ok(Self::Empty);
        };
        // A Present with zero/negative quantity or Air is NOT an empty slot.
        ensure!(
            s.kind == ItemKind::Apple
                && (1..=64).contains(&s.count)
                && s.component_patch.is_empty(),
            "unsupported item, count or component patch"
        );
        ensure!(
            s.get_component::<MaxStackSize>()
                .is_some_and(|c| c.count == 64)
                && s.get_component::<Food>().is_some_and(|c| {
                    c.nutrition == 4 && c.saturation == 2.4 && !c.can_always_eat
                })
                && s.get_component::<Consumable>().is_some_and(|c| {
                    c.consume_seconds == 1.6
                        && c.animation == ItemUseAnimation::Eat
                        && c.on_consume_effects.is_empty()
                }),
            "different fixed apple components"
        );
        Ok(Self::Apple(u8::try_from(s.count)?))
    }

    pub(super) fn count(self) -> u8 {
        match self {
            Self::Empty => 0,
            Self::Apple(n) => n,
        }
    }

    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            matches!(self, Self::Empty | Self::Apple(1..=64)),
            "invalid apple"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Metadata {
    // Only accepted pairs of index and value type, in original order.
    Byte8(u8),
    Float9(u32),
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pose {
    pub pos: [f64; 3],
    pub look: [f32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Powers {
    pub flags: [bool; 4],
    pub flight_bits: u32,
    pub walk_bits: u32,
}

impl Powers {
    pub(super) fn ordinary(self) -> bool {
        self.flags == [false; 4]
            && self.flight_bits == 0.05_f32.to_bits()
            && self.walk_bits == 0.1_f32.to_bits()
    }
}

type Update = (String, u64, u32, u32);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Packet {
    Login {
        entity: i32,
        dimension_type: String,
        dimension: String,
        mode: String,
        hardcore: bool,
        debug: bool,
    },
    TickingState {
        rate_bits: u32,
        frozen: bool,
    },
    TickingStep(u32),
    SetTime {
        g: u64,
        updates: Vec<Update>,
    },
    PlayerPosition {
        id: u32,
        absolute: Pose,
    },
    PlayerAbilities(Powers),
    EntityEvent {
        entity: i32,
        id: u8,
    },
    SetHealth {
        hp_bits: u32,
        food: u32,
        saturation_bits: u32,
    },
    SetEntityData {
        entity: i32,
        items: Vec<Metadata>,
    },
    SetHeldSlot(u32),
    ContainerSetContent {
        menu: i32,
        state: u32,
        items: Vec<Stack>,
        pointer: Stack,
    },
    ContainerSetSlot {
        menu: i32,
        state: u32,
        slot: u16,
        item: Stack,
    },
    KeepAlive(String),
}

impl Packet {
    pub(super) fn decode(p: &Incoming) -> Result<Self> {
        Ok(match p {
            Incoming::Login(p) => Self::Login {
                entity: p.entity_id.0,
                dimension_type: p.common.dimension_type.into_ident().to_string(),
                dimension: p.common.dimension.to_string(),
                mode: p.common.game_type.name().into(),
                hardcore: p.hardcore,
                debug: p.common.is_debug,
            },
            Incoming::TickingState(p) => Self::TickingState {
                rate_bits: p.tick_rate.to_bits(),
                frozen: p.is_frozen,
            },
            Incoming::TickingStep(p) => Self::TickingStep(p.tick_steps),
            Incoming::SetTime(p) => Self::SetTime {
                g: p.game_time,
                updates: p
                    .clock_updates
                    .iter()
                    .map(|(key, update)| {
                        (
                            key.into_ident().to_string(),
                            update.total_ticks,
                            update.partial_tick.to_bits(),
                            update.rate.to_bits(),
                        )
                    })
                    .collect(),
            },
            Incoming::PlayerPosition(p) => {
                ensure!(
                    p.relative == Default::default() && p.change.delta == azalea::Vec3::ZERO,
                    "profile needs absolute stationary position"
                );
                let v = p.change.pos;
                let look = p.change.look_direction;
                Self::PlayerPosition {
                    id: p.id,
                    absolute: Pose {
                        pos: [v.x, v.y, v.z],
                        look: [look.y_rot(), look.x_rot()],
                    },
                }
            }
            Incoming::PlayerAbilities(p) => Self::PlayerAbilities(Powers {
                flags: [
                    p.flags.invulnerable,
                    p.flags.flying,
                    p.flags.can_fly,
                    p.flags.instant_break,
                ],
                flight_bits: p.flying_speed.to_bits(),
                walk_bits: p.walking_speed.to_bits(),
            }),
            Incoming::EntityEvent(p) => Self::EntityEvent {
                entity: p.entity_id.0,
                id: p.event_id,
            },
            Incoming::SetHealth(p) => Self::SetHealth {
                hp_bits: p.health.to_bits(),
                food: p.food,
                saturation_bits: p.saturation.to_bits(),
            },
            Incoming::SetEntityData(p) => Self::SetEntityData {
                entity: p.id.0,
                items: p
                    .packed_items
                    .0
                    .iter()
                    .map(|i| match (i.index, &i.value) {
                        (8, EntityDataValue::Byte(flags)) => Ok(Metadata::Byte8(*flags)),
                        (9, EntityDataValue::Float(hp)) => Ok(Metadata::Float9(hp.to_bits())),
                        _ => bail!("unknown metadata field or type"),
                    })
                    .collect::<Result<_>>()?,
            },
            Incoming::SetHeldSlot(p) => Self::SetHeldSlot(p.slot),
            Incoming::ContainerSetContent(p) => Self::ContainerSetContent {
                menu: p.container_id,
                state: p.state_id,
                items: p.items.iter().map(Stack::decode).collect::<Result<_>>()?,
                pointer: Stack::decode(&p.carried_item)?,
            },
            Incoming::ContainerSetSlot(p) => Self::ContainerSetSlot {
                menu: p.container_id,
                state: p.state_id,
                slot: p.slot,
                item: Stack::decode(&p.item_stack)?,
            },
            Incoming::KeepAlive(p) => Self::KeepAlive(p.id.to_string()),
            Incoming::Disconnect(_) | Incoming::Respawn(_) | Incoming::PlayerCombatKill(_) => {
                bail!("lost connection or incarnation")
            }
            _ => bail!("outside the decoded receive profile"),
        })
    }

    pub(super) fn tick(&self) -> Value {
        match self {
            Self::Login {
                entity,
                dimension,
                mode,
                hardcore,
                ..
            } => json!([
                "login",
                entity,
                dimension,
                mode == GameMode::Survival.name() && !hardcore
            ]),
            Self::TickingState { rate_bits, frozen } => json!(["state", rate_bits, frozen]),
            Self::TickingStep(steps) => json!(["step", steps]),
            Self::SetTime { g, updates } => json!(["time", g, updates]),
            _ => json!(["other"]),
        }
    }
}
