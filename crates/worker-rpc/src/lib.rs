//! Loopback mTLS Worker service. The worker accepts the canonical v2 Envelope,
//! while the local coordinator holds the authoritative scope and control record.
pub mod wire {
    tonic::include_proto!("emotionai.v1");
}
pub mod coordinator;
pub mod game_tick;
pub mod gateway_lease;
pub mod guard;
pub mod plan;
pub mod service;
use emo_contracts::{Contracts, Envelope, json_schema_equal, safe_integer, sha256};
use language_worker::{Control, Job, inference::bounded};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tonic::{
    Request, Status,
    transport::{Certificate, Identity},
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn invalid(e: impl std::fmt::Display) -> Status {
    Status::invalid_argument(e.to_string())
}
pub fn read_control(root: &Path) -> Result<Control> {
    validated_control(&Contracts::new()?, root)
}

fn validated_control(contracts: &Contracts, root: &Path) -> Result<Control> {
    let raw = bounded(&root.join("control.json")).map_err(err)?;
    Ok(serde_json::from_value(
        contracts.validate_language_control(&raw)?,
    )?)
}
// A proposal and its one content-addressed utterance are one creation event.
fn proposal_clock(result: &Value, utterance: &Value) -> Result<u64> {
    let created = safe_integer(&result["provenance"]["created_sim_time_ms"])
        .ok_or("invalid result creation clock")?;
    if safe_integer(&utterance["created_sim_time_ms"]) != Some(created)
        || safe_integer(&utterance["provenance"]["created_sim_time_ms"]) != Some(created)
    {
        return Err("candidate/result creation clock mismatch".into());
    }
    Ok(created)
}

fn check_publication_time(created: u64, previous: u64, current: u64) -> Result<()> {
    if current < created || current < previous {
        return Err("logical_clock_regression at proposal publication".into());
    }
    Ok(())
}

pub fn prepare(c: &Contracts, root: &Path, task: &[u8]) -> Result<Job> {
    Ok(Job::validate(
        c,
        task,
        &bounded(&root.join("view.json")).map_err(err)?,
        &bounded(&root.join("intent.json")).map_err(err)?,
    )
    .map_err(err)?)
}
pub fn envelope(c: &Contracts, schema: &str, bytes: Vec<u8>) -> Result<Envelope> {
    c.validate_record(schema, &bytes)?;
    Ok(Envelope {
        schema_id: schema.into(),
        schema_digest: c.schema_digest(schema)?.into(),
        payload_sha256: sha256(&bytes),
        payload_utf8_json: bytes,
    })
}
pub fn tls_files(keys: &Path, role: &str) -> Result<(Certificate, Identity)> {
    let ca = Certificate::from_pem(fs::read(keys.join("ca.pem"))?);
    let identity = Identity::from_pem(
        fs::read(keys.join(format!("{role}.pem")))?,
        fs::read(keys.join(format!("{role}.key")))?,
    );
    Ok((ca, identity))
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or("output needs a directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}
pub fn artifact_path(root: &Path, digest: &str) -> Result<PathBuf> {
    let h = digest.strip_prefix("sha256:").ok_or("missing SHA-256")?;
    if h.len() != 64
        || !h
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err("invalid artifact digest".into());
    }
    Ok(root.join(format!("{h}.json")))
}
pub fn rpc_budget<T>(r: &Request<T>) -> std::result::Result<Duration, Status> {
    let v = r
        .metadata()
        .get("grpc-timeout")
        .ok_or_else(|| invalid("explicit grpc-timeout required"))?
        .to_str()
        .map_err(invalid)?;
    if !(2..=9).contains(&v.len()) {
        return Err(invalid("invalid grpc-timeout"));
    }
    let (n, unit) = v.split_at(v.len() - 1);
    if !n.bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid("invalid grpc-timeout"));
    }
    let n = n.parse::<u64>().map_err(invalid)?;
    Ok(match unit {
        "n" => Duration::from_nanos(n),
        "u" => Duration::from_micros(n),
        "m" => Duration::from_millis(n),
        "S" => Duration::from_secs(n),
        "M" => Duration::from_secs(n * 60),
        "H" => Duration::from_secs(n * 3600),
        _ => return Err(invalid("invalid grpc-timeout unit")),
    })
}
pub fn emit(event: Value) {
    eprintln!("{event}");
}
fn valid_id(id: &str) -> bool {
    id.len() <= 128
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grpc_deadlines_require_units_presence_and_limited_digits() {
        let mut r = Request::new(());
        assert!(rpc_budget(&r).is_err());
        for (raw, micros) in [("2S", 2_000_000), ("20m", 20_000), ("2u", 2), ("0H", 0)] {
            r.metadata_mut()
                .insert("grpc-timeout", raw.parse().unwrap());
            assert_eq!(rpc_budget(&r).unwrap(), Duration::from_micros(micros));
        }
        for raw in ["10", "-1S", "100000000m", "3s", "S"] {
            r.metadata_mut()
                .insert("grpc-timeout", raw.parse().unwrap());
            assert!(rpc_budget(&r).is_err());
        }
    }
    #[test]
    fn artifact_reference_is_digest_only() {
        for s in ["../task.json", "sha256:..", "sha256:XYZ"] {
            assert!(artifact_path(Path::new("/a"), s).is_err());
        }
    }
}

#[cfg(test)]
mod proposal_clock_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn construction_and_provenance_identify_one_measured_clock() {
        let result = json!({"provenance":{"created_sim_time_ms":120100}});
        let mut candidate =
            json!({"created_sim_time_ms":120100.0,"provenance":{"created_sim_time_ms":120100}});
        assert_eq!(proposal_clock(&result, &candidate).unwrap(), 120100);
        candidate["provenance"]["created_sim_time_ms"] = json!(120101);
        assert!(proposal_clock(&result, &candidate).is_err());
        candidate["created_sim_time_ms"] = json!(120101);
        assert!(proposal_clock(&result, &candidate).is_err());
    }
}
