use emo_contracts::{Contracts, nutrition_pair::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::OnceLock};

pub const DEFICIT: [i32; 21] = [
    768, 675, 588, 507, 432, 363, 300, 243, 192, 147, 108, 75, 48, 27, 12, 3, 0, 0, 0, 0, 0,
];
pub fn expected(p: usize, q: usize) -> f64 {
    f64::from(DEFICIT[p] - DEFICIT[q]) / 1280.0
}
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

pub const METHOD: &[u8] = include_bytes!("../../src/nutrition_pair/method.txt");
pub const K: &[u8] = include_bytes!("../../src/nutrition_pair/convention.json");
pub const K_SCHEMA: &[u8] = include_bytes!("../../src/nutrition_pair/convention.schema.json");
pub const I_SCHEMA: &[u8] = include_bytes!("../../src/nutrition_pair/input.schema.json");
const M_SCHEMA: &[u8] = include_bytes!("../../../../docs/08_core_payloads.schema.json");
const M_ID: &str = "urn:emotion-ai:payloads:2026-12-08-v2#/$defs/OutcomeMeasurementEvidence";
const I_ID: &str = "urn:emo:private:nutrition-pair:input:1";
const K_ID: &str = "urn:emo:private:nutrition-pair:convention:1";
const APPLE: &str = "minecraft:apple";
const ORIGINAL_KEYS: [&str; 7] = [
    "before",
    "after",
    "inventory_before",
    "inventory_after",
    "delta",
    "intent",
    "receipt",
];
const AXES: [&str; 8] = [
    "body_balance",
    "safety",
    "mastery",
    "learning_progress",
    "relationship",
    "commitment",
    "agency",
    "project",
];

fn registry() -> &'static Contracts {
    static REGISTRY: OnceLock<Contracts> = OnceLock::new();
    REGISTRY.get_or_init(|| Contracts::new().unwrap())
}

pub struct Example {
    pub food: [usize; 2],
    pub quantity: u32,
    pub slot: u8,
    pub fatigue: [Option<f64>; 2],
    pub with_goal: bool,
    pub same_step: bool,
    pub other_scope: bool,
    pub hand_first: bool,
}
impl Default for Example {
    fn default() -> Self {
        Self {
            food: [6, 10],
            quantity: 3,
            slot: 36,
            fatigue: [Some(0.2), Some(0.3)],
            with_goal: false,
            same_step: false,
            other_scope: false,
            hand_first: false,
        }
    }
}

type Objects = BTreeMap<&'static str, Value>;
pub type Files = BTreeMap<&'static str, Vec<u8>>;

#[derive(Clone)]
pub struct Fixture {
    pub reference: Reference,
    pub scope: Scope,
    pub rows: Vec<Row>,
    pub docs: Objects,
    pub convention: Vec<u8>,
}

fn frame_inventory(r: &Reference, quantity: u32, revision: u64) -> Value {
    let selected = r.operation.selected_slot;
    let slots: Vec<_> = (0..46)
        .map(|index| {
            let occupied = index == selected && quantity > 0;
            json!({"slot_id":format!("slot.{index}"),"quantity":if occupied {quantity} else {0},
            "item_ref": occupied.then_some(APPLE),
            "component_digest": occupied.then_some(&r.operation.component_digest)})
        })
        .collect();
    json!({"inventory_id":r.operation.inventory.id,"owner_ref":r.scope.agent_id,"revision":revision,
        "visibility":"own_body","observed_complete":true,"slot_layout_id":"java.777.player_menu","slots":slots})
}

fn vector(value: Value, other: Value) -> Value {
    let mut result = json!({});
    for axis in AXES {
        result[axis] = if axis == "body_balance" {
            value.clone()
        } else {
            other.clone()
        };
    }
    result
}

pub fn hand(op: &Operation, quantity: u32) -> Packet {
    Packet::Hand {
        slot: op.selected_slot,
        quantity,
        item_ref: (quantity > 0).then(|| APPLE.into()),
        component_digest: (quantity > 0).then(|| op.component_digest.clone()),
    }
}

fn trace(example: &Example, r: &Reference) -> Vec<Row> {
    let w = &r.window;
    let selection = Selection {
        survival: true,
        main_hand: true,
        selected_slot: example.slot,
        offhand_empty: true,
    };
    let mut rows = Vec::new();
    let mut push = |at, event| {
        rows.push(Row {
            domain: w.domain,
            at,
            event,
        })
    };
    push(w.start, Event::Start);
    push(w.login.at, Event::Login { sequence: 1 });
    let [p, q] = example.food;
    let n = example.quantity;
    for sequence in 2..=201 {
        let packet = match sequence {
            45 | 195 => Packet::Food(p as i32),
            46 | 196 => hand(&r.operation, n),
            197 if example.hand_first => hand(&r.operation, n - 1),
            197 | 200 => Packet::Food(q as i32),
            199 if example.hand_first => Packet::Food(q as i32),
            199 => hand(&r.operation, n - 1),
            _ => Packet::Other,
        };
        push(
            Mark {
                ns: w.before.at.ns,
                order: sequence * 10,
            },
            Event::Receive { sequence, packet },
        );
        if sequence == 194 {
            push(
                w.before.at,
                Event::Before {
                    cut: 194,
                    frame_id: Some(r.originals.before.record_id.clone()),
                    selection,
                },
            );
        }
        if sequence == 196 {
            push(
                w.submit.unwrap().at,
                Event::Submit {
                    cut: 196,
                    selection,
                },
            );
            push(w.submitted, Event::Submitted);
        }
    }
    for probe in &w.opportunities {
        push(
            probe.boundary.at,
            Event::Read {
                cut: 201,
                frame_id: probe.frame_id.clone(),
            },
        );
    }
    push(w.exit, Event::Exit);
    rows
}

const BATCH: u64 = 1_123_456_789;
fn reference(example: &Example) -> Reference {
    let id = |name: &str| {
        if example.other_scope {
            format!("alternate.{name}")
        } else {
            name.to_owned()
        }
    };
    let stream = |name| Stream {
        source_id: id(name),
        source_boot_id: id(&format!("boot.{name}")),
    };
    let pin = |name| Pin {
        record_id: id(name),
        digest: String::new(),
    };
    let operation = Operation {
        action_id: id("eat"),
        step_id: id("use"),
        parent_intent_id: id("parent"),
        state_revision: 73,
        writer_epoch: 4,
        model_bundle_id: id("model"),
        config_digest: digest(b"config"),
        goal_epoch: 8,
        goal: example.with_goal.then(|| Resource {
            id: id("goal"),
            revision: 66,
        }),
        body: Resource {
            id: id("body"),
            revision: 85,
        },
        inventory: Resource {
            id: id("bag"),
            revision: 32,
        },
        execution_ledger_ref: id("own-ref"),
        selected_slot: example.slot,
        component_digest: digest(b"default"),
    };
    let window = Window {
        domain: Domain {
            host: 21,
            host_boot: 38,
            monotonic_clock: 3,
            connection: 41,
            life: 2,
            embodiment_epoch: 7,
        },
        start: Mark {
            ns: BATCH - 500_000_000,
            order: 0,
        },
        login: Boundary {
            at: Mark {
                ns: BATCH - 1,
                order: 1,
            },
            cut: 1,
        },
        before: Boundary {
            at: Mark {
                ns: BATCH,
                order: 1941,
            },
            cut: 194,
        },
        submit: Some(Boundary {
            at: Mark {
                ns: BATCH,
                order: 1961,
            },
            cut: 196,
        }),
        submitted: Mark {
            ns: BATCH,
            order: 1962,
        },
        opportunities: vec![
            Probe {
                boundary: Boundary {
                    at: Mark {
                        ns: BATCH + 3_599_999_999,
                        order: 2020,
                    },
                    cut: 201,
                },
                frame_id: None,
            },
            Probe {
                boundary: Boundary {
                    at: Mark {
                        ns: BATCH + 3_600_000_000,
                        order: 2030,
                    },
                    cut: 201,
                },
                frame_id: Some(id("frame-z")),
            },
        ],
        exit: Mark {
            ns: BATCH + 44_500_000_000,
            order: 2040,
        },
    };
    let correspondence = Correspondence {
        convention_digest: digest(K),
        gateway: stream("gateway"),
        receipt_digest: String::new(),
        action_id: id("eat"),
        step_id: id("use"),
        execution_ledger_ref: id("own-ref"),
        before_id: id("frame-a"),
        after_id: id("frame-z"),
        outcome_id: id("outcome"),
    };
    Reference {
        scope: Scope {
            agent_id: id("self"),
            branch_id: id("branch"),
            run_id: id("run"),
            world_id: id("world"),
            world_epoch: 3,
            world_boot_id: id("server"),
        },
        world_origin_ms: 177,
        bridge: stream("bridge"),
        coordinator: stream("coordinator"),
        gateway: stream("gateway"),
        perception_policy_digest: digest(b"perception"),
        operation,
        window,
        fatigue_before: example.fatigue[0],
        fatigue_after: example.fatigue[1],
        originals: Originals {
            before: pin("frame-a"),
            after: pin("frame-z"),
            inventory_before: pin("bag-a"),
            inventory_after: pin("bag-z"),
            delta: pin("decrease"),
            intent: pin("intent"),
            receipt: pin("receipt"),
        },
        outcome_id: id("outcome"),
        outcome_record_id: id("outcome-record"),
        evidence_id: id("measurement"),
        input_id: id("input"),
        convention_id: id("convention"),
        convention_digest: digest(K),
        correspondence: Some(correspondence),
    }
}

fn originals(r: &Reference, example: &Example) -> Objects {
    let s = &r.scope;
    let op = &r.operation;
    let pins = &r.originals;
    let clock = |tick, step| {
        json!({"world_id":s.world_id, "world_epoch":3,"world_boot_id":s.world_boot_id,
        "game_tick":tick,"world_sim_time_ms":177+tick*50,"core_step":step,"sim_time_ms":step*100,
        "received_at":"2024-02-29T11:30:00.012345678Z"})
    };
    let identity = json!({"agent_id":s.agent_id,"branch_id":s.branch_id,"run_id":s.run_id});
    let record = |kind: &str, id: &str, stream: &Stream, seq, clock: &Value| {
        json!({
            "kind":kind,"schema_version":2,"identity":identity,"record_id":id,"clock":clock,
            "source":{"source_id":stream.source_id,"source_boot_id":stream.source_boot_id,"source_seq":seq}
        })
    };
    let p_clock = clock(11, 3);
    let q_clock = clock(83, if example.same_step { 3 } else { 39 });
    let mut docs = Objects::new();
    for (name, inv_name, frame, snapshot, seq, time, n, food, rev) in [
        (
            "before",
            "inventory_before",
            &pins.before,
            &pins.inventory_before,
            51,
            &p_clock,
            example.quantity,
            example.food[0],
            32,
        ),
        (
            "after",
            "inventory_after",
            &pins.after,
            &pins.inventory_after,
            54,
            &q_clock,
            example.quantity - 1,
            example.food[1],
            37,
        ),
    ] {
        let mut f = record("perception_frame", &frame.record_id, &r.bridge, seq, time);
        f["sensor_sequence"] = json!(seq);
        f["body"] = json!({"nutrition_fraction":food as f64 / 20.0,"health_fraction":0.8,
            "satiety_fraction":null,"air_fraction":null,"alive":true,"grounded":true,"hurt_recently":false,
            "position":{"dimension":"overworld","x":2,"y":64,"z":-9},"normalization_profile_id":"java777.points20.v1"});
        f["own_inventory"] = frame_inventory(r, n, rev);
        for key in ["entities", "visible_cells", "audible_event_refs"] {
            f[key] = json!([]);
        }
        let mut inv = record(
            "inventory_snapshot",
            &snapshot.record_id,
            &r.bridge,
            seq + 1,
            time,
        );
        inv["inventory"] = f["own_inventory"].clone();
        docs.insert(name, f);
        docs.insert(inv_name, inv);
    }
    let mut d = record(
        "discrete_observation",
        &pins.delta.record_id,
        &r.bridge,
        58,
        &q_clock,
    );
    d["payload"] = json!({"type":"inventory_delta","owner_ref":s.agent_id,
        "item_ref":APPLE,"quantity_delta":-1,"observed_action_id":null});
    d["observation_evidence_ids"] = json!([
        pins.inventory_before.record_id,
        pins.inventory_after.record_id
    ]);
    docs.insert("delta", d);
    for doc in docs.values_mut() {
        doc["perception_policy_digest"] = json!(r.perception_policy_digest);
    }

    let mut intent = record(
        "action_intent",
        &pins.intent.record_id,
        &r.coordinator,
        1,
        &p_clock,
    );
    intent["action_id"] = json!(op.action_id);
    intent["step_id"] = json!(op.step_id);
    intent["parent_intent_id"] = json!(op.parent_intent_id);
    intent["state"] = json!({"agent_id":s.agent_id,"branch_id":s.branch_id,"writer_epoch":4,
        "state_revision":73,"model_bundle_id":op.model_bundle_id,"config_digest":digest(b"config")});
    intent["command"] = json!({"type":"consume","item_ref":APPLE,"quantity":1});
    intent["preconditions"] = json!([
        {"resource_type":"body","resource_id":op.body.id,"revision":85},
        {"resource_type":"inventory","resource_id":op.inventory.id,"revision":32}
    ]);
    if let Some(goal) = &op.goal {
        intent["preconditions"].as_array_mut().unwrap().push(json!({
            "resource_type":"goal","resource_id":goal.id,"revision":66
        }));
    }
    intent["goal_ref"] = json!(op.goal.as_ref().map(|goal| &goal.id));
    intent["embodiment_epoch"] = json!(7);
    intent["goal_epoch"] = json!(8);
    intent["not_before_game_tick"] = json!(11);
    intent["expires_game_tick"] = json!(91);
    intent["command_ttl_ms"] = json!(4000);
    intent["lease_duration_ms"] = json!(300);
    intent["retry_policy"] = json!("reconcile_before_retry");
    docs.insert("intent", intent);

    let mut receipt = record(
        "action_receipt",
        &pins.receipt.record_id,
        &r.gateway,
        1,
        &if example.same_step {
            clock(50, 3)
        } else {
            clock(95, 42)
        },
    );
    receipt["action_id"] = json!(op.action_id);
    receipt["step_id"] = json!(op.step_id);
    receipt["writer_epoch"] = json!(4);
    receipt["embodiment_epoch"] = json!(7);
    receipt["status"] = json!("succeeded");
    receipt["resources_reconciled"] = json!(true);
    receipt["failure_reason"] = Value::Null;
    receipt["execution_ledger_ref"] = json!(op.execution_ledger_ref);
    receipt["evidence_event_ids"] = json!([
        pins.inventory_before.record_id,
        pins.inventory_after.record_id,
        pins.delta.record_id,
        pins.before.record_id,
        pins.after.record_id
    ]);
    docs.insert("receipt", receipt);
    docs.insert(
        "o",
        record(
            "outcome_record",
            &r.outcome_record_id,
            &r.coordinator,
            7,
            &clock(120, 47),
        ),
    );
    docs
}

fn claims(r: &Reference, example: &Example, docs: &mut Objects) {
    let [p, q] = example.food;
    let value = expected(p, q);
    let pins = &r.originals;
    let a = &docs["intent"];
    let events = json!([
        pins.before.record_id,
        pins.after.record_id,
        pins.inventory_before.record_id,
        pins.inventory_after.record_id,
        pins.delta.record_id,
        pins.receipt.record_id
    ]);
    let mut m = json!({
        "kind":"outcome_measurement_evidence","schema_version":2,"payload_id":r.evidence_id,
        "identity":a["identity"],"based_on":a["state"],
        "measurement_start_sim_time_ms":300,"measurement_end_sim_time_ms":if example.same_step {300} else {3900},
        "measurement_credit_policy":"unique_event_milestone_axis_and_branch_outcome_axis_credit"
    });
    let mask = vector(json!(true), json!(false));
    let mut body = json!({
        "observed":true,"method_id":"private.java777.apple.nutrition-pair.v1","method_digest":digest(METHOD),
        "method_kind":"observed_delta","normalization_profile_id":"c050.food20.deficit16.weight06.v1",
        "confidence":1,"normalized_result":value,
        "source_event_ids":[pins.before.record_id,pins.after.record_id]
    });
    for (key, food, frame) in [("before", p, &pins.before), ("after", q, &pins.after)] {
        body[key] = json!({"value":food,"unit":"minecraft.food_points","source_event_ids":[frame.record_id]});
    }
    m["measurements"] = vector(
        body,
        json!({
            "observed":false,"method_id":null,"method_digest":null,"method_kind":null,"before":null,"after":null,
            "normalized_result":null,"confidence":0,"source_event_ids":[],"input_artifact_refs":[],"normalization_profile_id":null
        }),
    );

    let o = docs.get_mut("o").unwrap();
    for doc in [&mut *o, &mut m] {
        doc["outcome_id"] = json!(r.outcome_id);
        doc["action_ids"] = json!([r.operation.action_id]);
        doc["goal_ids"] = json!(r.operation.goal.iter().map(|g| &g.id).collect::<Vec<_>>());
        doc["milestone_id"] = Value::Null;
        doc["event_ids"] = events.clone();
        doc["provenance"] = json!({"kind":"observed","confidence":1,"source_event_ids":events,
            "created_sim_time_ms":4700});
    }
    o["status"] = json!("confirmed");
    o["value_outcome"] = vector(json!(value), json!(0));
    o["observed_axis_mask"] = mask.clone();
    o["new_evidence_credit"] = json!(true);
    o["learning_credit"] = json!({
        "eligibility":"grounded_observed","attribution_basis":"observed_action_consequence",
        "eligible_axis_mask":mask,"confidence_by_axis":vector(json!(1),json!(0)),
        "exclusion_reason":null,"causal_evidence_event_ids":events,
        "credit_unit":"branch_outcome_axis_once","outcome_counter_unit":"branch_outcome_once"
    });
    docs.insert("m", m);

    let mut i = json!({
        "kind":"own_nutrition_input","version":1,"method_id":"private.java777.apple.nutrition-pair.v1",
        "method_digest":digest(METHOD),"target_ref":"activity.own.consume.apple",
        "context_ref":"survival.mainhand.default-apple.food-below20.v1",
        "observation_profile_id":"java777.points20.v1","normalization_profile_id":"c050.food20.deficit16.weight06.v1",
        "action_id":r.operation.action_id,"step_id":r.operation.step_id,"outcome_id":r.outcome_id,
        "paired":{"nutrition":true,"fatigue":example.fatigue.iter().all(Option::is_some)},
        "claimed_use":{"nutrition":true,"fatigue":false}
    });
    for key in ORIGINAL_KEYS {
        i["originals"][key]["record_id"] = docs[key]["record_id"].clone();
    }
    for (name, food, food_seq, hand_seq, cut, sim, fatigue) in [
        ("before", p, 45, 46, 194, 300, example.fatigue[0]),
        (
            "after",
            q,
            200,
            if example.hand_first { 197 } else { 199 },
            201,
            if example.same_step { 300 } else { 3900 },
            example.fatigue[1],
        ),
    ] {
        i[name] = json!({"food":food,"food_carrier":food_seq,"hand_carrier":hand_seq,
            "cut":cut,"sim_time_ms":sim,"fatigue":fatigue,
            "fatigue_status":if fatigue.is_some() {"known"} else {"unavailable"},
            "known":{"nutrition":true,"fatigue":fatigue.is_some()}});
    }
    docs.insert("i", i);
}

fn blob(bytes: &[u8], id: &str, schema: &[u8], schema_id: &str) -> Value {
    json!({"artifact_id":id,"byte_length":bytes.len(),"digest":digest(bytes),
        "schema_id":schema_id,"schema_digest":digest(schema),"media_type":"application/json"})
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new(Example::default())
    }
}

impl Fixture {
    pub fn new(example: Example) -> Self {
        let reference = reference(&example);
        let scope = reference.scope.clone();
        let rows = trace(&example, &reference);
        let mut docs = originals(&reference, &example);
        claims(&reference, &example, &mut docs);
        let mut fixture = Self {
            reference,
            scope,
            rows,
            docs,
            convention: K.to_vec(),
        };
        fixture.refresh();
        fixture
    }

    pub fn edit(&mut self, name: &str) -> &mut Value {
        self.docs.get_mut(name).unwrap()
    }

    pub fn packet(&mut self, number: u64) -> &mut Packet {
        self.rows
            .iter_mut()
            .find_map(|row| match &mut row.event {
                Event::Receive { sequence, packet } if number == *sequence => Some(packet),
                _ => None,
            })
            .unwrap()
    }

    // For semantic counterexamples only. Re-pin the synthetic copy from the
    // leaves upward without re-deriving its semantic expectations.
    pub fn refresh(&mut self) {
        let pins = &mut self.reference.originals;
        for (key, pin) in ORIGINAL_KEYS.into_iter().zip([
            &mut pins.before,
            &mut pins.after,
            &mut pins.inventory_before,
            &mut pins.inventory_after,
            &mut pins.delta,
            &mut pins.intent,
            &mut pins.receipt,
        ]) {
            pin.digest = digest(&serde_json::to_vec(&self.docs[key]).unwrap());
            self.docs.get_mut("i").unwrap()["originals"][key]["digest"] = json!(pin.digest);
        }
        if let Some(link) = &mut self.reference.correspondence {
            link.receipt_digest.clone_from(&pins.receipt.digest);
        }
        self.refresh_blobs();
    }

    pub fn refresh_blobs(&mut self) {
        let input = serde_json::to_vec(&self.docs["i"]).unwrap();
        let i_ref = blob(&input, &self.reference.input_id, I_SCHEMA, I_ID);
        self.edit("m")["measurements"]["body_balance"]["input_artifact_refs"] = json!([i_ref]);
        let k_ref = blob(
            &self.convention,
            &self.reference.convention_id,
            K_SCHEMA,
            K_ID,
        );
        self.edit("o")["learning_credit"]["attribution_contract_ref"] = k_ref;
        self.refresh_evidence();
    }

    pub fn refresh_evidence(&mut self) {
        let evidence = serde_json::to_vec(&self.docs["m"]).unwrap();
        let m_ref = blob(&evidence, &self.reference.evidence_id, M_SCHEMA, M_ID);
        self.edit("o")["measurement_evidence"] = m_ref;
    }

    pub fn files(&self) -> Files {
        let mut files: Files = self
            .docs
            .iter()
            .map(|(&k, v)| (k, serde_json::to_vec(v).unwrap()))
            .collect();
        files.insert("k", self.convention.clone());
        files
    }

    pub fn read(&self, files: &Files) -> Result<ConsistentClaim, Issue> {
        let originals = Originals {
            before: files["before"].as_slice(),
            after: &files["after"],
            inventory_before: &files["inventory_before"],
            inventory_after: &files["inventory_after"],
            delta: &files["delta"],
            intent: &files["intent"],
            receipt: &files["receipt"],
        };
        let docs = Documents {
            originals,
            outcome: &files["o"],
            evidence: &files["m"],
            input: &files["i"],
            convention: &files["k"],
        };
        check_claim(
            registry(),
            &self.reference,
            Projection {
                scope: &self.scope,
                rows: &self.rows,
            },
            &docs,
        )
    }

    pub fn check(&self) -> Result<ConsistentClaim, Issue> {
        self.read(&self.files())
    }

    pub fn semantic(&self, issue: Issue) {
        let files = self.files();
        verify_wire(&files);
        assert_eq!(self.read(&files), Err(issue));
    }
}

/// Assert each public document is valid at its own wire boundary.
pub fn verify_wire(files: &Files) {
    for (key, kind) in [
        ("before", "PerceptionFrame"),
        ("after", "PerceptionFrame"),
        ("inventory_before", "InventorySnapshot"),
        ("inventory_after", "InventorySnapshot"),
        ("delta", "DiscreteObservation"),
        ("intent", "ActionIntent"),
        ("receipt", "ActionReceipt"),
        ("o", "OutcomeRecord"),
    ] {
        let id = format!("urn:emotion-ai:contracts:2026-12-08-v2#/$defs/{kind}");
        registry()
            .validate_record(&id, &files[key])
            .unwrap_or_else(|e| panic!("{key} {e}"));
    }
    registry().validate_record(M_ID, &files["m"]).unwrap();
}
