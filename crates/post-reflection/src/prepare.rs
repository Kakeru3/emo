//! A curator verifies immutable reference provenance and prepares the bounded
//! view. The curator credential can read the source and enqueue in its scope.
use crate::{Result, producer};
use emo_contracts::{Contracts, sha256};
use emo_workspace_core::{
    Frame, Profile,
    repository::Repository,
    source::{Source, load},
};
use persistence::Scope;
use postgres::{Client, NoTls};
use reference_run::Run;
use serde_json::{Value, json};

pub fn prepare(url: &str, scope: Scope, run: &str, last: u64, review: u64) -> Result<Value> {
    if review <= last {
        return Err("the review must cite a later committed revision".into());
    }
    let mut db = Client::connect(url, NoTls)?;
    if !db.query_one("SELECT EXISTS(SELECT FROM emo_reflection.my_curator_scope WHERE (agent_id,branch_id,run_id)=($1,$2,$3))",
        &[&scope.agent_id,&scope.branch_id,&run])?.get::<_,bool>(0) {
        return Err("curator login does not own this enrolled scope".into());
    }
    let mut verifier = Run::connect(url)?;
    let anchor = load(&mut verifier, scope, review)?;
    let contracts = Contracts::new()?;
    let mut repo = Repository::connect(url)?;
    let mut count = 0;
    repo.settled_reports(scope, Profile::OnePass, last, |frame, view| {
        enqueue(&mut db, &contracts, frame, &view, &anchor, run)?;
        count += 1;
        Ok(())
    })?;
    Ok(json!({"prepared_sources":count,"review_revision":review,"review_sim_ms":anchor.sim_ms}))
}

fn enqueue(
    db: &mut Client,
    contracts: &Contracts,
    frame: &Frame,
    view: &Value,
    anchor: &Source,
    run: &str,
) -> Result<()> {
    let s = &frame.source;
    let [event] = s.inputs.as_slice() else {
        return Err("expected one actual result event".into());
    };
    let receipt = s.receipt.as_ref().ok_or("missing verified receipt")?;
    let intent = &receipt.intent;
    let episode = frame.episodes.last().ok_or("missing own episode")?;
    let delta = receipt.after.energy - intent.observation.energy;
    if episode.accepted_result_event != *event
        || episode.receipt_frame != s.frame_sha256
        || episode.action != intent.selected
        || episode.delta != delta
        || s.agent != anchor.agent
        || s.branch != anchor.branch
        || intent.agent != s.agent
        || intent.branch != s.branch
        || receipt.after != s.body
        || view["selected_memory_evidence_ids"] != json!([event])
    {
        return Err("bound episode, action, result and report disagree".into());
    }
    let dest = view["source_state"]["branch_id"]
        .as_str()
        .ok_or("missing workspace source")?;
    let revision = i64::try_from(s.revision)?;
    let review_revision = i64::try_from(anchor.revision)?;
    let review_ms = i64::try_from(anchor.sim_ms)?;
    let row = db.query_one(
        include_str!("../sql/sources.sql"),
        &[
            &s.agent,
            &s.branch,
            event,
            &revision,
            &intent.message_id,
            &dest,
        ],
    )?;
    let event_hash: String = row.get(0);
    let intent_hash: String = row.get(1);
    let receipt_hash: String = row.get(2);
    let workspace_hash: String = row.get(3);
    if !row.get::<_, bool>(4) || intent_hash != receipt.intent_sha256 {
        return Err("dispatch and immutable journal bytes differ".into());
    }
    let view_bytes = serde_json::to_vec(view)?;
    let evidence = json!({
        "origin_profile":"reference-run synthetic life", "agent":s.agent, "branch":s.branch, "run":run,
        "source_revision":revision, "source_frame_sha256":s.frame_sha256, "selection_revision":intent.revision,
        "selection_frame_sha256":s.previous_frame_sha256, "outbound_message_id":intent.message_id, "intent_sha256":intent_hash,
        "event_id":event, "event_sha256":event_hash, "receipt_sha256":receipt_hash, "original_sim_ms":s.sim_ms,
        "action":intent.selected, "before":intent.observation, "after":receipt.after, "episode":episode,
        "source_credits_at_revision":s.credits, "workspace_revision":revision, "workspace_branch":dest, "workspace_frame_sha256":workspace_hash,
        "original_view_sha256":sha256(&view_bytes), "review_revision":review_revision, "review_frame_sha256":anchor.frame_sha256, "review_sim_ms":review_ms
    });
    let evidence_bytes = serde_json::to_vec(&evidence)?;
    let job = sha256(&evidence_bytes)
        .trim_start_matches("sha256:")
        .to_owned();
    let expected = sha256(&producer::emit(
        contracts,
        &view_bytes,
        run,
        review_ms,
        &job,
    )?);
    let mut tx = db.transaction()?;
    let added = tx.execute(
        "INSERT INTO emo_reflection.jobs(job,agent_id,branch_id,run_id,revision,review_revision,review_ms,
          derived_branch,record_id,message_id,evidence,view_bytes,expected_digest)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(job) DO NOTHING",
         &[&job,&s.agent,&s.branch,&run,&revision,&review_revision,&review_ms,&dest,event,&intent.message_id,&evidence_bytes,&view_bytes,&expected])?;
    if added == 0 {
        let prior = tx.query_one("SELECT evidence=$2 AND view_bytes=$3 AND expected_digest=$4 FROM emo_reflection.jobs WHERE job=$1",
            &[&job,&evidence_bytes,&view_bytes,&expected])?;
        if !prior.get::<_, bool>(0) {
            return Err("immutable job differs from this source or producer version".into());
        }
    }
    tx.commit()?;
    Ok(())
}
