use super::*;
use std::{collections::BTreeSet, path::Path, process::Command};

const SHA: &str = "81487315472de6b818ee2cce675b8491ce7a4910e159c30e75b4087f26969f5a";
fn decode<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap()
}

fn replay(revision: u64, at: Time) -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../commitments/examples/delivery.json");
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(hex::encode(persistence::digest(&bytes)), SHA);
    let exe = std::env::current_exe().unwrap();
    let bin = exe.parent().unwrap().parent().unwrap().join("commitments");
    let out = Command::new(bin)
        .arg("replay")
        .arg(file)
        .args([
            revision.to_string(),
            at.world_ms.to_string(),
            at.ai_ms.to_string(),
        ])
        .output()
        .expect("build commitments in the same profile first");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let view: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(view["interpretation_version"], "D-T04p-02");
    assert_eq!(view["read_revision"], revision);
    assert_eq!(view["clock"], json!(at));
    let s = scope();
    assert_eq!(
        view["scope"],
        json!({"agent_id":s.agent_id,"branch_id":s.branch_id,
        "run_id":s.run_id,"world_id":s.world_id,"world_epoch":s.world_epoch,
        "world_boot_id":s.world_boot_id,"commitment_id":"delivery"})
    );
    view
}
fn receipt(mark: &Value) -> Receipt {
    Receipt {
        event_id: decode(&mark["event_id"]),
        revision: decode(&mark["received_revision"]),
        occurred: decode(&mark["occurred"]),
        received: decode(&mark["received"]),
    }
}
fn projection(v: &Value) -> Commitment {
    let rev: u64 = decode(&v["read_revision"]);
    let current: u64 = decode(&v["current_terms_revision"]);
    assert_eq!(current, if rev < 7 { 1 } else { 2 });
    let state = &v["state"];
    let version = &state["versions"][current as usize - 1];
    assert_eq!(version["revision"], current);
    assert_eq!(version["supported_lineage"], true);
    assert_eq!(
        version["known_at_revision"],
        if current == 1 { 2 } else { 7 }
    );
    let terms = Terms {
        id: decode(&v["scope"]["commitment_id"]),
        revision: current,
        success: decode(&version["terms"]["success"]["milestone_id"]),
        deadline: decode(&version["terms"]["deadline"]),
    };
    assert_eq!(version["terms"]["success"]["type"], "milestone_reached");
    assert_eq!(terms.success, "crate.at.porch");
    assert_eq!(
        terms.deadline,
        Some(Deadline {
            time_basis: Basis::WorldSim,
            due_ms: if current == 1 { 1000 } else { 1400 }
        })
    );
    let request = &state["request"];
    let offer = &request["offer"];
    assert_eq!(offer["promisor"], "agent");
    assert_eq!(offer["counterparties"], json!(["pat", "lee"]));
    assert_eq!(
        offer["required_authorizers"],
        json!(["agent", "pat", "lee"])
    );
    let amendment = &state["proposals"]["ask"];
    if rev >= 5 {
        assert_eq!(amendment["proposed"]["origin"], "own_send_receipt");
        assert_eq!(amendment["base_revision"], 1);
        assert_eq!(
            amendment["consent"],
            if rev < 7 { "awaiting" } else { "agreed" }
        );
        assert_eq!(
            amendment["replies"].as_array().unwrap().len(),
            if rev < 7 { 2 } else { 3 }
        );
        if rev >= 7 {
            assert_eq!(amendment["replies"][2][0]["event_id"], "lee.assent");
            assert_eq!(amendment["replies"][2][0]["occurred"]["world_ms"], 850);
            assert_eq!(amendment["replies"][2][0]["received"]["world_ms"], 1050);
        }
    } else {
        assert!(amendment.is_null());
    }
    let (mark, replies) = if current == 1 {
        (&request["offered"], &request["replies"])
    } else {
        (&amendment["proposed"], &amendment["replies"])
    };
    assert_eq!(mark["event_id"], version["proposal_event"]);
    let mut witnesses = BTreeSet::from([decode::<String>(&mark["event_id"])]);
    let assents = replies
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            assert_eq!(row[1], "assent");
            assert_eq!(row[0]["origin"], "agent_observation");
            let receipt = receipt(&row[0]);
            assert!(witnesses.insert(receipt.event_id.clone()));
            Assent {
                by: decode(&row[0]["actor"]),
                receipt,
            }
        })
        .collect();
    assert_eq!(
        witnesses,
        decode::<BTreeSet<String>>(&version["agreement_event_ids"])
    );
    assert_eq!(
        witnesses,
        if current == 1 {
            BTreeSet::from(["offer".into(), "accept".into()])
        } else {
            BTreeSet::from([
                "ask".into(),
                "self.assent".into(),
                "pat.assent".into(),
                "lee.assent".into(),
            ])
        }
    );

    let decisions = state["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), usize::from(rev >= 6));
    if let Some(d) = decisions.first() {
        assert_eq!(d["read_revision"], 5);
        assert_eq!(
            d["read_event_ids"],
            json!(["offer", "accept", "ask", "self.assent", "pat.assent"])
        );
        assert_eq!(d["terms_revision"], 1);
        assert_eq!(d["terms"]["deadline"]["due_ms"], 1000);
        assert_eq!(d["selected_action"], "detour");
        assert_eq!(d["candidates"][2]["action_id"], "detour");
        assert_eq!(d["candidates"][2]["feasible"], true);
        assert_eq!(d["candidates"][2]["predicted_completion_ms"], 1200);
    }
    let standing = match v["current_status"].as_str().unwrap() {
        "active" => Standing::Active,
        "unknown" => Standing::OverdueUnknown,
        "fulfilled" => {
            let finding = &version["findings"][0];
            assert_eq!(current, 2);
            assert_eq!(finding[0]["event_id"], "delivered");
            assert_eq!(finding[1]["milestone_id"], terms.success);
            assert_eq!(finding[1]["on_time"], true);
            Standing::Fulfilled(receipt(&finding[0]))
        }
        other => panic!("unexpected delivery status {other}"),
    };
    Commitment {
        scope: scope(),
        read_at: decode(&v["clock"]),
        read_revision: rev,
        promisor: decode(&offer["promisor"]),
        counterparties: decode(&offer["counterparties"]),
        required_authorizers: decode(&offer["required_authorizers"]),
        agreement: Some(Agreement {
            terms: terms.clone(),
            proposed_by: decode(&mark["actor"]),
            proposal: receipt(mark),
            assents,
        }),
        terms,
        standing,
        expected_duration_ms: 1000,
        importance: 1.,
        prediction: None,
    }
}

fn step(a: &mut Appraiser, rev: u64, world: u64, expected: f64, expected_status: &str) -> Value {
    let mut c = input(a.state().at.core_step + 1, world);
    let v = replay(rev, c.at.time);
    assert_eq!(v["current_status"], expected_status);
    c.commitments.push(projection(&v));
    let s = a.advance(c.clone()).unwrap();
    let current = &s.projection.current;
    close(current.values.obligation_gap, expected);
    assert_eq!(
        current.input_missing_mask.obligation_gap,
        expected_status != "fulfilled"
    );
    assert_eq!(
        s.audit.obligations[0].status,
        if expected_status == "fulfilled" {
            GapStatus::Excluded
        } else {
            GapStatus::Fallback
        }
    );
    json!({"clock":s.at,"input":c.commitments[0],"status":v["current_status"],
        "view_sha256":hex::encode(persistence::digest(&serde_json::to_vec(&v).unwrap())),
        "decisions":v["state"]["decisions"],"proposal_consent":v["state"]["proposals"]["ask"]["consent"],
        "gap":current.values.obligation_gap,"missing":current.input_missing_mask.obligation_gap,
        "terms":s.audit.obligations,"weights":s.audit.weights})
}
pub(super) fn run() -> Value {
    let mut a = Appraiser::new(scope(), profile()).unwrap();
    let mut rows = vec![];
    for (rev, world, gap) in [
        (2, 200, 0.1),
        (2, 400, 0.2),
        (2, 600, 0.3),
        (5, 800, 0.4),
        (6, 950, 0.475),
    ] {
        rows.push(step(&mut a, rev, world, gap, "active"));
    }
    let unknown = step(&mut a.clone(), 6, 1001, 0.5, "unknown");
    rows.push(step(&mut a, 7, 1100, 0.35, "active"));
    rows.push(step(&mut a, 8, 1300, 0., "fulfilled"));
    assert_eq!(
        a.inputs()[4].commitments[0].terms.deadline.unwrap().due_ms,
        1000
    );
    json!({"interpretation":"D-T04p-02","source_sha256":SHA,"added_inputs":{
        "expected_duration_ms":1000,"importance":1,"probability":null},
        "rows":rows,"separate_overdue_read":unknown})
}
