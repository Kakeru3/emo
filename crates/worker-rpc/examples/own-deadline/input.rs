//! Registration and lossless projection of the time-relevant fields. The
//! collector owns the ECS interpretation and distinguishes harmless Other
//! from a loss of authority or competing use before submitting a cut.
use super::*;
use worker_rpc::wire::{AgentScope, EpochFence, WorldBinding};

pub(super) fn id(v: &Value) -> Result<String> {
    let s = text(v)?;
    require(
        s.len() <= 128
            && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c)),
        "invalid local identifier",
    )?;
    Ok(s.into())
}

fn array(v: &Value, size: usize) -> Result {
    require(v.as_array().is_some_and(|a| a.len() == size), "array width")
}

fn int(v: &Value) -> Result<i32> {
    Ok(v.as_i64().ok_or("integer")?.try_into()?)
}

fn flag(v: &Value) -> Result<bool> {
    v.as_bool().ok_or_else(|| "boolean required".into())
}

fn binding(v: &Value) -> Result<g::Binding> {
    fields(
        v,
        "agent branch run world epochs gateway receiver connection login reservation body clock",
    )?;
    let world = &v["world"];
    let epochs = &v["epochs"];
    array(world, 3)?;
    array(epochs, 3)?;
    require(
        number(&world[1])? == 1 && epochs == &json!([1, 1, 1]),
        "fresh world and writer epochs",
    )?;
    Ok(g::Binding {
        scope: AgentScope {
            agent_id: id(&v["agent"])?,
            branch_id: id(&v["branch"])?,
        },
        run: id(&v["run"])?,
        world: WorldBinding {
            world_id: id(&world[0])?,
            world_epoch: Some(number(&world[1])?),
            world_boot_id: id(&world[2])?,
        },
        fence: EpochFence {
            writer_epoch: Some(number(&epochs[0])?),
            embodiment_epoch: Some(number(&epochs[1])?),
            goal_epoch: Some(number(&epochs[2])?),
        },
        gateway_boot: id(&v["gateway"])?,
        receiver: id(&v["receiver"])?,
        connection: id(&v["connection"])?,
        login: id(&v["login"])?,
        reservation: id(&v["reservation"])?,
        body: id(&v["body"])?,
        domain: id(&v["clock"])?,
    })
}

fn source(v: &Value) -> Result<t::Source> {
    array(v, 2)?;
    Ok(t::Source {
        id: id(&v[0])?,
        boot: id(&v[1])?,
    })
}

fn launch(cfg: &Value, domain: &Value) -> Result<(g::Binding, t::Launch)> {
    fields(
        cfg,
        "binding entity ecs own coordinator goal goal_revision inventory f u j model config server controls profile",
    )?;
    let b = binding(&cfg["binding"])?;
    let server = &cfg["server"];
    let controls = &cfg["controls"];
    require(
        cfg["profile"] == "T05ad.fixed"
            && server == &json!([7221, "909010"])
            && controls
                == &json!([
                    "ticker",
                    "overworld",
                    "configuration",
                    "writers",
                    "management",
                    "commands",
                    "plugins",
                    "packs",
                    "tests",
                    "timing"
                ])
            && cfg["model"] == "hud.choice.v1"
            && cfg["config"]
                == sha256(include_bytes!(
                    "../../../minecraft-probe/fixture/hud-choice-v1.json"
                ))
            && number(&cfg["goal_revision"])? == 1,
        "synthetic boot, policy or goal",
    )?;
    let mut ids = std::collections::HashSet::new();
    for key in ["f", "u", "j", "goal", "inventory"] {
        require(ids.insert(id(&cfg[key])?), "duplicate registration id")?;
    }
    let actual = t::Scope {
        domain: t::Domain {
            host: id(&domain[0])?,
            os_boot: id(&domain[1])?,
            time_namespace: id(&domain[2])?,
            clock: t::ClockSource::Monotonic,
            precision: t::Precision::Nanosecond,
        },
        pid: number(&server[0])?.try_into()?,
        process_start: decimal(&server[1])?,
        world: b.world.clone(),
        agent: b.scope.clone(),
        run: b.run.clone(),
        fence: b.fence,
        body: b.body.clone(),
        gateway_boot: b.gateway_boot.clone(),
        receiver: b.receiver.clone(),
        connection: b.connection.clone(),
        login: b.login.clone(),
        entity: int(&cfg["entity"])?,
        ecs_generation: decimal(&cfg["ecs"])?,
        own: source(&cfg["own"])?,
        coordinator: source(&cfg["coordinator"])?,
    };
    let proof = |i: usize| -> Result<_> { Ok(t::Proof::Closed(id(&controls[i])?)) };
    let controls = t::Controls {
        ticker: proof(0)?,
        overworld: proof(1)?,
        configuration: proof(2)?,
        writers: proof(3)?,
        management: proof(4)?,
        commands: proof(5)?,
        plugins: proof(6)?,
        packs: proof(7)?,
        tests: proof(8)?,
        timing: proof(9)?,
    };
    Ok((
        b,
        t::Launch {
            actual,
            controls,
            profile: t::Profile::fixed(),
        },
    ))
}

fn profile(p: &t::Profile) -> Value {
    json!({"revision":p.revision,"source_tree":p.source_tree,"lock":p.lock,
        "executable":p.executable,"input_config":p.input_config,"effective_config":p.effective_config,
        "client_revision":p.client_revision,"client_lock":p.client_lock,"java_version":p.java_version,
        "protocol":p.protocol,"rate_bits":p.rate_bits,"step_ns":p.step_ns,"frozen":p.frozen,
        "steps":p.steps,"sprint":p.sprint,"initial_count":p.initial_count,"initial_age":p.initial_age,
        "initial_world_ms":p.initial_world_ms,"fresh_world":p.fresh_world})
}

fn packet(v: &Value) -> Result<t::Packet> {
    use t::Packet::*;
    match text(&v[0])? {
        "other" => {
            array(v, 1)?;
            Ok(Other)
        }
        "login" => {
            array(v, 4)?;
            Ok(Login {
                entity: int(&v[1])?,
                dimension: id(&v[2])?,
                survival: flag(&v[3])?,
            })
        }
        "state" => {
            array(v, 3)?;
            Ok(TickingState {
                rate_bits: number(&v[1])?.try_into()?,
                frozen: flag(&v[2])?,
            })
        }
        "step" => {
            array(v, 2)?;
            Ok(TickingStep(int(&v[1])?))
        }
        "time" => {
            array(v, 3)?;
            let game_time = number(&v[1])?;
            let updates = match v[2].as_array().ok_or("time updates")?.as_slice() {
                [] => vec![],
                [one] => {
                    array(one, 4)?;
                    require(game_time == 18, "individual time")?;
                    vec![t::Update {
                        dimension: Some(id(&one[0])?),
                        total_ticks: number(&one[1])?,
                        partial_bits: number(&one[2])?.try_into()?,
                        rate_bits: number(&one[3])?.try_into()?,
                    }]
                }
                _ => return Err("time update count".into()),
            };
            Ok(SetTime { game_time, updates })
        }
        _ => Err("unknown time packet".into()),
    }
}

fn facts(v: &Value, cfg: &Value) -> Result<g::Facts> {
    fields(v, "body inventory goal")?;
    let body = &v["body"];
    let inv = &v["inventory"];
    let goal = &v["goal"];
    array(body, 5)?;
    array(inv, 9)?;
    array(goal, 3)?;
    let f = g::Facts {
        body_revision: number(&body[0])?,
        alive: flag(&body[1])?,
        ordinary_survival: flag(&body[2])?,
        can_act: flag(&body[3])?,
        food: number(&body[4])?.try_into()?,
        inventory: id(&inv[0])?,
        owner: id(&inv[1])?,
        inventory_revision: number(&inv[2])?,
        selected_slot: number(&inv[3])?.try_into()?,
        main_hand: flag(&inv[4])?,
        item: id(&inv[5])?,
        ordinary_stack: flag(&inv[6])?,
        count: number(&inv[7])?.try_into()?,
        off_hand_empty: flag(&inv[8])?,
        goal: id(&goal[0])?,
        goal_revision: number(&goal[1])?,
        active: flag(&goal[2])?,
    };
    require(
        f.alive
            && f.ordinary_survival
            && f.can_act
            && f.food <= 20
            && f.body_revision != 0
            && f.inventory_revision != 0
            && cfg["inventory"] == f.inventory
            && cfg["binding"]["agent"] == f.owner
            && (36..=44).contains(&f.selected_slot)
            && f.main_hand
            && f.item == "minecraft:apple"
            && f.ordinary_stack
            && (1..=64).contains(&f.count)
            && f.off_hand_empty
            && f.active
            && cfg["goal"] == f.goal
            && cfg["goal_revision"] == f.goal_revision,
        "unsupported or invalid own observation",
    )?;
    Ok(f)
}

pub(super) struct Intake {
    pub cfg: Value,
    pub binding: g::Binding,
    pub scope: t::Scope,
    pub receiver: Option<b::Receiver>,
    domain: Value,
    sync: Option<g::Sync>,
    count: usize,
}

pub(super) struct Cut {
    pub boundary: t::Boundary,
    pub reading: g::Reading,
    pub rows: Vec<b::Observation>,
    pub ns: u64,
}

pub(super) fn sample(s: &t::Sample) -> Value {
    json!({"at_ns":s.at.low_ns.to_string(),"received_ns":s.received.low_ns.to_string(),
        "processed":s.checked_seq,"carrier":[s.periodic.seq,s.periodic.game_time],"upper":s.upper})
}

impl Intake {
    pub fn boot(domain: &Value, v: &Value) -> Result<(Self, Value)> {
        fields(v, "cfg actual L")?;
        array(domain, 5)?;
        require(domain[3] == "CLOCK_MONOTONIC" && domain[4] == "ns", "clock")?;
        let cfg = &v["cfg"];
        let (binding, expected) = launch(cfg, domain)?;
        let scope = expected.actual;
        let registry = g::Registry::default();
        let reg = b::Registration {
            clock: scope.domain.clone(),
            clock_id: binding.domain.clone(),
            binding: binding.clone(),
            coordinator: registry.peer(g::Role::Coordinator, &scope.coordinator.id),
            gateway: registry.peer(g::Role::Gateway, &scope.gateway_boot),
            registry,
        };
        let l = decimal(&v["L"])?;
        let h = l.checked_add(8_000_000_000).ok_or("horizon overflow")?;
        let prepared = gateway(reg.prepare(t::Plan {
            expected: scope.clone(),
            controls: expected.controls,
            profile: expected.profile,
            before_spawn: t::Reading::Ns(l),
            guarantee_ns: h,
        }))?;
        let (_, actual) = launch(&v["actual"], domain)?;
        require(cfg == &v["actual"], "launch registration mismatch")?;
        let receiver = gateway(prepared.activate(&actual))?;
        let reply = json!({"L":l.to_string(),"H":h.to_string(),"profile":profile(&actual.profile)});
        Ok((
            Self {
                cfg: cfg.clone(),
                binding,
                scope,
                receiver: Some(receiver),
                domain: domain.clone(),
                sync: None,
                count: 0,
            },
            reply,
        ))
    }

    pub fn cursor(&self, source: &t::Source, seq: u64) -> StreamCursor {
        let world = &self.scope.world;
        StreamCursor {
            world_id: world.world_id.clone(),
            world_epoch: world.world_epoch,
            world_boot_id: world.world_boot_id.clone(),
            source_id: source.id.clone(),
            source_boot_id: source.boot.clone(),
            source_seq: Some(seq),
        }
    }

    fn arrive(&mut self, row: &Value) -> Result<b::Arrival> {
        fields(row, "seq batch index at_ns packet cursor facts")?;
        let at = decimal(&row["at_ns"])?;
        let receipt = t::Receipt {
            scope: self.scope.clone(),
            seq: number(&row["seq"])?,
            batch: number(&row["batch"])?,
            index: number(&row["index"])?,
            at: t::Reading::Ns(at),
            packet: packet(&row["packet"])?,
        };
        let cursor = match &receipt.packet {
            t::Packet::SetTime { game_time, updates } if updates.is_empty() => {
                let seq = number(&row["cursor"])?;
                // 2 and 3 are F and U issued at the first cut.
                require(
                    matches!((*game_time, seq), (19, 1) | (39, 4)),
                    "periodic cursor",
                )?;
                let cursor = self.cursor(&self.scope.own, seq);
                self.sync = Some(g::Sync {
                    cursor: cursor.clone(),
                    domain: self.binding.domain.clone(),
                    login: self.binding.login.clone(),
                    connection: self.binding.connection.clone(),
                    ingress: receipt.seq,
                    received_ns: at,
                    tick: *game_time,
                    world_ms: game_time.checked_mul(50).ok_or("world time overflow")?,
                });
                Some(cursor)
            }
            _ => {
                require(row["cursor"].is_null(), "unexpected cursor")?;
                None
            }
        };
        Ok(b::Arrival { receipt, cursor })
    }

    fn reading(&self, seq: u64, v: &Value) -> Result<g::Reading> {
        Ok(g::Reading {
            binding: self.binding.clone(),
            ingress: seq,
            sync: self.sync.clone(),
            facts: Some(facts(v, &self.cfg)?),
            signal: g::Signal::OtherSample,
        })
    }

    pub fn cut(&mut self, v: &Value, expected_tick: u64) -> Result<Cut> {
        fields(
            v,
            "actual at_ns exclusive received processed login_seq carrier facts rows",
        )?;
        let (_, current) = launch(&v["actual"], &self.domain)?;
        require(v["actual"] == self.cfg, "boundary registration mismatch")?;
        let batch = v["rows"].as_array().ok_or("batch")?;
        self.count = self.count.checked_add(batch.len()).ok_or("row overflow")?;
        require(self.count <= 4096, "receipt limit")?;
        let mut rows = Vec::new();
        for row in batch {
            let arrival = self.arrive(row)?;
            if let Some(receiver) = &mut self.receiver {
                gateway(receiver.receive(&arrival))?;
                require(row["facts"].is_null(), "unexpected startup reading")?;
            } else {
                let reading = self.reading(arrival.receipt.seq, &row["facts"])?;
                rows.push(b::Observation { arrival, reading });
            }
        }
        let ns = decimal(&v["at_ns"])?;
        let processed = number(&v["processed"])?;
        let carrier = &v["carrier"];
        array(carrier, 2)?;
        let game_time = number(&carrier[1])?;
        require(game_time == expected_tick, "unexpected periodic cut")?;
        let boundary = t::Boundary {
            current,
            at: t::Reading::Ns(ns),
            exclusive: flag(&v["exclusive"])?,
            cut: t::Cut {
                received: number(&v["received"])?,
                processed,
                login_seq: Some(number(&v["login_seq"])?),
                carrier: Some(t::Carrier {
                    seq: number(&carrier[0])?,
                    game_time,
                }),
            },
        };
        Ok(Cut {
            boundary,
            reading: self.reading(processed, &v["facts"])?,
            rows,
            ns,
        })
    }
}
