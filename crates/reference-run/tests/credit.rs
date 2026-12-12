//! Wire and frozen-contract regressions. The independent PG17 proof exercises
//! learning. Nothing created here is admitted to a resident as an observation.
use reference_run::credit::*;
use serde_json::{Value, json};

fn action() -> Intent {
    Intent {
        agent: "resident".into(),
        branch: "life".into(),
        request: "x.2".into(),
        message_id: "action.x.2".into(),
        revision: 2,
        sim_ms: 100,
        observation: Observation {
            sequence: 0,
            energy: 400,
        },
        selected: "avoid-loss".into(),
    }
}

#[test]
fn exact_identity_precondition_and_wire_bytes_are_required() {
    let issued = action();
    let blob = json!({"intent":issued,"intent_sha256":emo_online_head::hash(&issued).unwrap(),
        "after":{"sequence":1,"energy":399}});
    let r: Receipt = serde_json::from_value(blob).unwrap();
    let wire = serde_json::to_vec(&r).unwrap();
    assert_eq!(check_receipt(&issued, &wire).unwrap(), r);
    assert!(check_receipt(&issued, &[wire.as_slice(), b"\n"].concat()).is_err());
    for key in [
        "agent",
        "branch",
        "request",
        "message_id",
        "selected",
        "revision",
        "sim_ms",
    ] {
        let mut other = serde_json::to_value(&issued).unwrap();
        other[key] = if other[key].is_number() {
            json!(999)
        } else {
            json!("other")
        };
        assert!(
            check_receipt(&serde_json::from_value(other).unwrap(), &wire).is_err(),
            "{key}"
        );
    }
    for path in [
        "/after/sequence",
        "/after/energy",
        "/intent/observation/energy",
        "/intent/observation/sequence",
        "/intent_sha256",
    ] {
        let mut other: Value = serde_json::from_slice(&wire).unwrap();
        *other.pointer_mut(path).unwrap() = if path.ends_with("sha256") {
            json!("0".repeat(64))
        } else {
            json!(321)
        };
        let changed: Receipt = serde_json::from_value(other).unwrap();
        assert!(
            check_receipt(&issued, &serde_json::to_vec(&changed).unwrap()).is_err(),
            "{path}"
        );
    }
}

#[test]
fn self_consistent_but_foreign_or_invalid_action_is_rejected() {
    let mut issued = action();
    for issue in [
        Intent {
            agent: "peer".into(),
            ..issued.clone()
        },
        Intent {
            message_id: "action.borrowed".into(),
            ..issued.clone()
        },
        Intent {
            observation: Observation {
                sequence: 0,
                energy: 1001,
            },
            ..issued.clone()
        },
    ] {
        let wire = serde_json::to_vec(&Receipt::expected(&issue).unwrap()).unwrap();
        assert!(check_receipt(&issued, &wire).is_err());
        if issue.agent == issued.agent {
            assert!(check_receipt(&issue, &wire).is_err());
        }
    }
    issued.observation.energy = 0;
    assert!(check_receipt(&issued, b"{}").is_err());
}

#[test]
fn profile_identity_and_clocks_are_fixed_before_dispatch() {
    let p = Profile::experiment(false, false);
    let mapped = Profile::experiment(true, false);
    assert_eq!(p.schedule, mapped.schedule);
    assert_ne!(p.names, mapped.names);
    assert_ne!(p.destinations(false), mapped.destinations(false));
    for mut profile in [p, mapped, Profile::experiment(false, true)] {
        profile.validate().unwrap();
        let bytes = serde_json::to_vec(&profile).unwrap();
        assert_eq!(profile, serde_json::from_slice(&bytes).unwrap());
        let initial = profile.clone();
        profile.schedule[1].0 = profile.schedule[0].0;
        assert!(profile.validate().is_err());
        profile = initial.clone();
        profile.setup.replay = profile.setup.fresh.clone();
        assert!(profile.validate().is_err());
        profile = initial;
        profile.contexts[0] = profile.contexts[1].clone();
        assert!(profile.validate().is_err());
    }
}

#[test]
fn agency_requires_credit_and_an_earlier_alias_for_that_choice() {
    use Step::*;
    let mut profile = Profile::experiment(false, false);
    let pick = Select { exposed: false };
    let body = Receive(Reading::Regular);
    for operations in [
        vec![pick, Activity],
        vec![pick, body, Activity],
        vec![pick, pick],
        vec![pick, Unknown, Unknown],
        vec![pick, body, Alias, Activity, Activity],
        vec![pick, body, Alias, pick, body, Activity],
        vec![pick, Receive(Reading::NoConfidence), Alias],
        vec![pick, Receive(Reading::NoCause), Alias],
        vec![pick, Receive(Reading::Missing), Alias],
    ] {
        profile.schedule = operations
            .into_iter()
            .enumerate()
            .map(|(i, step)| (1 + i as u64, step))
            .collect();
        assert!(profile.validate().is_err(), "{:?}", profile.schedule);
    }
}

#[test]
fn prescribed_independent_clock_boundaries_are_present() {
    let p = Profile::experiment(false, false);
    let mut n = 0;
    let mut boundaries = vec![];
    for (time, step) in p.schedule {
        if matches!(step, Step::Receive(Reading::Low | Reading::Regular)) {
            n += 1;
        }
        if matches!(
            time,
            59_999 | 60_000 | 599_000 | 600_000 | 1_200_000 | 1_201_000 | 1_232_000 | 1_233_000
        ) {
            boundaries.push((time, n));
            if time == 600_000 {
                assert!(matches!(step, Step::Select { .. }));
            }
        }
    }
    assert_eq!(
        boundaries,
        [
            (59_999, 19),
            (60_000, 19),
            (599_000, 20),
            (600_000, 20),
            (1_200_000, 39),
            (1_201_000, 40),
            (1_232_000, 71),
            (1_233_000, 72)
        ]
    );
}
