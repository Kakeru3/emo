//! Pure trial-index and plan regressions. No test input enrolls an agent.
#[path = "../examples/c18_evidence/plan.rs"]
mod plan;
#[path = "../examples/c18_evidence/resolve.rs"]
mod resolve;

use reference_run::credit::*;
use resolve::{Episode, Link, applied, compatible, resolved, sha, source_matches};
use value_formation::{
    ledger::{AxisDecision, Method},
    meaning::{Context, Grounding, TargetContext},
};

fn source() -> (Episode, Receipt, Vec<u8>) {
    let intent = Intent {
        agent: "sample".into(),
        branch: "test".into(),
        request: "r1".into(),
        message_id: "action.r1".into(),
        revision: 2,
        sim_ms: 100,
        selected: "recover".into(),
        observation: Observation {
            sequence: 0,
            energy: 799,
        },
    };
    let receipt = Receipt {
        intent: intent.clone(),
        intent_sha256: sha(&serde_json::to_vec(&intent).unwrap()),
        after: Observation {
            sequence: 1,
            energy: 800,
        },
    };
    let sample = Sample {
        id: "result.r1".into(),
        time: 200,
        step: Step::Receive(Reading::Regular),
        evidence: Evidence::World(receipt.clone()),
    };
    let bytes = serde_json::to_vec(&sample).unwrap();
    let key = "nutrition-deficit-energy-per-thousand";
    let row = Episode {
        intent,
        choice_frame: sha(b"choice"),
        issue_sha256: sha(b"issue"),
        destination: TargetContext {
            target: "a".into(),
            context: Context {
                id: "ctx".into(),
                version: "1".into(),
            },
        },
        method: Method {
            id: key.into(),
            version: "1".into(),
            normalization_version: "1".into(),
        },
        receipt_sha256: sha(&serde_json::to_vec(&receipt).unwrap()),
        events: vec![Link {
            id: sample.id.clone(),
            revision: 3,
            at: 200,
            sha256: sha(&bytes),
        }],
        grounding: Grounding {
            canonical: "outcome.r1".into(),
            record_id: sample.id.clone(),
            axis: 0,
            source_events: [sample.id.clone()].into(),
            measurement_ref: sample.id,
            contract_ref: key.into(),
            episode_refs: ["episode.r1".into()].into(),
            received_sim_ms: 200,
            value: 0.6 / 800. / 800.,
            confidence: 1.,
        },
    };
    (row, receipt, bytes)
}

#[test]
fn digest_and_world_receipt_are_both_required() {
    let (row, receipt, mut bytes) = source();
    let mut link = row.events[0].clone();
    let step = Step::Receive(Reading::Regular);
    assert!(source_matches(&receipt, &link, &bytes, step));
    bytes.push(b' ');
    assert!(!source_matches(&receipt, &link, &bytes, step));
    let mut foreign = receipt.clone();
    foreign.intent.agent = "other".into();
    let wrong = Sample {
        id: link.id.clone(),
        time: 200,
        step,
        evidence: Evidence::World(foreign),
    };
    let changed = serde_json::to_vec(&wrong).unwrap();
    link.sha256 = sha(&changed);
    assert!(!source_matches(&receipt, &link, &changed, step));
}

#[test]
fn missing_unrelated_and_swapped_groundings_fail_resolution() {
    let (row, _, _) = source();
    assert!(resolved(&row, Some(&row)));
    assert!(!resolved(&row, None));
    for mutation in [
        (|e: &mut Episode| e.intent.agent = "other".into()) as fn(&mut Episode),
        |e| e.intent.branch = "other".into(),
        |e| e.choice_frame = sha(b"later"),
        |e| e.issue_sha256 = sha(b"before"),
        |e| e.destination.target = "b".into(),
        |e| e.destination.context.version = "2".into(),
        |e| e.method.normalization_version = "2".into(),
        |e| e.receipt_sha256 = sha(b"other effect"),
        |e| e.events.clear(),
        |e| e.events[0].revision += 1,
        |e| e.grounding.axis = 6,
        |e| e.grounding.canonical = "outcome.r2".into(),
        |e| e.grounding.episode_refs = ["episode.r2".into()].into(),
        |e| e.grounding.measurement_ref = "result.r2".into(),
        |e| e.grounding.received_sim_ms += 1,
        |e| e.grounding.source_events = ["result.r2".into()].into(),
    ] {
        let mut invalid = row.clone();
        mutation(&mut invalid);
        assert!(!resolved(&row, Some(&invalid)), "{invalid:?}");
    }
}
#[test]
fn agency_cannot_backdate_acceptance_into_body_evidence() {
    let (mut row, _, _) = source();
    let mut future = row.events[0].clone();
    future.id = "accept.r1".into();
    future.revision += 1;
    future.at += 10;
    row.grounding.source_events.insert(future.id.clone());
    row.events.push(future);
    assert!(!resolved(&row, Some(&row)));
}
#[test]
fn a_requested_zero_confidence_axis_cannot_be_eligible_in_05() {
    assert!(compatible(false, 0.));
    assert!(compatible(true, 0.25));
    assert!(compatible(true, 1.));
    for x in [0., -0.1, 1.1, f64::NAN] {
        assert!(!compatible(true, x));
    }
    assert!(!applied(&AxisDecision::ZeroConfidence, true));
}
#[test]
fn a_duplicate_cannot_be_reported_as_applied() {
    assert!(applied(&AxisDecision::Applied, true));
    assert!(applied(&AxisDecision::AlreadyCredited, false));
    assert!(!applied(&AxisDecision::AlreadyCredited, true));
}
#[test]
fn independent_permutations_and_fixed_same_action_controls() {
    use Step::*;
    let cases = plan::plans();
    for plan in cases.values() {
        plan.validate().unwrap();
    }
    let base = &cases["noted"];
    assert_eq!(base, &cases["control"]);
    let mut names = cases["names"].clone();
    names.names.swap(0, 1);
    assert_eq!(&names, base);
    let mut places = cases["places"].clone();
    assert_ne!(places.places, base.places);
    places.places = base.places.clone();
    assert_eq!(&places, base);
    for (label, prior, time) in [
        ("noted", true, 60_000),
        ("early", true, 59_999),
        ("gapless", false, 60_000),
    ] {
        let steps = &cases[label].schedule;
        let at = steps
            .iter()
            .position(|x| *x == (time, Receive(Reading::NoCause)))
            .unwrap();
        assert_eq!(
            steps[at - 1 - usize::from(prior)],
            (1200, Select { exposed: false })
        );
        assert_eq!(steps[at - 1] == (1300, Unknown), prior);
        assert!(matches!(steps[at + 1].1, Select { .. }));
    }
    assert_ne!(base.setup.fresh, cases["peer"].setup.fresh);
}
