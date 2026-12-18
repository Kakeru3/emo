//! Inherited one-shot local launch permission. No other input from the runner.
use super::*;
use azalea::{
    connection::RawConnection,
    core::{entity_id::MinecraftEntityId, game_type::GameMode},
    ecs::{
        entity::Entity,
        prelude::{Messages, On},
        world::World,
    },
    entity::{EntityUuid, PlayerAbilities, inventory::Inventory, metadata::Health},
    local_player::PermissionLevel,
    packet::game::SendGamePacketEvent,
    player::GameProfileComponent,
    protocol::packets::game::ServerboundGamePacket as S,
    world::WorldName,
};
use emo_minecraft_probe::hud::ACTOR;
use std::{
    io::Write,
    os::{fd::FromRawFd, unix::net::UnixDatagram},
};
#[path = "own.rs"]
mod own;
use own::*;
mod recording;
pub(crate) use recording::Recording;

pub(crate) fn authorize(port: u16, account: &str) -> Result<()> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: only query the inherited socket and take ownership of its duplicate.
    let opt = unsafe {
        libc::getsockopt(
            197,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut cred).cast(),
            &mut len,
        )
    };
    ensure!(
        account == ACTOR
            && opt == 0
            && len as usize == size_of::<libc::ucred>()
            && cred.pid == unsafe { libc::getppid() }
            && cred.uid == unsafe { libc::geteuid() }
            && std::fs::read_link(format!("/proc/{}/exe", cred.pid))?
                == std::env::current_exe()?.with_file_name("world-clock"),
        "clock launch credentials"
    );
    let fd = unsafe { libc::fcntl(197, libc::F_DUPFD_CLOEXEC, 3) };
    ensure!(fd >= 0, "launch fd");
    let gate = unsafe { UnixDatagram::from_raw_fd(fd) };
    gate.set_read_timeout(Some(Duration::from_secs(18)))?;
    let mut token = [0; 3];
    ensure!(
        gate.recv(&mut token)? == 2 && token[..2] == port.to_be_bytes(),
        "unregistered launch"
    );
    Ok(())
}

#[derive(Resource)]
pub(super) struct Trace {
    records: Vec<Rx>,
    batch: u64,
    index: u64,
    guard: Guard,
    recording: Recording,
    sent: u64,
}
pub(super) fn install(app: &mut App, recording: Recording) {
    app.insert_resource(Trace::new(recording))
        .add_observer(sent);
}
fn sent(e: On<SendGamePacketEvent>, mut t: ResMut<Trace>) {
    t.sent += 1;
    let allowed = match &e.packet {
        S::AcceptTeleportation(_)
        | S::ChunkBatchReceived(_)
        | S::ClientTickEnd(_)
        | S::ClientInformation(_)
        | S::KeepAlive(_)
        | S::Pong(_)
        | S::PlayerLoaded(_)
        | S::MovePlayerPos(_)
        | S::MovePlayerPosRot(_)
        | S::MovePlayerRot(_)
        | S::MovePlayerStatusOnly(_)
        | S::ChatAck(_) => true,
        S::PlayerInput(p) => *p == Default::default(),
        S::SetCarriedItem(p) => p.slot == 0,
        _ => false,
    };
    if !allowed || t.sent > 4096 {
        t.recording
            .fail("disallowed or excessive outbound packet", None);
    }
}

fn classify(packet: &P, actor: Option<i32>) -> Packet {
    match packet {
        P::Login(p) => Packet::Login {
            entity: p.entity_id.0,
            dimension: p.common.dimension.to_string(),
            survival: p.common.game_type == GameMode::Survival && !p.hardcore,
        },
        // WorldClock is data-driven. Capture the key resolved by this
        // connection's decoder, never re-encode it with a default registry.
        P::SetTime(p) => Packet::Time {
            game_time: p.game_time,
            updates: p
                .clock_updates
                .iter()
                .map(|(key, u)| {
                    (
                        key.into_ident().to_string(),
                        u.total_ticks,
                        u.partial_tick,
                        u.rate,
                    )
                })
                .collect(),
        },
        P::PlayerPosition(p) if !p.relative.x && !p.relative.y && !p.relative.z => {
            let q = p.change.pos;
            Packet::Position([q.x, q.y, q.z])
        }
        P::SetDefaultSpawnPosition(p) => {
            let q = p.global_pos.pos;
            Packet::Spawn(p.global_pos.dimension.to_string(), [q.x, q.y, q.z])
        }
        P::SetHealth(p) => Packet::Health {
            hp: p.health,
            metadata: false,
        },
        P::SetEntityData(p) if Some(p.id.0) == actor => {
            let mut values = p.packed_items.0.iter().filter(|i| i.index == 9);
            let Some(i) = values.next() else {
                return Packet::Other;
            };
            if let azalea::entity::EntityDataValue::Float(hp) = i.value
                && values.next().is_none()
            {
                Packet::Health { hp, metadata: true }
            } else {
                Packet::Invalid
            }
        }
        P::ContainerSetContent(p) if p.container_id == 0 => Packet::Content {
            empty: p
                .items
                .iter()
                .map(|s| matches!(s, ItemStack::Empty))
                .collect(),
            carried_empty: matches!(p.carried_item, ItemStack::Empty),
        },
        P::ContainerSetSlot(p) if p.container_id == 0 => Packet::Slot {
            index: p.slot,
            empty: matches!(p.item_stack, ItemStack::Empty),
        },
        P::EntityEvent(p) if Some(p.entity_id.0) == actor && (24..=28).contains(&p.event_id) => {
            Packet::Permission(p.event_id - 24)
        }
        P::PlayerAbilities(p) => Packet::Abilities([
            p.flags.invulnerable,
            p.flags.flying,
            p.flags.can_fly,
            p.flags.instant_break,
        ]),
        P::PlayerPosition(_)
        | P::ContainerSetSlot(_)
        | P::ContainerSetContent(_)
        | P::SetPlayerInventory(_)
        | P::SetCursorItem(_)
        | P::OpenScreen(_)
        | P::Respawn(_)
        | P::Disconnect(_)
        | P::PlayerCombatKill(_) => Packet::Invalid,
        P::UpdateMobEffect(p) if Some(p.entity_id.0) == actor => Packet::Invalid,
        _ => Packet::Other,
    }
}
impl Trace {
    fn new(recording: Recording) -> Self {
        Self {
            records: vec![],
            batch: 0,
            index: 0,
            guard: Guard::default(),
            recording,
            sent: 0,
        }
    }
    pub(super) fn begin(&mut self) {
        self.batch += 1;
        self.index = 0;
    }
    pub(super) fn record(&mut self, event: &ReceiveGamePacketEvent, seq: u64, actor: Option<i32>) {
        let Ok(at) = Stamp::now() else {
            self.recording.fail("receipt clock unavailable", None);
            return;
        };
        self.index += 1;
        let packet = classify(&event.packet, actor);
        self.receive(Rx {
            seq,
            batch: self.batch,
            index: self.index,
            ecs: event.entity.to_bits().to_string(),
            at,
            packet,
        });
    }
    fn receive(&mut self, row: Rx) {
        if let Err(e) = self.recording.note(&row) {
            self.recording
                .fail(&format!("receipt journal: {e:#}"), None);
            return;
        }
        // Outstanding queue entries after a rejection are journalled only.
        if self.recording.ok().is_err() {
            return;
        }
        if let Err(e) = self.guard.receive(&row) {
            self.recording
                .fail(&format!("receipt {}: {e:#}", row.seq), None);
            return;
        }
        self.recording.valid(row.seq);
        self.records.push(row);
    }
    fn page(&self, spawned: Stamp, from: usize, cut: Option<Cut>) -> Result<Page> {
        self.recording.ok()?;
        if let Some(c) = &cut {
            let index = if from == 0 { 1 } else { 2 };
            if let Err(e) = self.guard.cut(c, spawned, index, from as u64) {
                self.recording.fail(&format!("cut {index}: {e:#}"), Some(c));
                return Err(e);
            }
        }
        Ok(Page {
            pid: std::process::id(),
            spawned,
            cut,
            records: self.records[from..].to_vec(),
            sent: self.sent,
            invalid: false,
            archived: Stamp::now()?,
        })
    }
}
fn sample(w: &World, id: Entity, spawned: Stamp, from: usize, index: u64) -> Result<Option<Page>> {
    let begin = Stamp::now()?;
    let t = w.resource::<Trace>();
    let r = w.resource::<Receiver>();
    t.recording.ok()?;
    let Some(last) = t
        .records
        .iter()
        .rev()
        .find(|r| matches!(r.packet, Packet::Time { .. }))
    else {
        return Ok(None);
    };
    let Packet::Time {
        game_time, updates, ..
    } = &last.packet
    else {
        unreachable!()
    };
    if !updates.is_empty() || last.seq <= from as u64 || last.at.ms < spawned.ms + 1250 {
        return Ok(None);
    }
    let a = w.entity(id);
    if r.absolute_health.is_none()
        || r.absolute_pos.is_none()
        || r.hud_stacks.is_none()
        || !a.get::<Physics>().is_some_and(Physics::on_ground)
    {
        return Ok(None);
    }
    let queued = w.resource::<Messages<ReceiveGamePacketEvent>>();
    let processed = (queued.oldest_message_count() + queued.len()) as u64;
    ensure!(
        a.contains::<azalea::InGameState>()
            && a.get::<RawConnection>()
                .is_some_and(RawConnection::is_alive)
            && processed == r.seq
            && processed == t.records.len() as u64
            && r.game_time == Some(*game_time),
        "incomplete connection cut"
    );
    let profile = a
        .get::<GameProfileComponent>()
        .ok_or_else(|| eyre!("profile"))?;
    let q = a.get::<Position>().ok_or_else(|| eyre!("position"))?;
    let powers = a
        .get::<PlayerAbilities>()
        .ok_or_else(|| eyre!("abilities"))?;
    let inv = a.get::<Inventory>().ok_or_else(|| eyre!("inventory"))?;
    let slots = r
        .hud_stacks
        .as_ref()
        .ok_or_else(|| eyre!("slot sources"))?
        .iter()
        .map(|s| {
            (
                s.packet,
                s.kind.is_none() && s.count == 0 && s.vanilla_patch,
            )
        })
        .collect();
    let ecs_empty = (0..46)
        .map(|i| matches!(inv.inventory_menu.slot(i), Some(ItemStack::Empty)))
        .collect();
    let cut = Cut {
        index,
        begin,
        watermark: r.seq,
        processed,
        batch: t.batch,
        login: r.hud_login.ok_or_else(|| eyre!("login"))?,
        game_time: *game_time,
        time: last.seq,
        position_seq: r.absolute_pos.ok_or_else(|| eyre!("position packet"))?.0,
        hp: r
            .absolute_health
            .map(|(seq, h, _)| (seq, h))
            .ok_or_else(|| eyre!("hp packet"))?,
        ecs_hp: a.get::<Health>().ok_or_else(|| eyre!("ecs hp"))?.0,
        permission: a
            .get::<PermissionLevel>()
            .ok_or_else(|| eyre!("permission"))?
            .0,
        abilities: [
            powers.invulnerable,
            powers.flying,
            powers.can_fly,
            powers.instant_break,
        ],
        profile: profile.name.clone(),
        uuid: profile.uuid.to_string(),
        entity_uuid: a
            .get::<EntityUuid>()
            .ok_or_else(|| eyre!("uuid"))?
            .to_string(),
        ecs: id.to_bits().to_string(),
        entity: a
            .get::<MinecraftEntityId>()
            .ok_or_else(|| eyre!("entity"))?
            .0,
        survival: a.get::<GameMode>() == Some(&GameMode::Survival),
        world: a
            .get::<WorldName>()
            .ok_or_else(|| eyre!("world"))?
            .to_string(),
        position: [q.x, q.y, q.z],
        on_ground: a.get::<Physics>().is_some_and(Physics::on_ground),
        menu: inv.id == 0
            && inv.container_menu.is_none()
            && matches!(inv.carried, ItemStack::Empty),
        slots,
        ecs_empty,
        end: Stamp::now()?,
    };
    Ok(Some(t.page(spawned, from, Some(cut))?))
}
fn publish(page: &Page) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", serde_json::to_string(page)?)?;
    out.flush()?;
    Ok(())
}
async fn capture(
    bot: &Client,
    rx: &mut mpsc::UnboundedReceiver<(Client, Event)>,
    recording: &Recording,
) -> Result<()> {
    let spawned = {
        let _ecs = bot.ecs.read();
        Stamp::now()?
    };
    recording.spawn(spawned);
    let from = recording.samples(async |index, from| {
        loop {
            let next = sample(&bot.ecs.write(), bot.entity, spawned, from, index)?;
            if let Some(page) = next {
                return Ok(page);
            }
            tokio::select! { biased; _=rx.recv()=>return Err(eyre!("unexpected session interruption")), _=sleep(Duration::from_millis(10))=>{} }
        }
    }, publish).await?;
    bot.disconnect();
    ensure!(
        matches!(
            timeout(Duration::from_secs(3), rx.recv())
                .await
                .map_err(|_| eyre!("disconnect deadline"))?,
            Some((_, Event::Disconnect(None)))
        ),
        "missing normal disconnect"
    );
    let w = bot.ecs.read();
    let t = w.resource::<Trace>();
    let queue = w.resource::<Messages<ReceiveGamePacketEvent>>();
    ensure!(
        queue.oldest_message_count() + queue.len() == t.records.len(),
        "disconnect receive tail"
    );
    recording.publish(&t.page(spawned, from, None)?, publish)
}
pub(crate) async fn run(port: u16, account: &str) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let recording = Recording::new(std::path::Path::new("."))?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let client = crate::ordinary_client(true)
        .add_plugins(Capture {
            record_clock: Some(recording.clone()),
            record_use_route: false,
            record_use_effects: false,
            record_motion: false,
            record_home: false,
        })
        .set_handler(handle)
        .set_state(Handle(Some(tx)))
        .reconnect_after(None)
        .start_with_opts(
            Account::offline(account),
            addr.to_string(),
            JoinOpts::default().custom_socket_addr(addr),
        );
    tokio::pin!(client);
    let controller = async {
        let bot = loop {
            match rx.recv().await {
                Some((bot, Event::Spawn)) => break bot,
                Some((_, Event::Login)) => {}
                _ => return Err(eyre!("clock spawn interrupted")),
            }
        };
        eprintln!("gateway spawned");
        let result = capture(&bot, &mut rx, &recording).await;
        if let Err(e) = &result {
            recording.fail(&format!("{e:#}"), None);
        }
        bot.exit();
        result
    };
    recording
        .drive(Duration::from_secs(18), controller, async {
            let e = client.await;
            Err(eyre!("early client exit {e:?}"))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::{
        protocol::packets::game::c_set_time::{ClientboundSetTime, ClockState},
        registry::data::WorldClock,
    };

    #[test]
    fn personal_clock_keeps_decoded_registry_key_and_independent_day() {
        let time = P::SetTime(ClientboundSetTime {
            game_time: 19,
            clock_updates: [(
                WorldClock::Overworld,
                ClockState {
                    total_ticks: 145,
                    partial_tick: 0.,
                    rate: 1.,
                },
            )]
            .into_iter()
            .collect(),
        });
        let Packet::Time { game_time, updates } = classify(&time, Some(3)) else {
            panic!("decoded time");
        };
        assert_eq!(game_time, 19);
        assert_eq!(updates, [("minecraft:overworld".into(), 145, 0., 1.)]);
    }
}

#[cfg(test)]
#[path = "recording_tests.rs"]
mod recording_tests;
