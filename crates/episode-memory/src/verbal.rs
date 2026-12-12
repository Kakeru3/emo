use crate::Result;
use crate::issuer::Publication;
use emo_contracts::{Contracts, sha256};
use language_worker::{OUTPUT, RESULT, inference::Backend};
use postgres::Client;
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf};

pub fn material(db: &mut Client, rev: i64) -> Result<Value> {
    let source = Publication::load(db, rev)?;
    let contracts = Contracts::new()?;
    let material = source.material(&contracts)?;
    source.authorize(&contracts, &material)?;
    Ok(material)
}
fn eligible(output: &Value, claim: &Value) -> Option<String> {
    let text = output["text"].as_str()?;
    output["claim_spans"].as_array()?.iter().find_map(|s| {
        if s["claim_kind"] != "self_estimate"
            || s["communication_claim_id"] != claim["claim_id"]
            || s["grounded_evidence_event_ids"] != claim["evidence_event_ids"]
        {
            return None;
        }
        let start = usize::try_from(s["start"].as_u64()?).ok()?;
        let end = usize::try_from(s["end"].as_u64()?).ok()?;
        let sentence = text
            .chars()
            .skip(start)
            .take(end.checked_sub(start)?)
            .collect::<String>();
        if end <= text.chars().count() && claim["content"] == sentence {
            Some(sentence)
        } else {
            None
        }
    })
}
pub fn report(db: &mut Client, rev: i64, executable: PathBuf, model: PathBuf) -> Result<Value> {
    let source = Publication::load(db, rev)?;
    let contracts = Contracts::new()?;
    let m = source.material(&contracts)?;
    let job = source.authorize(&contracts, &m)?;
    let id = m["id"].as_str().ok_or("missing report identity")?;
    if let Some(row) = db.query_opt(
        "SELECT candidate FROM emo_episode.my_reports WHERE id=$1",
        &[&id],
    )? {
        let cached: Value = serde_json::from_slice(&row.get::<_, Vec<u8>>(0))?;
        if cached["id"] != id
            || cached["source_episode"] != m["source_episode"]
            || cached["actual_material"] != m
        {
            return Err("cached report differs from enrolled publication".into());
        }
        return Ok(cached);
    }
    let mut control = tempfile::NamedTempFile::new()?;
    control.write_all(&serde_json::to_vec(&m["control"])?)?;
    control.flush()?;
    let worker = Backend {
        executable,
        model,
        control: control.path().into(),
    }
    .run(&contracts, &job)?;
    let result =
        contracts.validate_record(RESULT, &serde_json::to_vec(&worker["worker_result"])?)?;
    let selected = if result["status"] == "proposed" {
        let bytes = worker["candidate_utf8_json"]
            .as_str()
            .ok_or("worker omitted proposal bytes")?
            .as_bytes();
        let candidate = contracts.validate_record(OUTPUT, bytes)?;
        if result["outputs"][0]["digest"] != sha256(bytes)
            || worker["candidate"] != candidate
            || candidate["based_on"] != m["task"]["state"]
            || worker["lineage"]["view_sha256"] != m["control"]["view_sha256"]
            || candidate["communication_intent_id"] != m["intent"]["communication_intent_id"]
        {
            return Err("unbound verbal proposal".into());
        }
        eligible(&candidate, &m["intent"]["selected_claims"][0])
    } else {
        None
    };
    let archive = json!({"id":id,"source_episode":m["source_episode"],"actual_material":m,"worker":worker,"selected_span":selected,"offered":selected.is_some()});
    db.query_one(
        "SELECT emo_episode.offer($1,$2,$3,$4)",
        &[&id, &rev, &serde_json::to_vec(&archive)?, &selected],
    )?;
    Ok(archive)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn issue_only_verbatim_grounded_unicode_span() {
        let claim = json!({"claim_id":"s","content":"私の推定","evidence_event_ids":["a"]});
        let output = json!({"text":"文：私の推定。","claim_spans":[{"claim_kind":"self_estimate","communication_claim_id":"s","start":2,"end":6,"grounded_evidence_event_ids":["a"]}]});
        assert_eq!(eligible(&output, &claim).as_deref(), Some("私の推定"));
        let mut bad = output.clone();
        bad["claim_spans"][0]["end"] = json!(7);
        assert!(eligible(&bad, &claim).is_none());
        let mut bad = output;
        bad["claim_spans"][0]["grounded_evidence_event_ids"] = json!(["x"]);
        assert!(eligible(&bad, &claim).is_none());
    }
}
