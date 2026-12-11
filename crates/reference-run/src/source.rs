//! Exact wire contract of the local fixture producer, restricted to reference-run.
use crate::{
    Result,
    model::{Intent, Observation, Receipt, Snapshot},
};
use persistence::{Frame, Scope, digest};
use postgres::Client;

pub(crate) enum Transition {
    Genesis,
    Selection { request: String, scene: Observation },
    Settlement(Receipt),
}
fn check_payload(row: &postgres::Row, expected: &[u8]) -> Result<()> {
    let payload: &[u8] = row.get("payload");
    let sha: &[u8] = row.get("digest");
    if payload != expected || sha != digest(expected) {
        return Err("reference source payload or digest mismatch".into());
    }
    Ok(())
}
fn dispatch(db: &mut Client, scope: Scope, intent: &Intent, settled: bool) -> Result<()> {
    crate::id(&intent.request)?;
    if intent.agent != scope.agent_id
        || intent.branch != scope.branch_id
        || intent.message_id != format!("action.{}", intent.request)
    {
        return Err("invalid reference outbox identity".into());
    }
    let row = db
        .query_opt(
            "SELECT o.payload, o.digest, o.revision, c.message_id AS claimed, r.evidence
        FROM emo_store.outbound_messages o
        LEFT JOIN emo_store.dispatch_claims c USING(agent_id,branch_id,message_id)
        LEFT JOIN emo_store.dispatch_receipts r USING(agent_id,branch_id,message_id)
        WHERE o.agent_id=$1 AND o.branch_id=$2 AND o.message_id=$3",
            &[&scope.agent_id, &scope.branch_id, &intent.message_id],
        )?
        .ok_or("missing immutable reference outbox")?;
    if row.get::<_, i64>("revision") != intent.revision {
        return Err("reference outbox revision mismatch".into());
    }
    check_payload(&row, &serde_json::to_vec(intent)?)?;
    match row.get::<_, Option<&[u8]>>("evidence") {
        Some(bytes)
            if row.get::<_, Option<&str>>("claimed").is_some()
                && bytes == serde_json::to_vec(&Receipt::expected(intent)?)? =>
        {
            Ok(())
        }
        None if !settled => Ok(()),
        _ => Err("reference dispatch evidence absent or different from expected receipt".into()),
    }
}
pub(crate) fn verified(
    db: &mut Client,
    scope: Scope,
    frame: &Frame,
    stored: &Snapshot,
    prev: Option<&Snapshot>,
) -> Result<Transition> {
    let Some(prev) = prev else {
        if frame.revision == 1
            && frame.commit_id == "reference.init"
            && frame.inputs.is_empty()
            && stored.open.is_none()
        {
            return Ok(Transition::Genesis);
        }
        return Err("invalid reference genesis lineage".into());
    };
    let [id] = frame.inputs.as_slice() else {
        return Err("reference transition requires one input".into());
    };
    let (stream, sequence, expected, transition) = if let Some(intent) = &prev.open {
        if *id != format!("result.{}", intent.request)
            || frame.commit_id != format!("settle.{}", intent.request)
            || stored.open.is_some()
        {
            return Err("invalid settlement identity".into());
        }
        dispatch(db, scope, intent, true)?;
        let receipt = Receipt::expected(intent)?;
        (
            "result",
            receipt.after.sequence,
            serde_json::to_vec(&receipt)?,
            Transition::Settlement(receipt),
        )
    } else {
        let request = id
            .strip_prefix("scene.")
            .ok_or("selection requires a scene")?;
        let intent = stored.open.as_ref().ok_or("missing selection intent")?;
        if frame.commit_id != format!("select.{request}")
            || intent.request != request
            || intent.message_id != format!("action.{request}")
            || intent.revision != frame.revision
            || intent.agent != scope.agent_id
            || intent.branch != scope.branch_id
            || intent.observation != prev.observation
        {
            return Err("invalid selection identity".into());
        }
        dispatch(db, scope, intent, false)?;
        (
            "scene",
            prev.observation.sequence,
            serde_json::to_vec(&prev.observation)?,
            Transition::Selection {
                request: request.into(),
                scene: prev.observation.clone(),
            },
        )
    };
    let row=db.query_opt(
        "SELECT payload,digest FROM emo_store.input_journal WHERE agent_id=$1 AND branch_id=$2 AND record_id=$3
        AND world_id='reference-world' AND world_epoch=1 AND world_boot_id='fixture-v1' AND source_boot_id='stream-v1'
        AND source_id=$4 AND source_seq=$5", &[&scope.agent_id,&scope.branch_id,&id,&stream,&sequence])?.ok_or("reference input missing or provider identity mismatch")?;
    check_payload(&row, &expected)?;
    Ok(transition)
}
