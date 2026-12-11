mod boundaries;
use super::{answer, exec};
use anyhow::{Result, ensure};
use decision_witness::{sha, signed_bytes};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const POLICY: &str = "direct-first-concurrence-v1";
fn key(p: &str) -> Ed25519KeyPair {
    let seed = match p {
        "agent" => 1,
        "pat" => 2,
        "lee" => 3,
        "sue" => 4,
        _ => unreachable!(),
    };
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}
fn terms(due: u64) -> Value {
    json!({"deadline":{"time_basis":"world_sim","due_ms":due},"success":{"type":"milestone_reached","milestone_id":"porch"}})
}
fn case(parties: &[&str], policy: Option<&str>) -> Value {
    case_with_terms(parties, policy, terms(1000), terms(1000), terms(1400))
}
fn case_with_terms(
    parties: &[&str],
    policy: Option<&str>,
    charter: Value,
    original: Value,
    proposed: Value,
) -> Value {
    let keys = ["agent", "pat", "lee", "sue"]
        .into_iter()
        .map(|a| (a.into(), hex::encode(key(a).public_key().as_ref()).into()))
        .collect::<serde_json::Map<_, _>>();
    let mut j = json!({"kind":"decision_witness_case","format_version":1,"scope":{"agent_id":"agent","branch_id":"main","run_id":"run","commitment_id":"delivery","world_id":"home","world_boot_id":"boot","world_epoch":2,"body_generation":7},"keys":keys,"charter":{"parent_ref":"original.signed.terms","original_terms":charter,"roster":parties},"receipts":[]});
    add(
        &mut j,
        "agent",
        "ask",
        "own_send_receipt",
        (1, 1),
        json!({"type":"proposal","parent_ref":"original.signed.terms","original_terms":original,"proposed_terms":proposed,"roster":parties,"policy":policy}),
    );
    j
}
fn add(j: &mut Value, actor: &str, id: &str, origin: &str, clock: (u64, u64), action: Value) {
    add_from(j, actor, id, origin, clock, action, &format!("e.{id}"));
}
fn add_from(
    j: &mut Value,
    actor: &str,
    id: &str,
    origin: &str,
    clock: (u64, u64),
    action: Value,
    source: &str,
) {
    let event = json!({"scope":j["scope"],"actor":actor,"event_id":id,"origin":origin,"occurred":{"world_ms":clock.0,"ai_ms":clock.1},"evidence_ref":source,"action":action});
    let raw = serde_json::to_vec(&event).unwrap();
    let auth = key(actor).sign(&signed_bytes(&raw));
    let rows = j["receipts"].as_array_mut().unwrap();
    let revision = rows.len() + 1;
    rows.push(json!({"revision":revision,"received":{"world_ms":5000+100*revision,"ai_ms":5000+100*revision},"event":event,"proof":{"sha256":sha(&raw),"ed25519":hex::encode(auth.as_ref())}}));
}
fn pos(j: &mut Value, a: &str, as_person: &str, id: &str, clk: (u64, u64), vote: &str) {
    add(
        j,
        a,
        id,
        "direct_statement",
        clk,
        json!({"type":"position","proposal_sha256":j["receipts"][0]["proof"]["sha256"],"principal":as_person,"vote":vote}),
    );
}
fn save(out: &Path, name: &str, j: &Value) -> Result<PathBuf> {
    let f = out.join(format!("{name}.json"));
    fs::write(&f, serde_json::to_vec(j)?)?;
    Ok(f)
}
fn view(o: &Path, name: &str, j: &Value) -> Result<Value> {
    let f = save(o, name, j)?;
    Ok(answer(
        &f,
        "7",
        "--at",
        j["receipts"].as_array().unwrap().len() as u64,
    )?["projection"]
        .clone())
}
pub fn check(out: &Path) -> Result<Value> {
    boundaries::check(out)?;
    let mut crossed = vec![];
    for (vote, expected) in [
        ("assent", "all_orders"),
        ("decline", "not_witnessed"),
        ("defer", "not_witnessed"),
    ] {
        let mut j = case(&["agent", "pat", "lee"], Some(POLICY));
        pos(&mut j, "agent", "agent", "self", (710, 355), "assent");
        pos(&mut j, "pat", "pat", "pat.assent", (705, 360), vote);
        pos(&mut j, "lee", "lee", "lee.final", (850, 425), "assent");
        let v = view(out, &format!("three-{vote}"), &j)?;
        ensure!(
            v["mutual_assent"] == expected
                && v["extensions"] == 2
                && v["alternatives"][0]["positions"]["pat"] == "pat.assent"
                && v["lineage"][2]["action"]["vote"] == vote
        );
        if vote == "assent" {
            ensure!(
                v["effective_boundaries"][0]["event_id"] == "lee.final"
                    && v["effective_boundaries"][0]["supporting_events"]["pat"] == "pat.assent"
            );
        }
        for order in [
            [1, 2, 3],
            [1, 3, 2],
            [2, 1, 3],
            [2, 3, 1],
            [3, 1, 2],
            [3, 2, 1],
        ] {
            let mut reordered = j.clone();
            for (i, source) in order.into_iter().enumerate() {
                reordered["receipts"][i + 1]["event"] = j["receipts"][source]["event"].clone();
                reordered["receipts"][i + 1]["proof"] = j["receipts"][source]["proof"].clone();
            }
            let other = view(
                out,
                &format!("order-{vote}-{}{}{}", order[0], order[1], order[2]),
                &reordered,
            )?;
            ensure!(
                other["mutual_assent"] == v["mutual_assent"]
                    && other["alternatives"] == v["alternatives"]
                    && other["effective_boundaries"] == v["effective_boundaries"]
            );
        }
        crossed.push(
            json!({"pat":vote,"mutual_assent":expected,"effective":v["effective_boundaries"]}),
        );
    }
    let mut two = case(&["agent", "pat"], Some(POLICY));
    pos(&mut two, "agent", "agent", "yes1", (10, 20), "assent");
    pos(&mut two, "pat", "pat", "yes2", (20, 10), "assent");
    let v = view(out, "two-boundaries", &two)?;
    ensure!(
        v["extensions"] == 2
            && v["effective_boundaries"].as_array().unwrap().len() == 2
            && v["mutual_assent"] == "all_orders"
    );
    let limits = v["effective_boundaries"].clone();
    let mut coarse = case(&["agent", "pat"], Some(POLICY));
    pos(&mut coarse, "agent", "agent", "a.ready", (10, 10), "assent");
    pos(&mut coarse, "pat", "pat", "p.ready", (30, 30), "assent");
    pos(
        &mut coarse,
        "agent",
        "agent",
        "a.withdrew",
        (30, 30),
        "withdraw",
    );
    let v = view(out, "within-tick", &coarse)?;
    ensure!(
        v["mutual_assent"] == "some_orders"
            && v["effective_boundaries"][0].is_null()
            && v["effective_boundaries"][1]["event_id"] == "p.ready"
    );
    let coarse_results = v["alternatives"].clone();
    let mut no_policy = case(&["agent", "pat"], None);
    pos(&mut no_policy, "agent", "agent", "a", (10, 10), "assent");
    pos(&mut no_policy, "pat", "pat", "p", (20, 20), "assent");
    let v = view(out, "absent-policy", &no_policy)?;
    ensure!(v["mutual_assent"] == "all_orders" && v["effective_boundaries"].is_null());
    let mut late = case(&["agent", "pat"], Some(POLICY));
    pos(&mut late, "agent", "agent", "a", (10, 10), "assent");
    pos(&mut late, "sue", "pat", "proxy", (20, 20), "assent");
    let proposal_hash = late["receipts"][0]["proof"]["sha256"].clone();
    add(
        &mut late,
        "pat",
        "request",
        "own_send_receipt",
        (22, 22),
        json!({"type":"position","proposal_sha256":proposal_hash,"principal":"pat","vote":"assent"}),
    );
    let readset = view(out, "known-prefix", &late)?["readset_sha256"].clone();
    let archived = json!({"known":"pending","engine":"historical-example-v3"});
    add(
        &mut late,
        "agent",
        "choice",
        "decision_trace",
        (5400, 5400),
        json!({"type":"decision","read_revision":4,"readset_sha256":readset,"candidates":[{"action_id":"deliver","feasible":true,"forecast_ref":"f.deliver","predicted_completion_ms":950},{"action_id":"detour","feasible":true,"forecast_ref":"f.detour","predicted_completion_ms":1200}],"selected_action":"detour","archived_answer":archived}),
    );
    let before = save(out, "decision-original", &late)?;
    let old = answer(&before, "7", "--decision", 5)?;
    ensure!(
        old["projection"]["mutual_assent"] == "not_witnessed"
            && old["projection"]["roles"]["proxy"] == "unsupported representation of another party"
            && old["projection"]["roles"]["request"] == "not a witnessed direct position"
    );
    pos(&mut late, "pat", "pat", "disclosed", (20, 20), "assent");
    add(
        &mut late,
        "agent",
        "delivery",
        "observation",
        (45, 45),
        json!({"type":"observation","subject_ref":"original.signed.terms","description":"Witnessed later physical delivery on original terms"}),
    );
    let mut rebound = late.clone();
    rebound["receipts"][2]["received"]["world_ms"] = 5301.into();
    ensure!(
        !exec(
            &save(out, "rebound-readset", &rebound)?,
            "7",
            "--decision",
            5,
            &[]
        )?
        .status
        .success()
    );
    let after = save(out, "decision-later", &late)?;
    let prefix = answer(&after, "7", "--decision", 5)?;
    ensure!(
        old["projection"] == prefix["projection"]
            && old["decision"] == prefix["decision"]
            && prefix["decision"]["archived_answer"] == archived
            && old["case_sha256"] != prefix["case_sha256"]
    );
    let new = answer(&after, "7", "--at", 7)?;
    ensure!(
        new["projection"]["mutual_assent"] == "all_orders"
            && new["projection"]["effective_boundaries"][0]["event_id"] == "disclosed"
    );
    let receipt = late["receipts"][5].clone();
    let mut dup = receipt;
    dup["revision"] = 8.into();
    dup["received"] = json!({"world_ms":5800,"ai_ms":5800});
    late["receipts"].as_array_mut().unwrap().push(dup);
    let repeated = view(out, "duplicate", &late)?;
    ensure!(
        repeated["lineage"][7]["duplicate"] == true
            && repeated["alternatives"] == new["projection"]["alternatives"]
    );
    let mut bad = late.clone();
    bad["receipts"][5]["event"]["origin"] = "own_send_receipt".into();
    let tampered = save(out, "tampered", &bad)?;
    ensure!(!exec(&tampered, "7", "--at", 7, &[])?.status.success());
    ensure!(answer(&tampered, "7", "--decision", 5)?["projection"] == old["projection"]);
    bad["receipts"][5]["proof"]["sha256"] =
        sha(&serde_json::to_vec(&bad["receipts"][5]["event"])?).into();
    ensure!(
        !exec(&save(out, "rehashed-forgery", &bad)?, "7", "--at", 7, &[])?
            .status
            .success()
    );
    ensure!(!exec(&after, "8", "--at", 7, &[])?.status.success());
    let mut conflict = late.clone();
    pos(
        &mut conflict,
        "pat",
        "pat",
        "disclosed",
        (21, 21),
        "decline",
    );
    ensure!(
        !exec(
            &save(out, "different-duplicate", &conflict)?,
            "7",
            "--at",
            9,
            &[]
        )?
        .status
        .success()
    );
    let mut smaller = case(&["agent"], Some(POLICY));
    smaller["charter"]["roster"] = json!(["agent", "pat"]);
    pos(&mut smaller, "agent", "agent", "only", (20, 20), "assent");
    let unbound = view(out, "reduced-roster", &smaller)?;
    ensure!(unbound["status"] == "unresolved_binding" && unbound["effective_boundaries"].is_null());
    let mut wide = case(&["agent", "pat"], Some(POLICY));
    for i in 0..10 {
        pos(
            &mut wide,
            "agent",
            "agent",
            &format!("s{i}"),
            (20 + i, 40 - i),
            "assent",
        );
    }
    let truncated = view(out, "wide", &wide)?;
    ensure!(
        truncated["status"] == "unassessed_budget"
            && truncated["alternatives"].is_null()
            && truncated["mutual_assent"].is_null()
    );
    let mut linear = case(&["agent", "pat"], Some(POLICY));
    for i in 0..80 {
        pos(
            &mut linear,
            "agent",
            "agent",
            &format!("s{i}"),
            (20 + i, 20 + i),
            "defer",
        );
    }
    let linear = view(out, "long-linear", &linear)?;
    ensure!(linear["status"] == "complete" && linear["extensions"] == 1 && linear["nodes"] == 81);
    Ok(
        json!({"all_receipt_permutations":18,"three_party_crossed":crossed,"two_real_boundaries":limits,"same_tick_alternatives":coarse_results,"absent_policy":"unassessed_effective_time","decision_readset":prefix["projection"]["readset_sha256"],"historical_decision":prefix["decision"],"later_answer":new["projection"]["mutual_assent"],"successful_duplicate_count":1,"rejected":["mutated bytes","rehashed forgery","rebound signed readset","cross-body read","conflicting repeated event ID"],"delegated_position":"uncounted","reduced_roster":"unresolved_binding","long_chain_nodes":81,"wide":"unassessed_budget"}),
    )
}
