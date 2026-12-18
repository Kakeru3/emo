//! Unique fixed-size slots. No locking of game objects, I/O, allocation or
//! observers waiting for a writer inside a game lock. The ticker alone
//! drains complete prefixes after update_tick_times and at normal exit.
use crate::{entity::player::Player, net::ClientPlatform, server::Server, world::World};
use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::java::client::play::CUpdateTime;
use pumpkin_util::{GameMode, permission::PermissionLvl};
use pumpkin_world::emo_clock as files;
use serde_json::json;
use std::sync::{
    OnceLock,
    atomic::{
        AtomicBool, AtomicUsize,
        Ordering::{Relaxed, SeqCst},
    },
};

struct Event {
    ms: i64,
    kind: &'static str,
    len: usize,
    fields: [i64; 12],
}
const FD: i32 = 196;
static EVENTS: [OnceLock<Event>; 36864] = [const { OnceLock::new() }; 36864];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static SENT: AtomicUsize = AtomicUsize::new(0);
static PACKETS: AtomicUsize = AtomicUsize::new(0);
static FAULT: AtomicUsize = AtomicUsize::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);
pub fn fail(reason: usize) {
    let _ = FAULT.compare_exchange(0, reason, SeqCst, SeqCst);
}
fn now() -> i64 {
    let mut t = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: the struct is read only after successful initialization.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, t.as_mut_ptr()) } != 0 {
        fail(1);
        return 0;
    }
    let t = unsafe { t.assume_init() };
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}
pub fn emit(kind: &'static str, data: &[i64]) {
    let n = NEXT.fetch_add(1, SeqCst);
    if n >= EVENTS.len() || data.len() > 12 || CLOSED.load(SeqCst) {
        fail(2);
        return;
    }
    let mut ev = Event {
        ms: now(),
        kind,
        len: data.len(),
        fields: [0; 12],
    };
    ev.fields[..ev.len].copy_from_slice(data);
    // No other writer can use this slot. Readers only use get(), never wait().
    if EVENTS[n].set(ev).is_err() {
        fail(3);
    }
}
fn transmit(end: bool) {
    let mut first = SENT.load(SeqCst);
    let mut rows = Vec::new();
    while let Some(ev) = EVENTS.get(first).and_then(OnceLock::get) {
        rows.push((first + 1, ev.ms, ev.kind, &ev.fields[..ev.len]));
        first += 1;
    }
    if files::FAILED.load(SeqCst) {
        fail(4);
    }
    if end && (!CLOSED.load(SeqCst) || first != NEXT.load(SeqCst)) {
        fail(5);
    }
    let n = PACKETS.fetch_add(1, SeqCst) + 1;
    let data=json!({"n":n,"pid":std::process::id(),"ms":now(),"events":rows,"fault":FAULT.load(SeqCst),"through":first,"end":end}).to_string();
    // SAFETY: data is live across send. The private seqpacket is never
    // retried. A truncated or failed send invalidates the entire experiment.
    if n > 4096
        || data.len() > 4096
        || unsafe {
            libc::send(
                FD,
                data.as_ptr().cast(),
                data.len(),
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        } != data.len() as isize
    {
        fail(6);
    }
    SENT.store(first, SeqCst);
}
pub fn loaded(info: &pumpkin_world::world_info::LevelData) {
    emit("level", files::LEVEL.get().map_or(&[], |a| a.as_slice()));
    emit(
        "loaded",
        &[
            info.world_gen_settings.seed >> 32,
            info.world_gen_settings.seed as u32 as i64,
            info.spawn_x as i64,
            info.spawn_y as i64,
            info.spawn_z as i64,
            info.last_played,
        ],
    );
}
pub fn forced(n: usize, target: bool) {
    emit("forced", &[n as i64, target as i64]);
}
fn id(w: &World) -> i64 {
    w as *const World as i64
}
fn overworld(w: &World) -> bool {
    w.dimension.minecraft_name == Dimension::OVERWORLD.minecraft_name
}
pub fn world(w: &World) {
    if overworld(w) {
        emit("world", &[id(w)]);
    }
}
pub fn body(w: &World, loaded: bool) {
    emit("body", files::BODY.get().map_or(&[], |a| a.as_slice()));
    emit("selected", &[id(w), loaded as i64]);
}
pub fn read(p: &Player) {
    let q = p.position();
    emit(
        "read_nbt",
        &[
            (q.x * 2.) as i64,
            (q.y * 2.) as i64,
            (q.z * 2.) as i64,
            (q.x == 8.5 && q.y == 200. && q.z == 8.5) as i64,
        ],
    );
}
pub fn spawn(p: &Player, x: f64, y: f64, z: f64) {
    emit(
        "spawn",
        &[
            p.has_played_before.load(Relaxed) as i64,
            (x == 8.5 && y == 200. && z == 8.5) as i64,
        ],
    );
}
fn peer(p: &Player) -> [i64; 4] {
    let ClientPlatform::Java(java) = p.client.as_ref() else {
        fail(7);
        return [0; 4];
    };
    if java.version.load() != CURRENT_MC_VERSION
        || java.address.ip() != std::net::Ipv4Addr::LOCALHOST
        || p.gameprofile.name != "HudResident"
        || java.gameprofile.id != p.gameprofile.id
        || p.gameprofile.id != p.living_entity.entity.entity_uuid
    {
        fail(8);
    }
    [
        java.id as i64,
        java.address.port() as i64,
        p.living_entity.entity.entity_id as i64,
        p as *const Player as i64,
    ]
}
pub fn player(p: &Player, kind: &'static str) {
    let [c, port, entity, addr] = peer(p);
    let u = p.gameprofile.id.as_u128();
    emit(
        kind,
        &[
            c,
            port,
            entity,
            addr,
            (u >> 96) as i64,
            (u >> 64) as u32 as i64,
            (u >> 32) as u32 as i64,
            u as u32 as i64,
            (p.permission_lvl.load() == PermissionLvl::Zero) as i64,
            (p.gamemode.load() == GameMode::Survival) as i64,
        ],
    );
}
pub fn send(p: &Player, packet: &CUpdateTime, personal: bool) {
    let [c, port, entity, addr] = peer(p);
    let (key, day, part, rate) = packet.clock_updates.first().copied().unwrap_or_default();
    emit(
        if personal { "personal" } else { "send" },
        &[
            c,
            port,
            entity,
            addr,
            packet.game_time,
            packet.clock_updates.len() as i64,
            key as i64,
            day,
            part.to_bits() as i64,
            rate.to_bits() as i64,
        ],
    );
}
fn count(server: &Server) -> i64 {
    server.tick_count.load(Relaxed) as i64
}
pub fn period(w: &World, s: &Server, v: i64) {
    emit("period", &[id(w), count(s), v]);
}
pub fn age(w: &World, a: i64, z: i64) {
    if overworld(w) {
        emit("age", &[id(w), a, z]);
    }
}
pub fn open(s: &Server) {
    std::hint::black_box(concat!("emo-clock:v1:", env!("CARGO_MANIFEST_DIR")));
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: initialized length and destination with room for ucred.
    unsafe {
        if libc::getsockopt(
            FD,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        ) != 0
            || len as usize != size_of::<libc::ucred>()
        {
            fail(9);
        } else {
            let cred = cred.assume_init();
            if cred.pid != libc::getppid() || cred.uid != libc::geteuid() {
                fail(9);
            }
        }
    }
    emit(
        "open",
        &[
            count(s),
            s.basic_config.tps.to_bits() as i64,
            s.tick_rate_manager.nanoseconds_per_tick(),
        ],
    );
    transmit(false);
}
pub fn begin(s: &Server, t: i32, sprint: bool, width: i64) {
    let m = &s.tick_rate_manager;
    emit(
        "start",
        &[
            t as i64,
            width,
            m.tickrate().to_bits() as i64,
            sprint as i64,
            m.is_frozen() as i64,
            m.is_stepping_forward() as i64,
            m.runs_normally() as i64,
        ],
    );
}
pub fn done(s: &Server, t: i32) {
    emit("done", &[t as i64, count(s)]);
    if t % 3 == 0 {
        transmit(false);
    }
}
pub fn stop(s: &Server, branch: i64) {
    emit(
        "stop",
        &[count(s), branch, s.stop_token.is_cancelled() as i64],
    );
}
pub fn close(s: &Server) {
    emit("closed", &[count(s)]);
    transmit(false);
    CLOSED.store(true, SeqCst);
}
pub fn accept(id: u64, peer: std::net::SocketAddr) {
    if peer.ip() != std::net::Ipv4Addr::LOCALHOST || id > 1 {
        fail(17);
    }
    emit("accept", &[id as i64, peer.port() as i64]);
}
pub fn seal(accepted: u64) {
    if accepted != 2 {
        fail(18);
    }
    if CLOSED.load(SeqCst) {
        transmit(true);
    } else {
        // Never join, delay shutdown, or manufacture a missing ticker end.
        fail(16);
    }
    if FAULT.load(SeqCst) != 0 {
        eprintln!("emo-clock-fault={}", FAULT.load(SeqCst));
    }
}
