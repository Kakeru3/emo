//! 外部入出力を持たない合成の起動証拠、受信値、選択索引と保存原文。
use super::*;
use worker_rpc::wire::{AgentScope, EpochFence, WorldBinding};

fn scope() -> Scope {
    Scope {
        domain: Domain {
            host: "private".into(),
            os_boot: "host-a".into(),
            time_namespace: "time-a".into(),
            clock: ClockSource::Monotonic,
            precision: Precision::Nanosecond,
        },
        pid: 271,
        process_start: 333,
        world: WorldBinding {
            world_id: "new".into(),
            world_boot_id: "one".into(),
            world_epoch: Some(1),
        },
        agent: AgentScope {
            agent_id: "sample".into(),
            branch_id: "demo".into(),
        },
        run: "run-a".into(),
        fence: EpochFence {
            writer_epoch: Some(6),
            embodiment_epoch: Some(2),
            goal_epoch: Some(1),
        },
        body: "body-a".into(),
        gateway_boot: "gw-a".into(),
        receiver: "owner".into(),
        connection: "java-a".into(),
        login: "login-a".into(),
        entity: 13,
        ecs_generation: 24,
        own: Source {
            id: "actor".into(),
            boot: "client-a".into(),
        },
        coordinator: Source {
            id: "coord".into(),
            boot: "coord-a".into(),
        },
    }
}

fn controls() -> Controls {
    let proof = |id: &str| Proof::Closed(format!("synthetic-{id}"));
    Controls {
        ticker: proof("dedicated"),
        overworld: proof("world"),
        configuration: proof("files"),
        writers: proof("writes"),
        management: proof("peers"),
        commands: proof("commands"),
        plugins: proof("plugins"),
        packs: proof("functions"),
        tests: proof("no-tests"),
        timing: proof("clock"),
    }
}

fn launch() -> Launch {
    Launch {
        actual: scope(),
        controls: controls(),
        profile: Profile::fixed(),
    }
}

pub struct Example {
    pub host: Monitor,
    pub receiver: Receiver,
    pub issuer: Issuer,
    pub session: Session,
    pub current: Boundary,
    pub saved: Vec<u8>,
    pub receipts: Vec<Value>,
}

pub fn start() -> Result<Example, Error> {
    let plan = Plan {
        expected: scope(),
        before_spawn: Reading::Ns(L),
        guarantee_ns: L + 240_000 * MS,
        profile: Profile::fixed(),
        controls: controls(),
    };
    let (reg, host, receiver, issuer) = Registration::prepare(plan).map_err(Error::Lost)?;
    let current = Boundary {
        current: launch(),
        at: Reading::Ns(L),
        exclusive: true,
        cut: Cut::default(),
    };
    let session = reg.activate(&host, &current.current)?;
    Ok(Example {
        host,
        receiver,
        issuer,
        session,
        current,
        saved: vec![],
        receipts: vec![],
    })
}

pub fn individual(game_time: u64) -> Packet {
    Packet::SetTime {
        game_time,
        updates: vec![Update {
            dimension: Some("minecraft:overworld".into()),
            total_ticks: 1450,
            partial_bits: 0,
            rate_bits: 1_f32.to_bits(),
        }],
    }
}

pub fn periodic(game_time: u64) -> Packet {
    Packet::SetTime {
        game_time,
        updates: vec![],
    }
}

impl Example {
    pub fn receive(&mut self, offset: u64, packet: Packet) -> Result<(), Error> {
        let seq = self.current.cut.received + 1;
        let at = L + offset;
        let mut cut = self.current.cut;
        let (event, g) = match &packet {
            Packet::Login { .. } => {
                cut.login_seq = Some(seq);
                ("Login", None)
            }
            Packet::TickingState { .. } => ("TickingState", None),
            Packet::TickingStep(_) => ("TickingStep", None),
            Packet::SetTime { game_time, updates } => {
                cut.carrier = Some(Carrier {
                    seq,
                    game_time: *game_time,
                });
                (
                    if updates.is_empty() {
                        "Periodic"
                    } else {
                        "Individual"
                    },
                    Some(*game_time),
                )
            }
            Packet::Other => ("Other", None),
            Packet::UnknownTime => ("Unknown", None),
        };
        self.receipts.push(
            json!({"event":event,"seq":seq,"at_ns":at.to_string(),"game_time":g,
            "upper":self.session.forecast()?.upper(at)}),
        );
        self.session.receive(
            &self.receiver,
            &Receipt {
                scope: scope(),
                seq,
                batch: seq,
                index: 1,
                at: Reading::Ns(at),
                packet,
            },
        )?;
        cut.received = seq;
        cut.processed = seq;
        self.current.cut = cut;
        Ok(())
    }

    pub fn login(&mut self, offset: u64) -> Result<(), Error> {
        self.receive(
            offset,
            Packet::Login {
                entity: 13,
                dimension: "minecraft:overworld".into(),
                survival: true,
            },
        )?;
        self.receive(
            offset,
            Packet::TickingState {
                rate_bits: 20_f32.to_bits(),
                frozen: false,
            },
        )?;
        self.receive(offset, Packet::TickingStep(0))
    }

    pub fn choose(&mut self, c: &Contracts, x: u64) -> Result<(), Error> {
        let config = sha256(b"demo");
        let utc = "2026-12-18T10:20:30Z";
        let payload = json!({
            "schema_version":2,"kind":"action_intent","record_id":"intent-a",
            "identity":{"agent_id":"sample","branch_id":"demo","run_id":"run-a"},
            "source":{"source_id":"coord","source_boot_id":"coord-a","source_seq":37},
            "state":{"agent_id":"sample","branch_id":"demo","writer_epoch":6,"state_revision":34,
                "model_bundle_id":"reference","config_digest":config},
            "clock":{"world_id":"new","world_boot_id":"one","world_epoch":1,
                "game_tick":399,"world_sim_time_ms":19950,"core_step":17,"sim_time_ms":1700,
                "received_at":utc},
            "embodiment_epoch":2,"goal_epoch":1,"action_id":"action-a","step_id":"step-a",
            "parent_intent_id":"parent-a","goal_ref":"meal",
            "not_before_game_tick":399,"expires_game_tick":x,"command_ttl_ms":4000,"lease_duration_ms":300,
            "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
            "preconditions":[],"retry_policy":"reconcile_before_retry"
        });
        self.saved = worker_rpc::envelope(c, INTENT, payload.to_string().into_bytes())
            .map_err(|_| Error::Rejected(Rejection::Envelope))?
            .encode_to_vec();
        let choice = Choice {
            scope: scope(),
            at: Reading::Ns(L + P),
            cut: Cut {
                received: 6,
                processed: 6,
                login_seq: Some(1),
                carrier: Some(Carrier {
                    seq: 5,
                    game_time: 399,
                }),
            },
            record_id: "intent-a".into(),
            action_id: "action-a".into(),
            step_id: "step-a".into(),
            parent_intent_id: "parent-a".into(),
            goal_ref: Some("meal".into()),
            source_seq: 37,
            revision: 34,
            model: "reference".into(),
            config_digest: config,
            world_sim_time_ms: 19950,
            core_step: 17,
            sim_time_ms: 1700,
            received_at: utc.into(),
            wire_sha256: sha256(&self.saved),
        };
        self.current.at = Reading::Ns(L + P);
        self.session.select(&self.host, &self.current, &choice)?;
        self.session.bind(&self.host, c, &self.saved)
    }
}
