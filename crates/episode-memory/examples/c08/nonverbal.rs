//! Resolve the read set, its commitment and returned content. Visibility
//! alone is insufficient evidence that the consumer read a particular slot.
use crate::{Result, cluster::Cluster};
use emo_workspace_core::{Frame, hash};
use serde_json::{Value, json};

pub fn trace(ws: &Value) -> Result<Value> {
    let frame: Frame = serde_json::from_value(ws["frame"].clone())?;
    assert_eq!(hash(&frame)?, ws["frame_digest"]);
    let mut passes = vec![];
    for pass in &frame.passes {
        let mut reads = json!({});
        for u in &pass.uses {
            let mut content = json!({});
            let mut slots = vec![];
            for &id in &u.input_slots {
                let slot = &pass.slots[usize::from(id)];
                assert_eq!(slot.id, id);
                assert!(slot.available_to.contains(&u.consumer));
                let value = &frame.blobs[&slot.content_ref];
                assert_eq!(hash(value)?, slot.content_ref);
                slots.push((id, &slot.content_ref));
                content[&slot.kind] = json!({"slot":slot,"value":value});
            }
            let local: Vec<_> = u.local_refs.iter().map(|key| &frame.blobs[key]).collect();
            for (key, value) in u.local_refs.iter().zip(&local) {
                assert_eq!(hash(value)?, *key)
            }
            let expected = json!({"implementation":"emo.workspace-reference.v1","pass":pass.index,
                "consumer":u.consumer,"slots":slots,"local_refs":u.local_refs});
            assert_eq!(frame.blobs[&u.input_digest], expected);
            assert_eq!(hash(&expected)?, u.input_digest);
            let output = &frame.blobs[&u.output_ref];
            assert_eq!(hash(output)?, u.output_ref);
            assert!(reads.get(&u.consumer).is_none());
            reads[&u.consumer] = json!({"use":u,"inputs":content,"local":local,"output":output});
        }
        passes.push(reads);
    }
    Ok(json!(passes))
}

pub fn contrast(pg: &Cluster, event: &str, earlier_frame: &str) -> Result<Value> {
    let mut records = json!({});
    let mut branches = std::collections::BTreeSet::new();
    let mut baseline = None;
    for (profile, n, recalled) in [
        ("one-pass", 1, false),
        ("two-pass", 2, true),
        ("block-recall", 2, false),
    ] {
        let ws = pg.ws("derive", profile, "4")?;
        assert_eq!(ws, pg.ws("inspect", profile, "4")?);
        let verified = pg.ws("verify", profile, "4")?;
        assert_eq!(verified["matches"], true);
        assert_eq!(verified["verified_revisions"], 4);
        assert_eq!(verified["final_digest"], ws["frame_digest"]);
        assert!(
            branches.insert(
                ws["derived_branch"]
                    .as_str()
                    .ok_or("missing branch")?
                    .to_owned()
            )
        );
        let frame = &ws["frame"];
        assert_eq!(frame["new_source_credits"], 0);
        assert_eq!(frame["source"]["previous_frame_sha256"], earlier_frame);
        let passes = trace(&ws)?;
        assert_eq!(passes.as_array().ok_or("missing passes")?.len(), n);
        let first = &passes[0];
        let common = json!([frame["source"], frame["episodes"], first]);
        assert_eq!(baseline.get_or_insert(common.clone()), &common);
        let episode = &first["memory"]["output"]["episode"];
        assert_eq!(episode["accepted_result_event"], event);
        assert_eq!(episode["delta"], -1);
        assert_eq!(episode["receipt_frame"], earlier_frame);
        assert_eq!(first["memory"]["local"][0], json!([episode]));
        assert_eq!(
            first["memory"]["inputs"]["intent"]["value"]["intent"],
            frame["source"]["open"]
        );
        assert_eq!(first["self_model"]["use"]["input_slots"], json!([0, 1]));
        for consumer in ["prediction", "self_model", "perception"] {
            assert_eq!(
                first[consumer]["inputs"]["body"]["value"]["body"],
                frame["source"]["body"]
            );
        }
        let last = &passes[n - 1];
        for consumer in ["prediction", "action", "self_model"] {
            let read = &last[consumer]["inputs"]["recall"];
            if recalled && consumer != "self_model" {
                assert_eq!(read["value"], first["memory"]["output"]);
                assert_eq!(
                    read["slot"]["content_ref"],
                    first["memory"]["use"]["output_ref"]
                );
                assert_eq!(read["slot"]["id"], 2);
                assert_eq!(read["slot"]["provenance"], "recalled");
            } else {
                assert!(read.is_null());
            }
        }
        let prediction = &last["prediction"]["output"]["next_energy_if_recalled_effect_repeats"];
        assert_eq!(*prediction, if recalled { json!(898) } else { Value::Null });
        assert_eq!(last["action"]["output"]["world_dispatched"], false);
        assert_eq!(
            last["action"]["output"]["recommendation"],
            if recalled { "reconsider" } else { "retain" }
        );
        records[profile] = json!({"verified":verified,"reads":passes});
    }
    Ok(records)
}
