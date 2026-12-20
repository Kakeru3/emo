//! The report is reconstructed. All other originals are stored bytes, including
//! the exact field order used by reference-run for an outbound intent.
use crate::{MAX_ORIGINAL, valid_id};
use emo_workspace_core::{Result, source::Source};
use persistence::{Frame, Scope, digest};
use postgres::Client;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
pub struct Raw {
    kind: &'static str,
    id: String,
    bytes: usize,
    sha256: String,
    text: String,
}

impl Raw {
    pub fn new(kind: &'static str, id: String, bytes: Vec<u8>) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_ORIGINAL {
            return Err("original length out of bounds".into());
        }
        Ok(Self {
            kind,
            id,
            bytes: bytes.len(),
            sha256: hex::encode(digest(&bytes)),
            text: String::from_utf8(bytes)?,
        })
    }

    pub fn stored(kind: &'static str, id: String, bytes: Vec<u8>, checksum: &[u8]) -> Result<Self> {
        let raw = Self::new(kind, id, bytes)?;
        if raw.sha256 != hex::encode(checksum) {
            return Err("stored digest mismatch".into());
        }
        Ok(raw)
    }

    fn value(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.text)?)
    }
}

#[derive(Serialize)]
struct Input {
    position: i32,
    world_id: String,
    world_epoch: i64,
    world_boot_id: String,
    source_id: String,
    source_boot_id: String,
    source_seq: i64,
    ingest_seq: i64,
    payload: Raw,
}

fn input(db: &mut Client, f: &Frame, src: &Source, id: &str) -> Result<Input> {
    let row = db.query_one(
        "SELECT a.position, i.world_id, i.world_epoch, i.world_boot_id,
             i.source_id, i.source_boot_id, i.source_seq, i.ingest_seq, i.payload, i.digest
         FROM emo_store.applied_inputs a
         JOIN emo_store.input_journal i USING(agent_id,branch_id,record_id)
         WHERE a.agent_id=$1 AND a.branch_id=$2 AND a.revision=$3 AND a.record_id=$4",
        &[&src.agent, &src.branch, &f.revision, &id],
    )?;
    let item = Input {
        position: row.try_get("position")?,
        world_id: row.try_get("world_id")?,
        world_epoch: row.try_get("world_epoch")?,
        world_boot_id: row.try_get("world_boot_id")?,
        source_id: row.try_get("source_id")?,
        source_boot_id: row.try_get("source_boot_id")?,
        source_seq: row.try_get("source_seq")?,
        ingest_seq: row.try_get("ingest_seq")?,
        payload: Raw::stored(
            "input",
            id.into(),
            row.try_get("payload")?,
            row.try_get("digest")?,
        )?,
    };
    let (stream, request, expected) = match (&src.open, &src.receipt) {
        (Some(intent), None) => ("scene", &intent.request, serde_json::to_value(&src.body)?),
        (None, Some(receipt)) => (
            "result",
            &receipt.intent.request,
            serde_json::to_value(receipt)?,
        ),
        _ => return Err("missing or ambiguous reference transition".into()),
    };
    if item.position != 0
        || item.world_id != "reference-world"
        || item.world_epoch != 1
        || item.world_boot_id != "fixture-v1"
        || item.source_boot_id != "stream-v1"
        || item.source_id != stream
        || u64::try_from(item.source_seq)? != src.body.sequence
        || item.ingest_seq < 1
        || id != format!("{stream}.{request}")
        || item.payload.value()? != expected
    {
        return Err("wrong input identity, observation or result".into());
    }
    Ok(item)
}

fn outbound(db: &mut Client, f: &Frame, src: &Source, id: &str) -> Result<Raw> {
    let row = db.query_one(
        "SELECT payload, digest FROM emo_store.outbound_messages
         WHERE agent_id=$1 AND branch_id=$2 AND revision=$3 AND message_id=$4",
        &[&src.agent, &src.branch, &f.revision, &id],
    )?;
    let raw = Raw::stored(
        "outbound",
        id.into(),
        row.try_get("payload")?,
        row.try_get("digest")?,
    )?;
    let intent = src.open.as_ref().ok_or("expected open selection")?;
    if intent.message_id != id
        || intent.message_id != format!("action.{}", intent.request)
        || intent.agent != src.agent
        || intent.branch != src.branch
        || intent.revision != src.revision
        || intent.sim_ms != src.sim_ms
        || intent.observation != src.body
        || raw.value()? != serde_json::to_value(intent)?
    {
        return Err("original intent differs from selection".into());
    }
    Ok(raw)
}

#[derive(Serialize)]
struct Settlement {
    claimed_epoch: i64,
    confirmed_epoch: i64,
    sequence: i64,
    dispatch: Raw,
    world: Raw,
}

impl Settlement {
    fn validate(&self, selected: &Origin, writer: i64, src: &Source, payload: &Raw) -> Result<()> {
        let [intent] = selected.outbox.as_slice() else {
            return Err("missing original outbound intent".into());
        };
        let receipt = src.receipt.as_ref().ok_or("missing receipt")?;
        if selected.writer_epoch != self.claimed_epoch
            || !(self.claimed_epoch..=writer).contains(&self.confirmed_epoch)
            || selected.revision != receipt.intent.revision
            || intent.id != receipt.intent.message_id
            || intent.id != self.dispatch.id
            || intent.id != self.world.id
            || intent.sha256 != receipt.intent_sha256
            || intent.value()? != serde_json::to_value(&receipt.intent)?
            || receipt.after != src.body
            || u64::try_from(self.sequence)? != receipt.after.sequence
            || self.dispatch.text != self.world.text
            || self.dispatch.text != payload.text
            || payload.value()? != serde_json::to_value(receipt)?
        {
            return Err("unbound dispatch, world evidence or result".into());
        }
        Ok(())
    }
}

fn settlement(
    db: &mut Client,
    selected: &Origin,
    writer: i64,
    src: &Source,
    input: &Input,
) -> Result<Settlement> {
    let id = &src
        .receipt
        .as_ref()
        .ok_or("missing result")?
        .intent
        .message_id;
    let row = db.query_one(
        "SELECT c.claimed_epoch, d.confirmed_epoch, d.evidence AS dispatch,
             w.sequence, w.evidence AS world, w.digest
         FROM emo_store.dispatch_claims c
         JOIN emo_store.dispatch_receipts d USING(agent_id,branch_id,message_id)
         JOIN emo_reference_world.receipts w
           ON w.agent=c.agent_id AND w.branch=c.branch_id AND w.action_id=c.message_id
         WHERE c.agent_id=$1 AND c.branch_id=$2 AND c.message_id=$3",
        &[&src.agent, &src.branch, id],
    )?;
    let facts = Settlement {
        claimed_epoch: row.try_get("claimed_epoch")?,
        confirmed_epoch: row.try_get("confirmed_epoch")?,
        sequence: row.try_get("sequence")?,
        dispatch: Raw::new("dispatch", id.clone(), row.try_get("dispatch")?)?,
        world: Raw::stored(
            "world",
            id.clone(),
            row.try_get("world")?,
            row.try_get("digest")?,
        )?,
    };
    facts.validate(selected, writer, src, &input.payload)?;
    Ok(facts)
}

#[derive(Serialize)]
pub struct Origin {
    revision: u64,
    writer_epoch: i64,
    commit_id: String,
    state: Raw,
    inputs: Vec<Input>,
    outbox: Vec<Raw>,
    settlement: Option<Settlement>,
    recompute: Value,
}

// Run::recompute looks at revision 1 to determine whether to load a study.
// Do this for every requested source *before* giving any of them to Run.
pub fn preflight(s: Scope<'_>, f: &Frame) -> Result<Value> {
    let snap: Value = serde_json::from_slice(&f.state)?;
    let request = snap["request"].as_str();
    let valid_transition = if f.revision == 1 {
        f.commit_id == "reference.init" && snap["phase"] == "initial" && request.is_none()
    } else if let Some(req) = request.filter(|v| valid_id(v)) {
        if f.revision % 2 == 0 {
            f.commit_id == format!("select.{req}")
                && snap["phase"] == "selected"
                && snap["open"]["request"] == req
                && snap["open"]["selected"].is_string()
                && snap["open"]["selected"] == snap["trace"]["choice"]["selected"]
        } else {
            f.commit_id == format!("settle.{req}") && snap["phase"] == "settled"
        }
    } else {
        false
    };
    if !valid_transition
        || snap["format"] != "emo.reference-run.v2"
        || snap["mode"] != "REFERENCE_ONLY"
        || snap.get("research").is_some()
        || snap["agent"] != s.agent_id
        || snap["branch"] != s.branch_id
        || snap["revision"] != f.revision
        || snap["input_ids"] != json!(f.inputs)
    {
        return Err("ordinary v2 source required".into());
    }
    Ok(snap)
}

impl Origin {
    pub fn checked(
        db: &mut Client,
        f: Frame,
        snap: Value,
        src: &Source,
        recompute: Value,
        previous: Option<&Self>,
    ) -> Result<Self> {
        let revision = u64::try_from(f.revision)?;
        let checksum = hex::encode(f.digest);
        let parent = previous.map(|p| &p.state.sha256);
        if recompute != json!({"revision":revision,"recomputed_sha256":checksum,"matches":true})
            || src.frame_sha256 != checksum
            || src.previous_frame_sha256.as_ref() != parent
            || snap["previous_frame_sha256"] != json!(parent)
            || src.revision != revision
            || snap["agent"] != src.agent
            || snap["branch"] != src.branch
            || snap["sim_ms"] != src.sim_ms
            || snap["phase"] != src.phase
            || snap["observation"] != json!(src.body)
            || snap["open"] != json!(src.open)
            || snap["state_summary"]["value_state"]["total_unique_credited_outcomes"] != src.credits
            || src.inputs != f.inputs
        {
            return Err("reference projection, recomputation or parent mismatch".into());
        }
        let inputs = f
            .inputs
            .iter()
            .map(|id| input(db, &f, src, id))
            .collect::<Result<Vec<_>>>()?;
        let outbox = f
            .message_ids
            .iter()
            .map(|id| outbound(db, &f, src, id))
            .collect::<Result<Vec<_>>>()?;
        if let (Some(last), Some(now)) = (previous.and_then(|p| p.inputs.first()), inputs.first())
            && last.ingest_seq >= now.ingest_seq
        {
            return Err("reference input order regressed".into());
        }

        // Never export dispatch_at_read_time. Only the settlement revision can
        // own a receipt, and only with its applied result and earlier selection.
        let settlement = match (
            src.phase.as_str(),
            inputs.as_slice(),
            outbox.as_slice(),
            previous,
        ) {
            ("initial", [], [], None) | ("selected", [_], [_], Some(_)) => None,
            ("settled", [result], [], Some(selected)) => {
                Some(settlement(db, selected, f.writer_epoch, src, result)?)
            }
            _ => return Err("inconsistent reference input or intent count".into()),
        };
        Ok(Self {
            revision,
            writer_epoch: f.writer_epoch,
            state: Raw::stored("source", f.commit_id.clone(), f.state, &f.digest)?,
            commit_id: f.commit_id,
            inputs,
            outbox,
            settlement,
            recompute,
        })
    }

    pub fn count(&self) -> usize {
        1 + self.inputs.len() + self.outbox.len() + 2 * usize::from(self.settlement.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emo_workspace_core::source::{Body, Intent, Receipt};

    #[test]
    fn raw_is_exact_utf8_including_trailing_lf_and_digest() {
        let bytes = "{\"value\":\"記録\"}\n".as_bytes();
        let raw = Raw::stored("report", "v".into(), bytes.to_vec(), &digest(bytes)).unwrap();
        let outer = serde_json::to_vec(&raw).unwrap();
        let decoded: Value = serde_json::from_slice(&outer).unwrap();
        assert_eq!(decoded["bytes"], bytes.len());
        assert_eq!(decoded["text"].as_str().unwrap().as_bytes(), bytes);
        assert_eq!(decoded["sha256"], hex::encode(digest(bytes)));
        assert!(Raw::stored("input", "e".into(), bytes.to_vec(), &digest(b"other")).is_err());
        assert!(Raw::new("input", "e".into(), vec![0x80]).is_err());
        assert!(Raw::new("input", "e".into(), vec![b' '; MAX_ORIGINAL + 1]).is_err());
    }

    #[test]
    fn preflight_excludes_legacy_or_study_before_a_recompute_can_be_requested() {
        let scope = Scope {
            agent_id: "A",
            branch_id: "life",
        };
        let initial = json!({"agent":"A","branch":"life","phase":"initial","revision":1,
            "format":"emo.reference-run.v2","mode":"REFERENCE_ONLY","request":null,"input_ids":[]});
        let mut row = Frame {
            revision: 1,
            writer_epoch: 1,
            commit_id: "reference.init".into(),
            state: serde_json::to_vec(&initial).unwrap(),
            digest: [0; 32],
            inputs: vec![],
            message_ids: vec![],
        };
        row.digest = digest(&row.state);
        assert!(preflight(scope, &row).is_ok());
        for (key, value) in [
            ("mode", json!("RESEARCH_ONLY")),
            ("format", json!("emo.reference-run.v1")),
            ("research", json!(null)),
            ("branch", json!("another")),
            ("revision", json!(2)),
        ] {
            let mut wrong = initial.clone();
            wrong[key] = value;
            row.state = serde_json::to_vec(&wrong).unwrap();
            row.digest = digest(&row.state);
            assert!(preflight(scope, &row).is_err());
        }
    }

    #[test]
    fn settlement_depends_on_wire_order_world_bytes_sequence_and_epochs() {
        // reference-run::Intent puts the request before the message id.
        let sent = br#"{"agent":"A","branch":"life","request":"x","message_id":"action.x","revision":2,"sim_ms":30000,"observation":{"sequence":0,"energy":900},"selected":"avoid-loss"}"#;
        let intent: Intent = serde_json::from_slice(sent).unwrap();
        let id = intent.message_id.clone();
        let raw = Raw::new("outbound", id.clone(), sent.to_vec()).unwrap();
        let mut selected = Origin {
            revision: 2,
            writer_epoch: 3,
            commit_id: "select.x".into(),
            state: Raw::new("source", "select.x".into(), b"{}".to_vec()).unwrap(),
            inputs: vec![],
            outbox: vec![raw],
            settlement: None,
            recompute: Value::Null,
        };
        let receipt = Receipt {
            intent: intent.clone(),
            intent_sha256: hex::encode(digest(sent)),
            after: Body {
                sequence: 1,
                energy: 899,
            },
        };
        let bytes = serde_json::to_vec(&receipt).unwrap();
        let input = Raw::new("input", "result.x".into(), bytes.clone()).unwrap();
        let src = Source {
            agent: "A".into(),
            branch: "life".into(),
            revision: 3,
            sim_ms: 30000,
            phase: "settled".into(),
            body: receipt.after.clone(),
            open: None,
            receipt: Some(receipt),
            previous_frame_sha256: Some(selected.state.sha256.clone()),
            frame_sha256: "d".repeat(64),
            inputs: vec!["result.x".into()],
            credits: 1,
        };
        let mut facts = Settlement {
            claimed_epoch: 3,
            confirmed_epoch: 4,
            sequence: 1,
            dispatch: Raw::new("dispatch", id.clone(), bytes.clone()).unwrap(),
            world: Raw::new("world", id.clone(), bytes).unwrap(),
        };
        assert!(facts.validate(&selected, 5, &src, &input).is_ok());
        assert!(facts.validate(&selected, 3, &src, &input).is_err());
        facts.sequence = 2;
        assert!(facts.validate(&selected, 5, &src, &input).is_err());
        facts.sequence = 1;
        facts.world.text.push('\n');
        assert!(facts.validate(&selected, 5, &src, &input).is_err());
        facts.world.text.pop();
        selected.outbox[0] =
            Raw::new("outbound", id, serde_json::to_vec(&intent).unwrap()).unwrap();
        assert_eq!(
            selected.outbox[0].value().unwrap(),
            serde_json::to_value(intent).unwrap()
        );
        assert!(facts.validate(&selected, 5, &src, &input).is_err());
    }
}
