use super::*;
use std::sync::OnceLock;

pub const MS: u64 = 1_000_000;
pub const L: u64 = 12_345_678_901;
pub const I: u64 = L + 19_950 * MS;
pub const J: u64 = L + 19_954 * MS;
pub const C: u64 = L + 19_960 * MS;
pub const P: u64 = L + 20_012 * MS + MS / 2;
pub const H: u64 = L + 25_001 * MS + MS / 2;
pub const B: u64 = L + 24_000 * MS;
pub const NEXT: u64 = L + 20_950 * MS;
pub const UTC: &str = "2026-12-18T09:31:02.123Z";

pub fn contracts() -> &'static Contracts {
    static CONTRACTS: OnceLock<Contracts> = OnceLock::new();
    CONTRACTS.get_or_init(|| Contracts::new().unwrap())
}

pub fn binding() -> Binding {
    Binding {
        scope: AgentScope {
            agent_id: "solo".into(),
            branch_id: "branch-A".into(),
        },
        run: "run-6".into(),
        fence: EpochFence {
            writer_epoch: Some(11),
            embodiment_epoch: Some(22),
            goal_epoch: Some(33),
        },
        world: WorldBinding {
            world_id: "valley".into(),
            world_epoch: Some(4),
            world_boot_id: "winter".into(),
        },
        gateway_boot: "gw-7".into(),
        receiver: "receiver-9".into(),
        connection: "java-19".into(),
        login: "login-20".into(),
        reservation: "hold-5".into(),
        body: "body-A".into(),
        domain: "monotonic-A".into(),
    }
}

pub fn operation() -> Operation {
    Operation {
        message_id: "msg-73".into(),
        record_id: "intent-3".into(),
        action_id: "apple".into(),
        step_id: "eat".into(),
        parent_intent_id: "lunch".into(),
        goal_ref: "meal".into(),
    }
}

pub fn scope() -> t::Scope {
    let b = binding();
    t::Scope {
        domain: t::Domain {
            host: "host-a".into(),
            os_boot: "os-82".into(),
            time_namespace: "ns-7".into(),
            clock: t::ClockSource::Monotonic,
            precision: t::Precision::Nanosecond,
        },
        pid: 771,
        process_start: 702,
        world: b.world,
        agent: b.scope,
        run: b.run,
        fence: b.fence,
        body: b.body,
        gateway_boot: b.gateway_boot,
        receiver: b.receiver,
        connection: b.connection,
        login: b.login,
        entity: 42,
        ecs_generation: 27,
        own: t::Source {
            id: "own".into(),
            boot: "own-b".into(),
        },
        coordinator: t::Source {
            id: "writer".into(),
            boot: "writer-b".into(),
        },
    }
}

pub fn launch() -> t::Launch {
    use t::Proof::Closed;
    t::Launch {
        actual: scope(),
        profile: t::Profile::fixed(),
        controls: t::Controls {
            ticker: Closed("ticker".into()),
            overworld: Closed("world".into()),
            configuration: Closed("config".into()),
            writers: Closed("writers".into()),
            management: Closed("peers".into()),
            commands: Closed("commands".into()),
            plugins: Closed("plugins".into()),
            packs: Closed("packs".into()),
            tests: Closed("tests".into()),
            timing: Closed("timing".into()),
        },
    }
}

pub fn plan() -> t::Plan {
    t::Plan {
        expected: scope(),
        profile: t::Profile::fixed(),
        controls: launch().controls,
        before_spawn: t::Reading::Ns(L),
        guarantee_ns: H,
    }
}

pub fn registration() -> b::Registration {
    let registry = Registry::default();
    b::Registration {
        clock: scope().domain,
        clock_id: "monotonic-A".into(),
        binding: binding(),
        coordinator: registry.peer(Role::Coordinator, "writer"),
        gateway: registry.peer(Role::Gateway, "gate"),
        registry,
    }
}

pub fn cursor(own: bool, seq: u64) -> StreamCursor {
    StreamCursor {
        world_id: "valley".into(),
        world_boot_id: "winter".into(),
        world_epoch: Some(4),
        source_id: if own { "own" } else { "writer" }.into(),
        source_boot_id: if own { "own-b" } else { "writer-b" }.into(),
        source_seq: Some(seq),
    }
}

pub fn sync(seq: u64, at: u64, tick: u64, source: u64) -> Sync {
    Sync {
        cursor: cursor(true, source),
        domain: "monotonic-A".into(),
        login: "login-20".into(),
        connection: "java-19".into(),
        ingress: seq,
        received_ns: at,
        tick,
        world_ms: tick * 50,
    }
}

pub fn reading(seq: u64) -> Reading {
    Reading {
        binding: binding(),
        ingress: seq,
        sync: Some(sync(5, I, 399, 51)),
        signal: Signal::OtherSample,
        facts: Some(Facts {
            body_revision: 79,
            alive: true,
            ordinary_survival: true,
            can_act: true,
            food: 13,
            inventory: "bag".into(),
            owner: "solo".into(),
            inventory_revision: 61,
            selected_slot: 40,
            main_hand: true,
            item: "minecraft:apple".into(),
            ordinary_stack: true,
            count: 3,
            off_hand_empty: true,
            goal: "meal".into(),
            goal_revision: 34,
            active: true,
        }),
    }
}

pub fn boundary(now: u64, reading: &Reading) -> t::Boundary {
    let s = reading.sync.as_ref().unwrap();
    t::Boundary {
        current: launch(),
        at: t::Reading::Ns(now),
        exclusive: true,
        cut: t::Cut {
            received: reading.ingress,
            processed: reading.ingress,
            login_seq: Some(1),
            carrier: Some(t::Carrier {
                seq: s.ingress,
                game_time: s.tick,
            }),
        },
    }
}

pub fn arrival(seq: u64, at: u64, packet: t::Packet) -> b::Arrival {
    b::Arrival {
        receipt: t::Receipt {
            scope: scope(),
            seq,
            at: t::Reading::Ns(at),
            packet,
            batch: seq,
            index: 1,
        },
        cursor: None,
    }
}

pub fn initial() -> Vec<b::Arrival> {
    use t::Packet::*;
    let mut rows = vec![
        arrival(
            1,
            L + 100 * MS,
            Login {
                entity: 42,
                dimension: "minecraft:overworld".into(),
                survival: true,
            },
        ),
        arrival(
            2,
            L + 105 * MS,
            TickingState {
                rate_bits: 20_f32.to_bits(),
                frozen: false,
            },
        ),
        arrival(3, L + 105 * MS, TickingStep(0)),
        arrival(
            4,
            L + 19_890 * MS,
            SetTime {
                game_time: 398,
                updates: vec![t::Update {
                    dimension: Some("minecraft:overworld".into()),
                    total_ticks: 71_287,
                    partial_bits: 0,
                    rate_bits: 1_f32.to_bits(),
                }],
            },
        ),
        arrival(
            5,
            I,
            SetTime {
                game_time: 399,
                updates: vec![],
            },
        ),
        arrival(6, L + 19_953 * MS, Other),
    ];
    rows[4].cursor = Some(cursor(true, 51));
    rows
}

pub fn other(previous: &Reading, at: u64, signal: Signal) -> b::Observation {
    let mut reading = previous.clone();
    reading.ingress += 1;
    reading.signal = signal;
    b::Observation {
        arrival: arrival(reading.ingress, at, t::Packet::Other),
        reading,
    }
}

pub fn periodic(seq: u64, at: u64) -> b::Observation {
    let mut reading = reading(seq);
    reading.sync = Some(sync(seq, at, 419, 58));
    let mut arrival = arrival(
        seq,
        at,
        t::Packet::SetTime {
            game_time: 419,
            updates: vec![],
        },
    );
    arrival.cursor = Some(cursor(true, 58));
    b::Observation { arrival, reading }
}

pub fn batch(rows: &mut [b::Observation]) {
    let batch = rows[0].arrival.receipt.seq;
    for (i, row) in rows.iter_mut().enumerate() {
        row.arrival.receipt.batch = batch;
        row.arrival.receipt.index = 1 + i as u64;
    }
}

#[derive(Clone)]
pub struct Host {
    pub writer: Peer,
    pub gate: Peer,
    pub binding: Binding,
}

impl Host {
    pub fn current(&self, now: u64, status: Status, reading: &Reading) -> Current {
        Current {
            now_ns: Some(now),
            domain: "monotonic-A".into(),
            writer: self.writer.clone(),
            authority: self.binding.clone(),
            operation: operation(),
            readable: true,
            authorized: true,
            database: true,
            coordinator: true,
            paused: false,
            cancel: false,
            catchup_cycles: Some(0),
            lag_ms: Some(0),
            limit_ns: None,
            status,
            reading: reading.clone(),
            exclusive: true,
            opportunity: true,
        }
    }

    pub fn call<'a>(&'a self, request: &'a Request<Vec<u8>>, deadline_ns: u64) -> Call<'a> {
        Call {
            from: &self.writer,
            to: &self.gate,
            binding: &self.binding,
            deadline_ns,
            request,
        }
    }

    pub fn reply<'a>(&'a self, request: &'a [u8], ack: &'a [u8], deadline_ns: u64) -> Event<'a> {
        Event::Reply(Reply {
            from: &self.gate,
            to: &self.writer,
            binding: &self.binding,
            request,
            ack,
            deadline_ns,
        })
    }
}

pub fn rpc(bytes: &[u8], remaining_ms: u64) -> Request<Vec<u8>> {
    let mut request = Request::new(bytes.to_vec());
    request
        .metadata_mut()
        .insert("grpc-timeout", format!("{remaining_ms}m").parse().unwrap());
    request
}
