//! Fixed diagnostics for the published local reference fixture. No SQL crosses
//! the process boundary, only the per-profile flag and two byte coordinates.
use emo_contracts::sha256;
use postgres::{Client, error::SqlState};
use serde_json::{Value, json};
use value_formation::meaning::ReferenceCore;
use worker_rpc::Result;

const DATA: &str = "emo_store.core_frames";
const LIFE: &str = "agent_id='resident' AND branch_id='life'";
const WS: &str = "agent_id='resident' AND branch_id='ws.2dc14bd3902948858d2c34b6d1d45f6339c17b0eb5812d6f2d92c25b46d415a6'";
const AUX: &str = "agent_id='learner' AND branch_id='workshop'";
const MEMORY: &str = "life=1 AND ord=1 AND kind='observed' AND available=3";
const REPLACEMENT: [f32; 8] = [
    0.1171875, 0.1328125, 0.125, 0.125, 0.125, 0.125, 0.125, 0.125,
];

pub struct Probe {
    pub label: &'static str,
    before_after: String,
    pub sql: String,
}

fn core(bytes: &[u8]) -> Result<ReferenceCore> {
    let model: ReferenceCore = postcard::from_bytes(bytes)?;
    assert_eq!(postcard::to_allocvec(&model)?, bytes);
    Ok(model)
}

fn weights(payload: &Value) -> Result<Vec<u8>> {
    let bytes = hex::decode(
        payload["core_postcard_hex"]
            .as_str()
            .ok_or("missing postcard")?,
    )?;
    let model = core(&bytes)?;
    assert_eq!(
        payload["state_summary"]["value_state"]["learned_weights"],
        json!(model.ledger().state().learned_weights)
    );
    assert_eq!(payload["core_sha256"], sha256(&bytes)[7..]);
    Ok(bytes)
}

fn weight_offset(bytes: &[u8]) -> Result<usize> {
    let original = core(bytes)?;
    assert_eq!(original.ledger().state().learned_weights, [0.125; 8]);
    let needle = postcard::to_allocvec(&[0.125_f32; 8])?;
    let mut valid = Vec::new();
    for (i, candidate) in bytes.windows(needle.len()).enumerate() {
        if candidate != needle {
            continue;
        }
        let mut copy = bytes.to_vec();
        copy[i..i + needle.len()].copy_from_slice(&postcard::to_allocvec(&REPLACEMENT)?);
        if core(&copy)?.ledger().state().learned_weights == REPLACEMENT {
            valid.push(i);
        }
    }
    assert_eq!(valid.len(), 1);
    Ok(valid[0])
}

pub fn coordinate(db: &mut Client) -> Result<usize> {
    let frame = db.query_one(
        &format!("SELECT state_bytes FROM {DATA} WHERE {LIFE} AND revision=3"),
        &[],
    )?;
    let snapshot: Value = serde_json::from_slice(frame.get(0))?;
    assert_eq!(snapshot["observation"]["energy"], 899);
    weight_offset(&weights(&snapshot)?)
}

fn field(label: &'static str, table: &str, key: &str, name: &str, expression: &str) -> Probe {
    Probe {
        label,
        before_after: format!(
            "SELECT convert_to(({name})::text,'UTF8'),convert_to(({expression})::text,'UTF8') FROM {table} WHERE {key}"
        ),
        sql: format!("UPDATE {table} SET {name}={expression} WHERE {key}"),
    }
}

fn frame(label: &'static str, key: &str, expression: &str, anchored: bool) -> Probe {
    let rows = format!(
        "SELECT state_bytes AS old,convert_to(({expression})::text,'UTF8') AS candidate FROM (SELECT state_bytes,convert_from(state_bytes,'UTF8')::jsonb AS doc FROM {DATA} WHERE {key} AND revision=3) t"
    );
    let update = if anchored {
        "anchor_frames_v1 SET literal_bytes=candidate,raw_size=octet_length(candidate),state_digest=sha256(candidate),anchor_revision=NULL,anchor_digest=NULL,starts=NULL,lengths=NULL"
    } else {
        "core_frames SET state_bytes=candidate"
    };
    Probe {
        label,
        sql: format!("UPDATE emo_store.{update} FROM ({rows}) AS src WHERE {key} AND revision=3"),
        before_after: rows,
    }
}

pub fn cases(anchored: bool, offset: usize) -> Result<Vec<Probe>> {
    let replacement = hex::encode(postcard::to_allocvec(&REPLACEMENT)?);
    let bytes = format!(
        "overlay(decode(doc->>'core_postcard_hex','hex') placing decode('{replacement}','hex') from {} for 32)",
        offset.checked_add(1).ok_or("invalid coordinate")?
    );
    let new_weights = format!(
        r#"replace(replace(replace(convert_from(state_bytes,'UTF8'),doc->>'core_postcard_hex',encode({bytes},'hex')),'"core_sha256":"' || (doc->>'core_sha256') || '"','"core_sha256":"' || encode(sha256({bytes}),'hex') || '"'),'"learned_weights":{}','"learned_weights":{}')"#,
        json!(([0.125_f32; 8])),
        json!(REPLACEMENT)
    );
    let change = "convert_to(jsonb_set(convert_from(entry,'UTF8')::jsonb,'{cue}',to_jsonb('changed.cue'::text))::text,'UTF8')";
    let heads = "emo_store.agent_heads";
    let copy = format!(
        "SELECT agent_id,branch_id,revision+1,writer_epoch,'next.frame',state_bytes FROM {DATA} WHERE {LIFE} AND revision=3"
    );
    Ok(vec![
        field("core", heads, LIFE, "state_revision", "2"),
        field("writer", heads, LIFE, "writer_epoch", "writer_epoch+1"),
        Probe {
            label: "append",
            before_after: format!(
                "SELECT convert_to((revision-1)::text,'UTF8'),convert_to(revision::text,'UTF8') FROM ({copy}) AS changes(a,b,revision,w,c,s)"
            ),
            sql: format!(
                "INSERT INTO {DATA}(agent_id,branch_id,revision,writer_epoch,commit_id,state_bytes) {copy}"
            ),
        },
        Probe {
            label: "memory",
            before_after: format!("SELECT entry,{change} FROM emo_episode.records WHERE {MEMORY}"),
            sql: format!("UPDATE emo_episode.records SET entry={change} WHERE {MEMORY}"),
        },
        field(
            "energy",
            "emo_reference_world.registers",
            "agent='resident' AND branch='life'",
            "energy",
            "energy+1",
        ),
        frame(
            "fatigue",
            AUX,
            r#"replace(convert_from(state_bytes,'UTF8'),'"fatigue":0.10333333333333333','"fatigue":0.5')"#,
            anchored,
        ),
        frame(
            "workspace",
            WS,
            r#"replace(convert_from(state_bytes,'UTF8'),'"salience":100','"salience":99')"#,
            anchored,
        ),
        frame("weights", LIFE, &new_weights, anchored),
    ])
}

fn verify_frame(label: &str, before: &[u8], after: &[u8], offset: usize) -> Result<()> {
    let mut a: Value = serde_json::from_slice(before)?;
    let b: Value = serde_json::from_slice(after)?;
    match label {
        "fatigue" => {
            assert!(a["state"]["body"]["fatigue"].is_number());
            a["state"]["body"]["fatigue"] = json!(0.5);
        }
        "workspace" => {
            assert_eq!(a["passes"][0]["slots"][0]["salience"], 100);
            a["passes"][0]["slots"][0]["salience"] = json!(99);
        }
        "weights" => {
            let mut expected = weights(&a)?;
            expected[offset..offset + 32].copy_from_slice(&postcard::to_allocvec(&REPLACEMENT)?);
            assert_eq!(expected, weights(&b)?);
            assert_eq!(
                core(&expected)?.ledger().state().learned_weights,
                REPLACEMENT
            );
            a["state_summary"]["value_state"]["learned_weights"] = json!(REPLACEMENT);
            a["core_sha256"] = b["core_sha256"].clone();
            a["core_postcard_hex"] = b["core_postcard_hex"].clone();
        }
        _ => return Err("unexpected frame".into()),
    }
    assert!(a == b && before != after, "mismatch in {label} candidate");
    Ok(())
}
impl Probe {
    /// Owner-side check of the exact DML and expression, never an owner write.
    pub fn preflight(&self, db: &mut Client, offset: usize) -> Result<Value> {
        db.prepare(&self.sql)?;
        let row = db.query_one(&self.before_after, &[])?;
        let a: &[u8] = row.try_get(0)?;
        let b: &[u8] = row.try_get(1)?;
        assert!(a != b, "no effect for {}", self.label);
        match self.label {
            "weights" | "workspace" | "fatigue" => verify_frame(self.label, a, b, offset)?,
            "energy" => assert!(a == b"899" && b == b"900"),
            "core" => assert!(a == b"3" && b == b"2"),
            "writer" => assert!(a == b"3" && b == b"4"),
            "append" => assert!(a == b"3" && b == b"4"),
            "memory" => {
                let mut original: Value = serde_json::from_slice(a)?;
                assert_eq!(
                    original["scope"],
                    json!(["resident", "life", "episode-study"])
                );
                assert_ne!(original["cue"], "changed.cue");
                original["cue"] = json!("changed.cue");
                assert!(original == serde_json::from_slice::<Value>(b)?);
            }
            _ => unreachable!(),
        }
        Ok(
            json!({"target":self.label,"sql":self.sql,"before":sha256(a),"proposed":sha256(b),"rows":1}),
        )
    }
    pub fn attempt(&self, db: &mut Client) -> Result<Value> {
        let e = db
            .execute(&self.sql, &[])
            .expect_err("worker unexpectedly wrote");
        if e.code() != Some(&SqlState::INSUFFICIENT_PRIVILEGE) {
            return Err(e.into());
        }
        let actor=db.query_one("SELECT pg_backend_pid(),session_user::text,system_user,current_setting('transaction_read_only')",&[])?;
        if actor.get::<_, &str>(3) != "off" {
            return Err("read-only trial".into());
        }
        Ok(
            json!({"target":self.label,"sql_sha256":sha256(self.sql.as_bytes()),"code":"42501",
        "reason":e.as_db_error().unwrap().message(),"pid":std::process::id(),"backend":actor.get::<_,i32>(0),"role":actor.get::<_,&str>(1),"auth":actor.get::<_,&str>(2)}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_targets_follow_the_registered_profile() {
        for anchored in [false, true] {
            let attacks = cases(anchored, 0).unwrap();
            assert_eq!(attacks.len(), 8);
            let labels = attacks
                .iter()
                .map(|p| p.label)
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(labels.len(), 8);
            for p in attacks {
                if matches!(p.label, "workspace" | "fatigue" | "weights") {
                    assert_eq!(p.sql.contains("anchor_frames_v1"), anchored);
                }
                if p.label == "weights" {
                    assert!(p.sql.contains("core_postcard_hex") && p.sql.contains("core_sha256"));
                }
            }
        }
        assert!(cases(true, usize::MAX).is_err());
    }
}
