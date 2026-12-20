use super::*;
use language_worker::{Control, TASK, inference::bounded};
use std::{os::unix::fs::DirBuilderExt, path::Path};
use worker_rpc::coordinator::response::{Reply, verify};

pub(super) const PARTS: [&str; 4] = ["task", "view", "intent", "control"];

pub(super) fn prepare(dir: &Path, m: &Value) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(dir)?;
    for name in PARTS {
        worker_rpc::atomic_write(
            &dir.join(format!("{name}.json")),
            &serde_json::to_vec(&m[name])?,
        )
        .map_err(worker_rpc::err)?;
    }
    Ok(())
}

pub(super) fn unchanged(dir: &Path, m: &Value) -> bool {
    PARTS.iter().all(|name| {
        let path = dir.join(format!("{name}.json"));
        path.symlink_metadata().is_ok_and(|x| x.is_file())
            && bounded(&path)
                .is_ok_and(|bytes| serde_json::to_vec(&m[*name]).is_ok_and(|v| bytes == v))
    })
}

pub(super) fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| format!("missing {key}").into())
}

fn descriptor(b: &[u8]) -> Value {
    json!({"length":b.len(),"sha256":sha256(b)})
}
fn header(e: &Envelope) -> Value {
    json!({"schema_id":e.schema_id,"schema_digest":e.schema_digest,"payload_sha256":e.payload_sha256,
        "payload":descriptor(&e.payload_utf8_json)})
}
pub(super) fn request(c: &Contracts, m: &Value) -> Result<(Value, Envelope)> {
    let raw =
        worker_rpc::envelope(c, TASK, serde_json::to_vec(&m["task"])?).map_err(worker_rpc::err)?;
    let mut fields = json!({"material":m,"envelope":header(&raw)});
    for field in ["intent", "view", "control"] {
        let original = serde_json::to_string(&m[field])?;
        fields[field] = json!({"bytes_utf8":original,"descriptor":descriptor(original.as_bytes())});
    }
    Ok((fields, raw))
}

#[derive(Clone)]
pub(super) struct Observation {
    pub info: Value,
    pub payload: Option<Vec<u8>>,
    pub blob: Option<Vec<u8>>,
}
impl Observation {
    pub fn from_wire(reply: worker_rpc::Result<Reply>) -> Self {
        match reply {
            Ok(Reply {
                envelope,
                candidate,
                rejection,
            }) => Self {
                info: json!({"envelope":header(&envelope),"candidate":candidate.as_deref().map(descriptor),
                            "rejection":rejection}),
                payload: Some(envelope.payload_utf8_json),
                blob: candidate,
            },
            Err(e) => Self {
                info: json!({"transport_error":e.to_string()}),
                payload: None,
                blob: None,
            },
        }
    }

    pub fn reply(&self) -> Result<Option<Reply>> {
        let Some(payload) = &self.payload else {
            let detail = text(&self.info, "transport_error")?;
            if self.blob.is_some() || self.info != json!({"transport_error":detail}) {
                return Err("ambiguous transport failure".into());
            }
            return Ok(None);
        };
        let h = &self.info["envelope"];
        let e = Envelope {
            schema_id: text(h, "schema_id")?.into(),
            schema_digest: text(h, "schema_digest")?.into(),
            payload_sha256: text(h, "payload_sha256")?.into(),
            payload_utf8_json: payload.clone(),
        };
        let rejection = match self.info.get("rejection") {
            Some(Value::Null) => None,
            Some(Value::String(detail)) => Some(detail.clone()),
            _ => return Err("missing or malformed RPC rejection".into()),
        };
        if self.info
            != json!({"envelope":header(&e),
            "candidate":self.blob.as_deref().map(descriptor),"rejection":rejection})
        {
            return Err("changed received bytes or descriptor".into());
        }
        Ok(Some(Reply {
            envelope: e,
            candidate: self.blob.clone(),
            rejection,
        }))
    }

    pub fn review(&self, c: &Contracts, source: &Authorized) -> Result<Review> {
        let Some(reply) = self.reply()? else {
            return Ok(Review::reject(
                "no_response",
                text(&self.info, "transport_error")?,
            ));
        };
        Ok(
            match review_received(c, source.job(), source.material(), &reply) {
                Err(e) => Review::reject("invalid_response", &e.to_string()),
                Ok(outcome) => {
                    let (archive, span) = source.archive(c, &outcome)?;
                    let result = &outcome["worker_result"];
                    let status = text(result, "status")?;
                    let reason = match (reply.rejection.as_ref(), status, span.is_some()) {
                        (Some(_), _, _) => "rpc_rejected",
                        (_, "failed", _) => "failed",
                        (_, "cancelled", _) => "worker_cancelled",
                        (_, "proposed", false) => "no_span",
                        (_, "proposed", true) => "eligible",
                        _ => return Err("unknown worker result".into()),
                    };
                    let evidence = json!({"status":status,"record":result["record_id"],"error":result["error_code"],
                    "worker_elapsed_ms":result["elapsed_ms"],"reason":reason,"rpc_rejection":reply.rejection,
                    "reconstructed_wrapper_sha256":sha256(&serde_json::to_vec(&outcome)?)});
                    Review {
                        reason,
                        evidence,
                        offer: span
                            .filter(|_| reason == "eligible")
                            .map(|sentence| Offer { archive, sentence }),
                    }
                }
            },
        )
    }
}

pub(super) struct Review {
    pub reason: &'static str,
    pub evidence: Value,
    pub offer: Option<Offer>,
}
impl Review {
    fn reject(reason: &'static str, detail: &str) -> Self {
        Self {
            reason,
            evidence: json!({"reason":reason,"detail":detail}),
            offer: None,
        }
    }
}
pub(super) struct Offer {
    pub archive: Value,
    pub sentence: String,
}

pub(super) fn review_received(
    c: &Contracts,
    job: &language_worker::Job,
    m: &Value,
    reply: &Reply,
) -> Result<Value> {
    let control: Control = serde_json::from_value(m["control"].clone())?;
    verify(c, &m["task"], job, &control, reply).map_err(worker_rpc::err)?;
    job.fixed_rpc_outcome(c, &control, &reply.envelope, reply.candidate.as_deref())
}

pub(super) fn logical(m: &Value, now: u64) -> bool {
    let t = &m["task"];
    t["clock"]["sim_time_ms"].as_u64().is_some_and(|n| n <= now)
        && t["valid_until_sim_time_ms"]
            .as_u64()
            .is_some_and(|n| n >= now)
        && m["intent"]["expires_sim_time_ms"]
            .as_u64()
            .is_some_and(|n| n >= now)
}
