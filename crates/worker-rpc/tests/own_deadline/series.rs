//! Independent, fully specified records. Time here is virtual. The fixture
//! supplies a coordinator read, without starting a game or a database.
use super::*;

pub const MS: u64 = 1_000_000;
pub const L: u64 = 9_007_199_254_740_999;
pub const I: u64 = L + 950 * MS;
pub const J: u64 = I + 8;
pub const P: u64 = L + 1_020 * MS;
pub const C0: u64 = P + 5;
pub const D: u64 = L + 1950 * MS + 3;
pub const B: u64 = L + 4900 * MS;

pub type Series = [Value; 5];

pub fn peer() -> Value {
    json!({"nonce":"0123456789abcdeffedcba9876543210","parent":[31,"401",sha256(b"probe")],
        "child":[52,"421",sha256(b"worker")],"domain":["host","os","namespace","CLOCK_MONOTONIC","ns"]})
}

fn registration() -> Value {
    json!({"binding":{"agent":"h","branch":"b","run":"series","world":["world",1,"boot"],
        "epochs":[1,1,1],"gateway":"gw","receiver":"rx","connection":"connection",
        "login":"login","reservation":"expected","body":"body","clock":"domain"},
        "entity":71,"ecs":u64::MAX.to_string(),"own":["own","own.boot"],"coordinator":["c","c.boot"],
        "goal":"maintain","goal_revision":1,"inventory":"bag","f":"seen","u":"menu","j":"input",
        "model":"hud.choice.v1","config":sha256(include_bytes!("../../../minecraft-probe/fixture/hud-choice-v1.json")),
        "server":[7221,"909010"],"profile":"T05ad.fixed",
        "controls":["ticker","overworld","configuration","writers","management",
                    "commands","plugins","packs","tests","timing"]})
}

pub fn row(n: u64, at: u64, packet: Value, cursor: Option<u64>, facts: &Value) -> Value {
    json!({"seq":n,"batch":n,"index":1,"at_ns":at.to_string(),"packet":packet,
        "cursor":cursor,"facts":facts})
}

fn cut(at: u64, rows: Value, carrier: Value, facts: &Value) -> Value {
    let n = &rows.as_array().unwrap().last().unwrap()["seq"];
    json!({"actual":registration(),"at_ns":at.to_string(),"exclusive":true,
        "received":n,"processed":n,"login_seq":1,"carrier":carrier,"facts":facts,"rows":rows})
}

fn identity() -> Value {
    json!({"agent_id":"h","branch_id":"b","run_id":"series"})
}

fn clock() -> Value {
    json!({"world_id":"world","world_epoch":1,"world_boot_id":"boot","game_tick":19,
        "world_sim_time_ms":950,"core_step":0,"sim_time_ms":0,"received_at":"2026-12-20T04:01:01.000000001Z"})
}

pub fn raw(s: &str) -> Value {
    json!({"json":s,"sha256":sha256(s.as_bytes())})
}

fn observations(food: u8) -> (Value, Value) {
    let slots = (0..46).map(|n| {
        if n == 36 {
            json!({"slot_id":"slot.36","item_ref":"minecraft:apple","quantity":3,
                "component_digest":sha256(b"java.777|azalea.d9735f79bb9837503eb4e72af2090d8c1ed2aee7|minecraft:apple|defaults|patch.0000")})
        } else {
            json!({"slot_id":format!("slot.{n}"),"item_ref":null,"quantity":0,"component_digest":null})
        }
    }).collect::<Vec<_>>();
    let inventory = json!({"inventory_id":"bag","owner_ref":"h","revision":4,
        "visibility":"own_body","observed_complete":true,"slots":slots,"slot_layout_id":"java.777.player_menu"});
    let policy = sha256(b"java777.points20.v1|own_body|java.777.player_menu|no_enumeration");
    let f = json!({"record_id":"seen","schema_version":2,"kind":"perception_frame",
        "identity":identity(),"source":{"source_id":"own","source_boot_id":"own.boot","source_seq":2},
        "clock":clock(),"sensor_sequence":2,"perception_policy_digest":policy,
        "body":{"health_fraction":1.0,"nutrition_fraction":f64::from(food)/20.0,
            "satiety_fraction":null,"air_fraction":null,"alive":true,"grounded":true,
            "hurt_recently":false,"normalization_profile_id":"java777.points20.v1",
            "position":{"x":1,"y":76,"z":3,"dimension":"minecraft:overworld"}},
        "entities":[],"visible_cells":[],"audible_event_refs":[],"own_inventory":inventory});
    let u = json!({"record_id":"menu","schema_version":2,"kind":"inventory_snapshot",
        "identity":identity(),"source":{"source_id":"own","source_boot_id":"own.boot","source_seq":3},
        "clock":clock(),"perception_policy_digest":policy,"inventory":inventory});
    (raw(&f.to_string()), raw(&u.to_string()))
}

pub fn intent_doc(json: &str) -> Value {
    let digest = sha256(json.as_bytes());
    let wire = Envelope {
        schema_id: "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/ActionIntent".into(),
        schema_digest: sha256(include_bytes!("../../../../docs/05_contracts.schema.json")),
        payload_sha256: digest.clone(),
        payload_utf8_json: json.as_bytes().to_vec(),
    }
    .encode_to_vec();
    json!({"json":json,"sha256":digest,"wire":hex::encode(&wire),"wire_sha256":sha256(&wire)})
}

fn expected_outbox() -> Value {
    let digest = sha256(
        json!(["series", "r1", sha256(b"one"), P.to_string()])
            .to_string()
            .as_bytes(),
    );
    let id = |name: &str| format!("{name}.{}", &digest[7..]);
    let a = json!({"schema_version":2,"kind":"action_intent","record_id":id("intent"),
        "identity":identity(),"source":{"source_id":"c","source_boot_id":"c.boot","source_seq":1},
        "clock":clock(),"state":{"agent_id":"h","branch_id":"b","state_revision":1,
        "writer_epoch":1,"model_bundle_id":"hud.choice.v1","config_digest":registration()["config"]},
        "embodiment_epoch":1,"goal_epoch":1,"action_id":id("action"),"step_id":id("step"),
        "parent_intent_id":id("parent"),"goal_ref":"maintain","lease_duration_ms":300,
        "not_before_game_tick":19,"expires_game_tick":99,"command_ttl_ms":4000,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[{"resource_type":"body","resource_id":"body","revision":8},
            {"resource_type":"inventory","resource_id":"bag","revision":4},
            {"resource_type":"goal","resource_id":"maintain","revision":1}],
        "retry_policy":"reconcile_before_retry"});
    let doc = intent_doc(&a.to_string());
    let marker = |kind: &str| {
        raw(&json!({"type":kind,"binding":registration()["binding"],
        "operation":{"message":id("message"),"record":id("intent"),"step":id("step"),
            "action":id("action"),"parent":id("parent"),"goal":"maintain"},
        "selected_ns":P.to_string(),"intent":doc["wire_sha256"],"hand":"main","slot":36})
        .to_string())
    };
    json!({"message_id":id("message"),"a":doc,"press":marker("press"),
        "release":marker("conditional_release")})
}

pub fn series(meal: bool) -> Series {
    let food = if meal { 6 } else { 20 };
    let facts = json!({"body":[8,true,true,true,food],
        "inventory":["bag","h",4,36,true,"minecraft:apple",true,3,true],"goal":["maintain",1,true]});
    let none = &Value::Null;
    let mut start = json!([
        row(
            1,
            L,
            json!(["login", 71, "minecraft:overworld", true]),
            None,
            none
        ),
        row(2, L, json!(["state", 20_f32.to_bits(), false]), None, none),
        row(3, L, json!(["step", 0]), None, none),
        row(
            4,
            I - 1,
            json!([
                "time",
                18,
                [["minecraft:overworld", 18080, 0, 1_f32.to_bits()]]
            ]),
            None,
            none
        ),
        row(5, I, json!(["time", 19, []]), Some(1), none),
        row(6, J, json!(["other"]), None, none)
    ]);
    start[2]["batch"] = json!(2);
    start[2]["index"] = json!(2);
    let before = json!([row(7, P, json!(["other"]), None, &facts)]);
    let after = json!([
        row(8, D - 3, json!(["time", 39, []]), Some(4), &facts),
        row(9, D - 3, json!(["other"]), None, &facts)
    ]);
    let (f, u) = observations(food);
    let payload = if meal { expected_outbox() } else { Value::Null };
    [
        Value::Null,
        json!({"cfg":registration(),"actual":registration(),"L":L.to_string()}),
        json!({"j":cut(J,start,json!([5,19]),&facts),"f":f,"u":u}),
        json!({"p":cut(P,before,json!([5,19]),&facts),"meal":meal,
            "r":{"commit_id":"r1","writer":1,"committed_ns":J+1,"read_ns":J+2,
                "sha256":sha256(b"one")}}),
        json!({"d":cut(D,after,json!([8,39]),&facts),
            "r1":{"commit_id":"r2","parent":"r1","writer":1,"revision":2,"step":1,
                "committed_ns":C0,"read_ns":C0+5,"sha256":sha256(b"two"),
                "claims":0,"pending":meal,"message_id":payload["message_id"],"payload":payload}}),
    ]
}

pub fn frame(seq: usize, body: &Value) -> Value {
    let kind = ["hello", "boot", "capture", "select", "finish"][seq];
    json!({"protocol":"private-own-preflight","version":1,"peer":peer(),
        "seq":seq,"kind":kind,"direction":"request","body":body})
}

pub fn encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(bytes);
    out
}

pub fn frames(items: &Series) -> Vec<u8> {
    items
        .iter()
        .enumerate()
        .flat_map(|(n, v)| encode(frame(n, v).to_string().as_bytes()))
        .collect()
}

struct Split<'a> {
    input: &'a [u8],
    fragment: usize,
}
impl Read for Split<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min(self.fragment);
        self.input.read(&mut out[..n])
    }
}

pub fn run(input: &[u8], fragment: usize) -> (Result<(), String>, Vec<Value>) {
    let mut output = Vec::new();
    let result = service::serve(&peer(), Split { input, fragment }, &mut output);
    let mut all = &output[..];
    let mut values = vec![];
    while !all.is_empty() {
        let (header, rest) = all.split_at(4);
        let n = u32::from_be_bytes(header.try_into().unwrap()) as usize;
        let (body, rest) = rest.split_at(n);
        let frame: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(frame["direction"], "reply");
        assert_eq!(frame["seq"], values.len());
        assert_eq!(frame["peer"], peer());
        values.push(frame["body"].clone());
        all = rest;
    }
    (result.map_err(|e| e.to_string()), values)
}

pub fn reject(items: &Series, at: usize) -> String {
    let (result, replies) = run(&frames(items), usize::MAX);
    assert_eq!(replies.len(), at);
    result.unwrap_err()
}
