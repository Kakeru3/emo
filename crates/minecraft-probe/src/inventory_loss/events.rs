//! Azalea の復号後の通常 packet を版と送受信に結ぶ。
//! login ごとに独立した sequence を持つ。表示内容の変化と同値の再掲を区別する。
use super::*;
use azalea::{
    account::Account,
    core::{
        delta::LpVec3,
        direction::Direction,
        entity_id::MinecraftEntityId as Id,
        game_type::GameMode,
        identifier::Identifier,
        position::{BlockPos, Vec3},
    },
    entity::{EntityDataItem, EntityDataValue, EntityMetadataItems},
    protocol::packets::{
        ProtocolPacket,
        common::CommonPlayerSpawnInfo,
        game::{s_player_action::Action, *},
    },
    registry::{
        builtin::{EntityKind, ItemKind},
        data::DimensionKind,
        item::ItemStack,
    },
};
#[path = "packets.rs"]
mod packets;
pub(super) use packets::Packet;
pub(super) type Incoming = ClientboundGamePacket;
pub(super) type Outgoing = ServerboundGamePacket;
// ECS に届いた名前を固定版の既知の列挙順に対応させて保存する。
// 未知の名前には番号を創作しない。dimension_type[0] は overworld。
fn registry() -> azalea::buf::Ctx<'static> {
    use azalea::registry::holder::Registries;
    static REGISTRY: std::sync::LazyLock<Registries> = std::sync::LazyLock::new(|| {
        let mut r = Registries::default();
        macro_rules! register {
            ($($target:ident:$ty:ident),+ $(,)?) => {$(
                for value in azalea::registry::data::$ty::ALL {
                    r.$target.map.insert(value.into_ident(),Default::default());
                }
            )+};
        }
        register!(
            dimension_type:DimensionKind, world_clock:WorldClock, biome:Biome,
            damage_type:DamageKind, chat_type:ChatKind, enchantment:Enchantment,
            trim_pattern:TrimPatternKind, trim_material:TrimMaterial,
            banner_pattern:BannerPatternKind, decorated_pot_pattern:DecoratedPotPattern,
            instrument:Instrument, jukebox_song:JukeboxSong, block_transformer:BlockTransformer,
            cat_variant:CatVariant, cat_sound_variant:CatSoundVariant,
            cow_variant:CowVariant, cow_sound_variant:CowSoundVariant,
            wolf_variant:WolfVariant, wolf_sound_variant:WolfSoundVariant,
            pig_variant:PigVariant, pig_sound_variant:PigSoundVariant,
            chicken_variant:ChickenVariant, chicken_sound_variant:ChickenSoundVariant,
            frog_variant:FrogVariant, painting_variant:PaintingVariant,
            zombie_nautilus_variant:ZombieNautilusVariant,
        );
        r
    });
    (&*REGISTRY).into()
}

pub(super) fn q() -> ServerboundPlayerAction {
    ServerboundPlayerAction {
        action: Action::DropItem,
        pos: BlockPos::new(0, 0, 0),
        direction: Direction::Down,
        seq: 0,
    }
}
pub(super) fn q_packet() -> Result<Packet> {
    Packet::from(&Outgoing::PlayerAction(q()))
}
pub(super) fn maintenance(p: &Outgoing, preparing: bool) -> bool {
    match p {
        Outgoing::AcceptTeleportation(_)
        | Outgoing::ChatAck(_)
        | Outgoing::ChatSessionUpdate(_)
        | Outgoing::ChunkBatchReceived(_)
        | Outgoing::ClientInformation(_)
        | Outgoing::ClientTickEnd(_)
        | Outgoing::KeepAlive(_)
        | Outgoing::MovePlayerPos(_)
        | Outgoing::MovePlayerPosRot(_)
        | Outgoing::MovePlayerRot(_)
        | Outgoing::MovePlayerStatusOnly(_)
        | Outgoing::PlayerLoaded(_)
        | Outgoing::Pong(_)
        | Outgoing::ResourcePack(_) => true,
        Outgoing::PlayerInput(p) => ![
            p.forward, p.backward, p.left, p.right, p.jump, p.shift, p.sprint,
        ]
        .contains(&true),
        Outgoing::SetCarriedItem(p) => p.slot == 0 && preparing,
        _ => false,
    }
}

pub(super) fn uuid(name: &str) -> String {
    Account::offline(name).uuid().to_string()
}
pub(super) fn seat(actor: bool) -> [f64; 3] {
    [if actor { 8.5 } else { 6.5 }, 200., 5.5]
}
pub(super) fn direction(actor: bool) -> [f32; 2] {
    [if actor { 90. } else { -90. }, 0.]
}

pub(super) fn stack(n: i32) -> ItemStack {
    ItemStack::new(ItemKind::Apple, n)
}
fn quantity(item: &ItemStack) -> Result<i32> {
    let n = item.count();
    ensure!(
        (0..=2).contains(&n) && item == &stack(n),
        "unverified item, patch or quantity"
    );
    Ok(n)
}
pub(super) fn synthetic_pre(actor: bool, fresh: bool) -> Vec<Incoming> {
    let me = if actor { 21 } else { 31 } + if fresh { 2 } else { 0 };
    let peer = if actor { 31 } else { 21 } + if fresh { 2 } else { 0 };
    let [x, y, z] = seat(!actor);
    let mut items = vec![ItemStack::Empty; 46];
    items[36] = stack(if fresh {
        1
    } else if actor {
        2
    } else {
        0
    });
    let mut v = vec![
        Incoming::Login(ClientboundLogin {
            entity_id: Id(me),
            hardcore: false,
            levels: vec![],
            max_players: 2,
            chunk_radius: 3,
            simulation_distance: 3,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            online_mode: false,
            enforces_secure_chat: false,
            common: CommonPlayerSpawnInfo {
                dimension_type: DimensionKind::Overworld,
                dimension: Identifier::new("minecraft:overworld"),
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
        Incoming::SetHealth(ClientboundSetHealth {
            health: 20.,
            food: 20,
            saturation: 5.,
        }),
        Incoming::SetHeldSlot(ClientboundSetHeldSlot { slot: 0 }),
        Incoming::AddEntity(ClientboundAddEntity {
            id: Id(peer),
            entity_type: EntityKind::Player,
            uuid: Account::offline(if actor { OTHER } else { ACTOR }).uuid(),
            position: Vec3::new(x, y, z),
            movement: LpVec3::Zero,
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }),
        Incoming::EntityEvent(ClientboundEntityEvent {
            entity_id: Id(me),
            event_id: 24,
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
    ];
    let giving = actor && !fresh;
    let entries = [ACTOR, OTHER]
        .into_iter()
        .map(|name| {
            let mut entry = c_player_info_update::PlayerInfoEntry {
                listed: true,
                update_hat: true,
                ..Default::default()
            };
            entry.profile.uuid = Account::offline(name).uuid();
            entry.profile.name = name.to_owned();
            entry
        })
        .collect();
    v.push(Incoming::PlayerInfoUpdate(ClientboundPlayerInfoUpdate {
        actions: c_player_info_update::ActionEnumSet {
            add_player: true,
            initialize_chat: false,
            update_game_mode: true,
            update_listed: true,
            update_latency: true,
            update_display_name: false,
            update_list_order: true,
            update_hat: true,
        },
        entries,
    }));
    for id in 8..if giving { 193 } else { 194 } {
        v.push(Incoming::KeepAlive(ClientboundKeepAlive { id }));
    }
    if giving {
        v.push(Incoming::ContainerSetContent(
            ClientboundContainerSetContent {
                container_id: 0,
                state_id: 0,
                items: vec![ItemStack::Empty; 46],
                carried_item: ItemStack::Empty,
            },
        ));
    }
    v.push(Incoming::ContainerSetContent(
        ClientboundContainerSetContent {
            container_id: 0,
            state_id: 1,
            items,
            carried_item: ItemStack::Empty,
        },
    ));
    v
}
pub(super) fn synthetic_post(actor: bool) -> Vec<Incoming> {
    let mut v = vec![
        Incoming::AddEntity(ClientboundAddEntity {
            id: Id(91),
            entity_type: EntityKind::Item,
            uuid: Account::offline("synthetic-item").uuid(),
            position: Vec3::new(8.5, 201.32, 5.5),
            movement: LpVec3::Zero,
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 0,
        }),
        Incoming::SetEntityData(ClientboundSetEntityData {
            id: Id(91),
            packed_items: EntityMetadataItems(vec![EntityDataItem {
                index: 8,
                value: EntityDataValue::ItemStack(stack(1)),
            }]),
        }),
        Incoming::TakeItemEntity(ClientboundTakeItemEntity {
            item_id: 91,
            player_id: Id(31),
            amount: 1,
        }),
    ];
    // 投入側は古い表示を維持。再接続の全枠を待つ。
    if !actor {
        v.push(Incoming::ContainerSetSlot(ClientboundContainerSetSlot {
            container_id: 0,
            state_id: 2,
            slot: 36,
            item_stack: stack(1),
        }));
    }
    v
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Slot {
    pub slot_id: u8,
    pub item_ref: Option<String>,
    pub quantity: i32,
    pub component_digest: Option<String>,
    pub packet: u64,
    pub changed: u64,
}
impl Slot {
    fn new(i: usize, item: &ItemStack, seq: u64, old: Option<&Slot>) -> Result<Self> {
        let n = quantity(item)?;
        ensure!(n == 0 || i == 36, "unexpected nonempty slot");
        Ok(Self {
            slot_id: i.try_into()?,
            item_ref: (n > 0).then(|| APPLE.to_string()),
            quantity: n,
            component_digest: None,
            packet: seq,
            changed: old.filter(|s| s.quantity == n).map_or(seq, |s| s.changed),
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Body {
    pub name: String,
    pub uuid: String,
    pub entity: i32,
    pub ecs: u64,
    pub world: String,
    pub permission: u8,
    pub powers: [bool; 4],
    pub selected: u8,
    pub survival: bool,
    pub ground: bool,
    pub alive: bool,
    pub health_bits: u32,
    pub connected: bool,
    pub cursor_empty: bool,
    pub coordinates: [u64; 3],
    pub angles: [u32; 2],
    pub held: Vec<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub login: String,
    pub generation: u8,
    pub inventory_id: String,
    pub visibility: String,
    pub layout: String,
    pub world: String,
    pub boot: String,
    pub owner: String,
    pub at: u64,
    pub high: u64,
    pub revision: u32,
    pub slots: Vec<Slot>,
    pub body: Body,
    pub health_bits: u32,
    pub login_packet: u64,
    pub permission_packet: u64,
    pub abilities_packet: u64,
    pub menu_packet: u64,
}
impl Observation {
    pub fn count(&self) -> Result<i32> {
        Ok(self
            .slots
            .get(36)
            .ok_or_else(|| eyre!("main hand"))?
            .quantity)
    }
    pub fn check(&self, life: &Life, actor: bool, fresh: bool, n: i32) -> Result<()> {
        let name = if actor { ACTOR } else { OTHER };
        let id = if actor {
            life.login[fresh as usize].clone()
        } else {
            format!("other.{}", life.login[fresh as usize])
        };
        let b = &self.body;
        ensure!(
            self.owner == name
                && self.login == id
                && self.generation == 1 + u8::from(fresh)
                && self.inventory_id == format!("inventory.{name}.{id}")
                && self.visibility == "own_body"
                && self.layout == "java.777.player_menu"
                && self.boot == life.boot
                && self.world == life.world
                && self.login_packet > 0
                && self.permission_packet > self.login_packet
                && self.permission_packet <= self.high
                && self.abilities_packet > self.login_packet
                && self.abilities_packet <= self.high
                && self.menu_packet > self.login_packet
                && self.high >= self.menu_packet
                && self.at > 0,
            "observation provenance"
        );
        ensure!(
            b.name == name
                && b.uuid == uuid(name)
                && b.entity > 0
                && b.ecs != 0
                && b.world == "minecraft:overworld"
                && b.permission == 0
                && b.powers == [false; 4]
                && b.selected == 0
                && b.survival
                && b.ground
                && b.alive
                && b.health_bits == self.health_bits
                && b.connected
                && b.cursor_empty
                && b.coordinates == seat(actor).map(f64::to_bits)
                && b.angles
                    .into_iter()
                    .zip(direction(actor))
                    .all(|(bits, expected)| {
                        let delta =
                            (f32::from_bits(bits) - expected + 180.).rem_euclid(360.) - 180.;
                        delta.abs() < 0.1
                    })
                && self.health_bits == 20f32.to_bits(),
            "body mismatch"
        );
        ensure!(self.slots.len() == 46 && b.held.len() == 46, "menu size");
        for (i, s) in self.slots.iter().enumerate() {
            let expected = if i == 36 { n } else { 0 };
            ensure!(
                s.slot_id as usize == i
                    && s.packet >= self.menu_packet
                    && s.packet <= self.high
                    && s.changed <= s.packet
                    && s.changed > self.login_packet
                    && s.component_digest.is_none()
                    && s.quantity == expected
                    && b.held[i] == expected
                    && s.item_ref.as_deref() == (expected > 0).then_some(APPLE),
                "slot provenance or contents"
            );
        }
        Ok(())
    }
    pub fn recheck(&self, current: &Self) -> Result<()> {
        ensure!(
            self.at <= current.at && self.high <= current.high,
            "opportunity reversed"
        );
        let mut original = self.clone();
        original.at = current.at;
        original.high = current.high;
        ensure!(&original == current, "identity or inventory changed");
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Rx {
    pub seq: u64,
    pub at: u64,
    pub ecs: u64,
    pub packet: Packet,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Tx {
    pub at: u64,
    pub ecs: u64,
    pub high: u64,
    pub packet: Packet,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct GameLog {
    pub source: Mode,
    pub prepared: Observation,
    pub pre: Observation,
    pub enqueue: Option<Observation>,
    pub post: Observation,
    pub final_sample: Observation,
    pub rx: Vec<Rx>,
    pub tx: Vec<Tx>,
    pub maintenance: Vec<Tx>,
    pub finish: Option<Finish>,
    pub deliveries: Vec<Wire>,
    pub response: Option<Emission>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Finish {
    pub requested: u64,
    pub disconnected: u64,
    pub stopped: u64,
    pub received: u64,
    pub maintenance: usize,
    pub actions: usize,
    pub errors: usize,
    pub reason: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Emission {
    pub trigger: Rx,
    pub result: Wire,
}

#[derive(Clone, Default, Debug)]
pub(super) struct State {
    seen_ids: BTreeSet<i32>,
    seen_uuids: BTreeSet<String>,
    pub absolute_position: bool,
    pub seat_chunk: bool,
    pub seq: u64,
    pub ecs: Option<u64>,
    pub stamp: u64,
    pub actor: Option<i32>,
    pub peer: Option<i32>,
    // 名簿の後、チャンクの用意により AddEntity より先に届き得る。
    peer_skin: Option<(i32, u8)>,
    login: u64,
    permission: u64,
    abilities: u64,
    menu: u64,
    health: Option<u32>,
    revision: u32,
    pub slots: Vec<Slot>,
    pub item: Option<(i32, String)>,
    carried: Vec<(u64, u64, i32)>,
    pub spawn: u64,
    pub contents: u64,
    pub take: u64,
    removed: bool,
    pub sealed: bool,
    pub peer_removed: Option<u64>,
    pub peer_untracked: Option<u64>,
    profiles: BTreeSet<String>,
    pub peer_unlisted: Option<u64>,
    pub picked: Option<i32>,
}
impl State {
    pub fn apply(&mut self, r: &Rx, p: &Incoming, actor: bool) -> Result<bool> {
        ensure!(
            self.seq.checked_add(1) == Some(r.seq)
                && r.at > 0
                && r.at >= self.stamp
                && self.ecs.is_none_or(|e| e == r.ecs),
            "game sequence, time or actor"
        );
        self.ecs = Some(r.ecs);
        self.seq = r.seq;
        self.stamp = r.at;
        match p {
            Incoming::Login(p) => {
                ensure!(
                    self.actor.is_none()
                        && p.entity_id.0 > 0
                        && !p.hardcore
                        && !p.online_mode
                        && p.common.game_type == GameMode::Survival
                        && p.common.dimension.to_string() == "minecraft:overworld",
                    "ordinary login"
                );
                self.actor = Some(p.entity_id.0);
                self.login = r.seq;
            }
            Incoming::Respawn(_)
            | Incoming::Disconnect(_)
            | Incoming::PlayerCombatKill(_)
            | Incoming::OpenScreen(_)
            | Incoming::SetPlayerInventory(_)
            | Incoming::SetCursorItem(_) => bail!("session or menu interrupted"),
            Incoming::GameEvent(p)
                if matches!(p.event, c_game_event::EventType::ChangeGameMode) =>
            {
                bail!("game mode changed")
            }
            Incoming::PlayerPosition(p) if !p.relative.x && !p.relative.y && !p.relative.z => {
                let v = p.change.pos;
                ensure!(
                    [v.x, v.y, v.z].iter().all(|n| n.is_finite()),
                    "invalid player position"
                );
                self.absolute_position = true;
            }
            Incoming::LevelChunkWithLight(p) if p.x == 0 && p.z == 0 => self.seat_chunk = true,
            Incoming::SetHeldSlot(p) => ensure!(p.slot == 0, "held slot changed"),
            Incoming::EntityEvent(p)
                if (24..=28).contains(&p.event_id) && Some(p.entity_id.0) == self.actor =>
            {
                ensure!(p.event_id == 24, "elevated permission");
                self.permission = r.seq;
            }
            Incoming::PlayerAbilities(p) => {
                let f = &p.flags;
                ensure!(
                    self.login > 0
                        && !(f.invulnerable || f.flying || f.can_fly || f.instant_break)
                        && p.flying_speed.is_finite()
                        && p.walking_speed.is_finite(),
                    "unverified abilities"
                );
                self.abilities = r.seq;
            }
            Incoming::SetHealth(p) => self.health(p.health)?,
            Incoming::ContainerSetContent(p) => {
                ensure!(
                    !self.sealed
                        && self.login > 0
                        && p.container_id == 0
                        && p.items.len() == 46
                        && p.carried_item == ItemStack::Empty,
                    "absolute inventory"
                );
                let slots = p
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, s)| Slot::new(i, s, r.seq, self.slots.get(i)))
                    .collect::<Result<_>>()?;
                self.update(p.state_id, slots)?;
                self.menu = r.seq;
            }
            Incoming::ContainerSetSlot(p) => {
                let i = p.slot as usize;
                ensure!(
                    !self.sealed && self.menu > 0 && i < 46 && p.container_id == 0,
                    "relative inventory"
                );
                let mut slots = self.slots.clone();
                slots[i] = Slot::new(i, &p.item_stack, r.seq, Some(&self.slots[i]))?;
                self.update(p.state_id, slots)?;
            }
            Incoming::AddEntity(p) => {
                if let Some((target, _)) = self.peer_skin {
                    ensure!(
                        (p.id.0 == target) == (p.entity_type == EntityKind::Player),
                        "skin target is not the peer"
                    );
                }
                let new_id = self.seen_ids.insert(p.id.0);
                let new_uuid = self.seen_uuids.insert(p.uuid.to_string());
                if matches!(p.entity_type, EntityKind::Player | EntityKind::Item) {
                    ensure!(new_id && new_uuid, "entity ID or UUID reused");
                }
                ensure!(
                    self.actor != Some(p.id.0)
                        && self.peer != Some(p.id.0)
                        && self.item.as_ref().is_none_or(|(id, _)| *id != p.id.0),
                    "entity reuse"
                );
                if p.entity_type == EntityKind::Player {
                    ensure!(
                        self.peer.is_none()
                            && p.id.0 > 0
                            && p.uuid.to_string() == uuid(if actor { OTHER } else { ACTOR }),
                        "peer identity"
                    );
                    self.peer = Some(p.id.0);
                }
                if p.entity_type == EntityKind::Item {
                    let v = p.position;
                    ensure!(
                        self.item.is_none()
                            && p.id.0 > 0
                            && !p.uuid.is_nil()
                            && (v.x - 8.5).abs() < 0.001
                            && (201.2..201.5).contains(&v.y)
                            && (v.z - 5.5).abs() < 0.001,
                        "unexpected item spawn"
                    );
                    self.item = Some((p.id.0, p.uuid.to_string()));
                    self.spawn = r.seq;
                }
            }
            Incoming::SetEntityData(p) => {
                // 固定 Pumpkin の PLAYER_MODE_CUSTOMISATION と
                // PLAYER_MODE_CUSTOMIZATION_ID は同じ 16 / BYTE への別名。
                // これだけで一つの packet を構成するときに限り、両値を照合する。
                if let [a, b] = p.packed_items.0.as_slice()
                    && a.index == 16
                    && b.index == 16
                    && let (EntityDataValue::Byte(x), EntityDataValue::Byte(y)) =
                        (&a.value, &b.value)
                {
                    let id = p.id.0;
                    ensure!(
                        x == y
                            && !self.sealed
                            && id > 0
                            && self.actor.is_some_and(|me| me != id)
                            && self.profiles.contains(if actor { OTHER } else { ACTOR })
                            && self
                                .peer
                                .map_or_else(|| !self.seen_ids.contains(&id), |peer| id == peer)
                            && self.peer_skin.is_none_or(|seen| seen == (id, *x)),
                        "invalid peer skin aliases"
                    );
                    self.peer_skin = Some((id, *x));
                    return Ok(false);
                }
                let mut fields = BTreeSet::new();
                for f in &p.packed_items.0 {
                    ensure!(fields.insert(f.index), "duplicate metadata");
                    if Some(p.id.0) == self.actor && f.index == 9 {
                        let EntityDataValue::Float(v) = f.value else {
                            bail!("invalid health")
                        };
                        self.health(v)?;
                    }
                    let candidate = self.item.as_ref().is_some_and(|(id, _)| *id == p.id.0);
                    if f.index == 8 && matches!(f.value, EntityDataValue::ItemStack(_)) {
                        ensure!(candidate, "unbound item contents");
                    }
                    if candidate && f.index == 8 {
                        let EntityDataValue::ItemStack(item) = &f.value else {
                            bail!("item metadata")
                        };
                        ensure!(
                            self.take == 0 && !self.removed && quantity(item)? == 1,
                            "item changed or late metadata"
                        );
                        // 初回だけを item の時点とする。固定 Pumpkin は生成、
                        // 追跡開始、最初の同期で同じ stack を再掲し得る。
                        if self.contents == 0 {
                            self.contents = r.seq;
                        }
                    }
                }
            }
            Incoming::TakeItemEntity(p) => {
                ensure!(
                    self.take == 0
                        && self.contents > self.spawn
                        && self.spawn > 0
                        && !self.removed
                        && p.amount == 1
                        && self
                            .item
                            .as_ref()
                            .is_some_and(|(id, _)| *id as u32 == p.item_id)
                        && Some(p.player_id.0) == if actor { self.peer } else { self.actor },
                    "take without unique item or collector"
                );
                self.take = r.seq;
                self.picked = Some(p.player_id.0);
                return Ok(true);
            }
            Incoming::PlayerInfoUpdate(p) => {
                let a = &p.actions;
                let mut seen = BTreeSet::new();
                for entry in &p.entries {
                    let id = entry.profile.uuid.to_string();
                    let name = [ACTOR, OTHER]
                        .into_iter()
                        .find(|name| uuid(name) == id)
                        .ok_or_else(|| eyre!("unregistered player list"))?;
                    ensure!(
                        seen.insert(id)
                            && (!a.update_game_mode || entry.game_mode == GameMode::Survival),
                        "player list identity or mode"
                    );
                    if a.add_player {
                        ensure!(
                            !self.sealed
                                && a.update_game_mode
                                && a.update_list_order
                                && a.update_hat
                                && entry.profile.name == name
                                && entry.list_order == 0
                                && entry.update_hat,
                            "player list profile"
                        );
                        self.profiles.insert(name.to_owned());
                    }
                }
            }
            Incoming::PlayerInfoRemove(p) => {
                for id in &p.profile_ids {
                    ensure!(
                        self.sealed
                            && !actor
                            && id.to_string() == uuid(ACTOR)
                            && self.peer_unlisted.replace(r.at).is_none(),
                        "premature or unrelated player removal"
                    );
                }
            }
            Incoming::RemoveEntities(p) => {
                for id in &p.entity_ids {
                    ensure!(Some(id.0) != self.actor, "participant removed");
                    ensure!(
                        self.peer.is_some()
                            || self.peer_skin.is_none_or(|(target, _)| target != id.0),
                        "skin target removed before spawn"
                    );
                    if Some(id.0) == self.peer {
                        // 固定 Pumpkin の追跡解除と全体通知は名簿削除を挟む。
                        // 同じ側の二度目や、退出許可前の消滅を許さない。
                        let marker = if self.peer_unlisted.is_some() {
                            &mut self.peer_removed
                        } else {
                            &mut self.peer_untracked
                        };
                        ensure!(
                            self.sealed && !actor && marker.replace(r.at).is_none(),
                            "participant removed"
                        );
                    }
                    if self.item.as_ref().is_some_and(|(i, _)| *i == id.0) {
                        // 通常の回収通知の後の消滅は許す。
                        ensure!(self.take > 0 && !self.removed, "premature item removal");
                        self.removed = true;
                    }
                }
            }
            _ => {}
        }
        if matches!(
            p,
            Incoming::ContainerSetContent(_) | Incoming::ContainerSetSlot(_)
        ) {
            self.carried.push((r.seq, r.at, self.slots[36].quantity));
        }
        Ok(false)
    }
    pub fn preflight(&self, actor: bool, fresh: bool, give: Option<u64>) -> Result<()> {
        ensure!(self.profiles.len() == 2, "missing player profiles");
        ensure!(
            self.peer_skin.is_none_or(|(id, _)| self.peer == Some(id)),
            "unresolved peer skin metadata"
        );
        ensure!(!self.carried.is_empty(), "no initial menu");
        let mut loaded = false;
        for &(seq, at, n) in &self.carried {
            if fresh {
                ensure!(n == 1, "unexpected returning inventory at {seq}");
            } else if !actor {
                ensure!(n == 0, "recipient inventory before operation at {seq}");
            } else if n == 2 {
                ensure!(
                    self.carried[0].2 == 0 && give.is_none_or(|t| at >= t),
                    "unearned inventory before preparation at {seq}"
                );
                loaded = true;
            } else {
                ensure!(n == 0 && !loaded, "intermediate inventory at {seq}");
            }
        }
        ensure!(!actor || fresh || loaded, "missing initial inventory grant");
        Ok(())
    }
    fn health(&mut self, v: f32) -> Result<()> {
        ensure!(v == 20., "injured or dead");
        self.health = Some(v.to_bits());
        Ok(())
    }
    fn update(&mut self, revision: u32, slots: Vec<Slot>) -> Result<()> {
        ensure!(
            self.menu == 0
                || revision > self.revision
                || (revision == self.revision
                    && self
                        .slots
                        .iter()
                        .zip(&slots)
                        .all(|(a, b)| a.quantity == b.quantity)),
            "menu revision conflict"
        );
        self.revision = revision;
        self.slots = slots;
        Ok(())
    }
    pub fn observation(
        &self,
        life: &Life,
        actor: bool,
        fresh: bool,
        body: Body,
        at: u64,
    ) -> Result<Observation> {
        ensure!(
            self.stamp <= at
                && self.actor == Some(body.entity)
                && self.ecs == Some(body.ecs)
                && self.peer.is_some(),
            "session actor"
        );
        ensure!(
            self.permission > self.login && self.abilities > self.login,
            "missing authority packets"
        );
        let owner = if actor { ACTOR } else { OTHER }.to_owned();
        let login = if actor {
            life.login[fresh as usize].clone()
        } else {
            format!("other.{}", life.login[fresh as usize])
        };
        Ok(Observation {
            inventory_id: format!("inventory.{owner}.{login}"),
            login,
            generation: 1 + u8::from(fresh),
            visibility: "own_body".into(),
            layout: "java.777.player_menu".into(),
            world: life.world.clone(),
            boot: life.boot.clone(),
            owner,
            at,
            high: self.seq,
            revision: self.revision,
            slots: self.slots.clone(),
            body,
            health_bits: self.health.ok_or_else(|| eyre!("health absent"))?,
            login_packet: self.login,
            permission_packet: self.permission,
            abilities_packet: self.abilities,
            menu_packet: self.menu,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn present(s: &mut State, p: Incoming, seq: u64) -> Result<bool> {
        let packet = Packet::from(&p)?;
        let actual = packet.incoming()?;
        s.apply(
            &Rx {
                seq,
                at: seq + 1,
                ecs: 1,
                packet,
            },
            &actual,
            true,
        )
    }
    fn start() -> Result<State> {
        let mut s = State::default();
        for (i, p) in synthetic_pre(true, false).into_iter().enumerate() {
            present(&mut s, p, i as u64 + 1)?;
        }
        Ok(s)
    }
    fn slot(revision: u32, item: ItemStack) -> Incoming {
        Incoming::ContainerSetSlot(ClientboundContainerSetSlot {
            container_id: 0,
            state_id: revision,
            slot: 36,
            item_stack: item,
        })
    }
    #[test]
    fn private_loss_p6_only_identical_peer_skin_aliases() -> Result<()> {
        fn pair(id: i32, index: u8, value: EntityDataValue) -> Incoming {
            Incoming::SetEntityData(ClientboundSetEntityData {
                id: Id(id),
                packed_items: EntityMetadataItems(vec![EntityDataItem { index, value }; 2]),
            })
        }
        let skin = |id| pair(id, 16, EntityDataValue::Byte(127));
        let mut normal = start()?;
        for invalid in [
            skin(21),
            skin(32),
            pair(31, 15, EntityDataValue::Byte(127)),
            pair(31, 16, EntityDataValue::Float(20.)),
            pair(21, 9, EntityDataValue::Float(20.)),
        ] {
            assert!(present(&mut normal.clone(), invalid, 195).is_err());
        }
        for i in 0..4 {
            let mut packet = skin(31);
            let Incoming::SetEntityData(data) = &mut packet else {
                unreachable!()
            };
            let fields = &mut data.packed_items.0;
            match i {
                0 => fields[1].value = EntityDataValue::Byte(126),
                1 => fields[1].value = EntityDataValue::Float(127.),
                2 => fields.push(fields[0].clone()),
                _ => fields.push(EntityDataItem {
                    index: 17,
                    value: EntityDataValue::Byte(127),
                }),
            }
            assert!(present(&mut normal.clone(), packet, 195).is_err());
        }
        present(&mut normal, skin(31), 195)?;
        assert!(
            present(
                &mut normal.clone(),
                pair(31, 16, EntityDataValue::Byte(0)),
                196
            )
            .is_err()
        );
        let item = synthetic_post(true)[0].clone();
        present(&mut normal, item.clone(), 196)?;
        assert!(present(&mut normal.clone(), skin(91), 197).is_err());
        assert!(
            present(
                &mut normal.clone(),
                pair(91, 8, EntityDataValue::ItemStack(stack(1))),
                197
            )
            .is_err()
        );
        normal.sealed = true;
        assert!(present(&mut normal, skin(31), 197).is_err());

        let mut packets = synthetic_pre(true, false);
        let peer = packets[3].clone();
        packets[3] = packets[7].clone();
        let mut pending = State::default();
        for (i, p) in packets.into_iter().enumerate() {
            if i == 6 {
                assert!(present(&mut pending.clone(), skin(31), 7).is_err());
            }
            present(&mut pending, p, i as u64 + 1)?;
        }
        let mut impostor = pending.clone();
        present(&mut impostor, skin(91), 195)?;
        assert!(present(&mut impostor.clone(), item.clone(), 196).is_err());
        let mut bound_item = pending.clone();
        present(&mut bound_item, item, 195)?;
        assert!(present(&mut bound_item, skin(91), 196).is_err());
        assert!(present(&mut impostor, peer.clone(), 196).is_err());
        present(&mut pending, skin(31), 195)?;
        assert!(
            pending
                .preflight(true, false, None)
                .unwrap_err()
                .to_string()
                .contains("unresolved peer")
        );
        assert!(present(&mut pending.clone(), skin(32), 196).is_err());
        assert!(
            present(
                &mut pending.clone(),
                Incoming::RemoveEntities(ClientboundRemoveEntities {
                    entity_ids: vec![Id(31)],
                }),
                196
            )
            .is_err()
        );
        let mut wrong = peer.clone();
        let Incoming::AddEntity(p) = &mut wrong else {
            unreachable!()
        };
        p.uuid = Account::offline("Different").uuid();
        assert!(present(&mut pending.clone(), wrong, 196).is_err());
        present(&mut pending, peer, 196)?;
        pending.preflight(true, false, None)?;
        Ok(())
    }

    #[test]
    fn private_loss_initial_history_and_give_time() -> Result<()> {
        for (actor, fresh, bad) in [
            (true, false, vec![1]),
            (false, false, vec![1, 0]),
            (true, true, vec![2, 1]),
            (false, true, vec![2, 1]),
        ] {
            let mut s = State::default();
            let mut packets = synthetic_pre(actor, fresh);
            if actor && !fresh {
                let last = packets.pop().unwrap();
                packets.push(slot(1, stack(bad[0])));
                packets.push(slot(2, stack(2)));
                assert!(matches!(last, Incoming::ContainerSetContent(_)));
            } else {
                for (i, n) in bad.iter().enumerate() {
                    packets.push(slot(2 + i as u32, stack(*n)));
                }
            }
            for (i, p) in packets.into_iter().enumerate() {
                let seq = i as u64 + 1;
                let row = Rx {
                    seq,
                    at: seq + 1,
                    ecs: 1,
                    packet: Packet::from(&p)?,
                };
                s.apply(&row, &p, actor)?;
            }
            assert!(s.preflight(actor, fresh, None).is_err());
        }
        let s = start()?;
        s.preflight(true, false, Some(195))?;
        assert!(s.preflight(true, false, Some(196)).is_err());
        let mut early = s.clone();
        early.carried.remove(0);
        assert!(early.preflight(true, false, Some(190)).is_err());
        Ok(())
    }

    #[test]
    fn private_loss_boundary_real_change_equal_reissue_and_component() -> Result<()> {
        let s = start()?;
        assert_eq!(s.seq, 194);
        assert_eq!(s.slots[36].changed, 194);
        assert!(present(&mut s.clone(), slot(2, stack(1)), 194).is_err());
        assert!(present(&mut s.clone(), slot(2, stack(1)), 196).is_err());
        assert!(present(&mut s.clone(), slot(1, stack(1)), 195).is_err());
        let mut changed = s.clone();
        present(&mut changed, slot(2, stack(1)), 195)?;
        present(&mut changed, slot(3, stack(1)), 196)?;
        assert_eq!(
            (changed.slots[36].packet, changed.slots[36].changed),
            (196, 195)
        );
        let mut repeated = s.clone();
        present(&mut repeated, slot(2, stack(2)), 195)?;
        assert_eq!(
            (repeated.slots[36].packet, repeated.slots[36].changed),
            (195, 194)
        );
        for item in [ItemStack::new(ItemKind::Stone, 1), stack(3)] {
            assert!(present(&mut s.clone(), slot(2, item), 195).is_err());
        }
        let ItemStack::Present(mut a) = stack(1) else {
            unreachable!()
        };
        a.component_patch.insert_component(
            azalea::registry::builtin::DataComponentKind::CustomName,
            None,
        );
        assert!(present(&mut s.clone(), slot(2, ItemStack::Present(a)), 195).is_err());
        let mut packet = Packet::from(&slot(2, stack(1)))?;
        packet.body.push(1);
        assert!(packet.incoming().is_err());
        Ok(())
    }
    #[test]
    fn private_loss_item_repost_rejects_conflicts_and_late_metadata() -> Result<()> {
        let mut state = start()?;
        let packets = synthetic_post(true);
        present(&mut state, packets[0].clone(), 195)?;
        present(&mut state, packets[1].clone(), 196)?;
        assert!(present(&mut state.clone(), packets[1].clone(), 196).is_err());
        for variant in 0..4 {
            let mut changed = packets[1].clone();
            let Incoming::SetEntityData(p) = &mut changed else {
                unreachable!()
            };
            let mut item = stack(1);
            match variant {
                0 => p.id = Id(92),
                1 => item = stack(2),
                2 => item = ItemStack::new(ItemKind::Stone, 1),
                _ => {
                    let ItemStack::Present(ref mut inner) = item else {
                        unreachable!()
                    };
                    inner.component_patch.insert_component(
                        azalea::registry::builtin::DataComponentKind::CustomName,
                        None,
                    );
                }
            }
            p.packed_items.0[0].value = EntityDataValue::ItemStack(item);
            assert!(present(&mut state.clone(), changed, 197).is_err());
        }
        assert!(present(&mut state, packets[2].clone(), 197)?);
        assert!(present(&mut state, packets[1].clone(), 198).is_err());
        Ok(())
    }

    #[test]
    fn private_loss_777_receipt_requires_order_amount_item_and_origin() -> Result<()> {
        let s = start()?;
        let after = synthetic_post(true);
        for index in 0..3 {
            let mut f = s.clone();
            let mut wrong = after.clone();
            wrong.swap(index, (index + 1) % 3);
            assert!(
                wrong
                    .into_iter()
                    .enumerate()
                    .try_for_each(|(j, p)| present(&mut f, p, 195 + j as u64).map(drop))
                    .is_err()
            );
        }
        let mut normal = s.clone();
        present(&mut normal, after[0].clone(), 195)?;
        assert!(present(&mut normal.clone(), after[0].clone(), 196).is_err());
        assert!(
            present(
                &mut normal.clone(),
                Incoming::RemoveEntities(ClientboundRemoveEntities {
                    entity_ids: vec![Id(91)]
                }),
                196
            )
            .is_err()
        );
        let mut wrong = after[1].clone();
        let Incoming::SetEntityData(p) = &mut wrong else {
            unreachable!()
        };
        p.packed_items.0[0].value = EntityDataValue::ItemStack(stack(2));
        assert!(present(&mut normal.clone(), wrong, 196).is_err());
        present(&mut normal, after[1].clone(), 196)?;
        let mut duplicate = after[1].clone();
        let Incoming::SetEntityData(p) = &mut duplicate else {
            unreachable!()
        };
        p.packed_items.0.push(p.packed_items.0[0].clone());
        assert!(present(&mut normal.clone(), duplicate, 197).is_err());
        for (item_id, player, amount) in [(92, 31, 1), (91, 21, 1), (91, 31, 2)] {
            assert!(
                present(
                    &mut normal.clone(),
                    Incoming::TakeItemEntity(ClientboundTakeItemEntity {
                        item_id,
                        player_id: Id(player),
                        amount
                    }),
                    197
                )
                .is_err()
            );
        }
        assert!(present(&mut normal, after[2].clone(), 197)?);
        assert!(present(&mut normal, after[2].clone(), 198).is_err());
        Ok(())
    }
}
