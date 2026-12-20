use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

// Only interpreted after R3 replay (including verify_saved). The database
// independently checks the actual rows again before inserting a disposition.
pub(super) fn release(status: &Value, received: Option<&Value>) -> Option<&'static str> {
    if status["issued"] != true {
        return None;
    }
    let decision = status["decision"].as_str()?;
    match received {
        None if status["consumed"] == false
            && status["observation"].is_null()
            && (if !status["cancellation"].is_null() {
                status["cancellation"]
                    .as_u64()
                    .is_some_and(|generation| (1..=9_007_199_254_740_991).contains(&generation))
                    && status["cancel_rpc"].is_boolean()
            } else {
                decision != "cancelled" && status["cancel_rpc"].is_null()
            })
            && matches!(
                decision,
                "advanced"
                    | "writer_changed"
                    | "cancelled"
                    | "logical_time"
                    | "inputs_changed"
                    | clock::INVALID
            ) =>
        {
            Some("never_consumed")
        }
        Some(rx)
            if status["consumed"] == true
                && status["cancellation"].is_null()
                && status["cancel_rpc"].is_null()
                && decision == "offered"
                && status["observation"] == "eligible"
                && rx["reason"] == "eligible"
                && rx["evidence"]["status"] == "proposed"
                && rx["evidence"]["reason"] == "eligible"
                && rx["evidence"]["rpc_rejection"].is_null() =>
        {
            Some("completed_proposal")
        }
        _ => None,
    }
}

pub(super) fn inspect(s: &mut Session<'_>, report: &str, retire: bool) -> Result<Value> {
    // Freeze the exact enrollment + ordered events + offer. The R3 replay in
    // the middle must see these same immutable facts: retirement then locks
    // and compares again. Hearing happens independently of that disposition.
    let expected: String =
        s.db.query_one("SELECT emo_delivery.fingerprint()", &[])?
            .try_get(0)?;
    let locked = s.lock(Some(report))?;
    let reason = release(&locked.status(), locked.receive.as_ref());
    let mut status = locked.commit()?;
    if retire && reason.is_none() {
        return Err("request is not releasable".into());
    }
    let mut tx =
        s.db.build_transaction()
            .isolation_level(postgres::IsolationLevel::ReadCommitted)
            .start()?;
    tx.query_one("SELECT emo_delivery.lock_life()", &[])?;
    let raw: String = tx
        .query_one(
            "SELECT emo_delivery.disposition($1,$2,$3)",
            &[&expected, &reason, &retire],
        )?
        .try_get(0)?;
    let slot: Value = serde_json::from_str(&raw)?;
    if retire && slot["retirement"].is_null()
        || !slot["retirement"].is_null()
            && (reason.is_none()
                || slot["retirement"]["basis"] != json!(reason)
                || slot["retirement"]["report"] != status["id"]
                || slot["retirement"]["revision"] != status["revision"])
    {
        return Err("inconsistent slot disposition".into());
    }
    tx.commit()?;
    status["slot"] = slot;
    status["release_basis"] = json!(reason);
    status["slot_commit_ack"] = json!({"pid":std::process::id(),"at":clock::Sample::read().ok(),
      "utc_ns":SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|t|t.as_nanos().to_string())});
    Ok(status)
}
