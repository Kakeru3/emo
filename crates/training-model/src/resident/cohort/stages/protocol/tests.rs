use super::*;
use emo_training_data::{
    Action::{Ask, Cooperate, Eat, Explore, Rest, Work as Labor},
    Scene,
};
use serde_json::json;

const RUN: &str = "e47b08ff0ab117c2d87b3a826effcb05";

#[test]
fn implementation_and_effective_profile_are_pinned_without_world_access() {
    let before = usage();
    let source = sources::collect().unwrap();
    let legacy = include_str!("../../evidence.rs")
        .split_once("    embedded!(")
        .unwrap()
        .1
        .split_once("    );")
        .unwrap()
        .0;
    let keys: Vec<_> = legacy
        .lines()
        .filter_map(|s| s.trim().strip_prefix('"')?.strip_suffix("\","))
        .collect();
    assert_eq!(keys.len(), 38);
    for key in keys {
        assert!(source.contains_key(key), "{key}");
    }
    let new: Vec<_> = source
        .keys()
        .filter(|k| k.contains("cohort-stages") || k.contains("cohort/stages"))
        .collect();
    assert_eq!(new.len() + 38, source.len());
    let p = fixture()
        .plan(Identity::new(Mode::Check, Series::A, RUN).unwrap())
        .unwrap();
    assert_eq!(p.effective["profile"], FORMAT);
    assert_eq!(p.effective["purpose"], SOFTWARE);
    assert_eq!(p.effective["data"]["roster"], ROSTER);
    assert_eq!(p.effective["data"]["input_schema_digest"], INPUT);
    assert_eq!(p.effective["data"]["weight_seed"], 481028);
    assert_eq!(p.effective["data"]["data_seed"], 481027);
    assert_eq!(p.effective["model"]["period_ticks"], json!(crate::RATES));
    assert_eq!(
        p.effective["loss"]["horizons_ticks"],
        json!(emo_training_data::HORIZONS)
    );
    assert_eq!(p.effective["eligibility"]["check"]["A"], json!(p.targets));
    assert_eq!(
        p.layout,
        "sha256:ee6348d265e8c57a457a68f2521ad0a1fe5db0443b0a4a5d68e38e5b72a05740"
    );
    assert_eq!(
        p.data_profile,
        "sha256:8a22bf65a184af0f24cb1b8fac409aaaab0ee7310666536530c6cbd9abbfabf3"
    );
    assert_eq!(decode::<Plan>(&encode(&p).unwrap()).unwrap(), p);
    assert_eq!(usage(), before);
}

#[test]
fn every_allocation_is_rederived_and_only_one_is_eligible() {
    let before = usage();
    let r = roster().unwrap();
    let mut counts = [0; 3];
    let pairs = [
        [Labor, Cooperate],
        [Ask, Explore],
        [Rest, Eat],
        [Explore, Labor],
        [Eat, Ask],
        [Rest, Labor],
        [Ask, Cooperate],
        [Eat, Explore],
    ];
    assert_eq!(r.entries().len(), 1040);
    for (i, e) in r.entries().iter().enumerate() {
        let short = i < 1000;
        let (history, family) = if short {
            (i, i / 25)
        } else {
            (i - 1000, i - 1000)
        };
        let split = match family {
            0..32 => 0,
            32..36 => 1,
            _ => 2,
        };
        counts[split] += 1;
        assert_eq!(e.family, family as u32);
        assert_eq!(
            e.split,
            [Split::Train, Split::Validation, Split::Test][split]
        );
        assert_eq!(e.history, history as u32);
        assert_eq!(e.kind, if short { Kind::Short } else { Kind::Long });
        assert_eq!(e.ticks, if short { 1200 } else { 216000 });
        assert_eq!(
            e.id,
            format!("{}-{history}", if short { "short" } else { "long" })
        );
        assert_eq!(e.seed, 481027);
        assert_eq!(e.generation, "emo.c040.cohort.train.v1");
        let scene_index = if short {
            (history % 25) * 4 + family % 4
        } else {
            0
        };
        let scene = [
            Scene::Work,
            Scene::Shared,
            Scene::Uncertain,
            Scene::Explore,
            Scene::Recovery,
        ][[35, 60, 80, 90]
            .iter()
            .filter(|&&limit| limit <= scene_index)
            .count()];
        assert_eq!(e.scene, scene);
        if split == 0 {
            let rule = e.rule.unwrap();
            assert_eq!(rule.pair, pairs[family / 4]);
            assert_eq!(rule.condition, (family % 4) as u8);
        } else {
            assert_eq!(e.rule, None);
        }
        if i == 1000 {
            assigned(&r, e).unwrap();
        } else {
            assert_eq!(
                assigned(&r, e).unwrap_err(),
                "expected designated Train Long 0"
            );
        }
    }
    assert_eq!(counts, [832, 104, 104]);
    for (kind, n) in [
        (Kind::Long, 40),
        (Kind::Short, 1000),
        (Kind::Long, u32::MAX),
    ] {
        assert_eq!(r.entry(kind, n).unwrap_err(), "history out of range");
    }
    assert_eq!(usage(), before);
}

#[test]
fn reencoded_wrong_authority_implementation_or_data_has_no_simulator_access() {
    let c = fixture();
    let before = usage();
    let original = c
        .plan(Identity::new(Mode::Check, Series::A, RUN).unwrap())
        .unwrap();
    let mutation = |path: &str, v: Value| {
        let mut copy = json!(original);
        *copy.pointer_mut(path).unwrap() = v;
        let bytes = encode(&copy).unwrap();
        assert_ne!(sha(&bytes), hash(&original).unwrap());
        decode::<Plan>(&bytes).unwrap()
    };
    for (field, v) in [
        ("generation", json!("legacy")),
        ("seed", json!(481028)),
        ("ticks", json!(216001)),
        ("family", json!(1)),
        ("history", json!(5)),
        ("rule", Value::Null),
    ] {
        assert_eq!(
            c.validate(&mutation(&format!("/data/{field}"), v))
                .unwrap_err(),
            "expected designated Train Long 0"
        );
    }
    for (path, v) in [
        ("/format", json!("emo.c040.cohort.train.v1")),
        ("/purpose", json!("research")),
        ("/weight_seed", json!(481027)),
        ("/profile_sha", json!(sha(b"other"))),
        ("/effective/controls/live", json!(true)),
        ("/effective/input/pass", json!(2)),
        ("/environment/test", json!(false)),
        ("/roster", json!(sha(b"other"))),
        ("/executable", json!(sha(b"legacy"))),
        ("/sources", json!({"different.rs":"other"})),
        ("/id/mode", json!("full")),
        ("/id/series", json!("B")),
        ("/targets", json!(["fast", "slow"])),
    ] {
        assert_eq!(
            c.validate(&mutation(path, v)).unwrap_err(),
            "plan or executable mismatch"
        );
    }
    assert_eq!(usage(), before);
}

#[test]
fn order_and_candidate_replay_are_exhaustive_and_stop_before_world_access() {
    let before = usage();
    assert_eq!(
        Identity::new(Mode::Full, Series::B, RUN).unwrap_err(),
        "run or series"
    );
    for (mode, series, len) in [
        (Mode::Check, Series::A, 3),
        (Mode::Check, Series::B, 2),
        (Mode::Full, Series::A, 4),
    ] {
        let id = Identity::new(mode, series, RUN).unwrap();
        for n in 0..=5 {
            for done in 0..=4 {
                let valid = n <= len
                    && !(series == Series::B && n == 1)
                    && (done == 0 || (n == 4 && done < 4));
                assert_eq!(id.authorize(n, done, Operation::Inspect).is_ok(), valid);
                for step in STEPS {
                    let train = valid
                        && done == 0
                        && n < len
                        && (if series == Series::B {
                            step == Step::Fast
                        } else {
                            STEPS.get(n) == Some(&step)
                        });
                    assert_eq!(
                        id.authorize(n, done, Operation::Advance(step)).is_ok(),
                        train
                    );
                    let replay = valid
                        && n == 4
                        && done < 3
                        && [Step::Fast, Step::Mid, Step::Slow][done] == step;
                    assert_eq!(
                        id.authorize(n, done, Operation::Replay(step)).is_ok(),
                        replay
                    );
                }
            }
        }
        assert!(
            id.observation(Operation::Inspect, Some(Step::Fast1))
                .is_none()
        );
        if series == Series::B {
            assert!(
                id.observation(Operation::Inspect, Some(Step::Fast))
                    .is_none()
            );
        }
    }
    assert_eq!(usage(), before);
}

#[test]
fn use_plan_separates_reconstruction_lookahead_independent_and_frozen_observation() {
    let zero = Usage::default();
    for (step, paired, oracle) in [
        (Step::Fast1, 43760, 36200),
        (Step::Fast, 1400, 36400),
        (Step::Mid, 84360, 42000),
        (Step::Slow, 1512000, 216000),
    ] {
        let estimate = super::Work::Train(step).add(zero);
        assert_eq!(estimate.steps, paired + oracle);
        assert_eq!(estimate.labeled, step.end() - step.first() + 1);
        assert_eq!(estimate.observed, estimate.labeled + oracle);
        assert_eq!(estimate.initialized, if step == Step::Fast { 1 } else { 8 });
        assert_eq!(estimate.lookahead, if step == Step::Fast { 0 } else { 5 });
        let restore = super::Work::Restore(step).add(zero);
        assert_eq!(restore, super::Work::ReadBack(step).add(zero));
        assert_eq!(restore.initialized, 7);
        assert_eq!(restore.lookahead, 5);
        assert_eq!(
            restore.steps,
            if step == Step::Fast { 45160 } else { paired }
        );
        assert_eq!(restore.labeled, step.end());
        assert_eq!(restore.observed, step.end());
        assert_eq!(restore.projected + restore.gradient_steps, 0);
    }
    let observed = super::Work::Observe(Step::Fast, 6000).add(zero);
    let accounts = Accounts::from_delta(super::Work::Observe(Step::Fast, 6000), zero, observed);
    assert_eq!(
        (accounts.frozen_prefix, accounts.frozen_after_prefix),
        (1201, 4799)
    );
    assert_eq!(accounts.oracle_reads + accounts.paired_transitions, 0);
    assert_eq!(
        observed,
        Usage {
            initialized: 1,
            observed: 6000,
            projected: 6000,
            steps: 6000,
            ..zero
        }
    );
    let id = Identity::new(Mode::Full, Series::A, RUN).unwrap();
    let replay = schedule(&id, 4, Operation::Replay(Step::Mid));
    assert_eq!(replay.len(), 5);
    assert_eq!(replay[4], super::Work::Observe(Step::Mid, 216000));
}
