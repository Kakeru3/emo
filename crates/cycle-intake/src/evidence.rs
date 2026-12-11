//! Domain-separated primary observation captures for this local profile.
//! Wire: 64-byte Ed25519 signature, u16 BE ID length, UTF-8 ID, followed
//! by the unmodified UTF-8 v2 primary observation bytes.
use crate::{
    Coordinator, Result,
    input::{self, Event, Registration, SCHEMA},
};
use emo_contracts::{Contracts, MAX_ENVELOPE_BYTES, json_schema_equal, sha256};
use ring::signature::Ed25519KeyPair;
use serde_json::{Value, json};
use std::path::Path;

const DOMAIN: &[u8] = b"emo.reference.observation-cycle/signed-primary-capture/v1\0";
pub const MAX: usize = 64 + 2 + 128 + MAX_ENVELOPE_BYTES;
fn primary(c: &Contracts, raw: &[u8]) -> Result<Value> {
    let v = c.validate_record(SCHEMA, raw)?;
    if !v["observation_evidence_ids"]
        .as_array()
        .is_some_and(Vec::is_empty)
    {
        return Err("primary capture cannot have derived or nested evidence".into());
    }
    Ok(v)
}
pub fn pack(contracts: &Contracts, key: &Path, id: &str, raw: &Path, out: &Path) -> Result<()> {
    if !input::valid_id(id) {
        return Err("invalid evidence ID".into());
    }
    let raw = input::read_bound(raw, MAX_ENVELOPE_BYTES)?;
    input::actor_clock_ms(&primary(contracts, &raw)?["clock"])?;
    let body = [&(id.len() as u16).to_be_bytes()[..], id.as_bytes(), &raw].concat();
    let key = Ed25519KeyPair::from_pkcs8(&input::read_bound(key, 4096)?)
        .map_err(|_| "invalid signing key")?;
    let sig = key.sign(&[DOMAIN, &body].concat());
    input::write_new(out, &[sig.as_ref(), &body].concat(), 0o600)
}
struct Capture {
    id: String,
    record: Value,
    event: Event,
}
fn verify(c: &Contracts, r: &Registration, bytes: &[u8]) -> Result<Capture> {
    if !(68..=MAX).contains(&bytes.len()) {
        return Err("invalid signed capture size".into());
    }
    let (sig, body) = bytes.split_at(64);
    let len = usize::from(u16::from_be_bytes([body[0], body[1]]));
    let text = body.get(2..2 + len).ok_or("invalid capture ID size")?;
    let id = std::str::from_utf8(text)?;
    if !input::valid_id(id) {
        return Err("invalid capture ID".into());
    }
    let record = primary(c, &body[2 + len..])?;
    let event = input::authenticate(r, &record, &[DOMAIN, body].concat(), sig, bytes)?;
    Ok(Capture {
        id: id.into(),
        record,
        event,
    })
}
fn matches_record(primary: &Value, derived: &Value) -> bool {
    // Preserve every measured value and the complete source clock, including
    // captured receive timestamp. Only the derived report's references differ.
    let mut d = derived.clone();
    d["observation_evidence_ids"] = json!([]);
    json_schema_equal(primary, &d)
}
impl Coordinator {
    fn capture(&mut self, id: &str) -> Result<(Capture, Vec<u8>)> {
        let r = &self.registration;
        let row = self
            .db
            .query_opt(
                "SELECT signed_original,digest FROM emo_cycle_intake.captures
             WHERE agent_id=$1 AND branch_id=$2 AND evidence_id=$3",
                &[&r.agent, &r.branch, &id],
            )?
            .ok_or("missing observation evidence")?;
        let bytes: Vec<u8> = row.get(0);
        let capture = verify(&self.contracts, r, &bytes)?;
        if capture.id != id || row.get::<_, &[u8]>(1) != persistence::digest(&bytes) {
            return Err("capture custody mismatch".into());
        }
        Ok((capture, bytes))
    }
    pub(super) fn resolve_evidence(&mut self, event: &mut Event, record: &Value) -> Result<()> {
        for id in &event.evidence_ids {
            let (capture, _) = self.capture(id)?;
            if !matches_record(&capture.record, record) {
                return Err("capture disagrees with referenced observation".into());
            }
            event
                .verified_evidence_sha256
                .insert(id.clone(), capture.event.signed_sha256);
        }
        Ok(())
    }
    pub(super) fn conflicting_input(&mut self, event: &Event, bytes: &[u8]) -> Result<bool> {
        let r = &self.registration;
        let row=self.db.query_one("SELECT EXISTS (SELECT FROM emo_store.input_journal
             WHERE agent_id=$1 AND branch_id=$2 AND payload<>$10 AND
             (record_id=$3 OR (world_id,world_epoch,world_boot_id,source_id,source_boot_id,source_seq)
              = ($4,$5,$6,$7,$8,$9)))",
          &[&r.agent,&r.branch,&event.id,&r.world,&r.world_epoch,&r.world_boot,&event.source,&r.streams[&event.source].boot,&event.sequence,&bytes])?;
        Ok(row.get(0))
    }
    pub fn register_capture(&mut self, bytes: &[u8]) -> Result<Value> {
        self.origin()?;
        let r = &self.registration;
        let capture = verify(&self.contracts, r, bytes)?;
        let id = &capture.id;
        let existing = self.db.query_opt(
            "SELECT signed_original FROM emo_cycle_intake.captures
             WHERE agent_id=$1 AND branch_id=$2 AND evidence_id=$3",
            &[&r.agent, &r.branch, id],
        )?;
        let duplicate = if let Some(row) = existing {
            if row.get::<_, &[u8]>(0) != bytes {
                return Err("conflicting immutable observation evidence ID".into());
            }
            true
        } else {
            // A previously journaled or committed report cannot acquire an
            // apparent earlier source retrospectively, even after an upgrade.
            let row = self.db.query_one(
                "SELECT EXISTS (SELECT FROM emo_store.input_journal
                 WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3)",
                &[&r.agent, &r.branch, &capture.event.id],
            )?;
            if row.get::<_, bool>(0) {
                return Err("capture arrived after its journaled observation".into());
            }
            self.db.execute("INSERT INTO emo_cycle_intake.captures (agent_id,branch_id,evidence_id,signed_original)
                 VALUES ($1,$2,$3,$4)",&[&r.agent,&r.branch,id,&bytes])?;
            false
        };
        Ok(
            json!({"evidence_id":id,"observation":capture.event.id,"signed_sha256":sha256(bytes),"duplicate":duplicate}),
        )
    }
    pub fn evidence(&mut self, id: &str, output: Option<&Path>) -> Result<Value> {
        self.origin()?;
        let (capture, bytes) = self.capture(id)?;
        if let Some(out) = output {
            input::write_new(out, &bytes, 0o600)?;
        }
        Ok(json!({"evidence_id":id,"signed_sha256":sha256(&bytes),"primary":capture.record}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolution_ignores_only_derived_links() {
        let raw = json!({"record_id":"o","kind":"discrete_observation","source":{"source_boot_id":"old"},"clock":{"core_step":0,"sim_time_ms":0},"payload":{"amount":0.2},"observation_evidence_ids":[]});
        let mut event = raw.clone();
        event["observation_evidence_ids"] = json!(["opaque-origin-id"]);
        assert!(matches_record(&raw, &event));
        for (path, value) in [
            ("/record_id", json!("other")),
            ("/kind", json!("imagined")),
            ("/source/source_boot_id", json!("new")),
            ("/clock/sim_time_ms", json!(4)),
            ("/payload/amount", json!(0.1)),
        ] {
            let mut bad = raw.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(!matches_record(&bad, &event));
        }
    }
}
