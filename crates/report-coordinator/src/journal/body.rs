//! PostgreSQL jsonb cannot represent U+0000. Only opaque RPC fields can
//! require an extra JSON string layer. Keep all SQL selectors at top level.
//! The payload and blob are independent bytea columns and never pass here.
use super::*;

const PACKED: &str = "rpc_metadata_json";

fn has_nul(v: &Value) -> bool {
    match v {
        Value::String(s) => s.contains('\0'),
        Value::Array(a) => a.iter().any(has_nul),
        Value::Object(o) => o.values().any(has_nul),
        _ => false,
    }
}

fn fields(stage: &str, body: &Value) -> Result<&'static [&'static str]> {
    match stage {
        "receive" => Ok(&["observed", "evidence"]),
        "cancel_rpc" => match body["acknowledged"].as_bool() {
            Some(true) => Ok(&["ack"]),
            Some(false) => Ok(&["reason"]),
            None => Err("missing cancellation outcome".into()),
        },
        _ => Ok(&[]),
    }
}

pub(crate) fn encode(stage: &str, body: &Value) -> Result<Vec<u8>> {
    let fields = fields(stage, body)?;
    let map = body.as_object().ok_or("invalid event")?;
    let common = ["report", "task", "attempt", "pid"];
    let selectors: &[&str] = match stage {
        "issue" => &["inputs", "window", "request", "check"],
        "consume" => &["check"],
        "cancel" => &["cancel_id", "generation", "check"],
        "decide" if body.get("tentative").is_some() => &["reason", "check", "tentative"],
        "decide" => &["reason", "check"],
        "receive"
            if body["check"].is_object()
                && body["dispatch"].is_object()
                && body["reason"].is_string()
                && body["observed"].is_object()
                && body["evidence"].is_object() =>
        {
            &["check", "reason", "dispatch"]
        }
        "cancel_rpc"
            if body["notification"].is_object()
                && ((body["acknowledged"] == true && body["ack"].is_object())
                    || (body["acknowledged"] == false && body["reason"].is_string())) =>
        {
            &["acknowledged", "notification"]
        }
        _ => return Err("invalid RPC event field type".into()),
    };
    if map.len() != common.len() + selectors.len() + fields.len()
        || !common
            .iter()
            .chain(selectors)
            .chain(fields)
            .all(|k| map.contains_key(*k))
        || !body["pid"].is_u64()
    {
        return Err("unexpected RPC event fields".into());
    }
    if fields.iter().any(|k| has_nul(&body[*k])) {
        let mut outer = map.clone();
        let mut inner = json!({});
        for key in fields {
            inner[*key] = outer.remove(*key).ok_or("missing RPC metadata")?;
        }
        outer.insert(PACKED.into(), Value::String(serde_json::to_string(&inner)?));
        return Ok(serde_json::to_vec(&outer)?);
    }
    Ok(serde_json::to_vec(body)?)
}

pub(crate) fn decode(stage: &str, raw: &[u8]) -> Result<Value> {
    let mut b: Value = serde_json::from_slice(raw)?;
    let fields = fields(stage, &b)?;
    let map = b.as_object_mut().ok_or("invalid event body")?;
    if let Some(packed) = map.remove(PACKED) {
        let inner: Value = serde_json::from_str(packed.as_str().ok_or("invalid RPC metadata")?)?;
        if fields.is_empty() || inner.as_object().is_none_or(|o| o.len() != fields.len()) {
            return Err("unexpected RPC metadata".into());
        }
        for key in fields {
            let v = inner.get(*key).ok_or("missing RPC metadata")?;
            if map.insert((*key).into(), v.clone()).is_some() {
                return Err("ambiguous RPC metadata".into());
            }
        }
    }
    // Includes inner key order, escaping, duplicate keys and whether the
    // extra layer was necessary at all.
    if raw != encode(stage, &b)? {
        return Err("noncanonical journal bytes".into());
    }
    Ok(b)
}
