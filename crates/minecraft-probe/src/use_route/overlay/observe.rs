//! Compiled only into the private copy. A failed observation poisons the
//! stream permanently. Every entry point returns (), including on failure.
use crate::entity::{living::LivingEntity, player::Player};
use crate::net::{ClientPlatform, java::JavaClient};
use crate::world::World;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::{
    entity::EntityType, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION,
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
use std::collections::{HashMap, HashSet};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::thread::{ThreadId, current};

const FD: i32 = 196;
static INVALID: AtomicBool = AtomicBool::new(false);
static STREAM: LazyLock<Mutex<Stream>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Stream {
    number: u64,
    rx: HashMap<u64, u64>,
    nonces: HashSet<String>,
    generation: u64,
    pending: Option<Operation>,
}

struct Operation {
    player: Weak<Player>,
    world: Weak<World>,
    nonce: String,
    digest: [u8; 32],
    phase: Phase,
    apple: Apple,
    generation: u64,
}

#[derive(PartialEq)]
enum Phase {
    Marked,
    Received(ThreadId),
    Food(ThreadId),
    Setting(ThreadId),
    Active,
    Releasing(ThreadId, Vec<u8>),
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
        let main = inv.main_inventory.try_read().ok()?;
        let stack = main.get(usize::from(slot))?;
        let apple = Self {
            uid: stack.uid.get(),
            count: stack.item_count,
            slot,
        };
        apple.matches(stack)?;
        let equipment = inv.entity_equipment.try_lock().ok()?;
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
    (players.len() == 1
        && ptr::eq(players.first()?.as_ref(), p)
        && ptr::eq(java.player.load().as_ref().as_ref()?.as_ref(), p)
        && java.version.load() == CURRENT_MC_VERSION
        && java.address.ip() == std::net::Ipv4Addr::LOCALHOST
        && java.gameprofile.id == p.gameprofile.id
        && p.gameprofile.id == l.entity.entity_uuid
        && p.gameprofile.name == "HudResident"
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
        let active = l.item_in_use.try_lock().ok()?;
        self.apple.matches(active.as_ref()?)?;
        (*l.active_hand.try_lock().ok()? == Some(Hand::Right)).then_some(())
    }

    fn emit(&self, n: &mut u64, kind: &str, mut data: Value) -> Option<()> {
        let p = self.player.upgrade()?;
        let java = client(&p)?;
        let world = self.world.upgrade()?;
        let tick = world.level_time.try_lock().ok()?.world_age;
        data["tick"] = json!(u64::try_from(tick).ok()?);
        data["connection"] = json!(java.id);
        data["peer"] = json!(java.address.to_string());
        data["entity"] = json!(p.living_entity.entity.entity_id);
        data["uuid"] = json!(p.gameprofile.id.to_string());
        data["nonce"] = json!(self.nonce);
        if self.generation > 0 {
            data["generation"] = json!(self.generation);
        }
        send(n, kind, data)
    }

    fn item_event(&self, n: &mut u64, kind: &str, item: &ItemStack) -> Option<()> {
        self.apple.matches(item)?;
        self.emit(
            n,
            kind,
            json!({"hand":"main","item":format!("minecraft:{}",item.item.registry_key),
            "count":item.item_count,"default":item.patch.is_empty()}),
        )
    }
}

pub(crate) fn invalidate() {
    INVALID.store(true, Ordering::SeqCst);
}

fn observe(f: impl FnOnce(&mut Stream) -> Option<()>) {
    if INVALID.load(Ordering::SeqCst) {
        return;
    }
    // Neither wait for a verifier nor take a blocking game lock. Any
    // contention or missing evidence also suppresses the final seal.
    let Ok(mut stream) = STREAM.try_lock() else {
        invalidate();
        return;
    };
    if f(&mut stream).is_none() {
        invalidate();
    }
}

fn send(n: &mut u64, kind: &str, mut data: Value) -> Option<()> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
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
            && cred.uid == libc::geteuid()
            && libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) == 0)
            .then_some(())?;
    }
    *n = n.checked_add(1)?;
    data["kind"] = json!(kind);
    data["ms"] = json!(now.tv_sec * 1000 + now.tv_nsec / 1_000_000);
    data["n"] = json!(*n);
    data["pid"] = json!(std::process::id());
    data["v"] = json!(1);
    let bytes = serde_json::to_vec(&data).ok()?;
    (bytes.len() <= 4096 && !INVALID.load(Ordering::SeqCst)).then_some(())?;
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
    observe(|s| {
        (id == raw.id && body == raw.payload.as_ref()).then_some(())?;
        let count = s.rx.entry(java.id).or_default();
        *count = count.checked_add(1)?;
        let rx = *count;
        let v = CURRENT_MC_VERSION;
        if id == SCustomPayload::to_id(v)
            && SCustomPayload::read(&mut &body[..], &v).ok()?.channel == "emo:use"
        {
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
            };
            route.emit(&mut s.number, "marker", json!({"body":body,"rx":rx}))?;
            s.pending = Some(route);
            return Some(());
        }
        let Some(route) = s.pending.as_mut() else {
            return (id != SUseItem::to_id(v) && id != SPlayerAction::to_id(v)).then_some(());
        };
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
            route.phase = Phase::Releasing(current().id(), body.to_vec());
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
            && l.item_in_use.try_lock().ok()?.is_none()
            && l.active_hand.try_lock().ok()?.is_none())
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
        let actual = l.item_in_use.try_lock().ok()?;
        route.item_event(&mut s.number, "active", actual.as_ref()?)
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
        (route.phase == Phase::Active && ptr::eq(l, &p.living_entity)).then_some(())?;
        route.check_active(p)?;
        route.apple.matches(held)?;
        route.phase = Phase::Closing(current().id());
        route.item_event(&mut s.number, "complete", item)
    });
}

pub(crate) fn release(p: &Player, item: &ItemStack) {
    observe(|s| {
        let route = s.pending.as_mut()?;
        let Phase::Releasing(thread, ref body) = route.phase else {
            return None;
        };
        (thread == current().id()).then_some(())?;
        route.check_active(p)?;
        route.apple.matches(item)?;
        let rx = s.rx.get(&client(p)?.id)?;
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
            && l.item_in_use.try_lock().ok()?.is_none()
            && l.active_hand.try_lock().ok()?.is_none())
        .then_some(())?;
        route.emit(&mut s.number, "clear", json!({}))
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
    std::hint::black_box(concat!("emo-route:v1:", env!("CARGO_MANIFEST_DIR")));
    observe(|s| {
        s.pending.is_none().then_some(())?;
        send(&mut s.number, "end", json!({}))
    });
}
