//! Additional operator cases for native terms, receipt bounds and shared evidence sources.
use super::*;
use anyhow::Context;
use decision_witness::VERSION;
use serde_json::value::RawValue;

// An independent producer for the published v1 tuple, including explicitly ordered typed objects.
// This lets the fixture producer sign its complete receipt index even beyond the reader's bounds.
fn object(v: &Value, fields: &[&str]) -> Result<Box<RawValue>> {
    let mut entries = vec![];
    for field in fields {
        let child = v.get(field).context("fixture object missing a field")?;
        let raw = match *field {
            "original_terms" => object(child, &["deadline", "success"])?,
            "deadline" => object(child, &["time_basis", "due_ms"])?,
            "success" => object(child, &["type", "milestone_id"])?,
            _ => RawValue::from_string(serde_json::to_string(child)?)?,
        };
        entries.push(format!("{}:{}", serde_json::to_string(field)?, raw));
    }
    Ok(RawValue::from_string(format!("{{{}}}", entries.join(",")))?)
}
fn prefix_digest(j: &Value) -> Result<String> {
    let scope = object(
        &j["scope"],
        &[
            "agent_id",
            "branch_id",
            "run_id",
            "world_id",
            "world_epoch",
            "world_boot_id",
            "commitment_id",
            "body_generation",
        ],
    )?;
    let charter = object(&j["charter"], &["parent_ref", "original_terms", "roster"])?;
    let mut receipts = vec![];
    for r in j["receipts"].as_array().context("receipts")? {
        receipts.push((
            &r["revision"],
            object(&r["received"], &["world_ms", "ai_ms"])?,
            sha(&serde_json::to_vec(&r["event"])?),
        ));
    }
    let keys: std::collections::BTreeMap<String, String> =
        serde_json::from_value(j["keys"].clone())?;
    Ok(sha(&serde_json::to_vec(&(
        VERSION, scope, keys, charter, receipts,
    ))?))
}
fn decide(j: &mut Value, source: &str) -> Result<u64> {
    let read = j["receipts"].as_array().context("readset")?.len() as u64;
    let time = 5000 + 100 * read;
    let action = json!({"type":"decision","read_revision":read,"readset_sha256":prefix_digest(j)?,
        "candidates":[{"action_id":"detour","feasible":true,"forecast_ref":"forecast.detour","predicted_completion_ms":null}],
        "selected_action":"detour","archived_answer":{"observed":"earlier choice"}});
    add_from(
        j,
        "agent",
        "choice",
        "decision_trace",
        (time, time),
        action,
        source,
    );
    Ok(read + 1)
}
fn rejected(file: &Path, kind: &str, revision: u64, diagnostic: &str) -> Result<()> {
    let out = exec(file, "7", kind, revision, &[])?;
    ensure!(
        !out.status.success()
            && out.stdout.is_empty()
            && String::from_utf8_lossy(&out.stderr).contains(diagnostic),
        "expected {diagnostic:?} for {} {kind} {revision}, got {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}
fn milestones(out: &Path) -> Result<Vec<String>> {
    let mut checked = vec![];
    for (site, value) in [
        ("charter", ""),
        ("original", " "),
        ("both", "\t"),
        ("proposed", ""),
        ("proposed-whitespace", " \t "),
        ("proposed-leading", "-marker"),
    ] {
        let (mut charter, mut original, mut proposed) = (terms(1000), terms(1000), terms(1400));
        if matches!(site, "charter" | "both") {
            charter["success"]["milestone_id"] = value.into();
        }
        if matches!(site, "original" | "both") {
            original["success"]["milestone_id"] = value.into();
        }
        if site.starts_with("proposed") {
            proposed["success"]["milestone_id"] = value.into();
        }
        let mut j = case_with_terms(&["agent", "pat"], Some(POLICY), charter, original, proposed);
        pos(&mut j, "agent", "agent", "self", (5, 5), "assent");
        pos(&mut j, "pat", "pat", "reply", (6, 6), "assent");
        let file = save(out, &format!("milestone-{site}"), &j)?;
        rejected(&file, "--at", 3, "invalid native milestone identifier")?;
        checked.push(site.to_owned());
    }
    Ok(checked)
}
fn with_witnesses(roster: usize, keys: usize) -> Value {
    let names = (4..keys).map(|i| format!("w{i}")).collect::<Vec<_>>();
    let mut parties = vec!["agent", "pat", "lee", "sue"];
    parties.extend(names.iter().take(roster - 4).map(String::as_str));
    let mut j = case(&parties, Some(POLICY));
    for (i, name) in names.iter().enumerate() {
        let kp = Ed25519KeyPair::from_seed_unchecked(&[(i + 5) as u8; 32]).unwrap();
        j["keys"][name] = hex::encode(kp.public_key().as_ref()).into();
    }
    j
}
fn bounds(out: &Path) -> Result<Vec<Value>> {
    let mut samples = vec![];
    for (case_name, n, roster, keys, allowed) in [
        ("at-limit", 256, 64, 128, true),
        ("receipt-limit", 257, 4, 4, false),
        ("roster-limit", 1, 65, 65, false),
        ("key-limit", 1, 4, 129, false),
    ] {
        let mut j = with_witnesses(roster, keys);
        for i in 1..n {
            add(
                &mut j,
                "pat",
                &format!("observation.{i}"),
                "observation",
                (i, i),
                json!({"type":"observation","subject_ref":"porch","description":"Recorded milestone observation"}),
            );
        }
        let rev = decide(&mut j, "e.choice")?;
        let file = save(out, &format!("decision-{case_name}"), &j)?;
        let result = answer(&file, "7", "--decision", rev)?;
        if allowed {
            ensure!(
                result["mode"] == "verified_direct_statements"
                    && result["decision"]["selected_action"] == "detour"
                    && result["decision"]["signed_readset_sha256"]
                        == result["projection"]["readset_sha256"]
                    && result["projection"]["status"] == "complete"
            );
        } else {
            for response in [&result, &answer(&file, "7", "--at", rev - 1)?] {
                ensure!(
                    response["mode"] == "unassessed_prefix"
                        && response["decision"].is_null()
                        && response["projection"]["status"] == "unassessed_budget"
                        && response["projection"]["alternatives"].is_null()
                        && response["projection"]["effective_boundaries"].is_null(),
                    "over-budget verified output"
                );
            }
        }
        fs::write(
            out.join(format!("result-{case_name}.json")),
            serde_json::to_vec_pretty(&result)?,
        )?;
        samples.push(json!({"case":case_name,"read":rev-1,"roster":roster,"keys":keys,"mode":result["mode"],"decision_present":!result["decision"].is_null()}));
    }
    Ok(samples)
}
pub(super) fn check(out: &Path) -> Result<()> {
    let invalid = milestones(out)?;
    let bounded = bounds(out)?;
    let mut reused = case(&["agent", "pat"], Some(POLICY));
    let rev = decide(&mut reused, "e.ask")?;
    let file = save(out, "decision-shared-evidence", &reused)?;
    for kind in ["--decision", "--at"] {
        rejected(&file, kind, rev, "conflicting evidence reference")?;
    }
    let mut good = case(&["agent", "pat"], Some(POLICY));
    let rev = decide(&mut good, "e.choice")?;
    let mut repeated = good["receipts"][rev as usize - 1].clone();
    repeated["revision"] = (rev + 1).into();
    repeated["received"] = json!({"world_ms":5300,"ai_ms":5300});
    good["receipts"].as_array_mut().unwrap().push(repeated);
    let file = save(out, "decision-redelivered", &good)?;
    let first = answer(&file, "7", "--decision", rev)?;
    let second = answer(&file, "7", "--decision", rev + 1)?;
    ensure!(
        first["decision"]["event_sha256"] == second["decision"]["event_sha256"]
            && first["projection"] == second["projection"]
            && second["decision"]["receipt_revision"] == rev + 1
    );
    let at = answer(&file, "7", "--at", rev + 1)?;
    ensure!(at["projection"]["lineage"][rev as usize]["duplicate"] == true);
    let mut wide = case(&["agent", "pat"], Some(POLICY));
    for i in 0..10 {
        pos(
            &mut wide,
            "agent",
            "agent",
            &format!("order.{i}"),
            (20 + i, 40 - i),
            "defer",
        );
    }
    let revision = decide(&mut wide, "e.choice")?;
    let path = save(out, "decision-order-bound", &wide)?;
    let verified = answer(&path, "7", "--decision", revision)?;
    ensure!(
        verified["mode"] == "verified_direct_statements"
            && verified["decision"]["signed_readset_sha256"]
                == verified["projection"]["readset_sha256"]
            && verified["decision"]["selected_action"] == "detour"
            && verified["projection"]["status"] == "unassessed_budget"
            && verified["projection"]["effective_boundaries"].is_null()
    );
    fs::write(
        out.join("r2-boundaries.json"),
        serde_json::to_vec_pretty(&json!({
            "native_milestones_rejected":invalid,"decision_budget":bounded,"shared_evidence_ref":"rejected by both views",
            "redelivered_decision":"same original event and earlier readset; duplicate in receipt view",
            "order_search_bound":"verified decision retained after completed readset verification"
        }))?,
    )?;
    Ok(())
}
