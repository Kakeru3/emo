//! 両方の取得方法で同じ ECS メッセージ、排他区間、送出観測器を使う。
use super::*;
use azalea::{
    JoinOpts,
    app::{App, Plugin, PluginGroup, Update},
    connection::RawConnection,
    core::{entity_id::MinecraftEntityId, game_type::GameMode},
    ecs::{
        entity::Entity,
        prelude::{MessageReader, Messages, On, ResMut, Resource},
        world::World,
    },
    entity::{
        EntityUuid, LookDirection, Physics, PlayerAbilities, Position, inventory::Inventory,
        metadata::Health,
    },
    local_player::PermissionLevel,
    packet::game::{ReceiveGamePacketEvent, SendGamePacketEvent},
    player::GameProfileComponent,
    prelude::*,
    world::WorldName,
};
use events::*;
use memory::{Closed, Permission};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};
#[path = "connection.rs"]
mod connection;
use connection::Monitor;

#[derive(Resource, Default)]
struct Trace {
    state: State,
    rx: Vec<Rx>,
    tx: Vec<Tx>,
    maintenance: Vec<Tx>,
    prepared: bool,
    monitor: Option<Monitor>,
    failure: Option<String>,
    authorized: Option<(Life, Identity, Port)>,
    emission: Option<Emission>,
    actor: bool,
}
// Azalea の最終 schedule が World を空にした時点で、Seal 後の受信・
// 送出・異常も含めて確定する。終了要求だけではこの記録は得られない。
impl Drop for Trace {
    fn drop(&mut self) {
        if let Some(m) = self.monitor.take() {
            m.collect(self);
        }
    }
}
impl Trace {
    fn healthy(&self) -> Result<()> {
        if let Some(m) = &self.monitor {
            m.healthy()?;
        }
        if let Some(e) = &self.failure {
            bail!("ECS rejected {e}")
        }
        Ok(())
    }
    fn ingest(&mut self, p: &Incoming, seq: u64, ecs: u64) -> Result<()> {
        self.healthy()?;
        ensure!(self.rx.len() < 8192, "rx count");
        let row = Rx {
            seq,
            ecs,
            at: now()?,
            packet: Packet::from(p)?,
        };
        journal::append("rx", &row)?;
        let collected = self.state.apply(&row, p, self.actor)?;
        if collected && self.actor {
            let (l, g, port) = self
                .authorized
                .as_ref()
                .ok_or_else(|| eyre!("take before grant"))?;
            let [tx] = self.tx.as_slice() else {
                bail!("take without one Q")
            };
            ensure!(
                self.emission.is_none()
                    && tx.packet == q_packet()?
                    && self.state.spawn > tx.high
                    && tx.ecs == ecs,
                "take not after Q"
            );
            // 最初の対応する take を処理している間に送信を完了する。
            let reply = Response::new(l, g, tx.at, row.at, now()?);
            reply.check(l, g, now()?)?;
            let result = port.send(&reply)?;
            ensure!(
                result.begin < until(row.at, 250 * MS)? && result.end < until(tx.at, 12 * SECONDS)?,
                "late emission"
            );
            self.emission = Some(Emission {
                trigger: row.clone(),
                result,
            });
        }
        self.rx.push(row);
        Ok(())
    }
    fn transmitted(&mut self, event: &SendGamePacketEvent) -> Result<()> {
        self.healthy()?;
        let row = Tx {
            at: now()?,
            high: self.state.seq,
            ecs: event.sent_by.to_bits(),
            packet: Packet::from(&event.packet)?,
        };
        if maintenance(&event.packet, !self.prepared) {
            journal::append("maintenance", &row)?;
            ensure!(self.maintenance.len() < 8192, "maintenance count");
            self.maintenance.push(row);
        } else {
            journal::append("action", &row)?;
            ensure!(self.tx.len() < 16, "send count");
            self.tx.push(row);
            ensure!(!self.state.sealed, "operation after seal");
        }
        Ok(())
    }
}
fn receive(mut inputs: MessageReader<ReceiveGamePacketEvent>, mut trace: ResMut<Trace>) {
    for (event, id) in inputs.read_with_id() {
        if trace.failure.is_none()
            && let Err(e) = trace.ingest(
                event.packet.as_ref(),
                id.id as u64 + 1,
                event.entity.to_bits(),
            )
        {
            trace.failure = Some(format!("{e:#}"));
        }
    }
}
fn sent(event: On<SendGamePacketEvent>, mut trace: ResMut<Trace>) {
    if trace.failure.is_none()
        && let Err(e) = trace.transmitted(&event)
    {
        trace.failure = Some(format!("{e:#}"));
    }
}
struct Capture(bool, Option<Monitor>);
impl Plugin for Capture {
    fn build(&self, app: &mut App) {
        app.init_resource::<Trace>();
        let mut t = app.world_mut().resource_mut::<Trace>();
        t.actor = self.0;
        t.monitor = self.1.clone();
        app.add_observer(sent).add_systems(Update, receive);
    }
}

fn physical_body(w: &World, id: Entity, peer: i32, actor: bool) -> Result<Body> {
    let e = w.get_entity(id)?;
    macro_rules! required {
        ($t:ty) => {
            e.get::<$t>()
                .ok_or_else(|| eyre!("missing {}", stringify!($t)))?
        };
    }
    let profile = required!(GameProfileComponent);
    let powers = required!(PlayerAbilities);
    let inv = required!(Inventory);
    let pos = required!(Position);
    let look = required!(LookDirection);
    let uuid = required!(EntityUuid).to_string();
    ensure!(
        uuid == profile.uuid.to_string() && inv.id == 0 && inv.container_menu.is_none(),
        "profile or menu"
    );
    let mut held = vec![];
    for i in 0..46 {
        let s = inv
            .inventory_menu
            .slot(i)
            .ok_or_else(|| eyre!("missing ECS slot"))?;
        ensure!(s == &stack(s.count()), "ECS item patch");
        held.push(s.count());
    }
    // 別のプレイヤーの公開された位置だけを照合し、私有在庫には触れない。
    let observed = w
        .iter_entities()
        .find(|p| p.get::<MinecraftEntityId>().is_some_and(|i| i.0 == peer))
        .ok_or_else(|| eyre!("missing visible participant"))?;
    let p = observed
        .get::<Position>()
        .ok_or_else(|| eyre!("participant position"))?;
    ensure!(
        [p.x, p.y, p.z] == seat(!actor)
            && observed.get::<WorldName>() == Some(required!(WorldName))
            && observed
                .get::<EntityUuid>()
                .is_some_and(|u| u.to_string() == events::uuid(if actor { OTHER } else { ACTOR })),
        "visible participant identity or seat"
    );
    Ok(Body {
        name: profile.name.clone(),
        uuid,
        entity: required!(MinecraftEntityId).0,
        ecs: id.to_bits(),
        world: required!(WorldName).to_string(),
        permission: required!(PermissionLevel).0,
        powers: [
            powers.invulnerable,
            powers.flying,
            powers.can_fly,
            powers.instant_break,
        ],
        selected: inv.selected_hotbar_slot,
        survival: *required!(GameMode) == GameMode::Survival,
        ground: required!(Physics).on_ground(),
        alive: !e.contains::<azalea::entity::Dead>(),
        health_bits: required!(Health).0.to_bits(),
        connected: e.contains::<azalea::InGameState>() && required!(RawConnection).is_alive(),
        cursor_empty: inv.carried.is_empty(),
        coordinates: [pos.x, pos.y, pos.z].map(f64::to_bits),
        angles: [look.y_rot(), look.x_rot()].map(f32::to_bits),
        held,
    })
}
fn sample(w: &World, id: Entity, a: &Admit) -> Result<Observation> {
    let log = w.resource::<Trace>();
    log.healthy()?;
    let s = &log.state;
    let queue = w.resource::<Messages<ReceiveGamePacketEvent>>();
    ensure!(
        queue.oldest_message_count() + queue.len() == s.seq as usize,
        "unprocessed reception"
    );
    let actor = a.me.role == Role::Gateway;
    let body = match a.life.mode {
        Mode::Physical => {
            physical_body(w, id, s.peer.ok_or_else(|| eyre!("peer not seen"))?, actor)?
        }
        Mode::Synthetic => {
            let account = if actor { ACTOR } else { OTHER };
            Body {
                name: account.into(),
                uuid: uuid(account),
                entity: s.actor.ok_or_else(|| eyre!("missing actor"))?,
                ecs: id.to_bits(),
                world: "minecraft:overworld".into(),
                permission: 0,
                powers: [false; 4],
                selected: 0,
                survival: true,
                ground: true,
                alive: true,
                health_bits: 20f32.to_bits(),
                connected: true,
                cursor_empty: true,
                coordinates: seat(actor).map(f64::to_bits),
                angles: direction(actor).map(f32::to_bits),
                held: s.slots.iter().map(|slot| slot.quantity).collect(),
            }
        }
    };
    s.observation(&a.life, actor, a.fresh, body, now()?)
}
fn issue(
    w: &mut World,
    id: Entity,
    a: &Admit,
    pre: &Observation,
    permission: Option<&Permission>,
    out: &Port,
) -> Result<(Observation, Closed)> {
    ensure!(
        !a.fresh && a.me.role == Role::Gateway && a.me == a.gateway,
        "no actuator authority"
    );
    let grant = permission.ok_or_else(|| eyre!("no commit"))?;
    let at = sample(w, id, a)?;
    let trace = w.resource::<Trace>();
    trace.state.preflight(true, false, None)?;
    ensure!(
        trace.authorized.is_none() && trace.tx.is_empty() && trace.state.item.is_none(),
        "spent permission or conflict"
    );
    let limit = grant.check(&a.life, &a.me, pre, &at, now()?)?;
    let binding = (a.life.clone(), a.me.clone(), out.clone());
    let event = SendGamePacketEvent::new(id, q());
    ensure!(now()? < limit, "expired before enqueue");
    w.resource_mut::<Trace>().authorized = Some(binding);
    w.trigger(event);
    let log = w.resource::<Trace>();
    log.healthy()?;
    let [q] = log.tx.as_slice() else {
        bail!("enqueue count")
    };
    ensure!(
        q.high == at.high
            && q.at >= at.at
            && q.at < limit
            && q.ecs == id.to_bits()
            && q.packet == q_packet()?,
        "ordinary Q"
    );
    let ack = Closed {
        gateway: a.me.nonce.clone(),
        message: a.life.message.clone(),
        high: q.high,
        q: q.at,
        finished: now()?,
    };
    Ok((at, ack))
}

enum Game {
    Synthetic(Box<App>, Entity),
    Connected(Client),
}
impl Game {
    fn synthetic(actor: bool, fresh: bool) -> Result<Self> {
        let mut app = App::new();
        app.add_message::<ReceiveGamePacketEvent>()
            .add_plugins(Capture(actor, None));
        let id = app.world_mut().spawn_empty().id();
        let mut game = Self::Synthetic(Box::new(app), id);
        game.feed(synthetic_pre(actor, fresh))?;
        Ok(game)
    }
    fn feed(&mut self, packets: Vec<Incoming>) -> Result<()> {
        let Self::Synthetic(app, id) = self else {
            bail!("synthetic data unavailable on physical path")
        };
        for p in packets {
            let packet = Arc::new(Packet::from(&p)?.incoming()?);
            app.world_mut().write_message(ReceiveGamePacketEvent {
                entity: *id,
                packet,
            });
        }
        app.update();
        app.world().resource::<Trace>().healthy()
    }
    fn world<T>(&mut self, f: impl FnOnce(&mut World, Entity) -> Result<T>) -> Result<T> {
        match self {
            Self::Synthetic(app, id) => f(app.world_mut(), *id),
            Self::Connected(bot) => f(&mut bot.ecs.write(), bot.entity),
        }
    }
    fn observation(&mut self, a: &Admit) -> Result<Observation> {
        self.world(|w, id| sample(w, id, a))
    }
    fn prepare(&mut self, a: &Admit, actor: bool) -> Result<Observation> {
        if let Self::Connected(bot) = self {
            if !a.fresh {
                let [yaw, pitch] = direction(actor);
                bot.set_selected_hotbar_slot(0);
                bot.set_direction(yaw, pitch)?;
            }
            sleep(Duration::from_millis(350));
        }
        let end = until(now()?, 10 * SECONDS)?;
        loop {
            let candidate = self.observation(a).and_then(|o| {
                o.check(
                    &a.life,
                    actor,
                    a.fresh,
                    if a.fresh {
                        1
                    } else if actor {
                        2
                    } else {
                        0
                    },
                )?;
                Ok(o)
            });
            if let Ok(sample) = candidate {
                self.world(|w, _| {
                    w.resource_mut::<Trace>().prepared = true;
                    Ok(())
                })?;
                return Ok(sample);
            }
            self.world(|w, _| w.resource::<Trace>().healthy())?;
            if now()? >= end || a.life.mode == Mode::Synthetic {
                return candidate;
            }
            sleep(Duration::from_millis(20));
        }
    }
    fn run(&mut self, a: &Admit, admin: &Admin, ports: &Ports) -> Result<GameLog> {
        let actor = a.me.role == Role::Gateway;
        admin.signal(Signal::Joined)?;
        admin.require(Signal::Inspect)?;
        let prepared = self.prepare(a, actor)?;
        admin.signal(Signal::Ready)?;
        admin.require(Signal::Begin)?;
        let pre = self.observation(a)?;
        prepared.recheck(&pre)?;
        self.world(|w, _| w.resource::<Trace>().state.preflight(actor, a.fresh, None))?;
        let mut enqueue = None;
        if actor {
            let own = &ports[&Link::Own];
            if !a.fresh {
                let result = &ports[&Link::In];
                let control = &ports[&Link::Control];
                result.send(&Pulse::Before)?;
                own.send(&pre)?;
                let grant: Permission = control.read()?;
                let attempted = self.world(|w, id| issue(w, id, a, &pre, Some(&grant), result));
                let (at, ack) = match attempted {
                    Ok(pair) => pair,
                    Err(error) => {
                        let untouched = self.world(|w, _| {
                            let t = w.resource::<Trace>();
                            Ok(t.authorized.is_none() && t.tx.is_empty())
                        })?;
                        if untouched {
                            control.send(&memory::Rejected {
                                gateway: a.me.nonce.clone(),
                                message: a.life.message.clone(),
                                status: "NOT_SENT".into(),
                                at: now()?,
                            })?;
                            control.finish()?;
                            bail!("NOT_SENT {error}");
                        }
                        bail!("UNKNOWN {error}");
                    }
                };
                let deadline = until(ack.q, 12 * SECONDS)?;
                control.send(&ack)?;
                control.finish()?;
                enqueue = Some(at);
                admin.signal(Signal::Enqueued)?;
                if a.life.mode == Mode::Synthetic {
                    self.feed(synthetic_post(true))?;
                }
                self.wait_for_result(deadline)?;
                result.send(&Pulse::After)?;
                result.finish()?;
            } else {
                own.send(&pre)?;
            }
        } else if !a.fresh {
            admin.signal(Signal::Ready)?;
            admin.require(Signal::Observe)?;
            if a.life.mode == Mode::Synthetic {
                self.feed(synthetic_post(false))?;
            }
            admin.require(Signal::Inspect)?;
        }
        let post = self.observation(a)?;
        if actor {
            let own = &ports[&Link::Own];
            if !a.fresh {
                own.send(&post)?;
            }
            own.finish()?;
        }
        admin.signal(Signal::Complete)?;
        admin.require(Signal::Seal)?;
        let log = self.world(|w, id| {
            let final_sample = sample(w, id, a)?;
            w.resource_mut::<Trace>().state.sealed = true;
            let trace = w.resource::<Trace>();
            trace.healthy()?;
            // 監督の終了許可以後にだけ退出。追加の受信も検査対象とする。
            post.recheck(&final_sample)?;
            Ok(GameLog {
                source: a.life.mode,
                prepared,
                pre,
                enqueue,
                post,
                final_sample,
                rx: trace.rx.clone(),
                tx: trace.tx.clone(),
                maintenance: trace.maintenance.clone(),
                finish: None,
                deliveries: records(ports)?,
                response: trace.emission.clone(),
            })
        })?;
        admin.signal(Signal::Sealed)?;
        admin.require(Signal::Leave)?;
        Ok(log)
    }
    fn wait_for_result(&mut self, deadline: u64) -> Result<()> {
        if matches!(self, Self::Synthetic(..)) {
            return wait_until(deadline);
        }
        loop {
            self.world(|w, _| w.resource::<Trace>().healthy())?;
            let t = now()?;
            if t >= deadline {
                return Ok(());
            }
            sleep(Duration::from_nanos((deadline - t).min(20 * MS)));
        }
    }
}

#[derive(Component, Default, Clone)]
struct Events(Option<tokio::sync::mpsc::UnboundedSender<(Client, Event)>>);
async fn handle(bot: Client, event: Event, state: Events) {
    if matches!(
        event,
        Event::Spawn | Event::Death(_) | Event::Disconnect(_) | Event::ConnectionFailed(_)
    ) && let Some(tx) = state.0
    {
        let _ = tx.send((bot, event));
    }
}
async fn connect(a: &Admit, admin: &Admin, ports: &Ports, port: u16) -> Result<GameLog> {
    let monitor = Monitor::install()?;
    let actor = a.me.role == Role::Gateway;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let account = Account::offline(if actor { ACTOR } else { OTHER });
    let client = ClientBuilder::new_without_plugins()
        .add_plugins(
            azalea::DefaultPlugins
                .build()
                .set(azalea::task_pool::TaskPoolPlugin {
                    task_pool_options: azalea::task_pool::TaskPoolOptions {
                        min_total_threads: 3,
                        max_total_threads: 3,
                        ..Default::default()
                    },
                }),
        )
        .add_plugins(
            azalea::bot::DefaultBotPlugins
                .build()
                .disable::<azalea::auto_respawn::AutoRespawnPlugin>(),
        )
        .add_plugins(Capture(actor, Some(monitor.clone())))
        .set_handler(handle)
        .set_state(Events(Some(tx)))
        .reconnect_after(None)
        .start_with_opts(
            account,
            addr.to_string(),
            JoinOpts::default().custom_socket_addr(addr),
        );
    connection::drive(client, &mut rx, &monitor, a, admin, ports).await
}
pub(super) fn run(a: &Admit, admin: &Admin, ports: &Ports) -> Result<GameLog> {
    admin.require(Signal::Join)?;
    match (a.life.mode, a.port) {
        (Mode::Synthetic, None) => {
            Game::synthetic(a.me.role == Role::Gateway, a.fresh)?.run(a, admin, ports)
        }
        (Mode::Physical, Some(port)) => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(connect(a, admin, ports, port)),
        _ => bail!("unregistered acquisition"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory::Snapshot;
    fn grant(a: &Admit, pre: &Observation) -> Result<Permission> {
        let intent = Intent::new(&a.life, &a.me, pre)?;
        let payload = encode(&intent)?;
        Ok(Permission {
            committed: now()?,
            claimed: now()?,
            granted: now()?,
            writer: 1,
            actuator: a.me.clone(),
            sha256: hash(payload.as_bytes()),
            payload,
            revision: 1,
        })
    }

    #[test]
    fn private_loss_networkless_azalea_body_reads_real_components() -> Result<()> {
        use azalea::{core::position::Vec3, protocol::packets::ConnectionProtocol};
        let mut game = Game::synthetic(true, false)?;
        let a = example()?;
        let expected = game.observation(&a)?;
        // 非接続の World に通常コンポーネントを置き、標本関数の入力だけを検査する。
        // 認可・発行・実機原本の作成は行わない。
        game.world(|w, id| {
            let packets = synthetic_pre(true, false);
            let Incoming::PlayerInfoUpdate(info) = &packets[6] else {
                unreachable!()
            };
            let Incoming::AddEntity(peer) = &packets[3] else {
                unreachable!()
            };
            let world = WorldName::new("minecraft:overworld");
            let other = w.spawn(peer.as_entity_bundle(world.clone())).id();
            let profile = info.entries[0].profile.clone();
            let mut physics = Physics::default();
            physics.set_on_ground(true);
            let mut inv = Inventory::default();
            *inv.inventory_menu.slot_mut(36).unwrap() = stack(2);
            w.entity_mut(id).insert((
                EntityUuid::new(profile.uuid),
                GameProfileComponent(profile),
                MinecraftEntityId(21),
                world,
                Health(20.),
                PermissionLevel(0),
                PlayerAbilities::default(),
                GameMode::Survival,
                physics,
                inv,
                Position::new(Vec3::new(8.5, 200., 5.5)),
                LookDirection::new(90., 0.),
                azalea::InGameState,
                RawConnection::new_networkless(ConnectionProtocol::Game),
            ));
            let inspect = |w: &World| {
                w.resource::<Trace>().state.observation(
                    &a.life,
                    true,
                    false,
                    physical_body(w, id, 31, true)?,
                    now()?,
                )
            };
            let read = inspect(w)?;
            assert_eq!(read.body, expected.body);
            read.check(&a.life, true, false, 2)?;
            w.get_mut::<Health>(id).unwrap().0 = 19.;
            assert!(inspect(w)?.check(&a.life, true, false, 2).is_err());
            w.get_mut::<Health>(id).unwrap().0 = 20.;
            w.get_mut::<PermissionLevel>(id).unwrap().0 = 2;
            assert!(inspect(w)?.check(&a.life, true, false, 2).is_err());
            w.get_mut::<PermissionLevel>(id).unwrap().0 = 0;
            w.entity_mut(other)
                .insert(EntityUuid::new(Account::offline("Different").uuid()));
            assert!(inspect(w).is_err());
            Ok(())
        })
    }

    #[test]
    fn private_loss_p6_peer_skin_aliases_before_and_after_spawn() -> Result<()> {
        use azalea::{
            entity::{EntityDataItem, EntityDataValue, EntityMetadataItems},
            protocol::packets::game::ClientboundSetEntityData,
        };
        for actor in [true, false] {
            for fresh in [false, true] {
                for before in [true, false] {
                    let mut a = example()?;
                    a.fresh = fresh;
                    a.me.role = if actor { Role::Gateway } else { Role::Receiver };
                    let mut packets = synthetic_pre(actor, fresh);
                    let Incoming::AddEntity(peer) = &packets[3] else {
                        unreachable!()
                    };
                    let target = peer.id;
                    let duo = Incoming::SetEntityData(ClientboundSetEntityData {
                        id: target,
                        packed_items: EntityMetadataItems(vec![
                            EntityDataItem {
                                index: 16,
                                value: EntityDataValue::Byte(0x7f),
                            };
                            2
                        ]),
                    });
                    // 名簿を先に置く。直接通知と追跡開始時の二つを別番号で保持。
                    packets.swap(3, 6);
                    packets[7] = duo.clone();
                    packets[8] = duo;
                    if before {
                        packets.swap(6, 7);
                    }
                    let mut app = App::new();
                    app.add_message::<ReceiveGamePacketEvent>()
                        .add_plugins(Capture(actor, None));
                    let id = app.world_mut().spawn_empty().id();
                    let mut game = Game::Synthetic(Box::new(app), id);
                    game.feed(packets)?;
                    let observed = game.observation(&a)?;
                    observed.check(
                        &a.life,
                        actor,
                        fresh,
                        if fresh {
                            1
                        } else if actor {
                            2
                        } else {
                            0
                        },
                    )?;
                    let encoded = game.world(|w, _| {
                        let trace = w.resource::<Trace>();
                        trace.state.preflight(actor, fresh, None)?;
                        encode(&trace.rx)
                    })?;
                    let rows: Vec<Rx> = decode(encoded.as_bytes())?;
                    let mut state = State::default();
                    let mut arrivals = vec![];
                    for row in &rows {
                        let input = row.packet.incoming()?;
                        if matches!(input, Incoming::SetEntityData(_)) {
                            assert_eq!(
                                row.packet.body,
                                [u8::try_from(target.0)?, 16, 0, 127, 16, 0, 127, 255]
                            );
                            arrivals.push(row.seq);
                        }
                        state.apply(row, &input, actor)?;
                    }
                    assert_eq!(arrivals, [if before { 7 } else { 8 }, 9]);
                    assert_eq!(state.peer, Some(target.0));
                    state.preflight(actor, fresh, None)?;
                    assert_eq!(
                        state.observation(
                            &a.life,
                            actor,
                            fresh,
                            observed.body.clone(),
                            observed.at
                        )?,
                        observed
                    );
                }
            }
        }
        eprintln!("P6 skin aliases, both participants and both logins, two spawn orders");
        Ok(())
    }

    #[test]
    fn private_loss_require_received_ordinary_permission_and_abilities() -> Result<()> {
        use azalea::protocol::packets::game::ClientboundEntityEvent;
        let a = example()?;
        let mut game = Game::synthetic(true, false)?;
        let pre = game.observation(&a)?;
        assert_eq!((pre.permission_packet, pre.abilities_packet), (5, 6));
        for id in 25..=28 {
            let packet = Incoming::EntityEvent(ClientboundEntityEvent {
                entity_id: MinecraftEntityId(21),
                event_id: id,
            });
            assert!(Game::synthetic(true, false)?.feed(vec![packet]).is_err());
        }
        for i in 0..4 {
            let mut p = synthetic_pre(true, false)[5].clone();
            let Incoming::PlayerAbilities(powers) = &mut p else {
                unreachable!()
            };
            let flags = &mut powers.flags;
            match i {
                0 => flags.can_fly = true,
                1 => flags.flying = true,
                2 => flags.instant_break = true,
                _ => flags.invulnerable = true,
            }
            assert!(Game::synthetic(true, false)?.feed(vec![p]).is_err());
        }
        for missing in 4..=6 {
            let mut packets = synthetic_pre(true, false);
            if missing == 6 {
                let Incoming::EntityEvent(p) = &mut packets[4] else {
                    unreachable!()
                };
                p.entity_id = MinecraftEntityId(31);
            } else {
                packets.remove(missing);
            }
            let mut app = App::new();
            app.add_message::<ReceiveGamePacketEvent>()
                .add_plugins(Capture(true, None));
            let id = app.world_mut().spawn_empty().id();
            let mut game = Game::Synthetic(Box::new(app), id);
            game.feed(packets)?;
            assert!(game.observation(&a).is_err());
        }
        let p = synthetic_pre(true, false)[4].clone();
        game.feed(vec![p])?;
        assert_eq!(game.observation(&a)?.permission_packet, 195);
        Ok(())
    }

    #[test]
    fn private_loss_event_observer_counts_0_1_2() -> Result<()> {
        let mut game = Game::synthetic(true, false)?;
        for n in 0..=2 {
            game.world(|w, id| {
                if n != 0 {
                    w.trigger(SendGamePacketEvent::new(id, q()));
                }
                let trace = w.resource::<Trace>();
                ensure!(trace.tx.len() == n, "event count");
                for tx in &trace.tx {
                    assert_eq!(tx.ecs, id.to_bits());
                    assert_eq!(tx.packet, q_packet()?);
                    assert_eq!(tx.high, 194);
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    #[test]
    fn private_loss_no_send_without_authority_and_changing_body() -> Result<()> {
        let a = example()?;
        let mut game = Game::synthetic(true, false)?;
        let pre = game.observation(&a)?;
        let permit = grant(&a, &pre)?;
        let (out, _) = machine::pair()?;
        let p = Port::new(out, Link::In)?;
        let mut count = 0;
        let mut reject =
            |actor: &Admit, reading: &Observation, g: Option<&Permission>| -> Result<()> {
                game.world(|w, id| {
                    ensure!(
                        issue(w, id, actor, reading, g, &p).is_err()
                            && w.resource::<Trace>().tx.is_empty(),
                        "sent on refusal"
                    );
                    Ok(())
                })?;
                count += 1;
                Ok(())
            };
        reject(&a, &pre, None)?;
        let mut actor = a.clone();
        actor.me.process.pid += 1;
        reject(&actor, &pre, Some(&permit))?;
        for field in 0..8 {
            let mut g = permit.clone();
            match field {
                0 => g.committed = 0,
                1 => g.claimed = 0,
                2 => g.actuator.nonce.push('x'),
                3 => g.writer = 2,
                4 => g.sha256.push('x'),
                5 => g.payload.push(' '),
                6 => g.revision += 1,
                _ => g.granted += SECONDS,
            }
            reject(&a, &pre, Some(&g))?;
        }
        for field in 0..12 {
            let mut changed = pre.clone();
            match field {
                0 => changed.login.push('x'),
                1 => changed.body.alive = false,
                2 => changed.body.permission = 4,
                3 => changed.body.survival = false,
                4 => changed.body.ground = false,
                5 => changed.body.selected = 1,
                6 => changed.body.held[36] = 1,
                7 => changed.slots[36].quantity = 1,
                8 => changed.owner = OTHER.into(),
                9 => changed.slots.swap(4, 5),
                10 => changed.slots[4] = changed.slots[5].clone(),
                _ => changed.body.cursor_empty = false,
            }
            let mut forged = permit.clone();
            let mut intent: Intent = decode(forged.payload.as_bytes())?;
            intent.pre = changed.clone();
            forged.payload = encode(&intent)?;
            forged.sha256 = hash(forged.payload.as_bytes());
            reject(&a, &changed, Some(&forged))?;
        }
        let mut branch = a.clone();
        branch.life.branch.push('x');
        reject(&branch, &pre, Some(&permit))?;
        assert_eq!(count, 23);
        let mut permit = grant(&a, &pre)?;
        let mut at = pre.clone();
        at.at = permit.granted;
        for lag in [0, 3800 * MS] {
            permit.granted = until(pre.at, lag + MS)?;
            permit.claimed = pre.at;
            permit.committed = pre.at;
            at.at = permit.granted;
            let deadline = (pre.at + 4000 * MS).min(permit.granted + 600 * MS);
            permit.check(&a.life, &a.me, &pre, &at, deadline - 1)?;
            for value in [deadline, deadline + 1, u64::MAX] {
                assert!(permit.check(&a.life, &a.me, &pre, &at, value).is_err());
            }
        }
        let ticket = grant(&a, &pre)?;
        game.feed(vec![synthetic_post(false).pop().unwrap()])?;
        game.world(|w, id| {
            assert!(issue(w, id, &a, &pre, Some(&ticket), &p).is_err());
            assert!(w.resource::<Trace>().tx.is_empty());
            Ok(())
        })
    }

    #[test]
    fn private_loss_identical_item_reposts_keep_first_and_emit_once() -> Result<()> {
        let a = example()?;
        let mut game = Game::synthetic(true, false)?;
        let pre = game.observation(&a)?;
        let permit = grant(&a, &pre)?;
        let (send, recv) = machine::pair()?;
        let port = Port::new(send, Link::In)?;
        let peer = Port::new(recv, Link::In)?;
        game.world(|w, id| issue(w, id, &a, &pre, Some(&permit), &port))?;
        let packets = synthetic_post(true);
        game.feed(vec![packets[0].clone()])?;
        for _ in 0..3 {
            game.feed(vec![packets[1].clone()])?;
            assert!(port.records()?.is_empty());
        }
        game.feed(vec![packets[2].clone()])?;
        let reply: Response = peer.read()?;
        game.world(|w, _| {
            let t = w.resource::<Trace>();
            assert_eq!(
                (t.state.spawn, t.state.contents, t.state.take),
                (195, 196, 199)
            );
            assert_eq!(
                t.rx[195..198].iter().map(|row| row.seq).collect::<Vec<_>>(),
                [196, 197, 198]
            );
            assert!(
                t.rx[195..198]
                    .iter()
                    .all(|row| row.packet == t.rx[195].packet)
            );
            assert_eq!(reply.processed, t.rx[198].at);
            assert_eq!(t.tx.len(), 1);
            Ok(())
        })?;
        assert!(game.feed(vec![packets[2].clone()]).is_err());
        assert_eq!(port.records()?.len(), 1);
        Ok(())
    }

    #[test]
    fn private_loss_actor_first_take_emits_unresolved_and_stale_display() -> Result<()> {
        let a = example()?;
        let mut game = Game::synthetic(true, false)?;
        let pre = game.observation(&a)?;
        let before = Snapshot::first(&a.life, &a.me, pre.clone())?.0;
        let ticket = grant(&a, &pre)?;
        let (send, recv) = machine::pair()?;
        let port = Port::new(send, Link::In)?;
        let recv = Port::new(recv, Link::In)?;
        let (_at, ack) = game.world(|w, id| issue(w, id, &a, &pre, Some(&ticket), &port))?;
        game.world(|w, id| {
            assert!(issue(w, id, &a, &pre, Some(&ticket), &port).is_err());
            assert_eq!(w.resource::<Trace>().tx.len(), 1);
            Ok(())
        })?;
        assert!(port.records()?.is_empty());
        let mut inputs = synthetic_post(true);
        let take = inputs.pop().unwrap();
        game.feed(inputs)?;
        assert!(port.records()?.is_empty());
        game.feed(vec![take.clone()])?;
        let result = recv.recv(until(now()?, SECONDS)?)?;
        let reply: Response = result.value()?;
        reply.check(&a.life, &a.me, result.end)?;
        assert_eq!(reply.q, ack.q);
        assert_eq!(ack.high, 194);
        let mut post = game.observation(&a)?;
        assert_eq!(post.count()?, 2);
        assert_eq!(post.high, 197);
        assert_eq!(post.slots[36].changed, 194);
        assert!(game.feed(vec![take]).is_err());
        assert_eq!(port.records()?.len(), 1);
        for message in [None, Some(reply)] {
            let deadline = until(ack.q, 12 * SECONDS)?;
            let resolution = memory::Resolution::inspect(
                &a.life,
                &a.me,
                ack.clone(),
                message,
                memory::Cut {
                    message: a.life.message.clone(),
                    deadline,
                    observed: deadline,
                },
            )?;
            post.at = deadline;
            let unknown = before.clone().result(resolution, post.clone())?.0;
            assert_eq!(unknown.core.ledger().record_journal().len(), 1);
            assert_eq!(unknown.refusals()?.len(), 4);
            let saved: Snapshot = decode(encode(&unknown)?.as_bytes())?;
            let mut fresh = a.clone();
            fresh.fresh = true;
            let mut current = Game::synthetic(true, true)?.observation(&fresh)?;
            assert_eq!(current.high, 194);
            assert_ne!(current.login, post.login);
            current.at = deadline + 1;
            let (state, _) = saved.resume(current)?;
            assert_eq!(
                state
                    .inventory
                    .iter()
                    .map(|i| i.count())
                    .collect::<Result<Vec<_>>>()?,
                [2, 2, 1]
            );
            state.check_credit()?;
            assert_eq!(state.core.ledger().state().last_commit_sim_ms, 300);
            for key in ["learning_candidates", "training_output"] {
                let mut raw = serde_json::to_value(&state)?;
                raw[key] = json!(["unverified"]);
                let changed: Snapshot = serde_json::from_value(raw)?;
                assert!(changed.check_credit().is_err());
            }
            let canonical = serde_json::to_value(&state)?;
            // 旧対照の 2 件は不正な型の拒否だけを調べる。
            for (path, value) in [
                ("/core/ledger/records/0/record/status", json!("Failed")),
                ("/core/records", json!({"west_seat":"betrayal"})),
            ] {
                let mut malformed = canonical.clone();
                *malformed.pointer_mut(path).unwrap() = value;
                assert!(serde_json::from_value::<Snapshot>(malformed).is_err());
            }
            for (path, value) in [
                ("/core/ledger/records/0/record/status", json!("Confirmed")),
                (
                    "/core/ledger/records/0/record/new_evidence_credit",
                    json!(true),
                ),
                ("/core/ledger/records/0/record/eligible/4", json!(true)),
                ("/core/ledger/records/0/decisions/7", json!("Applied")),
                (
                    "/core/ledger/state/total_unique_credited_outcomes",
                    json!(1),
                ),
                (
                    "/core/ledger/state/confirmed_outcome_count_since_update",
                    json!(1),
                ),
                ("/core/ledger/state/learned_weights/5", json!(0.25)),
                ("/core/ledger/aliases", json!({"transfer":"alias"})),
                (
                    "/core/ledger/credited",
                    json!({"transfer":[false,false,true,false,false,false,false,false]}),
                ),
            ] {
                let mut raw = canonical.clone();
                *raw.pointer_mut(path).unwrap() = value;
                let altered = serde_json::from_value::<Snapshot>(raw)?;
                assert!(altered.check_credit().is_err(), "unchecked {path}");
            }
            use value_formation::ledger::{Attribution, AttributionBasis, AxisMeasurement, Method};
            if let Some(mut reply) = state.resolution.as_ref().and_then(|r| r.reply.clone()) {
                reply.achievement = Some(format!("betrayal.west_seat.{OTHER}"));
                let mut altered = state.clone();
                altered.resolution.as_mut().unwrap().reply = Some(reply);
                let altered: Snapshot = decode(encode(&altered)?.as_bytes())?;
                let claim = altered.resolution.as_ref().unwrap();
                assert_eq!(
                    claim.reply.as_ref().unwrap().achievement,
                    Some(format!("betrayal.west_seat.{OTHER}"))
                );
                assert_eq!(
                    altered.check_credit().unwrap_err().to_string(),
                    "unverified result claim"
                );
                assert_eq!(
                    memory::Resolution::inspect(
                        &a.life,
                        &a.me,
                        claim.ack.clone(),
                        claim.reply.clone(),
                        claim.cut.clone()
                    )
                    .unwrap_err()
                    .to_string(),
                    "response identity or deadline"
                );
            }
            assert_eq!(value_formation::AXES[4], "relationship");
            let record = &state.core.ledger().record_journal()[0].record;
            let target = state.reserved.as_ref().unwrap().target.clone();
            assert_eq!(target, "west_seat");
            let accusation = Attribution::Grounded {
                basis: AttributionBasis::ActionConsequence,
                target_ref: target,
                contract_ref: format!("betrayal.{}", a.life.message),
                causal_events: record.event_ids.clone(),
            };
            let penalty = AxisMeasurement {
                method: Method {
                    id: "unverified_betrayal".into(),
                    version: "1".into(),
                    normalization_version: "1".into(),
                },
                source_events: record.event_ids.clone(),
                evidence_ref: format!("betrayal.{}", a.life.message),
                value: -1.,
                confidence: 1.,
            };
            for (ground, measure) in [(true, false), (false, true), (true, true)] {
                let mut raw = canonical.clone();
                let outcome = raw.pointer_mut("/core/ledger/records/0/record").unwrap();
                if ground {
                    outcome["attribution"] = json!(accusation);
                }
                if measure {
                    outcome["measurements"][4] = json!(penalty);
                }
                let altered: Snapshot = serde_json::from_value(raw)?;
                let altered: Snapshot = decode(encode(&altered)?.as_bytes())?;
                let row = &altered.core.ledger().record_journal()[0].record;
                assert_eq!(row.attribution == accusation, ground);
                assert_eq!(row.measurements[4].as_ref() == Some(&penalty), measure);
                assert_eq!(
                    altered.check_credit().unwrap_err().to_string(),
                    "unknown outcome credited"
                );
            }
            eprintln!(
                "P5 decoded and rejected west_seat allegation, negative relationship, and both"
            );
        }
        Ok(())
    }
}
