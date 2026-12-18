//! Compiled only into the private copy. A failed observation poisons the
//! stream permanently. No observation is consulted by gameplay code.
use crate::entity::{hunger::HungerManager, living::LivingEntity, player::Player};
use crate::net::{ClientPlatform, java::JavaClient};
use crate::world::World;
use pumpkin_data::data_component_impl::{EquipmentSlot, FoodImpl, UseRemainderImpl};
use pumpkin_data::{
    entity::EntityType, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION,
};
use pumpkin_inventory::{
    emo::{self, Delivery, Guard, Mark, Traffic},
    entity_equipment::EntityEquipment,
    player::player_inventory::PlayerInventory,
};
use pumpkin_protocol::java::server::play::{
    SChunkBatch, SClientTickEnd, SConfirmTeleport, SCustomPayload, SKeepAlive, SPlayPong,
    SPlayerAction, SPlayerInput, SPlayerPosition, SPlayerPositionRotation, SPlayerRotation,
    SSetPlayerGround, SUseItem,
};
use pumpkin_protocol::{RawPacket, ServerPacket, packet::MultiVersionJavaPacket};
use pumpkin_util::{GameMode, Hand};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::thread::{ThreadId, current};

const FD: i32 = 196;
static STREAM: LazyLock<Mutex<Stream>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Stream {
    number: u64,
    nonces: HashSet<String>,
    generation: u64,
    pending: Option<Operation>,
    allocations: Vec<(
        Weak<Player>,
        Weak<PlayerInventory>,
        Weak<Mutex<EntityEquipment>>,
    )>,
}

struct Operation {
    player: Weak<Player>,
    world: Weak<World>,
    nonce: String,
    digest: [u8; 32],
    phase: Phase,
    apple: Apple,
    generation: u64,
    measured_food: Option<[i64; 2]>,
    measured_slot: Option<[i64; 6]>,
}

#[derive(PartialEq)]
enum Phase {
    Marked,
    Received(ThreadId),
    Food(ThreadId),
    Setting(ThreadId),
    Active,
    Consuming(ThreadId),
    Applying(ThreadId),
    Eating(ThreadId, u8, u32),
    Ate(ThreadId),
    Consumed(ThreadId),
    Matched(ThreadId),
    Decrementing(ThreadId, [i64; 4]),
    Assigning(ThreadId),
    Releasing(ThreadId, Vec<u8>, u64),
    Closing(ThreadId),
}

// UID here only compares the stored stack and the actual clones passed to
// the pinned callbacks. It is never treated as an actor or operation ID.
#[derive(PartialEq)]
struct Apple {
    uid: i32,
    count: u8,
    slot: u8,
}

impl Apple {
    fn held(p: &Player) -> Option<Self> {
        let inv = &p.inventory;
        let slot = inv.get_selected_slot();
        (slot < 9).then_some(())?;
        let main = needed(inv.main_inventory.try_read().ok())?;
        let stack = main.get(usize::from(slot))?;
        let apple = Self {
            uid: stack.uid.get(),
            count: stack.item_count,
            slot,
        };
        apple.matches(stack)?;
        let equipment = needed(inv.entity_equipment.try_lock().ok())?;
        equipment
            .equipment
            .get(&EquipmentSlot::OFF_HAND)
            .is_none_or(ItemStack::is_empty)
            .then_some(())?;
        (inv.get_selected_slot() == slot).then_some(apple)
    }

    fn matches(&self, item: &ItemStack) -> Option<()> {
        (item.item.id == Item::APPLE.id
            && item.patch.is_empty()
            && item.item_count > 0
            && item.item_count == self.count
            && item.uid.get() == self.uid)
            .then_some(())
    }
}

fn client(p: &Player) -> Option<&JavaClient> {
    let ClientPlatform::Java(java) = p.client.as_ref() else {
        return None;
    };
    let l = &p.living_entity;
    let hp = l.health.load();
    let world = l.entity.world.load();
    let players = world.players.load();
    // A two-person scene only admits the *visitor* to the audit route.
    let solo = players.len() == 1 && p.gameprofile.name == "HudResident";
    let visitor = players.len() == 2
        && p.gameprofile.name == "HudVisitor"
        && players.iter().any(|q| {
            q.gameprofile.name == "HudResident"
                && q.gameprofile.id != p.gameprofile.id
                && !q.client.closed()
        });
    ((solo || visitor)
        && players.iter().any(|q| ptr::eq(q.as_ref(), p))
        && ptr::eq(java.player.load().as_ref().as_ref()?.as_ref(), p)
        && java.version.load() == CURRENT_MC_VERSION
        && java.address.ip() == std::net::Ipv4Addr::LOCALHOST
        && java.gameprofile.id == p.gameprofile.id
        && p.gameprofile.id == l.entity.entity_uuid
        && emo::bound(&p.hunger_manager)
        && emo::bound(p.inventory.as_ref())
        && !java.is_closed()
        && !l.entity.removed.load(Ordering::Relaxed)
        && !l.dead.load(Ordering::Relaxed)
        && hp.is_finite()
        && hp > 0.
        && p.gamemode.load() == GameMode::Survival)
        .then_some(java)
}

impl Operation {
    fn actor(&self, p: &Player) -> Option<()> {
        client(p)?;
        (ptr::eq(self.player.upgrade()?.as_ref(), p)
            && Arc::ptr_eq(&self.world.upgrade()?, &p.living_entity.entity.world.load()))
        .then_some(())
    }

    fn check_active(&self, p: &Player) -> Option<()> {
        self.actor(p)?;
        (self.apple == Apple::held(p)?).then_some(())?;
        let l = &p.living_entity;
        let active = needed(l.item_in_use.try_lock().ok())?;
        self.apple.matches(active.as_ref()?)?;
        (*needed(l.active_hand.try_lock().ok())? == Some(Hand::Right)).then_some(())
    }

    fn emit(&self, n: &mut u64, kind: &str, data: Value) -> Option<()> {
        self.emit_at(n, kind, data, emo::mark()?)
    }

    fn emit_at(&self, n: &mut u64, kind: &str, mut data: Value, at: Mark) -> Option<()> {
        let p = self.player.upgrade()?;
        let java = client(&p)?;
        let world = self.world.upgrade()?;
        let tick = needed(world.level_time.try_lock().ok())?.world_age;
        data["tick"] = json!(u64::try_from(tick).ok()?);
        data["connection"] = json!(java.id);
        data["peer"] = json!(java.address.to_string());
        data["entity"] = json!(p.living_entity.entity.entity_id);
        data["uuid"] = json!(p.gameprofile.id.to_string());
        data["nonce"] = json!(self.nonce);
        if self.generation > 0 {
            data["generation"] = json!(self.generation);
        }
        send(n, kind, data, Some(at))
    }

    fn item_event(&self, n: &mut u64, kind: &str, key: &str) -> Option<()> {
        self.emit(
            n,
            kind,
            json!({"hand":"main","item":format!("minecraft:{key}"),
            "count":self.apple.count,"default":true,"uid":self.apple.uid,"slot":self.apple.slot}),
        )
    }
}

#[track_caller]
pub(crate) fn invalidate() {
    let site = std::panic::Location::caller();
    let file = site.file();
    let base = if file.ends_with("entity/player.rs") {
        30_000
    } else if file.ends_with("entity/living.rs") {
        40_000
    } else if file.ends_with("net/java/mod.rs") {
        50_000
    } else if file.ends_with("play/use_item.rs") {
        60_000
    } else if file.ends_with("items/bundle.rs") {
        70_000
    } else {
        80_000
    };
    emo::fail(base + site.line());
}

#[track_caller]
fn needed<T>(value: Option<T>) -> Option<T> {
    if value.is_none() {
        emo::fail(20_000 + std::panic::Location::caller().line());
    }
    value
}

#[track_caller]
fn observe(f: impl FnOnce(&mut Stream) -> Option<()>) {
    if !emo::valid() {
        return;
    }
    // Neither wait for a verifier nor take a blocking game lock. Any
    // contention or missing evidence also suppresses the final seal.
    let Ok(mut stream) = STREAM.try_lock() else {
        emo::fail(23);
        return;
    };
    if f(&mut stream).is_none() {
        emo::fail(10_000 + std::panic::Location::caller().line());
    }
}

fn clock() -> Option<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: now refers to an initialized, writable timespec.
    (unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) } == 0).then_some(())?;
    u64::try_from(now.tv_sec * 1000 + now.tv_nsec / 1_000_000).ok()
}

fn send(n: &mut u64, kind: &str, data: Value, stamp: Option<Mark>) -> Option<()> {
    let sent = transmit(n, kind, data, stamp);
    if sent.is_none() {
        emo::fail(24);
    }
    sent
}
fn transmit(n: &mut u64, kind: &str, mut data: Value, stamp: Option<Mark>) -> Option<()> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the output buffers are initialized stack variables of the
    // indicated sizes. No descriptor ownership is acquired here.
    unsafe {
        for (opt, expected) in [
            (libc::SO_DOMAIN, libc::AF_UNIX),
            (libc::SO_TYPE, libc::SOCK_SEQPACKET),
        ] {
            let mut value = 0i32;
            let mut size = size_of::<i32>() as libc::socklen_t;
            (libc::getsockopt(
                FD,
                libc::SOL_SOCKET,
                opt,
                ptr::from_mut(&mut value).cast(),
                &mut size,
            ) == 0
                && size as usize == size_of::<i32>()
                && value == expected)
                .then_some(())?;
        }
        (libc::getsockopt(
            FD,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            ptr::from_mut(&mut cred).cast(),
            &mut len,
        ) == 0
            && len as usize == size_of::<libc::ucred>()
            && cred.pid == libc::getppid()
            && cred.uid == libc::geteuid())
        .then_some(())?;
    }
    *n = n.checked_add(1)?;
    data["kind"] = json!(kind);
    data["ms"] = if let Some(m) = stamp {
        data["o"] = json!(m.o);
        json!(m.ms)
    } else {
        json!(clock()?)
    };
    data["n"] = json!(*n);
    data["pid"] = json!(std::process::id());
    data["v"] = json!(2);
    let bytes = serde_json::to_vec(&data).ok()?;
    (*n <= 4096 && bytes.len() <= 4096 && emo::valid()).then_some(())?;
    // SAFETY: bytes remains valid for this nonblocking syscall.
    let result = unsafe {
        libc::send(
            FD,
            bytes.as_ptr().cast(),
            bytes.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    (result == bytes.len() as isize).then_some(())
}

pub(crate) fn dequeue(owner: &Player, current: &Player) {
    if !ptr::eq(owner, current) {
        invalidate();
    }
}

// One Java FIFO per player. Check the post-event bytes before decoding can
// advance the slice and reject any substitution of the queued packet.
pub(crate) fn packet(java: &JavaClient, p: &Arc<Player>, raw: &RawPacket, id: i32, body: &[u8]) {
    let v = CURRENT_MC_VERSION;
    let mut received = None;
    let mut marker = false;
    let delivery = emo::receive(
        &p.hunger_manager,
        java.id,
        p.gameprofile.name == "HudVisitor",
        || {
            // Set the left boundary before looking at this payload or reading
            // the player state. The same mark orders all competing writers.
            let custom = id == SCustomPayload::to_id(v);
            received = if custom { Some(emo::mark()?) } else { None };
            needed((id == raw.id && body == raw.payload.as_ref()).then_some(()))?;
            needed(
                (matches!(p.client.as_ref(),ClientPlatform::Java(active) if ptr::eq(active,java))
                    && java.gameprofile.id == p.gameprofile.id
                    && p.gameprofile.id == p.living_entity.entity.entity_uuid
                    && matches!(p.gameprofile.name.as_str(), "HudVisitor" | "HudResident")
                    && java.version.load() == v
                    && java.address.ip() == std::net::Ipv4Addr::LOCALHOST)
                    .then_some(()),
            )?;
            marker = custom
                && needed(SCustomPayload::read(&mut &body[..], &v).ok())?.channel == "emo:use";
            Some(if marker {
                Traffic::Marker
            } else if id == SUseItem::to_id(v) {
                Traffic::Use
            } else if id == SPlayerAction::to_id(v) {
                Traffic::Action
            } else {
                Traffic::Other
            })
        },
    );
    let Some(Delivery::Route(rx)) = delivery else {
        return;
    };
    observe(|s| {
        if marker {
            (s.pending.is_none() && ptr::eq(client(p)?, java)).then_some(())?;
            let bytes = body.strip_prefix(b"\x07emo:use")?;
            (bytes.len() == 48).then_some(())?;
            let nonce = hex::encode(&bytes[..16]);
            s.nonces.insert(nonce.clone()).then_some(())?;
            let route = Operation {
                player: Arc::downgrade(p),
                world: Arc::downgrade(&p.living_entity.entity.world.load()),
                nonce,
                digest: bytes[16..].try_into().ok()?,
                phase: Phase::Marked,
                apple: Apple::held(p)?,
                generation: 0,
                measured_food: None,
                measured_slot: None,
            };
            route.emit_at(
                &mut s.number,
                "marker",
                json!({"body":body,"rx":rx}),
                received?,
            )?;
            s.pending = Some(route);
            return Some(());
        }
        let route = s.pending.as_mut()?;
        route.actor(p)?;
        ptr::eq(client(p)?, java).then_some(())?;
        if route.phase == Phase::Marked {
            (id == SUseItem::to_id(v)
                && (10..=14).contains(&body.len())
                && body.first() == Some(&0)
                && <[u8; 32]>::from(Sha256::digest(body)) == route.digest)
                .then_some(())?;
            route.phase = Phase::Received(current().id());
            return route.emit(&mut s.number, "use", json!({"body":body,"rx":rx}));
        }
        (route.phase == Phase::Active).then_some(())?;
        if id == SPlayerAction::to_id(v) {
            // Java 26.3 encodes ReleaseItemInUse as action 6. Also require
            // the real decoded release callback and its clear before return.
            ((11..=15).contains(&body.len()) && body.first() == Some(&6)).then_some(())?;
            route.phase = Phase::Releasing(current().id(), body.to_vec(), rx);
            return Some(());
        }
        // During active use reject inventory, hand, interaction and any
        // unknown packet, even if followed by a return to the same stack.
        [
            SChunkBatch::to_id(v),
            SClientTickEnd::to_id(v),
            SConfirmTeleport::to_id(v),
            SKeepAlive::to_id(v),
            SPlayPong::to_id(v),
            SPlayerInput::to_id(v),
            SPlayerPosition::to_id(v),
            SPlayerPositionRotation::to_id(v),
            SPlayerRotation::to_id(v),
            SSetPlayerGround::to_id(v),
        ]
        .contains(&id)
        .then_some(())
    });
}

pub(crate) fn food(p: &Player, hand: Hand, item: &ItemStack) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        route.actor(p)?;
        route.apple.matches(item)?;
        (route.phase == Phase::Received(current().id()) && hand == Hand::Right).then_some(())?;
        route.phase = Phase::Food(current().id());
        Some(())
    });
}

pub(crate) fn setting(l: &LivingEntity, hand: Hand, item: &ItemStack) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let route = s.pending.as_mut()?;
        let p = route.player.upgrade()?;
        route.actor(&p)?;
        route.apple.matches(item)?;
        (route.phase == Phase::Food(current().id())
            && hand == Hand::Right
            && ptr::eq(l, &p.living_entity)
            && needed(l.item_in_use.try_lock().ok())?.is_none()
            && needed(l.active_hand.try_lock().ok())?.is_none())
        .then_some(())?;
        route.phase = Phase::Setting(current().id());
        Some(())
    });
}

pub(crate) fn active(l: &LivingEntity) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let route = s.pending.as_mut()?;
        let p = route.player.upgrade()?;
        (route.phase == Phase::Setting(current().id()) && ptr::eq(l, &p.living_entity))
            .then_some(())?;
        route.check_active(&p)?;
        s.generation = s.generation.checked_add(1)?;
        route.generation = s.generation;
        route.phase = Phase::Active;
        let key = {
            let actual = needed(l.item_in_use.try_lock().ok())?;
            let item = actual.as_ref()?;
            route.apple.matches(item)?;
            item.item.registry_key
        };
        route.item_event(&mut s.number, "active", key)
    });
}

pub(crate) fn started(p: &Player) {
    observe(|s| {
        let route = s.pending.as_ref()?;
        (route.phase == Phase::Active).then_some(())?;
        route.check_active(p)
    });
}

pub(crate) fn tick(l: &LivingEntity, p: Option<&Player>, item: &ItemStack) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let p = p?;
        let route = s.pending.as_ref()?;
        (route.phase == Phase::Active && ptr::eq(l, &p.living_entity)).then_some(())?;
        route.apple.matches(item)?;
        route.check_active(p)
    });
}

// Reached only after consume_food_and_effects returned in the active-item
// branch and the main-hand stack matched. This is before its inventory write.
pub(crate) fn complete(l: &LivingEntity, p: &Player, item: &ItemStack, held: &ItemStack) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Consumed(current().id()) && ptr::eq(l, &p.living_entity))
            .then_some(())?;
        route.check_active(p)?;
        route.apple.matches(held)?;
        route.apple.matches(item)?;
        route.phase = Phase::Matched(current().id());
        route.item_event(&mut s.number, "complete", item.item.registry_key)
    });
}

pub(crate) fn release(p: &Player, item: &ItemStack) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        let Phase::Releasing(thread, ref body, rx) = route.phase else {
            return None;
        };
        (thread == current().id()).then_some(())?;
        route.check_active(p)?;
        route.apple.matches(item)?;
        route.emit(&mut s.number, "release", json!({"body":body,"rx":rx}))?;
        route.phase = Phase::Closing(thread);
        Some(())
    });
}

pub(crate) fn clear(l: &LivingEntity, prev: Option<&ItemStack>) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let route = s.pending.take()?;
        let p = route.player.upgrade()?;
        route.actor(&p)?;
        route.apple.matches(prev?)?;
        (route.phase == Phase::Closing(current().id())
            && ptr::eq(l, &p.living_entity)
            && needed(l.item_in_use.try_lock().ok())?.is_none()
            && needed(l.active_hand.try_lock().ok())?.is_none())
        .then_some(())?;
        route.emit(&mut s.number, "clear", json!({}))?;
        match (route.measured_food, route.measured_slot) {
            (Some(food), Some(slot)) if p.gameprofile.name == "HudResident" => {
                let conn = client(&p)?.id;
                send(
                    &mut s.number,
                    "effect",
                    json!({"connection":conn,"generation":route.generation,
                    "nonce":route.nonce,"food":food,"slot":slot}),
                    None,
                )
            }
            (Some(_), Some(_)) if p.gameprofile.name == "HudVisitor" => Some(()),
            (None, None) => Some(()),
            _ => None,
        }?;
        emo::cleared(client(&p)?.id)
    });
}

pub(crate) fn released() {
    observe(|s| s.pending.is_none().then_some(()));
}

pub(crate) fn disconnect(p: &Player) {
    if matches!(p.client.as_ref(), ClientPlatform::Java(_)) {
        observe(|s| s.pending.is_none().then_some(()));
    }
}

pub(crate) fn finish() {
    // Bind this ELF to the new copy even with a warm dependency cache.
    std::hint::black_box(concat!("emo-effects:v1:", env!("CARGO_MANIFEST_DIR")));
    observe(|s| {
        s.pending.is_none().then_some(())?;
        let rows = emo::finish()?;
        let writes = rows.len();
        // Deferred audit. These rows cannot be used to mint an effect.
        for row in rows {
            send(
                &mut s.number,
                "write",
                json!({
                    "connection":row.connection,"site":row.site,
                    "begin":row.first.o,"finish":row.last.o,"from_ms":row.first.ms,"to_ms":row.last.ms,
                    "generation":row.generation,"values":&row.values[..row.len]
                }),
                None,
            )?;
        }
        send(&mut s.number, "end", json!({"writes":writes}), None)
    });
    // At lib.rs 590 shutdown has already joined the game tasks. No
    // diagnostics enter the observation, actor or effects channels.
    if let Some(code) = emo::fault_once() {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "emo-effects-fault-v1={code}");
    }
}

fn identity(p: &Player) -> Option<(u64, Value)> {
    let ClientPlatform::Java(java) = p.client.as_ref() else {
        return None;
    };
    (java.version.load() == CURRENT_MC_VERSION
        && java.address.ip() == std::net::Ipv4Addr::LOCALHOST
        && java.gameprofile.id == p.gameprofile.id
        && p.gameprofile.id == p.living_entity.entity.entity_uuid
        && matches!(p.gameprofile.name.as_str(), "HudResident" | "HudVisitor"))
    .then_some(())?;
    Some((
        java.id,
        json!({"connection":java.id,"peer":java.address.to_string(),
        "entity":p.living_entity.entity.entity_id,"uuid":p.gameprofile.id.to_string()}),
    ))
}

pub(crate) fn join(p: &Arc<Player>) {
    observe(|s| {
        let (conn, body) = identity(p)?;
        let inventory = &p.inventory;
        let equipment = &inventory.entity_equipment;
        Arc::ptr_eq(equipment, &p.living_entity.entity_equipment).then_some(())?;
        let equipment_key = {
            let lock = needed(equipment.try_lock().ok())?;
            emo::address(&*lock)
        };
        let keys = [
            emo::address(&p.hunger_manager),
            emo::address(inventory.as_ref()),
            equipment_key,
            emo::address(&p.living_entity),
        ];
        s.allocations.push((
            Arc::downgrade(p),
            Arc::downgrade(inventory),
            Arc::downgrade(equipment),
        ));
        send(
            &mut s.number,
            "join",
            body,
            Some(emo::join(
                conn,
                keys,
                clock,
                p.gameprofile.name == "HudVisitor",
            )?),
        )
    });
}

pub(crate) fn leave(p: &Player) {
    observe(|s| {
        let (conn, body) = identity(p)?;
        send(&mut s.number, "leave", body, Some(emo::leave(conn)?))
    });
}

pub(crate) fn consume(l: &LivingEntity, p: Option<&Player>, item: &ItemStack) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let p = p?;
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Active
            && ptr::eq(l, &p.living_entity)
            && l.item_use_time.load(Ordering::Relaxed) == 0)
            .then_some(())?;
        route.check_active(p)?;
        route.apple.matches(item)?;
        route.phase = Phase::Consuming(current().id());
        Some(())
    });
}

pub(crate) fn applying(l: &LivingEntity, p: Option<&Player>, item: &ItemStack) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let p = p?;
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Consuming(current().id()) && ptr::eq(l, &p.living_entity))
            .then_some(())?;
        route.check_active(p)?;
        route.apple.matches(item)?;
        route.phase = Phase::Applying(current().id());
        Some(())
    });
}

pub(crate) fn food_call(p: &Player, item: &ItemStack, food: u8, sat: f32) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Applying(current().id())).then_some(())?;
        route.check_active(p)?;
        route.apple.matches(item)?;
        let component = item.get_data_component::<FoodImpl>()?;
        (component.nutrition as u8 == food
            && component.saturation.to_bits() == sat.to_bits()
            && !component.can_always_eat
            && item.get_data_component::<UseRemainderImpl>().is_none())
        .then_some(())?;
        route.phase = Phase::Eating(current().id(), food, sat.to_bits());
        emo::arm(
            &p.hunger_manager,
            client(p)?.id,
            route.generation,
            "eat",
            [0; 4],
            [0; 4],
        )
    });
}

pub(crate) fn eat(h: &HungerManager, p: &Player, food: u8, sat: f32) -> Guard {
    let mut guard = Guard::nutrition(h, 110);
    if !ptr::eq(h, &p.hunger_manager) {
        invalidate();
    }
    sample(h, &mut guard, 0);
    guard.values[2] = i64::from(food);
    guard.values[3] = i64::from(sat.to_bits());
    guard
}

// These are additional observations, never a replacement for either
// original load/store. The verifier also checks the whole writer interval.
pub(crate) fn sample(h: &HungerManager, guard: &mut Guard, index: usize) {
    guard.values[index] = i64::from(h.level.load());
    guard.values[index + 1] = i64::from(h.saturation.load().to_bits());
}

pub(crate) fn food_return(p: &Player) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        let Phase::Eating(thread, food, bits) = route.phase else {
            return None;
        };
        (thread == current().id()).then_some(())?;
        route.check_active(p)?;
        let result = emo::take(client(p)?.id, route.generation, "eat")?;
        (result.values[2] == i64::from(food) && result.values[3] == i64::from(bits))
            .then_some(())?;
        route.measured_food = Some([result.values[0], result.values[12]]);
        route.phase = Phase::Ate(thread);
        Some(())
    });
}

pub(crate) fn consumed(l: &LivingEntity) {
    if l.entity.entity_type != &EntityType::PLAYER {
        return;
    }
    observe(|s| {
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Ate(current().id())
            && ptr::eq(l, &route.player.upgrade()?.living_entity))
        .then_some(())?;
        route.phase = Phase::Consumed(current().id());
        Some(())
    });
}

pub(crate) fn remainder(item: &ItemStack, stack: &ItemStack, creative: bool) {
    observe(|s| {
        // Non-player callers, e.g. foxes, have no paired main-hand call.
        let Some(route) = s.pending.as_mut() else {
            return Some(());
        };
        if route.phase != Phase::Matched(current().id()) {
            return Some(());
        }
        (!creative && item.get_data_component::<UseRemainderImpl>().is_none()).then_some(())?;
        route.apple.matches(item)?;
        route.apple.matches(stack)?;
        route.phase = Phase::Decrementing(current().id(), emo::stack(stack));
        Some(())
    });
}

pub(crate) fn remainder_result(stack: &ItemStack) {
    observe(|s| {
        let Some(route) = s.pending.as_mut() else {
            return Some(());
        };
        let Phase::Decrementing(thread, input) = route.phase else {
            return Some(());
        };
        if thread != current().id() {
            return Some(());
        }
        let p = route.player.upgrade()?;
        route.check_active(&p)?;
        let output = emo::stack(stack);
        (input[0] == output[0]
            && input[1] == output[1]
            && input[2] == output[2] + 1
            && input[3] == output[3])
            .then_some(())?;
        route.phase = Phase::Assigning(thread);
        emo::arm(
            p.inventory.as_ref(),
            client(&p)?.id,
            route.generation,
            "slot",
            input,
            output,
        )
    });
}

pub(crate) fn assigned(p: &Player) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        (route.phase == Phase::Assigning(current().id())).then_some(())?;
        route.actor(p)?;
        let row = emo::take(client(p)?.id, route.generation, "slot")?;
        let v = row.values;
        (v[0] == i64::from(route.apple.slot)
            && v[1] == v[0]
            && v[2..6] == v[14..18]
            && v[6..10] == v[10..14]
            && v[10..14] == v[18..22])
            .then_some(())?;
        route.measured_slot = Some([v[0] + 36, v[14], v[16], v[20], v[15], v[19]]);
        route.phase = Phase::Closing(current().id());
        Some(())
    });
}
