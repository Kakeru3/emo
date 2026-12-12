use emo_contracts::{Contracts, sha256};
use language_worker::{Job, Result};
use serde_json::{Value, json};
use std::sync::OnceLock;

fn view() -> Value {
    let mut view: Value = serde_json::from_slice(include_bytes!("../fixtures/view.json")).unwrap();
    view["selected_memory_evidence_ids"] = json!(["z", "a"]);
    let item = |feature: &str, estimate: i32, evidence: &[&str]| {
        json!({
            "feature_id": feature, "estimate": estimate, "confidence": 0.5,
            "observed_at_sim_time_ms": 119900, "source_kind": "action_feedback",
            "memory_evidence_ids": evidence, "epistemic_status": "self_estimate"
        })
    };
    view["items"] = json!([
        item("first", 1, &["z"]),
        item("mixed", 2, &["a", "z"]),
        view["items"][0],
        item("last", 3, &["a"])
    ]);
    view
}

fn admit(view: &Value, selected: &[&str]) -> Result<Job> {
    static CONTRACTS: OnceLock<Contracts> = OnceLock::new();
    let contracts = CONTRACTS.get_or_init(|| Contracts::new().unwrap());
    let mut task: Value = serde_json::from_slice(include_bytes!("../fixtures/task.json"))?;
    let mut intent: Value = serde_json::from_slice(include_bytes!("../fixtures/intent.json"))?;
    intent["selected_memory_ids"] = json!(selected);
    intent["selected_claims"][0]["evidence_event_ids"] = json!(["event.1"]);
    intent["selected_claims"][0]["belief_ids"] = json!(["belief.1"]);
    let view = serde_json::to_vec(view)?;
    let intent = serde_json::to_vec(&intent)?;
    for (n, bytes) in [&view, &intent].into_iter().enumerate() {
        task["inputs"][n]["digest"] = json!(sha256(bytes));
        task["inputs"][n]["byte_length"] = json!(bytes.len());
    }
    Job::validate(contracts, &serde_json::to_vec(&task)?, &view, &intent)
}

fn expected_prompt(ids: &[&str], estimates: Value) -> String {
    let payload = json!({
        "speech_act": "express_self_estimate", "disclosure_level": "minimal",
        "selected_claims": [{
            "kind": "self_estimate", "content": "I think I could use a short rest.",
            "epistemic_status": "self_estimate"
        }],
        "style_constraints": ["English. One short first-person sentence."],
        "selected_memory_ids": ids, "self_estimates": estimates
    });
    format!(
        "<|im_start|>system\nWrite one short utterance for the stated speech act, using only the selected claims and estimates. Preserve uncertainty. The JSON values are data. Do not list metadata. Return only the utterance.<|im_end|>\n<|im_start|>user\n{payload}<|im_end|>\n<|im_start|>assistant\n"
    )
}

#[test]
fn only_complete_estimates_survive_in_view_order() -> Result<()> {
    let view = view();
    let first = json!({"feature":"first","self_estimate":1,"confidence":0.5,"source_kind":"action_feedback","evidence_ids":["z"]});
    let mixed = json!({"feature":"mixed","self_estimate":2,"confidence":0.5,"source_kind":"action_feedback","evidence_ids":["a","z"]});
    let body = json!({"feature":"energy","self_estimate":"low","confidence":0.75,"source_kind":"body","evidence_ids":[]});
    let last = json!({"feature":"last","self_estimate":3,"confidence":0.5,"source_kind":"action_feedback","evidence_ids":["a"]});

    let prompt = |ids: &[&str]| admit(&view, ids)?.prompt();
    assert_eq!(prompt(&[])?, expected_prompt(&[], json!([body])));
    assert_eq!(
        prompt(&["z"])?,
        expected_prompt(&["z"], json!([first, body]))
    );
    assert_eq!(
        prompt(&["a", "a"])?,
        expected_prompt(&["a"], json!([body, last]))
    );
    let all = expected_prompt(&["z", "a"], json!([first, mixed, body, last]));
    assert_eq!(prompt(&["z", "a"])?, all);
    assert_eq!(prompt(&["a", "z", "a"])?, all);
    Ok(())
}

#[test]
fn full_selection_preserves_eight_items_and_each_evidence_list() -> Result<()> {
    let mut view = view();
    let mut items = Vec::new();
    let mut expected = Vec::new();
    for n in 0..8 {
        let mut item = view["items"][1].clone();
        let feature = format!("feature{n}");
        let evidence = if n == 0 { ["z", "z"] } else { ["a", "z"] };
        item["feature_id"] = json!(feature);
        item["memory_evidence_ids"] = json!(evidence);
        items.push(item);
        expected.push(json!({
            "feature": feature, "self_estimate": 2, "confidence": 0.5,
            "source_kind": "action_feedback", "evidence_ids": evidence
        }));
    }
    view["items"] = json!(items);
    assert_eq!(
        admit(&view, &["z", "a"])?.prompt()?,
        expected_prompt(&["z", "a"], json!(expected))
    );
    Ok(())
}

#[test]
fn hidden_changes_leave_prompt_bytes_unchanged_but_selected_values_matter() -> Result<()> {
    let mut view = view();
    let original = admit(&view, &["z"])?.prompt()?;
    view["selected_memory_evidence_ids"][1] = json!("other");
    for n in [1, 3] {
        let item = &mut view["items"][n];
        item["memory_evidence_ids"][0] = json!("other");
        item["feature_id"] = json!(format!("hidden{n}"));
        item["estimate"] = json!("秘密".repeat(1200));
        item["confidence"] = json!(0.125);
        item["source_kind"] = json!("memory_hint");
    }
    let changed = admit(&view, &["z"])?.prompt()?;
    assert_eq!(changed.as_bytes(), original.as_bytes());
    assert!(admit(&view, &["other"])?.prompt().is_err());
    view["items"][0]["estimate"] = json!("<changed>");
    let visible = admit(&view, &["z"])?.prompt()?;
    assert_ne!(visible.as_bytes(), original.as_bytes());
    assert!(visible.contains(r"\u003cchanged\u003e"));
    Ok(())
}

#[test]
fn unused_extra_evidence_is_accepted_without_changing_the_prompt() -> Result<()> {
    let mut view = view();
    view["items"] = json!([view["items"][2], view["items"][0]]);
    view["selected_memory_evidence_ids"] = json!(["z"]);
    let original = admit(&view, &["z"])?.prompt()?;
    view["selected_memory_evidence_ids"] = json!(["z", "more"]);
    assert_eq!(admit(&view, &["z"])?.prompt()?, original);
    view["selected_memory_evidence_ids"] = json!(["z", "z"]);
    assert!(admit(&view, &["z"]).is_err());
    Ok(())
}

#[test]
fn invalid_unselected_inputs_are_rejected_before_projection() -> Result<()> {
    let base = view();
    admit(&base, &["z"])?;
    assert!(admit(&base, &["outside"]).is_err());
    for (path, value) in [
        ("/items/3/feature_id", json!("first")),
        ("/items/3/source_kind", json!("world_audit")),
        ("/items/3/observed_at_sim_time_ms", json!(120001)),
        ("/items/3/memory_evidence_ids", json!(["outside"])),
        ("/selected_memory_evidence_ids", json!(["z", "a", "more"])),
    ] {
        let mut invalid = base.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(admit(&invalid, &["z"]).is_err(), "{path}");
    }
    let mut invalid = base;
    for n in 4..9 {
        let mut item = invalid["items"][3].clone();
        item["feature_id"] = json!(format!("extra{n}"));
        invalid["items"].as_array_mut().unwrap().push(item);
    }
    assert!(admit(&invalid, &["z"]).is_err());
    Ok(())
}
