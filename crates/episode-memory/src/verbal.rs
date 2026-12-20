use crate::Result;
use crate::issuer::Publication;
use emo_contracts::{Contracts, parse_bounded_json};
use language_worker::{Job, inference::Backend};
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
pub(crate) fn archive(
    contracts: &Contracts,
    job: &Job,
    material: &Value,
    worker: &Value,
) -> Result<(Value, Option<String>)> {
    let control = serde_json::from_value(material["control"].clone())?;
    job.validate_fixed_result(contracts, &control, worker)?;
    let selected = eligible(
        &worker["candidate"],
        &material["intent"]["selected_claims"][0],
    );
    let report = json!({
        "id":material["id"], "source_episode":material["source_episode"],
        "actual_material":material, "worker":worker,
        "selected_span":selected, "offered":selected.is_some()
    });
    Ok((report, selected))
}

pub(crate) fn reuse_or_issue(
    contracts: &Contracts,
    job: &Job,
    material: &Value,
    stored: Option<(Vec<u8>, Option<String>)>,
    issue: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    // Only absence permits inference and publication. A malformed row is final.
    let Some((bytes, sentence)) = stored else {
        return issue();
    };
    let saved = parse_bounded_json(&bytes)?;
    let (expected, selected) = archive(contracts, job, material, &saved["worker"])?;
    if sentence != selected || serde_json::to_vec(&saved)? != serde_json::to_vec(&expected)? {
        return Err("cached report or sentence differs from the authorized publication".into());
    }
    Ok(saved)
}

pub fn report(db: &mut Client, rev: i64, executable: PathBuf, model: PathBuf) -> Result<Value> {
    let source = Publication::load(db, rev)?;
    let contracts = Contracts::new()?;
    let m = source.material(&contracts)?;
    let job = source.authorize(&contracts, &m)?;
    let id = m["id"].as_str().ok_or("missing report identity")?;
    let stored = db
        .query_opt(
            "SELECT candidate,sentence FROM emo_episode.my_reports WHERE id=$1",
            &[&id],
        )?
        .map(|row| (row.get(0), row.get(1)));
    reuse_or_issue(&contracts, &job, &m, stored, || {
        // Dedicated publishers may only read a completed archive here. The
        // owner removes this privilege before enabling durable dispatch.
        if !db.query_one(
            "SELECT has_function_privilege(session_user, 'emo_episode.offer(text,bigint,bytea,text)', 'EXECUTE')",
            &[],
        )?.get::<_,bool>(0) {
            return Err("local report issuance disabled for this publisher".into());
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
        let (report, selected) = archive(&contracts, &job, &m, &worker)?;
        db.query_one(
            "SELECT emo_episode.offer($1,$2,$3,$4)",
            &[&id, &rev, &serde_json::to_vec(&report)?, &selected],
        )?;
        Ok(report)
    })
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

#[cfg(test)]
mod replay_tests;

#[cfg(test)]
#[test]
#[ignore = "requires the external T04m fresh and upgrade CLI archives"]
fn historical_reports() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("EMO_T08Q_ARCHIVES").ok_or("missing archives")?);
    let contracts = Contracts::new()?;
    for history in ["fresh", "upgrade"] {
        let read = |name| language_worker::inference::bounded(&root.join(history).join(name));
        let m = parse_bounded_json(&read("material-before.json")?)?;
        let job = Job::validate(
            &contracts,
            &serde_json::to_vec(&m["task"])?,
            &serde_json::to_vec(&m["view"])?,
            &serde_json::to_vec(&m["intent"])?,
        )?;
        let control = contracts.validate_language_control(&serde_json::to_vec(&m["control"])?)?;
        job.check(&serde_json::from_value(control)?)?;
        assert!(m["prompt"] == job.prompt()?);
        let queue = parse_bounded_json(&read("queue.json")?)?;
        let receipt = parse_bounded_json(&read("private-reception.json")?)?;
        let sentence = queue[0]["offered"].as_str().ok_or("missing offer")?;
        let id = m["id"].as_str().ok_or("missing report id")?;
        assert!(queue == json!([{"id":id,"offered":sentence}]));
        assert!(receipt == json!({"id":id,"heard":sentence}));
        let bytes = read("worker.json")?;
        let original = parse_bounded_json(&bytes)?;
        let saved = reuse_or_issue(
            &contracts,
            &job,
            &m,
            Some((bytes, Some(sentence.into()))),
            || panic!("historical report must not be reissued"),
        )?;
        assert!(saved["offered"] == true && saved["selected_span"] == sentence);
        assert!(saved["worker"]["candidate_utf8_json"].is_string());
        assert!(serde_json::to_vec(&saved)? == serde_json::to_vec(&original)?);
        println!("{history}: preserved report, candidate and delivered sentence");
    }
    Ok(())
}
