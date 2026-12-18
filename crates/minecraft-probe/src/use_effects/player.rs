//! Single-connection actuator. Inherits only the parent's admission endpoint.
use super::*;
use crate::lifecycle_clock::millis;
use azalea::{
    connection::RawConnection,
    core::entity_id::MinecraftEntityId,
    ecs::{
        entity::Entity,
        prelude::{Messages, On},
        world::World,
    },
    entity::{EntityUuid, PlayerAbilities, inventory::Inventory},
    interact::BlockStatePredictionHandler,
    local_player::PermissionLevel,
    packet::game::SendGamePacketEvent,
    player::GameProfileComponent,
    protocol::packets::game::ServerboundGamePacket as Packet,
};
use emo_minecraft_probe::hud::ACTOR;
use std::{
    io::Write,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::net::UnixDatagram,
    },
};

#[path = "contract.rs"]
mod contract;
use contract::*;
#[path = "../use_route/unique.rs"]
mod unique;

#[derive(Default, Resource)]
pub(super) struct Trace {
    batch: u64,
    records: Vec<Rx>,
    failed: bool,
}

impl Trace {
    pub(super) fn begin(&mut self) {
        self.batch += 1;
    }

    // Observe only this client's ordered, decoded packets. No observer
    // events, control commands or other players' inventory enter this log.
    pub(super) fn record(&mut self, packet: &P, seq: u64, previous: u64, actor: Option<i32>) {
        if self.failed {
            return;
        }
        let invalid = |why: &str| RxPacket::Invalid { reason: why.into() };
        let packet = if previous.checked_add(1) != Some(seq) {
            RxPacket::Gap
        } else {
            match packet {
                P::Login(p) => RxPacket::Login {
                    entity: p.entity_id.0,
                },
                P::Respawn(_) => RxPacket::Respawn,
                P::Disconnect(_) => RxPacket::Disconnect,
                P::PlayerCombatKill(p) if Some(p.player_id.0) == actor => RxPacket::Death,
                P::SetEntityData(p) if Some(p.id.0) == actor => {
                    let mut values = p.packed_items.0.iter().filter_map(|item| {
                        if item.index == 9
                            && let azalea::entity::EntityDataValue::Float(value) = item.value
                        {
                            Some(value)
                        } else {
                            None
                        }
                    });
                    let Some(hp) = values.next() else { return };
                    if values.next().is_some() {
                        RxPacket::Gap
                    } else {
                        RxPacket::Metadata { hp }
                    }
                }
                P::SetHealth(p) => RxPacket::Health {
                    hp: p.health,
                    food: p.food,
                    saturation: p.saturation,
                },
                P::ContainerSetContent(p) if p.container_id == 0 => {
                    if p.items.len() != 46 || !p.carried_item.is_empty() {
                        invalid("content")
                    } else {
                        RxPacket::Content {
                            state: p.state_id,
                            slots: p
                                .items
                                .iter()
                                .enumerate()
                                .map(|(i, s)| hud_player::stack(i as u8, s, seq))
                                .collect(),
                        }
                    }
                }
                P::ContainerSetSlot(p) if p.container_id == 0 => {
                    if p.slot >= 46 {
                        invalid("outside")
                    } else {
                        RxPacket::Slot {
                            state: p.state_id,
                            stack: hud_player::stack(p.slot as u8, &p.item_stack, seq),
                        }
                    }
                }
                P::SetHeldSlot(p) if p.slot < 9 => RxPacket::Held { slot: p.slot as u8 },
                P::SetHeldSlot(_) => invalid("selected"),
                P::ContainerSetSlot(p) if p.container_id == -2 => invalid("negative_slot"),
                P::ContainerSetContent(_) => invalid("other_content"),
                P::SetPlayerInventory(_) => invalid("player_inventory"),
                P::OpenScreen(_) => invalid("screen"),
                P::SetCursorItem(_) => invalid("cursor"),
                _ => return,
            }
        };
        if self.records.len() >= 4096
            || matches!(
                packet,
                RxPacket::Gap | RxPacket::Death | RxPacket::Respawn | RxPacket::Disconnect
            )
        {
            self.failed = true;
        }
        self.records.push(Rx {
            seq,
            ms: millis().unwrap_or(0),
            batch: self.batch,
            packet,
        });
    }
}

fn endpoint() -> Result<UnixDatagram> {
    ensure!(
        std::env::var("EMO_ENQUEUE_FD").as_deref() == Ok("197"),
        "private authority missing"
    );
    let fd = unsafe { libc::fcntl(197, libc::F_DUPFD_CLOEXEC, 3) };
    ensure!(fd >= 0, "no actor endpoint");
    let socket = unsafe { UnixDatagram::from_raw_fd(fd) };
    socket.set_read_timeout(Some(Duration::from_secs(18)))?;
    Ok(socket)
}

fn read<T: serde::de::DeserializeOwned>(socket: &UnixDatagram) -> Result<T> {
    let mut bytes = vec![0; 65537];
    let n = socket.recv(&mut bytes)?;
    ensure!(n > 0 && n < bytes.len(), "private actor instruction length");
    Ok(unique::decode(&bytes[..n])?)
}

/// The private mode has no standalone connect command. Wait for the owning
/// runner to check the listener and send authorization on its inherited pair.
pub(crate) fn authorize_effects(port: u16, account: &str) -> Result<()> {
    let socket = endpoint()?;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let ok = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    ensure!(
        matches!(account, ACTOR | VISITOR)
            && ok == 0
            && cred.pid == unsafe { libc::getppid() }
            && cred.uid == unsafe { libc::geteuid() }
            && std::fs::read_link(format!("/proc/{}/exe", cred.pid))?
                == std::env::current_exe()?.with_file_name("use-effects")
            && read::<Value>(&socket)? == json!({"local_java":port,"actor":account}),
        "unowned effects launch"
    );
    Ok(())
}

#[derive(Default, Resource)]
struct Log(Vec<contract::Event>);
pub(super) fn install(app: &mut App) {
    app.init_resource::<Trace>()
        .init_resource::<Log>()
        .add_observer(sent);
}
fn sent(event: On<SendGamePacketEvent>, mut log: ResMut<Log>) {
    let (kind, body) = match &event.packet {
        Packet::UseItem(p) => ("use", wire(p)),
        Packet::CustomPayload(p) if p.identifier.to_string() == "emo:use" => ("marker", wire(p)),
        Packet::PlayerAction(p) => ("release", wire(p)),
        Packet::UseItemOn(_) | Packet::Interact(_) | Packet::ContainerClick(_) => {
            ("conflict", Ok(vec![]))
        }
        _ => return,
    };
    log.0.push(contract::Event {
        ecs: event.sent_by.to_bits(),
        kind: kind.into(),
        body: body.unwrap_or_default(),
        stamp_ms: millis().unwrap_or(0),
    });
}

fn sample(w: &World, id: Entity, session: &str) -> Result<Reading> {
    let a = w.entity(id);
    let r = w.resource::<Receiver>();
    let trace = w.resource::<Trace>();
    ensure!(
        !trace.failed && trace.records.last().is_some_and(|last| last.ms > 0),
        "own trace gap"
    );
    let queued = w.resource::<Messages<ReceiveGamePacketEvent>>();
    ensure!(
        queued.oldest_message_count() + queued.len() == r.seq as usize
            && a.contains::<azalea::InGameState>()
            && a.get::<RawConnection>()
                .is_some_and(RawConnection::is_alive),
        "connection no longer current"
    );
    let profile = a
        .get::<GameProfileComponent>()
        .ok_or_else(|| eyre!("profile"))?;
    let powers = a
        .get::<PlayerAbilities>()
        .ok_or_else(|| eyre!("abilities"))?;
    let inv = a.get::<Inventory>().ok_or_else(|| eyre!("inventory"))?;
    let look = a.get::<LookDirection>().ok_or_else(|| eyre!("look"))?;
    let pos = a.get::<Position>().ok_or_else(|| eyre!("position"))?;
    let slots = r.slots.as_ref().and(r.hud_stacks.clone());
    let ecs_slots = (0..46)
        .map(|i| {
            let s = inv
                .inventory_menu
                .slot(i)
                .ok_or_else(|| eyre!("missing ECS slot"))?;
            let packet = slots
                .as_ref()
                .and_then(|v| v.get(i))
                .map_or(0, |s| s.packet);
            Ok(hud_player::stack(i as u8, s, packet))
        })
        .collect::<Result<_>>()?;
    Ok(Reading {
        hud: hud_player::sample_for(w, id, session, &profile.name)?,
        profile: profile.name.clone(),
        uuid: profile.uuid.to_string(),
        entity_uuid: a
            .get::<EntityUuid>()
            .ok_or_else(|| eyre!("entity uuid"))?
            .to_string(),
        entity: a
            .get::<MinecraftEntityId>()
            .ok_or_else(|| eyre!("entity id"))?
            .0,
        ecs: id.to_bits(),
        position: [pos.x, pos.y, pos.z],
        ground: a.get::<Physics>().is_some_and(Physics::on_ground),
        angles: [look.y_rot(), look.x_rot()],
        permission: a
            .get::<PermissionLevel>()
            .ok_or_else(|| eyre!("missing permissions"))?
            .0,
        powers: [
            powers.invulnerable,
            powers.flying,
            powers.can_fly,
            powers.instant_break,
        ],
        selected: inv.selected_hotbar_slot,
        slots,
        ecs_slots,
    })
}

fn issue(
    bot: &Client,
    op: &Instruction,
    until_ms: u64,
    previous: &[contract::Event],
) -> Result<Enqueue> {
    let admitted_ms = millis()?;
    let mut w = bot.ecs.write();
    let id = bot.entity;
    let at = sample(&w, id, &op.pre.hud.session)?;
    op.recheck(&at)?;
    ensure!(w.resource::<Log>().0 == previous, "intervening action");
    let expires = until_ms.min(op.expiry_ms);
    let seq = if op.release {
        ensure!(millis()? < expires, "release expired");
        w.trigger(SendGamePacketEvent::new(id, release()));
        0
    } else {
        let seq = w
            .get_mut::<BlockStatePredictionHandler>(id)
            .ok_or_else(|| eyre!("missing sequence"))?
            .start_predicting();
        let packet = ordinary(seq, at.angles);
        if op.assignment.case.marked() {
            let correlate = marker(&op.assignment.nonce, &wire(&packet)?)?;
            ensure!(millis()? < expires, "marker expired");
            w.trigger(SendGamePacketEvent::new(id, correlate));
        }
        ensure!(millis()? < expires, "use expired");
        w.trigger(SendGamePacketEvent::new(id, packet));
        seq
    };
    let result = Enqueue {
        id: op.id.clone(),
        admitted_ms,
        until_ms,
        e: at.hud.watermark,
        at,
        seq,
        hand: "main".into(),
        events: w.resource::<Log>().0[previous.len()..].to_vec(),
        finished_ms: millis()?,
    };
    result.check(op)?;
    Ok(result)
}

fn report(row: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(row)?);
    std::io::stdout().flush()?;
    Ok(())
}

pub(super) async fn run(bot: &Client, account: &str, session: &str) -> Result<Value> {
    let channel = endpoint()?;
    bot.set_direction(0., -85.)?;
    sleep(Duration::from_millis(400)).await;
    let pre = sample(&bot.ecs.read(), bot.entity, session)?;
    ensure!(pre.profile == account, "unexpected player identity");
    report(&pre)?;
    let (assignment, claimed): (Assignment, Vec<Instruction>) = read(&channel)?;
    let instructions = assignment.instructions(&pre)?;
    let mut authority = respawn_permit::Authority::inherited()?;
    ensure!(claimed == instructions, "unexpected dispatch");
    let mut sent = vec![];
    for op in &instructions {
        if op.release {
            sleep(Duration::from_millis(
                op.release_after_ms.ok_or_else(|| eyre!("release time"))?,
            ))
            .await;
        }
        let local = authority.execute("id", &json!(op), |until| issue(bot, op, until, &sent))?;
        sent.extend_from_slice(&local.events);
        report(&local)?;
    }
    if assignment.case.sends() {
        sleep(Duration::from_millis(3600)).await;
    } else if assignment.case == Case::Wait {
        sleep(Duration::from_millis(11000)).await;
    }
    let w = bot.ecs.read();
    let end = End {
        post: sample(&w, bot.entity, session)?,
        events: w.resource::<Log>().0.clone(),
        trace: w.resource::<Trace>().records.clone(),
    };
    ensure!(end.events == sent, "unexpected additional local action");
    Ok(json!(end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::protocol::packets::game::c_set_health::ClientboundSetHealth;

    #[test]
    fn first_change_and_same_batch_restatement_are_separate() {
        let packet = |food| {
            P::SetHealth(ClientboundSetHealth {
                health: 20.,
                food,
                saturation: 1.,
            })
        };
        let mut trace = Trace::default();
        trace.begin();
        trace.record(&packet(6), 193, 192, Some(4));
        trace.begin();
        trace.record(&packet(10), 197, 196, Some(4));
        trace.record(&packet(10), 198, 197, Some(4));
        let history = trace
            .records
            .iter()
            .map(|r| (r.seq, r.batch))
            .collect::<Vec<_>>();
        assert_eq!(history, [(193, 1), (197, 2), (198, 2)]);
        assert_eq!(trace.records[1].packet, trace.records[2].packet);
        assert_ne!(trace.records[0].packet, trace.records[1].packet);
        assert!(!trace.failed);
        trace.record(&packet(10), 200, 198, Some(4));
        trace.record(&packet(10), 201, 200, Some(4));
        assert!(trace.failed);
        assert_eq!(trace.records.len(), 4);
        assert_eq!(trace.records[3].packet, RxPacket::Gap);
    }
}
