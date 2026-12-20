//! v2 records remain the exact original JSON bytes inside a canonical Envelope.
//! In particular, the probe's map order need not be this workspace's order.
use super::*;
use emo_contracts::{Envelope, json_schema_equal};
use input::Intake;
use prost::Message;

const FRAME: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/PerceptionFrame";
const INVENTORY: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/InventorySnapshot";
const POLICY: &[u8] = b"java777.points20.v1|own_body|java.777.player_menu|no_enumeration";
const APPLE: &[u8] =
    b"java.777|azalea.d9735f79bb9837503eb4e72af2090d8c1ed2aee7|minecraft:apple|defaults|patch.0000";

pub(super) fn raw(bytes: &[u8]) -> Result<Value> {
    Ok(json!({"json":std::str::from_utf8(bytes)?,"sha256":sha256(bytes)}))
}

pub(super) fn indexed(v: &Value) -> Result<&[u8]> {
    fields(v, "json sha256")?;
    let bytes = text(&v["json"])?.as_bytes();
    require(v["sha256"] == sha256(bytes), "raw digest")?;
    Ok(bytes)
}

pub(super) fn document(c: &Contracts, role: &str, bytes: &[u8]) -> Result<(Value, Value)> {
    let record = c.validate_record(role, bytes)?;
    let envelope = Envelope {
        schema_id: role.into(),
        schema_digest: c.schema_digest(role)?.into(),
        payload_utf8_json: bytes.to_vec(),
        payload_sha256: sha256(bytes),
    };
    let wire = envelope.encode_to_vec();
    let (decoded, value) = c.decode_envelope(role, &wire)?;
    require(
        decoded == envelope && decoded.encode_to_vec() == wire && value == record,
        "envelope round trip",
    )?;
    let mut doc = raw(bytes)?;
    doc["wire_sha256"] = json!(sha256(&wire));
    doc["wire"] = json!(hex::encode(wire));
    Ok((record, doc))
}

/// Use only the bytes obtained by the separate SQL reader at D.
pub(super) fn stored(c: &Contracts, v: &Value) -> Result<g::Plan> {
    fields(v, "message_id a press release")?;
    let a = &v["a"];
    fields(a, "json sha256 wire wire_sha256")?;
    let intent = hex::decode(text(&a["wire"])?)?;
    let (envelope, _) = c.decode_envelope(g::INTENT, &intent)?;
    require(
        envelope.encode_to_vec() == intent
            && a["wire_sha256"] == sha256(&intent)
            && a["wire"] == hex::encode(&intent)
            && a["sha256"] == envelope.payload_sha256
            && text(&a["json"])?.as_bytes() == envelope.payload_utf8_json,
        "stored intent bytes",
    )?;
    Ok(g::Plan {
        intent,
        press: indexed(&v["press"])?.to_vec(),
        release: indexed(&v["release"])?.to_vec(),
    })
}

pub(super) fn identity(s: &t::Scope) -> Value {
    json!({"agent_id":s.agent.agent_id,"branch_id":s.agent.branch_id,"run_id":s.run})
}

pub(super) fn source(s: &t::Source, seq: u64) -> Value {
    json!({"source_id":s.id,"source_boot_id":s.boot,"source_seq":seq})
}

fn validate_pair(intake: &Intake, f: &Value, u: &Value, own: &g::Facts, sync: &g::Sync) -> Result {
    let s = &intake.scope;
    for (record, key, seq) in [(f, "f", 2), (u, "u", 3)] {
        let clock = &record["clock"];
        require(
            record["record_id"] == intake.cfg[key]
                && record["identity"] == identity(s)
                && record["source"] == source(&s.own, seq)
                && record["perception_policy_digest"] == sha256(POLICY)
                && clock["world_id"] == s.world.world_id
                && clock["world_epoch"] == s.world.world_epoch.ok_or("world epoch")?
                && clock["world_boot_id"] == s.world.world_boot_id
                && clock["game_tick"] == sync.tick
                && clock["world_sim_time_ms"] == sync.world_ms
                && clock["core_step"] == 0
                && clock["sim_time_ms"] == 0,
            "F/U registration, source or clock",
        )?;
    }
    let body = &f["body"];
    let nutrition = json!(f64::from(own.food) / 20.0);
    require(
        f["clock"] == u["clock"]
            && f["sensor_sequence"] == 2
            && body["alive"] == true
            && body["grounded"] == true
            && body["hurt_recently"] == false
            && body["health_fraction"].as_f64().is_some_and(|v| v > 0.0)
            && json_schema_equal(&body["nutrition_fraction"], &nutrition)
            && body["normalization_profile_id"] == "java777.points20.v1"
            && body["position"]["dimension"] == "minecraft:overworld"
            && body["air_fraction"].is_null()
            && body["satiety_fraction"].is_null()
            && ["entities", "visible_cells", "audible_event_refs"]
                .iter()
                .all(|key| f[*key].as_array().is_some_and(Vec::is_empty)),
        "own body or sensor",
    )?;
    let inv = &u["inventory"];
    let slots = inv["slots"].as_array().ok_or("inventory slots")?;
    require(
        f["own_inventory"] == *inv
            && inv["visibility"] == "own_body"
            && inv["inventory_id"] == own.inventory
            && inv["owner_ref"] == own.owner
            && inv["revision"] == own.inventory_revision
            && inv["observed_complete"] == true
            && inv["slot_layout_id"] == "java.777.player_menu"
            && slots.len() == 46,
        "inventory identity or completeness",
    )?;
    for (i, slot) in slots.iter().enumerate() {
        require(slot["slot_id"] == format!("slot.{i}"), "slot order")?;
        if i == usize::from(own.selected_slot) {
            require(
                slot["quantity"] == own.count
                    && slot["item_ref"] == own.item
                    && slot["component_digest"] == sha256(APPLE),
                "selected stack",
            )?;
        } else {
            require(
                slot["quantity"] == 0
                    && slot["item_ref"].is_null()
                    && slot["component_digest"].is_null(),
                "nonempty other slot",
            )?;
        }
    }
    Ok(())
}

pub(super) struct Captured {
    pub capture: b::Captured,
    pub own: g::Reading,
    pub input: Vec<u8>,
    pub clock: Value,
}

pub(super) fn capture(c: &Contracts, intake: &mut Intake, v: &Value) -> Result<(Captured, Value)> {
    fields(v, "j f u")?;
    let cut = intake.cut(&v["j"], 19)?;
    let mut receiver = intake.receiver.take().ok_or("already captured")?;
    let sample = gateway(receiver.sample(&cut.boundary))?;
    let (frame, f) = document(c, FRAME, indexed(&v["f"])?)?;
    let (inventory, u) = document(c, INVENTORY, indexed(&v["u"])?)?;
    let own = cut.reading;
    let sync = own.sync.as_ref().ok_or("no sync")?;
    validate_pair(
        intake,
        &frame,
        &inventory,
        own.facts.as_ref().ok_or("facts")?,
        sync,
    )?;

    let clock = frame["clock"].clone();
    let id = input::id(&intake.cfg["j"])?;
    let cursor = &sync.cursor;
    let bytes = serde_json::to_vec(&json!({
        "type":"own","record":id,"binding":own.binding.value(),"ingress":own.ingress,
        "sync":{"source":[cursor.world_id,cursor.world_epoch,cursor.world_boot_id,
                cursor.source_id,cursor.source_boot_id,cursor.source_seq],
            "clock":sync.domain,"login":sync.login,"connection":sync.connection,
            "ingress":sync.ingress,"received_ns":sync.received_ns.to_string(),
            "tick":sync.tick,"world_ms":sync.world_ms},
        "received_at":clock["received_at"],"applied_revision":1,"facts":v["j"]["facts"]
    }))?;
    let input = b::Input {
        reading: own.clone(),
        id,
        original: bytes.clone(),
        received_at: text(&clock["received_at"])?.into(),
        revision: 1,
    };
    let capture = gateway(receiver.capture(&cut.boundary, input))?;
    require(capture.sample() == &sample, "inconsistent sample at J")?;
    let reply = json!({"f":f,"u":u,"j":raw(&bytes)?,"sample":input::sample(&sample)});
    Ok((
        Captured {
            capture,
            own,
            input: bytes,
            clock,
        },
        reply,
    ))
}
