//! Verified PostgreSQL fixture frames. The caller authorizes the source executable at initialization.
use super::*;
use serde_json::Value;
use std::{fs::File, io::Read, path::Path, process::Command};
pub fn binary_digest(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}
pub fn fetch(bin: &Path, s: &Scope, rev: u64, role: Role) -> Result<Event> {
    let call = |verb: &str| -> Result<Value> {
        let out = Command::new(bin)
            // This provider accepts archived REFERENCE_ONLY observations. Never
            // enter an optional research branch requiring the journal now locked.
            .env_remove("EMO_RESEARCH_JOURNAL")
            .env_remove("EMO_RESEARCH_PROVIDER")
            .arg(verb)
            .arg(&s.agent)
            .arg(&s.branch)
            .arg(rev.to_string())
            .output()?;
        if !out.status.success() {
            return Err(format!(
                "reference provider {verb} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )
            .into());
        }
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let checked = call("recompute")?;
    let v = call("inspect")?;
    require(
        checked["matches"] == true && checked["recomputed_sha256"] == v["frame_sha256"],
        "unverified source frame",
    )?;
    let snap = &v["snapshot"];
    require(
        snap["mode"] == "REFERENCE_ONLY"
            && matches!(
                snap["format"].as_str(),
                Some("emo.reference-run.v1" | "emo.reference-run.v2")
            )
            && snap["agent"] == s.agent
            && snap["branch"] == s.branch
            && snap["revision"] == rev,
        "unsupported source projection",
    )?;
    let text = |v: &Value| -> Result<String> { Ok(v.as_str().ok_or("missing text")?.to_string()) };
    let uint = |v: &Value| -> Result<u64> { Ok(v.as_u64().ok_or("missing integer")?) };
    let body = |v: &Value| -> Result<i32> {
        Ok(i32::try_from(
            v.as_i64().ok_or("missing body measurement")?,
        )?)
    };
    let frame = text(&v["frame_sha256"])?;
    let request = text(&snap["request"])?;
    let sim_ms = uint(&snap["sim_ms"])?;
    let inputs = v["inputs"].as_array().ok_or("missing inputs")?;
    require(inputs.len() == 1, "expected one source input")?;
    let input = &inputs[0];
    let body_value = &snap["observation"];
    match snap["phase"].as_str() {
        Some("selected") => {
            let intent = &snap["open"];
            require(
                input["id"] == format!("scene.{request}")
                    && input["value"] == *body_value
                    && intent["observation"] == *body_value
                    && intent["request"] == request
                    && intent["revision"] == rev
                    && intent["agent"] == s.agent
                    && intent["branch"] == s.branch,
                "source scene and accepted intent disagree",
            )?;
            Ok(Event::Issue {
                role,
                selected: Selection {
                    scope: s.clone(),
                    revision: rev,
                    sim_ms,
                    frame,
                    message: text(&intent["message_id"])?,
                    request,
                    action: serde_json::from_value(intent["selected"].clone())?,
                    before: body(&body_value["energy"])?,
                    sequence: uint(&body_value["sequence"])?,
                },
            })
        }
        Some("settled") => {
            let receipt = &input["value"];
            let intent = &receipt["intent"];
            require(
                input["id"] == format!("result.{request}")
                    && receipt["after"] == *body_value
                    && intent["request"] == request
                    && intent["agent"] == s.agent
                    && intent["branch"] == s.branch
                    && intent["revision"].as_u64().and_then(|n| n.checked_add(1)) == Some(rev)
                    && v["commit_id"] == format!("settle.{request}"),
                "unmatched observed result",
            )?;
            Ok(Event::Observe {
                role,
                result: Observed {
                    scope: s.clone(),
                    revision: rev,
                    sim_ms,
                    frame,
                    parent: text(&snap["previous_frame_sha256"])?,
                    message: text(&intent["message_id"])?,
                    request,
                    input_id: text(&input["id"])?,
                    input_sha256: text(&input["sha256"])?,
                    sequence: uint(&body_value["sequence"])?,
                    after: body(&body_value["energy"])?,
                },
            })
        }
        _ => Err(
            "only selected actions and observed fixture receipts can enter this provider".into(),
        ),
    }
}
