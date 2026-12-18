use super::*;
use emo_contracts::Contracts;
use std::sync::OnceLock;
use worker_rpc::wire::{AgentScope, EpochFence, StreamCursor, WorldBinding};

pub const MS: u64 = 1_000_000;
pub const MAX: u64 = (1 << 53) - 1;
pub const RPC: u64 = 1_000 * MS;

pub fn contracts() -> &'static Contracts {
    static C: OnceLock<Contracts> = OnceLock::new();
    C.get_or_init(|| Contracts::new().unwrap())
}

pub fn intent() -> Value {
    json!({
        "schema_version":2,"kind":"action_intent","record_id":"intent-30",
        "identity":{"agent_id":"one","branch_id":"east","run_id":"A"},
        "source":{"source_id":"choose","source_boot_id":"choose-9","source_seq":30},
        "action_id":"apple","step_id":"act","parent_intent_id":"meal","goal_ref":"eat",
        "state":{"agent_id":"one","branch_id":"east","state_revision":40,
            "writer_epoch":0,"model_bundle_id":"reference","config_digest":sha256(b"test")},
        "clock":{"world_id":"test","world_epoch":0,"world_boot_id":"local",
            "game_tick":50,"world_sim_time_ms":322,"core_step":9,"sim_time_ms":900,
            "received_at":"2026-12-07T00:00:00Z"},
        "embodiment_epoch":0,"goal_epoch":0,"lease_duration_ms":300,
        "not_before_game_tick":50,"expires_game_tick":100,"command_ttl_ms":4000,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[
            {"resource_type":"goal","resource_id":"eat","revision":17},
            {"resource_type":"body","resource_id":"self","revision":22},
            {"resource_type":"inventory","resource_id":"bag","revision":19}
        ],"retry_policy":"reconcile_before_retry"
    })
}

pub fn encode(bytes: Vec<u8>) -> Vec<u8> {
    Envelope {
        schema_id: INTENT.into(),
        schema_digest: contracts().schema_digest(INTENT).unwrap().into(),
        payload_sha256: sha256(&bytes),
        payload_utf8_json: bytes,
    }
    .encode_to_vec()
}

pub fn bytes(value: Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

fn cursor(id: &str, seq: u64) -> StreamCursor {
    StreamCursor {
        world_id: "test".into(),
        world_epoch: Some(0),
        world_boot_id: "local".into(),
        source_id: id.into(),
        source_boot_id: format!("{id}-9"),
        source_seq: Some(seq),
    }
}

pub fn seal(row: &mut Stored) {
    row.row.state = bytes(row.row.state_value());
    row.original = bytes(row.row.record_value());
    row.head = Head {
        id: row.row.id.clone(),
        revision: row.row.revision,
        digest: sha256(&row.original),
    };
}

pub fn next(row: &Stored, kind: Kind, status: Status, at: u64) -> Stored {
    let mut candidate = row.clone();
    let r = &mut candidate.row;
    r.parent = Some(row.head.clone());
    r.revision += 1;
    r.id = format!("commit-{}", r.revision);
    r.kind = kind;
    r.status = status;
    r.outbox = None;
    r.committed_ns = Some(at);
    r.step += u64::from(kind != Kind::Control);
    r.sim_ms = r.step * 100;
    seal(&mut candidate);
    candidate
}

#[derive(Clone)]
pub struct Peers {
    pub c: Peer,
    pub g: Peer,
    pub binding: Binding,
}

impl Peers {
    pub fn call<'a>(&'a self, req: &'a Request<Vec<u8>>, deadline: u64) -> Call<'a> {
        Call {
            from: &self.c,
            to: &self.g,
            binding: &self.binding,
            deadline_ns: deadline,
            request: req,
        }
    }
    pub fn reply<'a>(&'a self, req: &'a [u8], ack: &'a [u8], deadline: u64) -> Event<'a> {
        Event::Reply(Reply {
            from: &self.g,
            to: &self.c,
            binding: &self.binding,
            request: req,
            ack,
            deadline_ns: deadline,
        })
    }
}

pub struct Data {
    pub registry: Registry,
    pub p: Peers,
    pub s: Selection,
    pub base: Stored,
    pub forecast: Forecast,
}

impl Data {
    pub fn new() -> Self {
        let registry = Registry::default();
        let binding = Binding {
            scope: AgentScope {
                agent_id: "one".into(),
                branch_id: "east".into(),
            },
            run: "A".into(),
            world: WorldBinding {
                world_id: "test".into(),
                world_epoch: Some(0),
                world_boot_id: "local".into(),
            },
            fence: EpochFence {
                writer_epoch: Some(0),
                embodiment_epoch: Some(0),
                goal_epoch: Some(0),
            },
            gateway_boot: "G".into(),
            receiver: "rx".into(),
            connection: "stream".into(),
            login: "session".into(),
            reservation: "unique".into(),
            body: "self".into(),
            domain: "mono".into(),
        };
        let p = Peers {
            c: registry.peer(Role::Coordinator, "C"),
            g: registry.peer(Role::Gateway, "G"),
            binding: binding.clone(),
        };
        let operation = Operation {
            message_id: "outbox".into(),
            record_id: "intent-30".into(),
            action_id: "apple".into(),
            step_id: "act".into(),
            parent_intent_id: "meal".into(),
            goal_ref: "eat".into(),
        };
        let own = Reading {
            binding: binding.clone(),
            ingress: 5,
            signal: Signal::OtherSample,
            sync: Some(Sync {
                cursor: cursor("player", 15),
                domain: "mono".into(),
                login: "session".into(),
                connection: "stream".into(),
                ingress: 5,
                received_ns: 0,
                tick: 50,
                world_ms: 322,
            }),
            facts: Some(Facts {
                body_revision: 22,
                alive: true,
                ordinary_survival: true,
                can_act: true,
                food: 19,
                inventory: "bag".into(),
                owner: "one".into(),
                inventory_revision: 19,
                selected_slot: 36,
                main_hand: true,
                item: "minecraft:apple".into(),
                ordinary_stack: true,
                count: 1,
                off_hand_empty: true,
                goal: "eat".into(),
                goal_revision: 17,
                active: true,
            }),
        };
        let head = Head {
            id: "commit-40".into(),
            revision: 40,
            digest: String::new(),
        };
        let mut s = Selection {
            binding: binding.clone(),
            operation: operation.clone(),
            base: head.clone(),
            model: "reference".into(),
            config_digest: sha256(b"test"),
            chosen_ns: 0,
            intent_source: cursor("choose", 30),
            received_at: "2026-12-07T00:00:00Z".into(),
            own,
            input_id: "own-15".into(),
            input: vec![],
            not_before: 50,
            expires: 100,
            ttl_ms: 4000,
            plan: Plan {
                intent: encode(bytes(intent())),
                press: vec![],
                release: vec![],
            },
        };
        s.input = bytes(s.input_value());
        let mut base = Stored {
            head,
            row: Row {
                binding: binding.clone(),
                operation,
                selected_ns: 0,
                model: s.model.clone(),
                config_digest: s.config_digest.clone(),
                input_sha256: sha256(&s.input),
                applied_revision: 40,
                id: "commit-40".into(),
                parent: None,
                revision: 40,
                step: 9,
                sim_ms: 900,
                committed_ns: Some(0),
                kind: Kind::Anchor,
                status: Status::Selected,
                state: vec![],
                outbox: None,
            },
            original: vec![],
        };
        seal(&mut base);
        s.base = base.head.clone();
        let forecast = Forecast {
            binding,
            intervals: vec![Interval {
                start_ns: 0,
                end_ns: 5000 * MS,
                upper_tick: 99,
            }],
            horizon_ns: 5000 * MS,
            other_limit_ns: None,
        };
        let mut data = Self {
            registry,
            p,
            s,
            base,
            forecast,
        };
        data.markers();
        data
    }
    pub fn markers(&mut self) {
        self.s.plan.press = bytes(self.s.marker_value(false));
        self.s.plan.release = bytes(self.s.marker_value(true));
    }
    pub fn register(self) -> Result<Gateway, Error> {
        self.registry.register(
            contracts(),
            &self.p.c,
            &self.p.g,
            self.s,
            self.base,
            self.forecast,
        )
    }
    pub fn scenario(self) -> Scenario {
        let p = self.p.clone();
        let c = Current {
            now_ns: Some(self.s.chosen_ns),
            domain: "mono".into(),
            writer: p.c.clone(),
            authority: p.binding.clone(),
            operation: self.s.operation.clone(),
            readable: true,
            authorized: true,
            database: true,
            coordinator: true,
            paused: false,
            cancel: false,
            catchup_cycles: Some(1),
            lag_ms: Some(0),
            limit_ns: None,
            status: Status::Selected,
            reading: self.s.own.clone(),
            exclusive: true,
            opportunity: true,
        };
        let plan = self.s.plan.clone();
        let mut row = next(
            &self.base,
            Kind::Outbox,
            Status::Committed,
            self.s.chosen_ns,
        );
        row.row.outbox = Some(plan.clone());
        seal(&mut row);
        let claim = Claim {
            binding: p.binding.clone(),
            operation: self.s.operation.clone(),
            head: row.head.clone(),
            ticket: "single".into(),
            count: 1,
            delivery: Delivery::Unknown,
            at_ns: self.s.chosen_ns,
            deadline_ns: RPC,
        };
        let receipt = Receipt {
            claim: claim.clone(),
            plan,
            saved_ns: Some(5 * MS),
            status: Status::Accepted,
            count: 1,
        };
        Scenario {
            gw: self.register().unwrap(),
            c,
            p,
            row,
            claim,
            receipt,
        }
    }
}

pub fn request(bytes: &[u8]) -> Request<Vec<u8>> {
    let mut req = Request::new(bytes.to_vec());
    req.metadata_mut()
        .insert("grpc-timeout", "1000m".parse().unwrap());
    req
}

pub struct Scenario {
    pub gw: Gateway,
    pub c: Current,
    pub p: Peers,
    pub row: Stored,
    pub claim: Claim,
    pub receipt: Receipt,
}

impl Scenario {
    pub fn run(&mut self, at: u64, event: Event<'_>) -> Outcome {
        self.c.now_ns = Some(at);
        self.gw.process(&self.c, Some(&self.row), event)
    }
    pub fn local(&mut self, at: u64) -> Outcome {
        self.c.now_ns = Some(at);
        self.gw.process(&self.c, None, Event::Watch)
    }
    pub fn ok(&mut self, at: u64, event: Event<'_>) -> Decision {
        let o = self.run(at, event);
        assert!(o.release.is_none() && o.stopped.is_none(), "{o:?}");
        o.result.unwrap()
    }
    pub fn commit_outbox(&mut self) {
        assert_eq!(self.ok(0, Event::Commit), Decision::Committed);
        self.c.status = Status::Committed;
    }
    pub fn claim(&mut self) {
        self.commit_outbox();
        assert_eq!(
            self.ok(0, Event::Claim(&self.claim.clone())),
            Decision::Claimed
        );
    }
    pub fn submit(&mut self) {
        self.claim();
        let req = request(&self.receipt.plan.intent);
        let p = self.p.clone();
        let receipt = self.receipt.clone();
        assert_eq!(
            self.ok(
                5 * MS,
                Event::Submit {
                    call: p.call(&req, RPC),
                    receipt: Some(&receipt)
                }
            ),
            Decision::Pending
        );
        self.c.status = Status::Accepted;
    }
    pub fn accept(&mut self) {
        self.submit();
        assert_eq!(self.ok(10 * MS, Event::Apply), Decision::Accepted);
    }
    pub fn start(&mut self) {
        self.accept();
        assert_eq!(
            self.ok(
                20 * MS,
                Event::Start {
                    press: &self.receipt.plan.press.clone(),
                    ingress: 5
                }
            ),
            Decision::Started
        );
        self.c.status = Status::Running;
    }
    pub fn commit(&mut self, at: u64, kind: Kind) {
        self.row = next(&self.row, kind, self.c.status, at);
        assert_eq!(self.ok(at, Event::Commit), Decision::Committed);
    }
    pub fn issue(&mut self, at: u64, seq: u64, deadline: u64) -> Vec<u8> {
        self.commit(at, Kind::Core);
        let id = format!("R{seq}");
        let Decision::Issued(bytes) = self.ok(
            at,
            Event::Issue {
                request_id: &id,
                sequence: seq,
                deadline_ns: deadline,
            },
        ) else {
            panic!("missing issue")
        };
        let expected = LeaseRenewal {
            request_id: id,
            scope: Some(self.p.binding.scope.clone()),
            action_id: "apple".into(),
            step_id: "act".into(),
            caller_fence: Some(self.p.binding.fence),
            world: Some(self.p.binding.world.clone()),
            lease_sequence: Some(seq),
            committed_state_revision: Some(self.row.head.revision),
            requested_duration_ms: 300,
        };
        assert_eq!(bytes, expected.encode_to_vec());
        bytes
    }
    pub fn pending(&mut self) -> Vec<u8> {
        let bytes = self.issue(110 * MS, 0, RPC);
        let p = self.p.clone();
        assert_eq!(
            self.ok(118 * MS, Event::Renew(p.call(&request(&bytes), RPC))),
            Decision::Pending
        );
        bytes
    }
    pub fn apply(&mut self, at: u64, deadline: u64) -> Vec<u8> {
        let Decision::Ack {
            bytes,
            replay: false,
            deadline_ns,
        } = self.ok(at, Event::Apply)
        else {
            panic!("missing ack")
        };
        assert_eq!(deadline_ns, deadline);
        let r = self.gw.rounds().last().unwrap();
        let ack = LeaseAck {
            request_id: r.request.request_id.clone(),
            action_id: "apple".into(),
            step_id: "act".into(),
            acknowledged_fence: Some(self.p.binding.fence),
            lease_sequence: r.request.lease_sequence,
            committed_state_revision: Some(self.row.head.revision),
            granted_duration_ms: 300,
            gateway_boot_id: "G".into(),
        };
        assert_eq!(bytes, ack.encode_to_vec());
        bytes
    }
    pub fn signal(&mut self, at: u64, signal: Signal) -> Outcome {
        self.c.reading.ingress += 1;
        self.c.reading.signal = signal;
        self.local(at)
    }
}

pub fn running() -> Scenario {
    let mut s = Data::new().scenario();
    s.start();
    s
}

pub fn released(o: &Outcome, reason: Error, at: u64) {
    assert_eq!(
        o.stopped,
        Some(Stop {
            at_ns: Some(at),
            reason
        })
    );
    assert_eq!(o.phase, Phase::Released);
    let release = o.release.as_ref().expect("local stop missing");
    assert_eq!(release.at_ns, at);
    assert_eq!(release.operation.action_id, "apple");
    assert_eq!(release.binding.receiver, "rx");
    assert_eq!(release.binding.reservation, "unique");
    assert!(release.at_ns < release.until_ns);
}
