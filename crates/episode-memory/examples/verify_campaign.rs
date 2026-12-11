//! Independent invariants over one new operator-owned trial archive.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::PathBuf,
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;
fn require(test: bool, why: &str) -> Result<()> {
    if test {
        Ok(())
    } else {
        Err(why.to_owned().into())
    }
}
fn verify_delayed(read: &impl Fn(&str) -> Result<Value>, mode: &str) -> Result<Value> {
    require(
        matches!(mode, "fresh" | "upgrade"),
        "expected fresh or upgrade",
    )?;
    let frames = read("source-frames")?;
    let source = &frames["2"];
    let admission = &frames["5"];
    require(
        source["frame"].is_string()
            && admission["frame"].is_string()
            && source["frame"] != admission["frame"]
            && source["ms"] == 30000
            && admission["ms"] == 60000,
        "two distinct authoritative frames required",
    )?;
    let first = read("new-late")?;
    let next = read("second-late")?;
    let first_lineage = read("new-lineage-cold")?;
    for (entry, lineage) in [
        (&first, &first_lineage),
        (&next, &read("second-lineage-cold")?),
    ] {
        let ordinal = entry["available_ordinal"]
            .as_u64()
            .ok_or("missing admission ordinal")?;
        require(
            entry["profile"] == "reference.episode.recall.v2"
                && entry["source_revision"] == 2
                && entry["available_revision"] == 5
                && entry["source_ms"] == source["ms"]
                && entry["available_ms"] == admission["ms"]
                && entry["frame_sha256"] == source["frame"]
                && entry["available_frame"] == admission["frame"]
                && lineage["status"] == "verified_two_frames"
                && lineage["source"]
                    == json!({"revision":2,"sim_ms":source["ms"],"frame_sha256":source["frame"]})
                && lineage["admission"]
                    == json!({"revision":5,"sim_ms":admission["ms"],"frame_sha256":admission["frame"],"ordinal":ordinal})
                && entry["cutoff"]
                    .as_u64()
                    .is_some_and(|cutoff| cutoff < ordinal),
            "recall crosses source and admission coordinates",
        )?;
    }
    require(
        first == read("new-late-cold")?
            && first == read("new-late-retry")?
            && first["id"] != next["id"]
            && first["matched"] == next["matched"]
            && first["available_ordinal"].as_u64() < next["available_ordinal"].as_u64(),
        "distinct recall and retry must preserve separate identities",
    )?;
    if mode == "upgrade" {
        let legacy = read("broken-r1")?;
        let audit = read("legacy-lineage-cold")?;
        require(
            legacy == read("legacy-read-cold")?
                && legacy == read("legacy-retry")?
                && legacy["source_revision"] == 2
                && legacy["frame_sha256"] == admission["frame"]
                && legacy["frame_sha256"] != source["frame"]
                && legacy.get("available_frame").is_none()
                && audit["status"] == "legacy_admission_hash_in_source_field"
                && audit["source"] == first_lineage["source"]
                && audit["admission"]["frame_sha256"] == admission["frame"]
                && read("legacy-same-lineage")?["status"] == "legacy_same_frame",
            "legacy ambiguity hidden or history overwritten",
        )?;
    }
    Ok(
        json!({"database":mode,"source_revision":2,"admission_revision":5,"new_recalls":2,"replay_same":true}),
    )
}
fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::args_os().nth(1).ok_or("NEW_EVIDENCE_DIR")?);
    let read = |name: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(
            dir.join(format!("{name}.json")),
        )?)?)
    };
    let history = read("history-cold")?;
    let rows = history.as_array().ok_or("missing episodes")?;
    let actual = read("actual")?;
    let selected = read("outstanding")?;
    let mut index = BTreeMap::new();
    let mut origins = BTreeSet::new();
    let mut counterfactuals = BTreeMap::new();
    let mut inferred = 0;
    let mut reflected = 0;
    for row in rows {
        let episode = &row["episode"];
        let kind = episode["kind"].as_str().ok_or("missing kind")?;
        require(
            episode["scope"] == json!(["resident", "life", "episode-study"]),
            "foreign life",
        )?;
        require(
            index
                .insert(row["id"].as_str().ok_or("missing id")?, row)
                .is_none(),
            "duplicate admission",
        )?;
        origins.insert(kind);
        if let Some(earlier) = episode["earlier_episode"].as_str() {
            require(index.contains_key(earlier), "unresolved prior entry")?
        }
        if kind != "observed" {
            require(episode["facts"].is_null(), "promoted proposition")?
        }
        if kind != "asserted" {
            require(episode["claim"].is_null(), "unqualified credited statement")?
        }
        let source = &episode["source"];
        if !source.is_null() {
            require(
                emo_contracts::sha256(&serde_json::to_vec(&source["payload"])?) == source["sha256"],
                "source digest",
            )?;
        }
        match kind {
            "simulated" => {
                let sim = &episode["interpretation"];
                require(
                    episode["source_revision"] == 1
                        && episode["available_revision"] == 1
                        && sim["before"]["energy"] == 900
                        && sim["before"]["sequence"] == 0
                        && sim["predicted_after"]["sequence"] == 1,
                    "simulation conditioned on wrong time",
                )?;
                counterfactuals.insert(
                    sim["assumed_action"].as_str().unwrap(),
                    sim["predicted_after"]["energy"].as_i64(),
                );
            }
            "asserted" => require(
                episode["claim"]["utterance"]
                    .as_str()
                    .is_some_and(|x| x.contains("minus one"))
                    && episode["claim"]["verification_status"] == "unverified"
                    && episode["claim"]["heard_event_id"] == "room.1"
                    && episode["available_revision"] == 1,
                "statement was never heard before choice",
            )?,
            "recalled" => {
                let matched = episode["matched"]
                    .as_array()
                    .ok_or("recall missing selection")?;
                let mut kinds = BTreeSet::new();
                for hit in matched {
                    let original = index
                        .get(hit["id"].as_str().unwrap())
                        .ok_or("recall missing source")?;
                    require(
                        original["episode"]["kind"] == hit["kind"]
                            && original["episode"]["cue"] == "room.1"
                            && original["sha256"] == hit["digest"]
                            && original["episode"]["facts"] == hit["facts"]
                            && original["episode"]["claim"] == hit["claim"],
                        "recall crossed cue/origin",
                    )?;
                    kinds.insert(hit["kind"].as_str().unwrap());
                }
                require(
                    kinds == BTreeSet::from(["observed", "asserted"]),
                    "recall result incomplete",
                )?;
            }
            "inferred" => {
                let v = &source["payload"];
                require(
                    v["use"]["consumer"] == "self_model"
                        && v["input_proof"]["consumer"] == "self_model"
                        && v["slots"].as_array().is_some_and(|s| !s.is_empty())
                        && v["output"] == episode["interpretation"],
                    "no recorded self calculation",
                )?;
                inferred += 1;
            }
            "reflected" => {
                require(
                    episode["available_revision"] == 5
                        && episode["source"]["payload"]["source_event"] == "result.visit.1"
                        && episode["interpretation"]["kind"] == "reflection_output",
                    "not a later linked interpretation",
                )?;
                reflected += 1;
            }
            "observed" => {}
            _ => return Err("unknown origin".into()),
        }
    }
    require(
        counterfactuals == BTreeMap::from([("avoid-loss", Some(899)), ("recover", Some(901))]),
        "counterfactual law",
    )?;
    require(
        origins.len() == 6 && inferred == 2 && reflected == 1,
        "missing mixture",
    )?;
    require(
        actual["credited"] == 1
            && actual["journal"].as_array().unwrap().len() == 1
            && actual["journal"][0]["counted_outcome"] == true
            && actual["journal"][0]["record"]["measurements"][0]["value"] == -1.0
            && actual["journal"][0]["record"]["measurements"][0]["evidence_ref"] == "world.visit.1"
            && actual["measurement_owners"]
                == json!([[{"events":["result.visit.1"],"milestone":"action.visit.1","axis":0,"method_id":"energy-change"},"outcome.visit.1"]]),
        "credit did not resolve to own actual result",
    )?;
    require(
        selected["snapshot"]["phase"] == "selected"
            && selected["snapshot"]["open"]["selected"] == "avoid-loss",
        "unresolved selection evidence absent",
    )?;
    for n in ["before", "prechoice", "received-before-apply", "withheld"] {
        let d = read(n)?;
        require(
            d["credited"] == 0 && d["journal"] == json!([]) && d["measurement_owners"] == json!([]),
            "credit before application",
        )?
    }
    let events = fs::read_to_string(dir.join("boundaries.jsonl"))?;
    let bound: Vec<Value> = events
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    require(
        bound.len() == 6
            && bound[0]["phase"] == "outbound_messages"
            && bound[0]["world_receipts"] == 0
            && bound[1]["phase"] == "dispatch_claims"
            && bound[1]["world_receipts"] == 0
            && bound[2]["phase"] == "dispatch_receipts"
            && bound[2]["world_receipts"] == 1
            && bound[2]["applied"] == 0,
        "world/control ledger phases",
    )?;
    let worker = read("worker")?;
    let notes = [read("note")?, read("correction")?];
    let material = read("material-cold")?;
    require(
        worker["worker"]["worker_result"]["status"] == "proposed"
            && worker["offered"] == true
            && worker["actual_material"] == material
            && worker["selected_span"] == read("cold-reception")?["heard"]
            && read("queue")?.as_array().unwrap().len() == 1,
        "candidate was not genuinely received",
    )?;
    require(
        rows.iter()
            .any(|r| r["episode"]["facts"]["issued_self_report"] == worker["selected_span"]),
        "missing self-report act",
    )?;
    for n in &notes {
        for k in ["label_text", "record_id"] {
            let forbidden = n[k].as_str().ok_or("unresolved observer canary")?;
            for v in [&history, &material, &worker, &actual] {
                require(!v.to_string().contains(forbidden), "observer isolation")?
            }
        }
    }
    require(
        read("credit-cold")?["credited"] == 2,
        "two actual independent results expected",
    )?;
    let mut summary = json!({"origins":origins,"episodes":rows.len(),"simulated":counterfactuals,"matched_claim_delta":-1,"world_result_delta":-1,"actual_credits_before_after":[0,1],"other_real_result":1,"issued_self_report":worker["selected_span"],"inferred":inferred,"reflected":reflected,"observer_notes":notes.len(),"warm_cold_windows_each":3,"profile":"REFERENCE_ONLY"});
    if let Some(mode) = std::env::args().nth(2) {
        summary["historical_recalls"] = verify_delayed(&read, &mode)?;
    }
    println!("{summary}");
    Ok(())
}
