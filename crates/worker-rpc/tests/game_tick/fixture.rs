use super::*;
use std::sync::OnceLock;
use worker_rpc::wire::{AgentScope, EpochFence, WorldBinding};

pub const MS: u64 = 1_000_000;
pub const MAX: u64 = 9_007_199_254_740_991;
pub const L: u64 = 10_000_000_000_000_000;
pub const P: u64 = 20_000 * MS;
pub const END: u64 = 24_000 * MS;
pub const MAX_DURATION: u64 = 240_000 * MS;

pub fn contracts() -> &'static Contracts {
    static INSTANCE: OnceLock<Contracts> = OnceLock::new();
    INSTANCE.get_or_init(|| Contracts::new().unwrap())
}

pub fn profile() -> Profile {
    Profile {
        revision: "78a398a077bf4dbc74e42f718a9b042478a47a65".into(),
        source_tree: "66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659".into(),
        lock: "c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4".into(),
        executable: "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9".into(),
        input_config: "8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf".into(),
        effective_config: "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e".into(),
        client_revision: "d9735f79bb9837503eb4e72af2090d8c1ed2aee7".into(),
        client_lock: "6aec4c6ab16e7243da337c1f2685c664dc235ce04b3d1300710f13d6f89949a9".into(),
        java_version: "26.3".into(),
        protocol: 777,
        rate_bits: 0x41a00000,
        step_ns: 50_000_000,
        frozen: false,
        steps: 0,
        sprint: false,
        initial_count: 0,
        initial_age: 0,
        initial_world_ms: 0,
        fresh_world: true,
    }
}

pub fn controls() -> Controls {
    let closed = |name: &str| Proof::Closed(format!("local-{name}"));
    Controls {
        ticker: closed("ticker"),
        overworld: closed("world"),
        configuration: closed("config"),
        writers: closed("writes"),
        management: closed("peers"),
        commands: closed("commands"),
        plugins: closed("plugins"),
        packs: closed("datapacks"),
        tests: closed("test"),
        timing: closed("time"),
    }
}

pub fn scope() -> Scope {
    Scope {
        domain: Domain {
            host: "h".into(),
            os_boot: "os".into(),
            time_namespace: "ns".into(),
            clock: ClockSource::Monotonic,
            precision: Precision::Nanosecond,
        },
        pid: 117,
        process_start: 1004,
        world: WorldBinding {
            world_id: "w".into(),
            world_epoch: Some(0),
            world_boot_id: "fresh".into(),
        },
        agent: AgentScope {
            agent_id: "nov".into(),
            branch_id: "local".into(),
        },
        run: "r".into(),
        fence: EpochFence {
            writer_epoch: Some(2),
            embodiment_epoch: Some(3),
            goal_epoch: Some(4),
        },
        body: "avatar".into(),
        gateway_boot: "gw".into(),
        receiver: "player".into(),
        connection: "c".into(),
        login: "login".into(),
        entity: 55,
        ecs_generation: 81,
        own: Source {
            id: "hud".into(),
            boot: "hud-1".into(),
        },
        coordinator: Source {
            id: "core".into(),
            boot: "core-2".into(),
        },
    }
}

pub fn plan() -> Plan {
    Plan {
        expected: scope(),
        controls: controls(),
        profile: profile(),
        before_spawn: Reading::Ns(L),
        guarantee_ns: L + MAX_DURATION + 1,
    }
}

pub fn launch() -> Launch {
    Launch {
        actual: scope(),
        profile: profile(),
        controls: controls(),
    }
}

pub fn payload() -> Value {
    json!({
        "schema_version":2,"kind":"action_intent","record_id":"record",
        "identity":{"agent_id":"nov","branch_id":"local","run_id":"r"},
        "source":{"source_id":"core","source_boot_id":"core-2","source_seq":312},
        "state":{"agent_id":"nov","branch_id":"local","state_revision":29,"writer_epoch":2,
            "model_bundle_id":"ref","config_digest":sha256(b"local")},
        "clock":{"world_id":"w","world_epoch":0,"world_boot_id":"fresh","game_tick":399,
            "world_sim_time_ms":19950,"core_step":17,"sim_time_ms":1700,
            "received_at":"2026-12-18T10:00:00.120Z"},
        "action_id":"use","step_id":"a","parent_intent_id":"meal","goal_ref":"goal",
        "embodiment_epoch":3,"goal_epoch":4,
        "not_before_game_tick":399,"expires_game_tick":481,"lease_duration_ms":300,"command_ttl_ms":4000,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[],"retry_policy":"reconcile_before_retry"
    })
}

pub fn envelope(json: Vec<u8>) -> Envelope {
    Envelope {
        schema_id: "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent".into(),
        schema_digest: "sha256:caa760b8c111957217d5bdcaf86e3e6c0d76259c0ed020f06f95e490ad553926"
            .into(),
        payload_sha256: sha256(&json),
        payload_utf8_json: json,
    }
}

pub fn wire(value: Value) -> Vec<u8> {
    envelope(serde_json::to_vec(&value).unwrap()).encode_to_vec()
}

pub fn login() -> Packet {
    Packet::Login {
        entity: 55,
        dimension: "minecraft:overworld".into(),
        survival: true,
    }
}

pub fn state() -> Packet {
    Packet::TickingState {
        rate_bits: 0x41a00000,
        frozen: false,
    }
}

pub fn update() -> Update {
    Update {
        dimension: Some("minecraft:overworld".into()),
        total_ticks: 6_123,
        partial_bits: 0,
        rate_bits: 0x3f800000,
    }
}

pub fn individual(g: u64) -> Packet {
    Packet::SetTime {
        game_time: g,
        updates: vec![update()],
    }
}

pub fn period(g: u64) -> Packet {
    Packet::SetTime {
        game_time: g,
        updates: vec![],
    }
}

pub struct Run {
    pub session: Session,
    pub host: Monitor,
    pub receiver: Receiver,
    pub issuer: Issuer,
    pub current_launch: Launch,
    pub cut: Cut,
    pub saved: Vec<u8>,
}

pub fn start(precision: Precision, horizon: u64) -> Run {
    let mut p = plan();
    let mut l = launch();
    p.expected.domain.precision = precision;
    l.actual.domain.precision = precision;
    if precision == Precision::FloorMillisecond {
        p.before_spawn = Reading::FloorMs(L / MS);
    }
    p.guarantee_ns = L + horizon;
    let (reg, host, receiver, issuer) = Registration::prepare(p).unwrap();
    let session = reg.activate(&host, &l).unwrap();
    Run {
        session,
        host,
        receiver,
        issuer,
        current_launch: l,
        cut: Cut::default(),
        saved: vec![],
    }
}

pub fn fresh() -> Run {
    start(Precision::Nanosecond, MAX_DURATION)
}

pub fn selected(value: Value) -> Run {
    let mut r = fresh();
    r.initial();
    r.bind(wire(value)).unwrap();
    r
}

impl Run {
    pub fn at(&self, offset: u64) -> Reading {
        match self.current_launch.actual.domain.precision {
            Precision::Nanosecond => Reading::Ns(L + offset),
            Precision::FloorMillisecond => Reading::FloorMs((L + offset) / MS),
        }
    }

    pub fn row(&self, offset: u64, packet: Packet) -> Receipt {
        let seq = self.cut.received + 1;
        Receipt {
            scope: self.current_launch.actual.clone(),
            seq,
            batch: seq,
            index: 1,
            at: self.at(offset),
            packet,
        }
    }

    pub fn push(&mut self, offset: u64, packet: Packet) -> Result<(), Error> {
        let r = self.row(offset, packet);
        self.session.receive(&self.receiver, &r)?;
        self.cut.received = r.seq;
        self.cut.processed = r.seq;
        match r.packet {
            Packet::Login { .. } => self.cut.login_seq = Some(r.seq),
            Packet::SetTime { game_time, .. } => {
                self.cut.carrier = Some(Carrier {
                    seq: r.seq,
                    game_time,
                })
            }
            _ => (),
        }
        Ok(())
    }

    pub fn ready(&mut self, offset: u64) {
        for p in [login(), state(), Packet::TickingStep(0)] {
            self.push(offset, p).unwrap();
        }
    }

    pub fn initial(&mut self) {
        self.ready(19_870 * MS);
        self.push(19_890 * MS, individual(398)).unwrap();
        self.push(19_950 * MS, period(399)).unwrap();
        self.push(19_955 * MS, Packet::Other).unwrap();
    }

    pub fn next(&mut self) {
        self.push(20_950 * MS, period(419)).unwrap();
        self.push(20_950 * MS, Packet::Other).unwrap();
    }

    pub fn current(&self, offset: u64) -> Boundary {
        Boundary {
            current: self.current_launch.clone(),
            at: self.at(offset),
            exclusive: true,
            cut: self.cut,
        }
    }

    pub fn sample(&mut self, offset: u64) -> Result<Sample, Error> {
        self.session.sample(&self.host, &self.current(offset))
    }

    pub fn choice(&self, bytes: &[u8]) -> Choice {
        Choice {
            scope: self.current_launch.actual.clone(),
            at: self.at(P),
            cut: Cut {
                received: 6,
                processed: 6,
                login_seq: Some(1),
                carrier: Some(Carrier {
                    seq: 5,
                    game_time: 399,
                }),
            },
            record_id: "record".into(),
            action_id: "use".into(),
            step_id: "a".into(),
            parent_intent_id: "meal".into(),
            goal_ref: Some("goal".into()),
            source_seq: 312,
            revision: 29,
            model: "ref".into(),
            config_digest: sha256(b"local"),
            world_sim_time_ms: 19_950,
            core_step: 17,
            sim_time_ms: 1700,
            received_at: "2026-12-18T10:00:00.120Z".into(),
            wire_sha256: sha256(bytes),
        }
    }

    pub fn bind(&mut self, bytes: Vec<u8>) -> Result<(), Error> {
        self.session
            .select(&self.host, &self.current(P), &self.choice(&bytes))?;
        self.session.bind(&self.host, contracts(), &bytes)?;
        self.saved = bytes;
        Ok(())
    }

    pub fn check(&mut self, offset: u64, end: Option<u64>) -> Result<Assessment, Error> {
        self.session.check(
            &self.host,
            &self.current(offset),
            Request {
                issuer: &self.issuer,
                scope: &self.current_launch.actual,
                bytes: &self.saved,
            },
            end.map(|t| L + t),
        )
    }

    pub fn finish(&mut self, offset: u64, entry: &Assessment) -> Result<Finished, Error> {
        self.session.finish(
            &self.host,
            &self.current(offset),
            Request {
                issuer: &self.issuer,
                scope: &self.current_launch.actual,
                bytes: &self.saved,
            },
            entry,
        )
    }
}
