use persistence::Scope;
use reference_run::Run;
use serde_json::Value;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
#[ignore = "requires dedicated PostgreSQL database on a Unix socket"]
fn stored_pass_traces_intervention_predictions_and_clean_process_resume() {
    let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
    let label = format!(
        "ws-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let names = ["fit", "hold", "source"].map(|n| format!("{label}-{n}"));
    let cpath = std::env::temp_dir().join(format!("{label}.json"));
    let mut run = Run::connect(&url).unwrap();
    for agent in &names {
        let scope = Scope {
            agent_id: agent,
            branch_id: "life",
        };
        run.init(scope).unwrap();
        run.step(scope, "a", None).unwrap();
        run.step(scope, "b", None).unwrap();
    }
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_emo-workspace-core"))
            .args(args)
            .env("EMO_DATABASE_URL", &url)
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| {
        let out = cli(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let cal = ok(&["calibrate", &names[0], "life", "2", &names[1], "life", "2"]);
    std::fs::write(&cpath, serde_json::to_vec(&cal).unwrap()).unwrap();
    let path = cpath.to_str().unwrap();
    let agent = &names[2];
    let scope = Scope {
        agent_id: agent,
        branch_id: "life",
    };
    let original = run.inspect(scope, Some(5)).unwrap()["frame_sha256"].clone();
    for (profile, n, choice) in [
        ("one-pass", 1, "retain"),
        ("two-pass", 2, "reconsider"),
        ("block-recall", 2, "retain"),
    ] {
        let s = ok(&["derive", agent, "life", profile, "2", "--calibration", path]);
        let issued = &s["frame"]["pending"];
        assert!(issued["receipt"].is_null());
        let issued_values = issued["issued"]["forecasts"].as_array().unwrap();
        assert_eq!(issued_values.len(), 3);
        assert_eq!(issued_values[0]["status"], "unavailable");
        assert!(issued_values[0]["predicted_energy"].is_null());
        assert_eq!(issued_values[1]["status"], "unavailable");
        assert_eq!(issued_values[2]["predicted_energy"], 899);
        let finish = ok(&["derive", agent, "life", profile, "5", "--calibration", path]);
        let replay = ok(&["verify", agent, "life", profile, "5", "--calibration", path]);
        assert_eq!(replay["final_digest"], finish["frame_digest"]);
        let s = ok(&[
            "inspect",
            agent,
            "life",
            profile,
            "3",
            "--calibration",
            path,
        ]);
        let frame = &s["frame"];
        assert_eq!(frame["source_input_count"], 1);
        assert_eq!(frame["new_source_credits"], 1);
        assert_eq!(frame["dt_ms"], 0);
        assert_eq!(frame["episodes"].as_array().unwrap().len(), 1);
        assert_eq!(
            frame["pending"]["receipt"]["intent"]["message_id"],
            "action.a"
        );
        let s = ok(&[
            "inspect",
            agent,
            "life",
            profile,
            "4",
            "--calibration",
            path,
        ]);
        let f = &s["frame"];
        assert_eq!(f["dt_ms"], 30000);
        assert_eq!(f["new_source_credits"], 0);
        assert_eq!(f["recommendation"], choice);
        let passes = f["passes"].as_array().unwrap();
        assert_eq!(passes.len(), n);
        let view = ok(&[
            "report-view",
            agent,
            "life",
            profile,
            "4",
            "--calibration",
            path,
        ]);
        let exposed = &view["items"].as_array().unwrap();
        assert_eq!(exposed.len(), 1);
        assert_eq!(exposed[0]["feature_id"], "own_energy");
        assert_eq!(view["selected_memory_evidence_ids"], serde_json::json!([]));
        if profile == "two-pass" {
            let final_slots = passes.last().unwrap()["slots"].as_array().unwrap();
            let hidden = final_slots.iter().find(|v| v["kind"] == "recall").unwrap();
            assert!(
                !hidden["available_to"]
                    .as_array()
                    .unwrap()
                    .contains(&Value::from("self_model"))
            );
            assert_eq!(
                f["blobs"][hidden["content_ref"].as_str().unwrap()]["episode"]["accepted_result_event"],
                "result.a"
            );
        }
        for p in passes {
            assert_eq!(p["sim_ms"], 60000);
            for u in p["uses"].as_array().unwrap() {
                for field in ["input_digest", "output_ref"] {
                    assert!(!f["blobs"][u[field].as_str().unwrap()].is_null());
                }
                for id in u["input_slots"].as_array().unwrap() {
                    let slot = &p["slots"][id.as_u64().unwrap() as usize];
                    assert!(
                        slot["available_to"]
                            .as_array()
                            .unwrap()
                            .contains(&u["consumer"])
                    );
                    assert!(!f["blobs"][slot["content_ref"].as_str().unwrap()].is_null());
                }
            }
        }
        let result = &f["feedback"].as_array().unwrap();
        assert_eq!(result[0]["status"], "no_observation_at_horizon");
        assert!(result[1]["error"].is_null());
        assert_eq!(result[2]["status"], "observed");
        assert_eq!(result[2]["error"], 0);
        let again = ok(&[
            "inspect",
            agent,
            "life",
            profile,
            "2",
            "--calibration",
            path,
        ]);
        assert!(again["frame"]["pending"]["receipt"].is_null());
    }
    assert!(
        !cli(&[
            "derive",
            &names[0],
            "life",
            "one-pass",
            "2",
            "--calibration",
            path
        ])
        .status
        .success()
    );
    let mut bad = cal;
    bad["fit"]["delta"] = 100.into();
    std::fs::write(&cpath, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(
        !cli(&[
            "derive",
            agent,
            "life",
            "one-pass",
            "2",
            "--calibration",
            path
        ])
        .status
        .success()
    );
    assert_eq!(
        original,
        run.inspect(scope, Some(5)).unwrap()["frame_sha256"]
    );
    std::fs::remove_file(cpath).unwrap();
}

#[test]
#[ignore = "requires a copied v1 reference history with its first v2 transition"]
fn verifies_an_existing_v1_history_across_its_first_v2_frame() {
    let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
    let agent = std::env::var("EMO_LEGACY_SOURCE_AGENT").unwrap();
    let branch = std::env::var("EMO_LEGACY_SOURCE_BRANCH").unwrap();
    let first_v2 = std::env::var("EMO_FIRST_V2_REVISION")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!(first_v2 > 1);
    let scope = Scope {
        agent_id: &agent,
        branch_id: &branch,
    };
    let mut run = Run::connect(&url).unwrap();
    let historical = run.inspect(scope, Some(first_v2 as i64 - 1)).unwrap();
    let modern = run.inspect(scope, Some(first_v2 as i64)).unwrap();
    assert_eq!(historical["snapshot"]["format"], "emo.reference-run.v1");
    assert_eq!(modern["snapshot"]["format"], "emo.reference-run.v2");
    assert_eq!(
        modern["snapshot"]["previous_frame_sha256"],
        historical["frame_sha256"]
    );
    let cli = |cmd: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_emo-workspace-core"))
            .env("EMO_DATABASE_URL", &url)
            .args([cmd, &agent, &branch, "one-pass", &first_v2.to_string()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let derived = cli("derive");
    let verify = cli("verify");
    assert_eq!(derived["frame_digest"], verify["final_digest"]);
    assert_eq!(
        derived["frame"]["source"]["frame_sha256"],
        modern["frame_sha256"]
    );
}

#[test]
#[ignore = "requires dedicated PostgreSQL database on a Unix socket"]
fn report_is_bounded_and_resume_validates_before_a_write() {
    use emo_workspace_core::{Frame, Profile, advance, source::load};
    use persistence::{Commit, Store, digest};
    let url = std::env::var("EMO_TEST_DATABASE_URL").unwrap();
    let agent = format!(
        "r2-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let s = Scope {
        agent_id: &agent,
        branch_id: "source",
    };
    let mut source = Run::connect(&url).unwrap();
    source.init(s).unwrap();
    source
        .step(s, "first", Some(reference_run::StopAfter::Effect))
        .unwrap();
    let run = |verb: &str, profile: &str, rev: &str| {
        Command::new(env!("CARGO_BIN_EXE_emo-workspace-core"))
            .env("EMO_DATABASE_URL", &url)
            .args([verb, &agent, "source", profile, rev])
            .output()
            .unwrap()
    };
    let ok = |verb: &str, profile: &str, rev: &str| {
        let out = run(verb, profile, rev);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let healthy = ok("derive", "one-pass", "2");
    let bad = ok("derive", "two-pass", "2");
    let no_view = ok("report-view", "one-pass", "1");
    assert_eq!(no_view["items"], serde_json::json!([]));
    assert!(no_view["source_self_model_id"].is_null());
    let earlier = ok("report-view", "one-pass", "2");
    assert_eq!(
        earlier["items"][0]["estimate"],
        healthy["frame"]["source"]["body"]["energy"]
    );
    assert!(
        earlier["selected_memory_evidence_ids"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // The receipt arrives only after another invocation has published the selection.
    drop(source);
    let mut source = Run::connect(&url).unwrap();
    source.resume(s).unwrap();
    source.step(s, "second", None).unwrap();
    let received = ok("derive", "one-pass", "3");
    let view = ok("report-view", "one-pass", "3");
    let items = view["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_ne!(view["source_workspace_id"], view["source_self_model_id"]);
    assert_eq!(
        view["created_sim_time_ms"],
        received["frame"]["source"]["sim_ms"]
    );
    assert_eq!(
        items[1]["memory_evidence_ids"],
        received["frame"]["source"]["inputs"]
    );
    assert_eq!(
        items[1]["estimate"],
        received["frame"]["episodes"][0]["delta"]
    );
    assert_eq!(
        items[0]["observed_at_sim_time_ms"],
        view["created_sim_time_ms"]
    );
    for key in [
        "full_internal_log_access",
        "observer_annotation_access",
        "subjective_truth_access",
    ] {
        assert_eq!(view[key], false);
    }
    assert!(view.get("frame").is_none() && view.get("blobs").is_none());
    let later = ok("derive", "one-pass", "4");
    assert_eq!(ok("report-view", "one-pass", "2"), earlier);
    let later_view = ok("report-view", "one-pass", "4");
    assert_eq!(later_view["items"].as_array().unwrap().len(), 1);
    assert!(
        later_view["selected_memory_evidence_ids"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(later["frame"]["new_source_credits"], 0);
    let derived = Scope {
        agent_id: &agent,
        branch_id: bad["derived_branch"].as_str().unwrap(),
    };
    let mut store = Store::connect(&url).unwrap();
    let prev: Frame = serde_json::from_value(bad["frame"].clone()).unwrap();
    let mut changed = advance(
        Some(&prev),
        load(&mut source, s, 3).unwrap(),
        Profile::TwoPass,
        None,
    )
    .unwrap();
    assert_eq!(changed.episodes[0].delta, -1);
    changed.episodes[0].delta = 4;
    let writer = store.acquire(derived).unwrap();
    let bytes = serde_json::to_vec(&changed).unwrap();
    store
        .commit(
            writer,
            Commit {
                id: "workspace.3",
                expected_revision: 2,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &[],
                messages: &[],
            },
        )
        .unwrap();
    for verb in ["inspect", "report-view", "verify", "derive"] {
        let out = run(verb, "two-pass", if verb == "derive" { "4" } else { "3" });
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("replay mismatch at revision 3"));
    }
    assert_eq!(store.frame(derived, None).unwrap().unwrap().revision, 3);
    assert_eq!(
        store.acquire(derived).unwrap().epoch,
        writer.epoch + 1,
        "failed checking must not acquire a writer"
    );
}
