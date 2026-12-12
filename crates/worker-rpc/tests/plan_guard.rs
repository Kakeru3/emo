#[path = "plan_guard/support.rs"]
mod support;

use emo_contracts::{MAX_ENVELOPE_BYTES, parse_bounded_json, sha256};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Duration};
use support::*;
use worker_rpc::plan::{OUTPUT, Registration, Stage, propose};

#[test]
fn plan_contract_bindings() {
    let c = contracts();
    let job = issue(SOURCE);
    let task = c
        .verify_envelope(language_worker::TASK, job.task())
        .unwrap();
    assert_eq!(task["task_type"], "propose_plan");
    assert_eq!(task["input_scope"], "selected_beliefs");
    assert_eq!(task["expected_output_schema_id"], OUTPUT);
    assert_eq!(
        task["expected_output_schema_digest"],
        c.schema_digest(OUTPUT).unwrap()
    );
    assert_eq!(task["inputs"][0]["digest"], sha256(job.input()));
    assert_eq!(task["inputs"][0]["byte_length"], job.input().len());
    assert_eq!(
        task["inputs"][0]["schema_digest"],
        sha256(include_bytes!("../src/plan/selected.schema.json"))
    );
    assert_eq!(
        parse(job.input()),
        json!({"version":1,"goal":parse(SOURCE)["goal"],"observation":parse(SOURCE)["observation"]})
    );
    let delivery = Delivery::new(&job);
    let plan = c.validate_record(OUTPUT, &delivery.output).unwrap();
    assert_eq!(
        plan["model_digest"],
        sha256(include_bytes!("../src/plan/rules.json"))
    );
    assert_eq!(plan["generator_role"], "reference_fixture");
    let r = c
        .verify_envelope(language_worker::RESULT, &delivery.response)
        .unwrap();
    assert_eq!(r["outputs"][0]["digest"], sha256(&delivery.output));
    assert_eq!(r["outputs"][0]["artifact_id"], plan["payload_id"]);
    assert_eq!(r["provenance"], plan["provenance"]);
    assert_eq!(r["provenance"]["kind"], "inferred");
    assert_eq!(
        r["provenance"]["source_event_ids"],
        plan["candidates"][0]["required_observation_refs"]
    );
    job.verify_request(job.task(), job.input()).unwrap();
    for (item, request, expected) in [("apple", 1, 1), ("carrot", 3, 3), ("carrot", 64, 4)] {
        let adjust = |raw: &[u8]| {
            let mut s = parse(raw);
            s["observation"]["inventory"]["resource_id"] = json!(item);
            s["goal"]["requested_quantity"] = json!(request);
            s["observation"]["inventory"]["quantity"] = json!(expected);
            encode(&s)
        };
        let mut other = issue(&adjust(SOURCE));
        let proposal = Delivery::new(&other);
        let log = proposal
            .review(&mut other, &adjust(RECEIVED), &adjust(ADVANCED))
            .unwrap();
        assert_eq!(log["disposition"], "needs_forecast");
        let command = &log["arrival"]["plan"]["candidates"][0]["steps"][0]["command"];
        assert_eq!(
            command,
            &json!({"type":"consume","item_ref":item,"quantity":expected})
        );
        assert_ne!(job.task().payload_sha256, other.task().payload_sha256);
        proposal.invalid("different registration");
        eprintln!("request {item} x {request} -> {command}");
    }

    let reads = task["read_set"].as_array().unwrap();
    assert_eq!(reads.len(), 6);
    for (i, name) in [
        "body",
        "inventory",
        "known_map",
        "world_entity",
        "goal",
        "model",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(&reads[i]["resource_type"], name);
        let mut missing = reads.clone();
        missing.remove(i);
        let mut duplicate = reads.clone();
        duplicate.push(reads[i].clone());
        let mut replaced = reads.clone();
        replaced[i]["resource_id"] = json!("elsewhere");
        let mut revised = reads.clone();
        revised[i]["revision"] = json!(1234);
        for altered in [missing, duplicate, replaced, revised] {
            let value = Value::Array(altered);
            let bytes = change(&job.task().payload_utf8_json, "/read_set", value.clone());
            let bad = seal(job.task(), bytes);
            c.verify_envelope(language_worker::TASK, &bad).unwrap();
            assert!(
                propose(c, &bad, job.input())
                    .unwrap_err()
                    .to_string()
                    .contains("read_set")
            );
            assert!(job.verify_request(&bad, job.input()).is_err());
            delivery.result("/read_set", value.clone()).invalid(name);
            delivery.plan("/read_set", value).invalid(name);
        }
    }
    for (path, value) in [
        ("/task_id", json!("other")),
        ("/attempt_id", json!("other")),
        ("/identity/agent_id", json!("other")),
        ("/identity/branch_id", json!("other")),
        ("/identity/run_id", json!("other")),
        ("/based_on/state_revision", json!(101)),
        ("/based_on/writer_epoch", json!(9)),
        ("/based_on/config_digest", json!(sha256(b"wrong"))),
        ("/based_on/model_bundle_id", json!("other")),
        ("/model_artifact_id", json!("other")),
        ("/provenance/kind", json!("observed")),
        ("/provenance/source_event_ids", json!(["other"])),
        ("/provenance/created_sim_time_ms", json!(10001)),
        ("/provenance/confidence", json!(0.9)),
    ] {
        delivery.result(path, value.clone()).invalid(path);
        delivery.plan(path, value).invalid(path);
    }
    for (path, value) in [
        ("/embodiment_epoch", json!(11)),
        ("/goal_epoch", json!(11)),
        ("/cancellation_generation", json!(11)),
        ("/source/source_id", json!("other")),
        ("/source/source_seq", json!(10)),
        ("/record_id", json!("other")),
        ("/outputs", json!([r["outputs"][0], r["outputs"][0]])),
        ("/outputs/0/byte_length", json!(1)),
        ("/outputs/0/digest", json!(sha256(b"wrong"))),
        (
            "/outputs/0/schema_id",
            json!("https://invalid.example/schema"),
        ),
        ("/outputs/0/schema_digest", json!(sha256(b"wrong"))),
        ("/outputs/0/media_type", json!("text/plain")),
        ("/outputs/0/artifact_id", json!("other")),
    ] {
        delivery.result(path, value).invalid(path);
    }
    for (path, value) in [
        ("/task_type", json!("forecast")),
        ("/input_scope", json!("numerical_core_slice")),
        ("/inputs/0/artifact_id", json!("other")),
        ("/inputs/0/schema_id", json!("other")),
        ("/inputs/0/byte_length", json!(1)),
        ("/inputs/0/media_type", json!("text/plain")),
        ("/inputs/0/digest", json!(sha256(b"wrong"))),
        ("/inputs/0/schema_digest", json!(sha256(b"wrong"))),
        ("/expected_output_schema_id", json!("other")),
        ("/expected_output_schema_digest", json!(sha256(b"wrong"))),
        ("/source/source_id", json!("other")),
        ("/model_artifact_id", json!("other")),
        ("/max_candidates", json!(2)),
    ] {
        let bad = seal(
            job.task(),
            change(&job.task().payload_utf8_json, path, value),
        );
        assert!(propose(c, &bad, job.input()).is_err(), "{path}");
    }
    for (path, value) in [
        ("/payload_id", json!("other")),
        ("/created_sim_time_ms", json!(10001)),
        ("/model_digest", json!(sha256(b"wrong"))),
        ("/generator_role", json!("core_planner")),
        ("/input_scope", json!("numerical_core_slice")),
        ("/direct_state_write_authority", json!(true)),
        ("/scoring_authority", json!("worker")),
        ("/direct_dispatch_allowed", json!(true)),
        ("/new_external_evidence_credit", json!(true)),
        ("/candidates/0/forecast_required", json!(false)),
        (
            "/candidates",
            json!([plan["candidates"][0], plan["candidates"][0]]),
        ),
    ] {
        delivery.plan(path, value).invalid(path);
    }

    let mut changed = delivery.clone();
    changed.response.schema_digest = sha256(b"other");
    changed.invalid("outer schema");
    changed = delivery.clone();
    changed.response.payload_utf8_json.push(b' ');
    changed.invalid("different original result bytes");
    changed = delivery.clone();
    changed.output.push(b' ');
    changed.invalid("different original plan bytes");
    let mut extra = job.input().to_vec();
    extra.push(b' ');
    assert!(propose(c, job.task(), &extra).is_err());
    let mut full = parse(job.input());
    full["workspace"] = parse(SOURCE)["workspace"].clone();
    assert!(propose(c, job.task(), &encode(&full)).is_err());
    let oversized = vec![b' '; MAX_ENVELOPE_BYTES + 1];
    assert!(parse_bounded_json(&oversized).is_err());
    delivery.replace(oversized).invalid("oversize output");
    let mut duplicate = br#"{"kind":"plan_output","#.to_vec();
    duplicate.extend_from_slice(&delivery.output[1..]);
    delivery.replace(duplicate).invalid("duplicate plan member");
    let mut bad_source = br#"{"version":1,"#.to_vec();
    bad_source.extend_from_slice(&SOURCE[1..]);
    assert!(Registration::issue(c, &bad_source).is_err());
    for (path, value) in [
        ("/version", json!(2)),
        ("/goal/requested_quantity", json!(65)),
        ("/budget_ms", json!(600001)),
        ("/clock/received_at", json!("2026-02-29T00:00:00Z")),
        ("/model/digest", json!(sha256(b"wrong"))),
        ("/observation/body/revision", json!(1.2)),
        (
            "/observation/inventory/quantity",
            json!(9_007_199_254_740_992_u64),
        ),
    ] {
        assert!(
            Registration::issue(c, &change(SOURCE, path, value)).is_err(),
            "{path}"
        );
    }
    let decimal = delivery
        .result("/based_on/state_revision", json!(100.0))
        .plan("/candidates/0/steps/0/preconditions/0/value", json!(2.0));
    assert_eq!(decimal.evaluate().unwrap()["disposition"], "needs_forecast");
    let mut spaced = delivery.output.clone();
    spaced.push(b'\n');
    let verified = delivery.replace(spaced.clone()).evaluate().unwrap();
    assert_eq!(verified["disposition"], "needs_forecast");
    assert_eq!(
        verified["arrival"]["result"]["outputs"][0]["digest"],
        sha256(&spaced)
    );
    let close = parse_bounded_json(b"2.0000000000000000000001").unwrap();
    delivery
        .plan("/candidates/0/steps/0/preconditions/0/value", close)
        .invalid("a fraction that rounds to the required quantity");
    for status in ["failed", "cancelled"] {
        let terminal = delivery
            .result("/status", json!(status))
            .result("/outputs", json!([]));
        terminal.invalid("terminal with stray blob");
        let mut once = issue(SOURCE);
        let report = once
            .review(&terminal.response, &[], |_| {
                panic!("terminal requested control")
            })
            .unwrap();
        assert_eq!(report["stage"], "arrival");
        assert_eq!(report["reason"], status);
        assert!(report["arrival"]["plan"].is_null());
        assert!(report["received"].is_null() && report["before_use"].is_null());
        assert!(delivery.review(&mut once, RECEIVED, ADVANCED).is_err());
    }
    eprintln!(
        "checked six dependencies at all three boundaries, raw digests, profile, permissions and no-output terminals"
    );
}

#[test]
fn plan_recheck_matrix() {
    let report = evaluate(RECEIVED, ADVANCED);
    assert_eq!(report["disposition"], "needs_forecast");
    assert_eq!(report["task"]["state"]["state_revision"], 100);
    for (stage, revision) in [("received", 101), ("before_use", 102)] {
        assert_eq!(
            report[stage]["snapshot"]["workspace"]["source_state"]["state_revision"],
            revision
        );
        assert_eq!(report[stage]["conditions"]["candidate"]["met"], true);
        assert_eq!(report[stage]["conditions"]["step"]["met"], true);
        assert_eq!(report[stage]["conditions"]["cancellation"]["met"], false);
    }
    for (path, value, reason) in [
        (
            "/observation/body/can_act",
            json!(false),
            "body_unavailable",
        ),
        (
            "/observation/inventory/quantity",
            json!(1),
            "insufficient_inventory",
        ),
        ("/observation/known_map/danger", json!(true), "danger"),
        (
            "/observation/world_entity/available",
            json!(false),
            "table_unavailable",
        ),
        ("/goal/active", json!(false), "inactive_goal"),
        (
            "/observation/observer_id",
            json!("foreign"),
            "foreign_observation",
        ),
    ] {
        assert!(Registration::issue(contracts(), &change(SOURCE, path, value.clone())).is_err());
        both_stages(path, value, reason);
    }
    for path in [
        "/observation/body",
        "/observation/inventory",
        "/observation/known_map",
        "/observation/world_entity",
        "/model",
        "/goal",
    ] {
        let name = path.rsplit('/').next().unwrap();
        both_stages(path, Value::Null, &format!("{name}_missing"));
        both_stages(
            &format!("{path}/resource_id"),
            json!("other"),
            &format!("{name}_id_changed"),
        );
        both_stages(
            &format!("{path}/revision"),
            json!(99),
            &format!("{name}_revision_changed"),
        );
    }
    both_stages(
        "/observation/known_map/danger",
        Value::Null,
        "danger_unknown",
    );
    both_stages(
        "/observation/inventory/quantity",
        json!(2),
        "inventory_value_changed",
    );
    both_stages("/goal/requested_quantity", json!(1), "goal_value_changed");
    both_stages(
        "/model/digest",
        json!(sha256(b"replaced")),
        "model_value_changed",
    );
    let path = "/observation/inventory/quantity";
    let mut exact = issue(&change(SOURCE, path, json!(2.0)));
    let good = Delivery::new(&exact)
        .review(
            &mut exact,
            &change(RECEIVED, path, json!(2)),
            &change(ADVANCED, path, json!(2)),
        )
        .unwrap();
    assert_eq!(good["disposition"], "needs_forecast");

    let delivery = Delivery::new(&issue(SOURCE));
    let candidate = parse(&delivery.output)["candidates"][0].clone();
    for (path, value) in [
        ("/related_goal_ids", json!(["other"])),
        ("/required_observation_refs", json!(["invented"])),
        ("/unverified_belief_ids", json!(["unconfirmed"])),
        ("/preconditions", json!([])),
        ("/preconditions/0/value", json!(false)),
        ("/preconditions/0/subject_ref", json!("other")),
        ("/preconditions/0/predicate", json!("invented")),
        ("/preconditions/0/operator", json!("exists")),
        ("/steps/0/preconditions", json!([])),
        ("/steps/0/preconditions/0/value", json!(1)),
        ("/steps/0/preconditions/0/value", json!("2")),
        ("/steps/0/preconditions/0/operator", json!("lte")),
        ("/steps/0/preconditions/0/subject_ref", json!("other")),
        ("/steps/0/depends_on_step_ids", json!(["unknown"])),
        ("/steps/0/cancellation_conditions", json!([])),
        ("/steps/0/cancellation_conditions/0/value", json!(false)),
        ("/steps/0/command/item_ref", json!("other")),
        ("/steps/0/command/quantity", json!(1)),
        ("/steps/0/command", json!({"type":"wait","duration_ms":20})),
        (
            "/steps",
            json!([candidate["steps"][0], candidate["steps"][0]]),
        ),
        ("/success/predicate", json!("already_completed")),
        ("/steps/0/completion_conditions/0/value", json!(0)),
    ] {
        delivery
            .plan(&format!("/candidates/0{path}"), value)
            .invalid(path);
    }
    let broken = change(
        ADVANCED,
        "/workspace/source_state/state_revision",
        json!(101),
    );
    assert!(
        delivery
            .review(&mut issue(SOURCE), RECEIVED, &broken)
            .is_err()
    );
    let mut extra = parse(RECEIVED);
    extra["expected_disposition"] = json!("needs_forecast");
    assert!(
        delivery
            .review(&mut issue(SOURCE), &encode(&extra), ADVANCED)
            .is_err()
    );
}

#[test]
fn plan_deadlines_and_fences() {
    for (path, value, reason) in [
        ("/identity/run_id", json!("restarted"), "identity_changed"),
        ("/attempt_id", json!("retry"), "attempt_id_changed"),
        ("/clock/world_id", json!("elsewhere"), "world_id_changed"),
        ("/clock/world_epoch", json!(7), "world_epoch_changed"),
        (
            "/clock/world_boot_id",
            json!("boot-B"),
            "world_boot_id_changed",
        ),
        ("/state/writer_epoch", json!(8), "writer_epoch_changed"),
        (
            "/state/model_bundle_id",
            json!("upgraded"),
            "model_bundle_id_changed",
        ),
        (
            "/state/config_digest",
            json!(sha256(b"changed")),
            "config_digest_changed",
        ),
        ("/embodiment_epoch", json!(9), "embodiment_epoch_changed"),
        ("/goal_epoch", json!(9), "goal_epoch_changed"),
        (
            "/cancellation_generation",
            json!(1),
            "cancellation_generation_changed",
        ),
        ("/cancelled", json!(true), "cancelled"),
        (
            "/state/state_revision",
            json!(99),
            "state_revision_regressed",
        ),
        ("/clock/core_step", json!(99), "core_step_regressed"),
        ("/clock/game_tick", json!(199), "game_tick_regressed"),
        (
            "/clock/world_sim_time_ms",
            json!(9999),
            "world_sim_time_ms_regressed",
        ),
        ("/clock/sim_time_ms", json!(11001), "logical_deadline"),
    ] {
        both_stages(path, value, reason);
    }
    let mut back = parse(ADVANCED);
    back["state"]["state_revision"] = json!(100);
    back["workspace"]["source_state"] = back["state"].clone();
    rejects(
        &evaluate(RECEIVED, &encode(&back)),
        "before_use",
        "state_revision_regressed",
    );
    let time = |raw: &[u8], ms: u64| {
        let mut live = parse(raw);
        live["clock"]["sim_time_ms"] = json!(ms);
        live["workspace"]["logical_sim_time_ms"] = json!(ms);
        encode(&live)
    };
    rejects(
        &evaluate(RECEIVED, &time(ADVANCED, 10050)),
        "before_use",
        "sim_time_ms_regressed",
    );
    for ms in [10999, 11000] {
        let log = evaluate(&time(RECEIVED, ms), &time(ADVANCED, ms));
        assert_eq!(log["disposition"], "needs_forecast");
    }
    let delivery = Delivery::new(&issue(SOURCE));
    for created in [9999, 10101] {
        let changed = delivery
            .result("/provenance/created_sim_time_ms", json!(created))
            .plan("/created_sim_time_ms", json!(created))
            .plan("/provenance/created_sim_time_ms", json!(created));
        rejects(&changed.evaluate().unwrap(), "received", "creation_clock");
    }
    assert_eq!(
        delivery
            .result("/elapsed_ms", json!(7999))
            .evaluate()
            .unwrap()["disposition"],
        "needs_forecast"
    );
    for elapsed in [8000, 8001] {
        rejects(
            &delivery
                .result("/elapsed_ms", json!(elapsed))
                .evaluate()
                .unwrap(),
            "received",
            "worker_budget",
        );
    }
    let mut job = issue(SOURCE);
    let mut stages = Vec::new();
    let log = job
        .review(&delivery.response, &delivery.output, |stage| {
            stages.push(stage);
            Ok(match stage {
                Stage::Received => RECEIVED,
                Stage::BeforeUse => ADVANCED,
            }
            .to_vec())
        })
        .unwrap();
    assert_eq!(log["disposition"], "needs_forecast");
    assert_eq!(stages, [Stage::Received, Stage::BeforeUse]);
    assert!(
        job.review(&delivery.response, &delivery.output, |_| panic!(
            "reused registration"
        ))
        .is_err()
    );
    let mut invalid = issue(SOURCE);
    let bad = delivery.plan("/model_digest", json!(sha256(b"wrong")));
    assert!(
        invalid
            .review(&bad.response, &bad.output, |stage| {
                assert_eq!(stage, Stage::Received);
                Ok(RECEIVED.to_vec())
            })
            .is_err()
    );
    assert!(delivery.review(&mut invalid, RECEIVED, ADVANCED).is_err());

    let mut late = issue(&change(SOURCE, "/budget_ms", json!(100)));
    let prompt_worker = Delivery::new(&late).result("/elapsed_ms", json!(0));
    std::thread::sleep(Duration::from_millis(110));
    let report = prompt_worker.review(&mut late, RECEIVED, ADVANCED).unwrap();
    rejects(&report, "received", "coordinator_budget");

    // Exercise the real Instant. Neither delay alone consumes the budget.
    let mut slow = issue(&change(SOURCE, "/budget_ms", json!(1000)));
    let proposal = Delivery::new(&slow);
    let log = slow
        .review(&proposal.response, &proposal.output, |stage| {
            std::thread::sleep(Duration::from_millis(530));
            Ok(match stage {
                Stage::Received => RECEIVED,
                Stage::BeforeUse => ADVANCED,
            }
            .to_vec())
        })
        .unwrap();
    rejects(&log, "before_use", "coordinator_budget");
    let earlier = log["received"]["coordinator_elapsed_ms"].as_u64().unwrap();
    let later = log["before_use"]["coordinator_elapsed_ms"]
        .as_u64()
        .unwrap();
    assert!(earlier < 1000 && later >= 1000);
    eprintln!(
        "budget 1000 ms, receipt {earlier} ms, before use {later} ms. Logical equality passed, worker equality rejected."
    );
}

#[test]
fn plan_cli_dispositions() {
    let inputs = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/plan");
    let run = |received: &Path, before: &Path| {
        Command::new(env!("CARGO_BIN_EXE_worker-rpc"))
            .arg("review-plan")
            .arg("--source")
            .arg(inputs.join("source.json"))
            .arg("--received")
            .arg(received)
            .arg("--before-use")
            .arg(before)
            .output()
            .unwrap()
    };
    let source = parse(SOURCE);
    for (name, expected) in [
        ("advanced.json", "needs_forecast"),
        ("danger.json", "rejected"),
    ] {
        let final_path = inputs.join(name);
        let out = run(&inputs.join("received.json"), &final_path);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report = parse(&out.stdout);
        assert_eq!(report["mode"], "REFERENCE_ONLY");
        assert_eq!(report["disposition"], expected);
        assert_eq!(report["stage"], "before_use");
        assert_eq!(report["received"]["passed"], true);
        assert_eq!(report["received"]["snapshot"], parse(RECEIVED));
        assert_eq!(
            report["before_use"]["snapshot"],
            parse(&fs::read(&final_path).unwrap())
        );
        assert_eq!(report["before_use"]["passed"], expected == "needs_forecast");
        assert_eq!(report["source_sha256"], sha256(SOURCE));
        assert_eq!(report["task"]["state"], source["state"]);
        let plan = &report["arrival"]["plan"];
        let command = &plan["candidates"][0]["steps"][0]["command"];
        assert_eq!(command["type"], "consume");
        assert_eq!(
            command["item_ref"],
            source["observation"]["inventory"]["resource_id"]
        );
        assert_eq!(command["quantity"], source["goal"]["requested_quantity"]);
        assert_eq!(plan["candidates"][0]["forecast_required"], true);
        for record in [plan, &report] {
            assert_eq!(record["scoring_authority"], "none");
            assert_eq!(record["direct_dispatch_allowed"], false);
            assert_eq!(record["direct_state_write_authority"], false);
            assert_eq!(record["new_external_evidence_credit"], false);
        }
        if expected == "rejected" {
            assert_eq!(report["reason"], "danger");
            assert_eq!(
                report["before_use"]["conditions"]["cancellation"]["met"],
                true
            );
        } else {
            assert!(report["reason"].is_null());
        }
        eprintln!("{name} -> {expected}, {}, {command}", report["reason"]);
    }
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("invalid.json");
    fs::write(&broken, br#"{"version":1,"version":2}"#).unwrap();
    let out = run(&inputs.join("received.json"), &broken);
    assert!(!out.status.success() && out.stdout.is_empty());
    let error = parse(&out.stderr);
    assert!(error["reason"].as_str().unwrap().contains("before_use"));
    assert!(error["reason"].as_str().unwrap().contains("duplicate"));
    let early = run(
        &inputs.join("danger.json"),
        &dir.path().join("does-not-exist"),
    );
    assert!(early.status.success());
    rejects(&parse(&early.stdout), "received", "danger");
}
