//! 検査器の分岐だけを調べる型付き原列。保存・PG・実プロセスの証拠にはならない。
use super::*;
use events::{Body, Emission, Rx};
use memory::Cut;
use run::Participant;
// 同じ型付き列から実機固有の World 取得も単体検査できるよう待機の余地を置く。
const WAIT: u64 = 2 * 350 * MS;
const Q: u64 = WAIT + 2000;
const D: u64 = Q + 12 * SECONDS;

fn participant(role: Role, fresh: bool) -> Result<Participant> {
    use Role::*;
    let mut id = example()?.me;
    id.role = role;
    let offset = if fresh { D + 1000 } else { 0 };
    id.launched = offset + 1;
    id.links = role
        .links(fresh)
        .into_iter()
        .map(|name| (name, (role as u64 + 1) * 10 + name as u64))
        .collect();
    let mut ready = false;
    let signals = signals(role, fresh)
        .into_iter()
        .map(|event| {
            let at = offset
                + match event {
                    Signal::Authorized => 5,
                    Signal::Join => {
                        if role == Receiver {
                            10
                        } else {
                            200
                        }
                    }
                    Signal::Joined => {
                        if role == Receiver {
                            150
                        } else {
                            500
                        }
                    }
                    Signal::Inspect if ready => D + 105,
                    Signal::Inspect => {
                        if role == Receiver {
                            600
                        } else {
                            WAIT / 2 + 800
                        }
                    }
                    Signal::Ready if ready => WAIT + 995,
                    Signal::Ready => {
                        ready = true;
                        if role == Receiver {
                            WAIT / 2 + 750
                        } else {
                            WAIT + 950
                        }
                    }
                    Signal::Begin => {
                        WAIT + match role {
                            Coordinator => 960,
                            Relay => 970,
                            Receiver => 980,
                            Gateway => 1000,
                        }
                    }
                    Signal::Enqueued => Q + 7,
                    Signal::Observe => Q + 8,
                    Signal::Complete => {
                        D + match role {
                            Gateway => 80,
                            Coordinator => 90,
                            Relay => 100,
                            Receiver => 200,
                        }
                    }
                    Signal::Seal => D + if role == Gateway { 210 } else { 240 },
                    Signal::Sealed => D + if role == Gateway { 230 } else { 260 },
                    Signal::Leave => {
                        D + match role {
                            Gateway => 300,
                            Receiver => 305,
                            Relay => 311,
                            Coordinator => 316,
                        }
                    }
                };
            SignalAt { event, at }
        })
        .collect();
    Ok(Participant {
        id,
        signals,
        exited: offset
            + D
            + match role {
                Gateway => 304,
                Receiver => 310,
                Relay => 315,
                Coordinator => 320,
            },
    })
}
fn session(fresh: bool) -> Result<Session> {
    let mut workers = BTreeMap::new();
    for r in Role::roles(fresh) {
        workers.insert(r, participant(r, fresh)?);
    }
    Ok(Session {
        fresh,
        workers,
        authorized: if fresh { D + 1002 } else { 2 },
    })
}
fn game_fixture(l: &Life, actor: bool, fresh: bool) -> Result<GameLog> {
    let name = if actor { ACTOR } else { OTHER };
    let offset = if fresh { D + 1000 } else { 0 };
    let mut s = State::default();
    let mut rx = vec![];
    let record = |state: &mut State, rx: &mut Vec<Rx>, p, at| -> Result<()> {
        let row = Rx {
            seq: state.seq + 1,
            ecs: 1,
            at,
            packet: Packet::from(&p)?,
        };
        state.apply(&row, &p, actor)?;
        rx.push(row);
        Ok(())
    };
    for p in events::synthetic_pre(actor, fresh) {
        record(&mut s, &mut rx, p, offset + if actor { 300 } else { 100 })?;
    }
    let sample = |s: &State, at| {
        s.observation(
            l,
            actor,
            fresh,
            Body {
                name: name.into(),
                uuid: events::uuid(name),
                entity: s.actor.unwrap(),
                ecs: 1,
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
                coordinates: events::seat(actor).map(f64::to_bits),
                angles: events::direction(actor).map(f32::to_bits),
                held: s.slots.iter().map(|s| s.quantity).collect(),
            },
            offset + at,
        )
    };
    let prepared = sample(&s, if actor { WAIT + 900 } else { WAIT / 2 + 700 })?;
    let pre = sample(&s, WAIT + if actor { 1000 } else { 990 })?;
    let mut tx = vec![];
    let mut enqueue = None;
    if !fresh {
        if actor {
            enqueue = Some(sample(&s, Q - 1)?);
            tx.push(Tx {
                at: Q,
                ecs: 1,
                high: s.seq,
                packet: events::q_packet()?,
            });
        }
        for p in events::synthetic_post(actor) {
            record(&mut s, &mut rx, p, Q + 10)?;
        }
    }
    let post = sample(
        &s,
        if fresh {
            WAIT + 1011
        } else if actor {
            D + 20
        } else {
            D + 120
        },
    )?;
    let final_sample = sample(&s, D + if actor { 220 } else { 250 })?;
    Ok(GameLog {
        source: l.mode,
        prepared,
        pre,
        enqueue,
        post,
        final_sample,
        rx,
        tx,
        maintenance: vec![],
        finish: None,
        deliveries: vec![],
        response: None,
    })
}
fn wire(
    session: &Session,
    role: Role,
    link: Link,
    send: bool,
    at: u64,
    t: &impl Serialize,
) -> Wire {
    let raw = encode(t).unwrap();
    Wire {
        link,
        send,
        inode: session.workers[&role].id.links[&link],
        begin: at,
        end: at,
        count: raw.len(),
        raw,
    }
}
fn applied(at: u64, entries: &[memory::Entry], rev: i64) -> database::Applied {
    database::Applied {
        inputs: entries
            .iter()
            .map(|e| database::Ingest {
                entry: e.clone(),
                started: at,
                ack: at,
                sequence: 1,
            })
            .collect(),
        revision: rev,
        writer: if rev == 3 { 2 } else { 1 },
        begin: at + 2,
        end: at + 3,
        sha256: "unit".into(),
    }
}
#[test]
fn private_loss_original_reconstruction_and_resealed_controls() -> Result<()> {
    for intercept in [false, true] {
        let a = Assignment {
            life: Life::new(Mode::Synthetic)?,
            intercept,
            port: None,
        };
        let l = &a.life;
        let world = World {
            began: 1,
            sessions: [session(false)?, session(true)?],
            survey: stage::Survey::Synthetic {
                source: "local_drop".into(),
                balances: [[2, 0], [1, 1], [1, 1]],
                saved: [1, 1],
                mark: "audit".into(),
            },
            ended: 2 * D + 2000,
        };
        let [s, n] = &world.sessions;
        stage::supervisor(l, &world)?;
        parent_cases(&world, |name, expected, copy| {
            let bytes = encode(&copy)?;
            let digest = hash(bytes.as_bytes());
            let copy = run::seal(bytes.as_bytes(), &digest)?;
            check_order_rejection(name, expected, &digest, stage::supervisor(l, &copy))
        })?;
        let g = &s.worker(Role::Gateway)?.id;
        let mut first = game_fixture(l, true, false)?;
        let partner = game_fixture(l, false, false)?;
        let mut returned = game_fixture(l, true, true)?;
        let other_return = game_fixture(l, false, true)?;
        let intent = encode(&Intent::new(l, g, &first.pre)?)?;
        let grant = Permission {
            committed: WAIT + 1103,
            claimed: WAIT + 1104,
            granted: WAIT + 1105,
            writer: 1,
            actuator: g.clone(),
            sha256: hash(intent.as_bytes()),
            payload: intent,
            revision: 1,
        };
        let ack = Closed {
            gateway: g.nonce.clone(),
            message: l.message.clone(),
            high: 194,
            q: Q,
            finished: Q + 1,
        };
        let reply = Response::new(l, g, Q, Q + 10, Q + 11);
        if !intercept {
            let history = Life::new(Mode::Synthetic)?;
            let entry = memory::Entry::new(
                &history,
                "history",
                "recorded",
                &reply.connection,
                1,
                encode(&reply)?,
            );
            let committed = applied(world.ended, &[entry], 1);
            let stopped = committed.end;
            let replay = database::Replay {
                initial: committed,
                copies: vec![],
                quarantined: vec![],
            };
            history_cases(world.ended, &replay, stopped, |name, copy| {
                let raw = encode(&copy)?;
                let digest = hash(raw.as_bytes());
                let copy = run::seal(raw.as_bytes(), &digest)?;
                check_order_rejection(
                    name,
                    "history outside collection",
                    &digest,
                    history_window(world.ended, &copy, stopped),
                )
            })?;
        }
        let resolution = Resolution::inspect(
            l,
            g,
            ack.clone(),
            (!intercept).then_some(reply.clone()),
            Cut {
                message: l.message.clone(),
                deadline: D,
                observed: D,
            },
        )?;
        let versions = participant_only(l, g, &first.pre, &first.post, &returned.pre, &resolution)?;
        let mut c = database::Coordinator {
            wires: vec![],
            acquired: WAIT + 995,
            applied: vec![
                applied(WAIT + 1100, &versions[0].1, 1),
                applied(D + 50, &versions[1].1, 2),
            ],
            claims: vec!["Claimed".into(), "AlreadyClaimed".into()],
            refusals: versions[1].0.refusals()?,
            closed: Some(Q + 5),
            resolution: Some(resolution),
        };
        let mut recovered = database::Coordinator {
            wires: vec![],
            acquired: D + WAIT + 1995,
            applied: vec![applied(D + WAIT + 2100, &versions[2].1, 3)],
            claims: vec!["Fenced".into(), "PriorEpoch".into()],
            refusals: versions[1]
                .0
                .refusals()?
                .into_iter()
                .chain(versions[2].0.refusals()?)
                .collect(),
            closed: None,
            resolution: None,
        };
        let mut relay = RelayLog {
            input: vec![],
            output: vec![],
            disposition: Q + 15,
            discarded: intercept.then(|| encode(&reply).unwrap()),
        };
        use Link::*;
        use Role::*;
        macro_rules! cross {
            ($s:expr,$l:expr,$role:expr,$src:expr,$peer:expr,$dst:expr,$at:expr,$body:expr) => {
                $src.push(wire($s, $role, $l, true, $at, $body));
                $dst.push(wire($s, $peer, $l, false, $at + 1, $body));
            };
        }
        cross!(
            s,
            Control,
            Coordinator,
            c.wires,
            Gateway,
            first.deliveries,
            WAIT + 1110,
            &grant
        );
        cross!(
            s,
            Control,
            Gateway,
            first.deliveries,
            Coordinator,
            c.wires,
            Q + 2,
            &ack
        );
        cross!(
            s,
            Own,
            Gateway,
            first.deliveries,
            Coordinator,
            c.wires,
            WAIT + 1010,
            &first.pre
        );
        cross!(
            s,
            Own,
            Gateway,
            first.deliveries,
            Coordinator,
            c.wires,
            D + 22,
            &first.post
        );
        cross!(
            n,
            Own,
            Gateway,
            returned.deliveries,
            Coordinator,
            recovered.wires,
            D + WAIT + 2010,
            &returned.pre
        );
        cross!(
            s,
            In,
            Gateway,
            first.deliveries,
            Relay,
            relay.input,
            WAIT + 1002,
            &Pulse::Before
        );
        cross!(
            s,
            In,
            Gateway,
            first.deliveries,
            Relay,
            relay.input,
            Q + 12,
            &reply
        );
        first.response = Some(Emission {
            trigger: first.rx[196].clone(),
            result: first.deliveries.last().unwrap().clone(),
        });
        cross!(
            s,
            In,
            Gateway,
            first.deliveries,
            Relay,
            relay.input,
            D + 2,
            &Pulse::After
        );
        cross!(
            s,
            Out,
            Relay,
            relay.output,
            Coordinator,
            c.wires,
            WAIT + 1004,
            &Pulse::Before
        );
        if !intercept {
            cross!(
                s,
                Out,
                Relay,
                relay.output,
                Coordinator,
                c.wires,
                Q + 16,
                &reply
            );
        }
        cross!(
            s,
            Out,
            Relay,
            relay.output,
            Coordinator,
            c.wires,
            D + 4,
            &Pulse::After
        );
        let m = Archives {
            first,
            partner,
            returned,
            other_return,
            coordinator: c,
            resumed: recovered,
            relay,
        };
        assert_eq!(state_proof(&a, &world, &m)?.0, versions);
        journal::exercise(&world, &m, Q, D)?;
        negative(&a, &world, &m, &versions)?;
    }
    Ok(())
}

#[test]
fn private_loss_sealed_tail_and_ordered_peer_departure() -> Result<()> {
    use azalea::{
        account::Account,
        core::entity_id::MinecraftEntityId as Id,
        protocol::packets::game::{
            ClientboundPlayerInfoRemove, ClientboundRemoveEntities, ServerboundClientTickEnd,
            ServerboundSetCarriedItem,
        },
    };
    use events::{Finish, Incoming, Outgoing};
    // 実機終了の再読関数だけに専用入力を渡し、取得・登録・判定は行わない。
    let a = example()?;
    let s = session(false)?;
    let mut log = game_fixture(&a.life, false, false)?;
    let mut state = game(&a.life, &log, false, false, None)?;
    let remove = Incoming::RemoveEntities(ClientboundRemoveEntities {
        entity_ids: vec![Id(21)],
    });
    let unlist = Incoming::PlayerInfoRemove(ClientboundPlayerInfoRemove {
        profile_ids: vec![Account::offline(ACTOR).uuid()],
    });
    let row = |seq, at, p| -> Result<Rx> {
        Ok(Rx {
            seq,
            at,
            ecs: 1,
            packet: Packet::from(p)?,
        })
    };
    let first = row(state.seq + 1, D + 301, &remove)?;
    assert!(state.clone().apply(&first, &remove, false).is_err());
    state.sealed = true;
    assert!(state.clone().apply(&first, &remove, true).is_err());
    state.apply(&first, &remove, false)?;
    log.rx.push(first);
    let duplicate = row(state.seq + 1, D + 302, &remove)?;
    assert!(state.clone().apply(&duplicate, &remove, false).is_err());
    for packet in [&unlist, &remove] {
        let rx = row(state.seq + 1, D + 303, packet)?;
        state.apply(&rx, packet, false)?;
        log.rx.push(rx);
    }
    assert!(
        state
            .clone()
            .apply(&row(state.seq + 1, D + 303, &remove)?, &remove, false)
            .is_err()
    );
    log.maintenance.push(Tx {
        high: state.seq,
        at: D + 304,
        ecs: 1,
        packet: Packet::from(&Outgoing::ClientTickEnd(ServerboundClientTickEnd))?,
    });
    log.source = Mode::Physical;
    log.finish = Some(Finish {
        requested: D + 305,
        disconnected: D + 306,
        stopped: D + 307,
        received: state.seq,
        actions: 0,
        maintenance: 1,
        errors: 0,
        reason: None,
    });
    finish(&s, Role::Receiver, &log, &state)?;
    let mut selecting = log.clone();
    let set = |slot| {
        Packet::from(&Outgoing::SetCarriedItem(ServerboundSetCarriedItem {
            slot,
        }))
    };
    selecting.maintenance[0] = Tx {
        at: selecting.prepared.at + 1,
        high: selecting.prepared.high,
        ecs: 1,
        packet: set(0)?,
    };
    finish(&s, Role::Receiver, &selecting, &state)?;
    selecting.maintenance[0].packet = set(1)?;
    assert!(finish(&s, Role::Receiver, &selecting, &state).is_err());
    selecting.maintenance[0].packet = set(0)?;
    selecting.maintenance[0].at = s.worker(Role::Receiver)?.time(Signal::Ready)? + 1;
    assert!(finish(&s, Role::Receiver, &selecting, &state).is_err());
    let mut early = state.clone();
    early.peer_untracked = Some(D + 299);
    assert!(finish(&s, Role::Receiver, &log, &early).is_err());
    for n in 0..7 {
        let mut bad = log.clone();
        let end = bad.finish.as_mut().unwrap();
        match n {
            0 => end.errors = 1,
            1 => end.reason = Some("server".into()),
            2 => end.disconnected = D + 299,
            3 => end.received -= 1,
            4 => bad.maintenance[0].packet = events::q_packet()?,
            5 => bad.maintenance[0].at = D + 308,
            _ => bad.finish = None,
        }
        assert!(finish(&s, Role::Receiver, &bad, &state).is_err());
    }
    Ok(())
}
