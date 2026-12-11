use crate::Result;
use emo_contracts::{Contracts, Envelope, MAX_ENVELOPE_BYTES, safe_integer, sha256};
use prost::Message;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub const SCHEMA: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/DiscreteObservation";
pub const PROFILE: &str = "emo.reference.observation-cycle.v1";
pub const LIMIT: usize = 32;
const DOMAIN: &[u8] = b"emo.reference.observation-cycle/sign-envelope/v1\0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Producer {
    pub boot: String,
    pub ed25519_public_key: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub profile: String,
    pub agent: String,
    pub branch: String,
    pub run: String,
    pub world: String,
    pub world_epoch: i64,
    pub world_boot: String,
    pub perception_policy_digest: String,
    #[serde(deserialize_with = "distinct_streams")]
    pub streams: BTreeMap<String, Producer>,
}
pub(crate) fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}
impl Registration {
    pub fn validate(&self) -> Result<()> {
        if self.profile != PROFILE
            || !(0..=9007199254740991).contains(&self.world_epoch)
            || ![
                &self.agent,
                &self.branch,
                &self.run,
                &self.world,
                &self.world_boot,
            ]
            .iter()
            .all(|x| valid_id(x))
            || self.streams.is_empty()
            || self.streams.len() > 128
            || self
                .perception_policy_digest
                .strip_prefix("sha256:")
                .and_then(|s| hex::decode(s).ok())
                .is_none_or(|v| v.len() != 32)
        {
            return Err("invalid observation cycle registration".into());
        }
        let mut keys = BTreeSet::new();
        for (source, p) in &self.streams {
            let key = hex::decode(&p.ed25519_public_key)?;
            if !valid_id(source) || !valid_id(&p.boot) || key.len() != 32 || !keys.insert(key) {
                return Err(
                    "each source requires a distinct registered Ed25519 key and boot".into(),
                );
            }
        }
        Ok(())
    }
}
pub fn read_bound(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    File::open(path)?.take(max as u64 + 1).read_to_end(&mut v)?;
    if v.len() > max {
        return Err("input exceeds byte limit".into());
    }
    Ok(v)
}
pub fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
pub fn keygen(path: &Path) -> Result<String> {
    let der = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "OS key generation failed")?;
    let key = Ed25519KeyPair::from_pkcs8(der.as_ref()).map_err(|_| "invalid generated key")?;
    write_new(path, der.as_ref(), 0o600)?;
    Ok(hex::encode(key.public_key().as_ref()))
}
fn signed_message(wire: &[u8]) -> Vec<u8> {
    [DOMAIN, wire].concat()
}
pub fn pack(contracts: &Contracts, key: &Path, payload: &Path, out: &Path) -> Result<()> {
    let bytes = read_bound(payload, MAX_ENVELOPE_BYTES)?;
    actor_clock_ms(&contracts.validate_record(SCHEMA, &bytes)?["clock"])?;
    let e = Envelope {
        schema_id: SCHEMA.into(),
        schema_digest: contracts.schema_digest(SCHEMA)?.into(),
        payload_sha256: sha256(&bytes),
        payload_utf8_json: bytes,
    };
    let wire = e.encode_to_vec();
    if wire.len() > MAX_ENVELOPE_BYTES {
        return Err("envelope exceeds limit".into());
    }
    let key =
        Ed25519KeyPair::from_pkcs8(&read_bound(key, 4096)?).map_err(|_| "invalid signing key")?;
    let signature = key.sign(&signed_message(&wire));
    write_new(out, &[signature.as_ref(), &wire].concat(), 0o600)
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Change {
    Damage {
        health_change_fraction: f64,
    },
    Block {
        dimension: String,
        x: i32,
        y: i32,
        z: i32,
        before: Option<String>,
        after: String,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub source: String,
    pub sequence: i64,
    pub source_ms: u64,
    pub game_tick: u64,
    pub world_ms: u64,
    pub evidence_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub verified_evidence_sha256: BTreeMap<String, String>,
    pub change: Change,
    pub signed_sha256: String,
}
impl Event {
    pub fn urgent(&self) -> bool {
        matches!(&self.change, Change::Damage { .. })
    }
}
fn text(v: &Value, key: &str) -> Result<String> {
    Ok(v[key].as_str().ok_or("missing string")?.into())
}
fn integer(v: &Value, key: &str) -> Result<u64> {
    safe_integer(&v[key]).ok_or_else(|| "invalid safe integer".into())
}
pub fn step_ms(step: u64) -> Result<u64> {
    step.checked_mul(100)
        .filter(|ms| *ms < (1_u64 << 53))
        .ok_or_else(|| "fixed 100-ms actor clock exceeds the JSON safe range".into())
}
pub(super) fn actor_clock_ms(clock: &Value) -> Result<u64> {
    let ms = integer(clock, "sim_time_ms")?;
    if step_ms(integer(clock, "core_step")?)? != ms {
        return Err("actor clock must satisfy sim_time_ms = core_step * 100".into());
    }
    Ok(ms)
}
fn coordinate(v: &Value, key: &str) -> Result<i32> {
    let n = v[key].as_f64().ok_or("missing grid coordinate")?;
    if !n.is_finite() || n.fract() != 0. || n < f64::from(i32::MIN) || n > f64::from(i32::MAX) {
        return Err("this profile requires integer block coordinates".into());
    }
    if !emo_contracts::json_schema_equal(&v[key], &Value::from(n as i32)) {
        return Err("imprecise block grid coordinate".into());
    }
    Ok(n as i32)
}
/// Validate the signed report alone. Coordinator admission additionally resolves its captures.
pub fn verify(contracts: &Contracts, r: &Registration, signed: &[u8]) -> Result<Event> {
    Ok(verified_record(contracts, r, signed)?.0)
}
pub(crate) fn verified_record(
    contracts: &Contracts,
    r: &Registration,
    signed: &[u8],
) -> Result<(Event, Value)> {
    if !(65..=MAX_ENVELOPE_BYTES + 64).contains(&signed.len()) {
        return Err("invalid signed envelope size".into());
    }
    let (sig, wire) = signed.split_at(64);
    let (_, v) = contracts.decode_envelope(SCHEMA, wire)?;
    let event = authenticate(r, &v, &signed_message(wire), sig, signed)?;
    Ok((event, v))
}
pub(crate) fn authenticate(
    r: &Registration,
    v: &Value,
    message: &[u8],
    sig: &[u8],
    signed: &[u8],
) -> Result<Event> {
    let src = &v["source"];
    let clock = &v["clock"];
    let id = &v["identity"];
    let source = text(src, "source_id")?;
    let p = r.streams.get(&source).ok_or("unregistered source")?;
    UnparsedPublicKey::new(&ED25519, hex::decode(&p.ed25519_public_key)?)
        .verify(message, sig)
        .map_err(|_| "invalid source signature")?;
    if src["source_boot_id"] != p.boot
        || id["agent_id"] != r.agent
        || id["branch_id"] != r.branch
        || id["run_id"] != r.run
        || clock["world_id"] != r.world
        || integer(clock, "world_epoch")? as i64 != r.world_epoch
        || clock["world_boot_id"] != r.world_boot
        || v["perception_policy_digest"] != r.perception_policy_digest
    {
        return Err("record disagrees with authorized scope/boot/policy".into());
    }
    let payload = &v["payload"];
    let change = match payload["type"].as_str() {
        Some("damage") if payload["subject_ref"] == r.agent => Change::Damage {
            health_change_fraction: payload["health_change_fraction"]
                .as_f64()
                .ok_or("invalid damage fraction")?,
        },
        Some("block_change") => {
            let pos = &payload["position"];
            Change::Block {
                dimension: text(pos, "dimension")?,
                x: coordinate(pos, "x")?,
                y: coordinate(pos, "y")?,
                z: coordinate(pos, "z")?,
                before: payload["before"].as_str().map(String::from),
                after: text(payload, "after")?,
            }
        }
        _ => return Err("unsupported observation in this profile".into()),
    };
    Ok(Event {
        id: text(v, "record_id")?,
        source,
        sequence: integer(src, "source_seq")? as i64,
        source_ms: actor_clock_ms(clock)?,
        world_ms: integer(clock, "world_sim_time_ms")?,
        game_tick: integer(clock, "game_tick")?,
        evidence_ids: serde_json::from_value(v["observation_evidence_ids"].clone())?,
        verified_evidence_sha256: BTreeMap::new(),
        change,
        signed_sha256: sha256(signed),
    })
}

fn distinct_streams<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, Producer>, D::Error> {
    struct Streams;
    impl<'de> serde::de::Visitor<'de> for Streams {
        type Value = BTreeMap<String, Producer>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of distinct registered stream names")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry()? {
                if out.insert(k, v).is_some() {
                    return Err(serde::de::Error::custom("duplicate registered stream name"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(Streams)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_clock_requires_exact_safe_tick_conversion() {
        for (step, ms) in [
            (0_u64, 0_u64),
            (1, 100),
            (2, 200),
            (90_071_992_547_409, 9_007_199_254_740_900),
        ] {
            let clock = serde_json::json!({"core_step":step,"sim_time_ms":ms,"world_sim_time_ms":91,"game_tick":19});
            assert_eq!(actor_clock_ms(&clock).unwrap(), ms);
        }
        let integral: Value =
            serde_json::from_str(r#"{"core_step":2.000,"sim_time_ms":2e2}"#).unwrap();
        assert_eq!(actor_clock_ms(&integral).unwrap(), 200);
        for raw in [
            r#"{"core_step":2,"sim_time_ms":0}"#,
            r#"{"core_step":0,"sim_time_ms":100}"#,
            r#"{"core_step":1.0000000000000000001,"sim_time_ms":100}"#,
            r#"{"core_step":1,"sim_time_ms":100.0000000000000000001}"#,
            r#"{"core_step":90071992547410,"sim_time_ms":9007199254741000}"#,
            r#"{"core_step":9007199254740991,"sim_time_ms":9007199254740991}"#,
            r#"{"core_step":-1,"sim_time_ms":0}"#,
        ] {
            assert!(
                actor_clock_ms(&serde_json::from_str(raw).unwrap()).is_err(),
                "{raw}"
            );
        }
        assert!(step_ms(u64::MAX).is_err());
    }
    #[test]
    fn duplicated_authority_or_ambiguous_packet_coordinates_are_rejected() {
        let p = r#"{"boot":"sensor","ed25519_public_key":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        let json = format!(
            r#"{{"profile":"{PROFILE}","agent":"a","branch":"b","run":"r","world":"w","world_epoch":1,"world_boot":"w1","perception_policy_digest":"sha256:{}","streams":{{"eye":{p},"eye":{p}}}}}"#,
            "0".repeat(64)
        );
        assert!(serde_json::from_str::<Registration>(&json).is_err());
        let v: Value = serde_json::from_str(r#"{"x":1.00000000000000000001}"#).unwrap();
        assert!(coordinate(&v, "x").is_err());
        let v: Value = serde_json::from_str(r#"{"x":-3.0}"#).unwrap();
        assert_eq!(coordinate(&v, "x").unwrap(), -3);
    }
}
