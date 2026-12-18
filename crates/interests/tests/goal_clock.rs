use emo_interests::{
    Activity, Config, Episode, OptionForecast, Origin, PromiseRead, Status, goal_clock::*,
};

#[path = "goal_clock/execution.rs"]
mod execution;
#[path = "goal_clock/interests.rs"]
mod interests;
#[path = "goal_clock/recovery.rs"]
mod recovery;
#[path = "goal_clock/selection.rs"]
mod selection;

const LIMIT: u64 = (1 << 53) - 1;

fn setup() -> Setup {
    Setup {
        series: Series {
            agent: "a".into(),
            branch: "b".into(),
            run: "r".into(),
            writer_epoch: 9,
            body: "body".into(),
            embodiment_epoch: 3,
            world: "world".into(),
            world_epoch: 4,
            world_boot: "boot".into(),
        },
        config: Config {
            lifetime_ms: 10_000,
            max_trials_per_interest: 1,
        },
        profile: "local".into(),
    }
}

fn clock() -> Clock {
    Clock::new(setup()).unwrap()
}

fn activity(name: &str) -> Activity {
    Activity {
        topic: name.into(),
        skill: "study".into(),
    }
}

fn condition(name: &str) -> Condition {
    Condition {
        plan: Plan {
            id: name.into(),
            activity: activity(name),
            success_predicate: "done".into(),
            measurement_method: "check".into(),
            valid_through_ai_ms: LIMIT,
        },
        version: 1,
        evidence: format!("facts.{name}"),
        feasible: true,
        permitted: true,
        emergency_allowed: true,
    }
}

fn cycle(clock: &Clock, names: &[&str]) -> Cycle {
    let expected = clock.position().head;
    let step = expected.point.core_step + 1;
    Cycle {
        expected,
        current: Current {
            series: setup().series,
            at: Point {
                revision: step + 1,
                core_step: step,
                ai_ms: step * 100,
                world_ms: step * 10,
            },
            conditions: names.iter().map(|name| condition(name)).collect(),
        },
        records: vec![],
        cue: "signal".into(),
        ordinary: vec![],
        forecasts: vec![],
        previous_weights: [0.125; 8],
        context_pressure: [0.; 8],
        promise: None,
    }
}

fn forecast(c: &mut Cycle, name: &str, score: f64) {
    let condition = c
        .current
        .conditions
        .iter()
        .find(|x| x.plan.id == name)
        .unwrap();
    c.forecasts.push(Forecast {
        id: format!("q.{name}.{}", c.current.at.core_step),
        series: c.current.series.clone(),
        base_revision: c.expected.point.revision,
        goal_epoch: c.expected.goal_epoch,
        at: c.current.at,
        profile: "local".into(),
        plan_id: name.into(),
        dependency_version: condition.version,
        dependency_evidence: condition.evidence.clone(),
        valid_through_ai_ms: c.current.at.ai_ms,
        prediction: OptionForecast {
            activity: condition.plan.activity.clone(),
            q: [score; 8],
            uncertainty: 0.,
            interruption_cost: 0.,
            feasible: condition.feasible,
            permitted: condition.permitted,
            emergency_allowed: condition.emergency_allowed,
            success_predicate: "done".into(),
            measurement_method: "check".into(),
        },
    });
}

fn offer(c: &mut Cycle, name: &str, score: f64) {
    forecast(c, name, score);
    c.ordinary
        .push(c.forecasts.last().unwrap().prediction.activity.clone());
}

fn push(c: &mut Cycle, id: &str, change: Change) {
    c.records.push(Record {
        id: id.into(),
        series: c.current.series.clone(),
        occurred: c.current.at,
        source: "lab".into(),
        evidence: format!("proof.{id}"),
        change,
    });
}

fn interrupt(c: &mut Cycle) {
    push(
        c,
        &format!("damage.{}", c.current.at.core_step),
        Change::Observation(Observation::Damage),
    );
}

fn key(clock: &Clock) -> Box<SlotKey> {
    Box::new(clock.position().slot.as_ref().unwrap().key.clone())
}

fn action(id: &str) -> Action {
    Action {
        action_id: format!("a.{id}"),
        step_id: format!("s.{id}"),
    }
}

fn report(c: &mut Cycle, key: Box<SlotKey>, id: &str, report: Execution) {
    push(c, id, Change::Execution { key, report });
}

fn end(id: &str) -> Execution {
    Execution::End {
        action: action(id),
        delay: None,
    }
}

fn job() -> Clock {
    let mut clock = clock();
    let mut c = cycle(&clock, &["job"]);
    offer(&mut c, "job", 0.);
    clock.apply(c).unwrap();
    clock
}

fn reason(frame: &Frame) -> &Decision {
    frame.review.as_ref().unwrap()
}

fn reject(clock: &mut Clock, c: Cycle) {
    let before = clock.save().unwrap();
    let err = clock.apply(c).unwrap_err();
    assert!(!err.trim().is_empty());
    assert_eq!(clock.save().unwrap(), before);
}

#[test]
fn reference_defaults_and_quiet_grid_include_waiting_and_technical_stop() {
    let cfg: serde_json::Value =
        serde_json::from_str(include_str!("../../../docs/06_reference_config.json")).unwrap();
    assert_eq!(cfg["scheduler"]["core_dt_ms"], STEP_MS);
    assert_eq!(cfg["scheduler"]["goal_review_ms"], PERIOD_MS);
    assert_eq!(cfg["scheduler"]["important_event_interrupt"], true);
    assert_eq!(cfg["appraisal"]["event_batch_capacity"], RECORD_LIMIT);
    assert_eq!(cfg["planning"]["candidate_count_max"], CANDIDATE_LIMIT);
    assert_eq!(cfg["values"]["action_switch_margin"], 0.05);
    let mut c = clock();
    let initial = Position {
        head: Head {
            point: Point {
                revision: 1,
                core_step: 0,
                ai_ms: 0,
                world_ms: 0,
            },
            goal_epoch: 0,
        },
        selected: None,
        slot: None,
        last_review_ai_ms: None,
        next_periodic_ai_ms: 1000,
    };
    assert_eq!(c.position(), &initial);
    let saved = c.save().unwrap();
    assert_eq!(c.next_point(0).unwrap().ai_ms, 100);
    assert!(c.history().is_empty());
    assert_eq!(
        Clock::restore(&setup(), initial.head, &saved)
            .unwrap()
            .save()
            .unwrap(),
        saved
    );
    let mut last = None;
    for t in 1..=31 {
        let mut input = cycle(&c, &["job"]);
        input.current.at.world_ms = 0;
        if t >= 2 {
            offer(&mut input, "job", 0.);
        }
        let frame = c.apply(input).unwrap();
        let due = matches!(t, 1 | 10 | 20 | 30);
        assert_eq!(frame.review.is_some(), due);
        if due {
            last = Some(100 * t);
            let d = reason(frame);
            assert_eq!(
                d.reasons,
                [if t == 1 {
                    Reason::Initial
                } else {
                    Reason::Periodic
                }]
            );
            assert_eq!(
                d.outcome,
                match t {
                    1 => Outcome::Waiting,
                    10 => Outcome::Adopted,
                    _ => Outcome::Retained,
                }
            );
            assert!(d.budget_record.is_none());
            if t <= 10 {
                assert!(d.incumbent.is_none());
            }
        }
        assert_eq!(frame.after.head.point.core_step, t);
        assert_eq!(frame.after.head.point.revision, t + 1);
        assert_eq!(frame.after.head.point.ai_ms, t * 100);
        assert_eq!(frame.after.head.point.world_ms, 0);
        assert_eq!(frame.after.last_review_ai_ms, last);
        assert_eq!(frame.after.next_periodic_ai_ms, (t / 10 + 1) * 1000);
        assert_eq!(frame.after.head.goal_epoch, u64::from(t >= 10));
        assert_eq!(frame.after.selected.is_some(), t >= 10);
    }
    println!("31 quiet steps, reviews 1/10/20/30, world held at zero");
}

#[test]
fn simultaneous_early_and_late_interrupts_keep_the_grid_and_original_order() {
    let mut clock = clock();
    for _ in 1..=8 {
        clock.apply(cycle(&clock, &[])).unwrap();
    }
    let past = clock.position().head.point;
    let mut c = cycle(&clock, &[]);
    interrupt(&mut c);
    c.records[0].occurred = past;
    let duplicate = c.records[0].clone();
    let ninth = clock.apply(c).unwrap();
    assert!(ninth.receipts[0].late);
    assert_eq!(ninth.receipts[0].first_applied.ai_ms, 900);
    assert_eq!(reason(ninth).reasons.len(), 1);
    let mut c = cycle(&clock, &[]);
    push(
        &mut c,
        "items",
        Change::Observation(Observation::InventoryChange),
    );
    push(
        &mut c,
        "voice",
        Change::Observation(Observation::HeardSpeech),
    );
    c.records.push(duplicate.clone());
    let tenth = clock.apply(c).unwrap();
    assert_eq!(
        reason(tenth).reasons,
        [
            Reason::Periodic,
            Reason::Observation {
                record: "items".into(),
                kind: Observation::InventoryChange
            },
            Reason::Observation {
                record: "voice".into(),
                kind: Observation::HeardSpeech
            },
        ]
    );
    assert_eq!(tenth.receipts[2].first_applied.ai_ms, 900);
    let mut c = cycle(&clock, &[]);
    interrupt(&mut c);
    assert_eq!(reason(clock.apply(c).unwrap()).reasons.len(), 1);
    let mut c = cycle(&clock, &[]);
    c.records = vec![duplicate; 32];
    let frame = clock.apply(c).unwrap();
    assert!(frame.review.is_none());
    assert!(frame.receipts.iter().all(|r| r.duplicate));
    assert_eq!(frame.after.last_review_ai_ms, Some(1100));
    assert_eq!(frame.after.next_periodic_ai_ms, 2000);
    assert!(clock.history()[7].review.is_none());
}

#[test]
fn rejected_batches_include_tail_corruption_and_do_not_poison_the_retry() {
    for n in 0..6 {
        let mut s = setup();
        match n {
            0 => s.series.agent = "-bad".into(),
            1 => s.profile = "x".repeat(129),
            2 => s.series.writer_epoch = LIMIT + 1,
            3 => s.config.lifetime_ms = 0,
            4 => s.config.lifetime_ms = LIMIT + 1,
            _ => s.series.world_boot = "a/x".into(),
        }
        assert!(Clock::new(s).is_err());
    }
    let mut clock = clock();
    let mut c = cycle(&clock, &[]);
    interrupt(&mut c);
    c.records = vec![c.records[0].clone(); 32];
    for case in 0..14 {
        let mut bad = c.clone();
        match case {
            0 => bad.expected.point.revision = 2,
            1 => bad.expected.goal_epoch = 1,
            2 => bad.current.series.world_epoch += 1,
            3 => bad.current.at.ai_ms += 1,
            4 => bad.current.at.world_ms = LIMIT + 1,
            5 => bad.records.push(bad.records[0].clone()),
            6 => bad.records[31].source = "other".into(),
            7 => bad.records[0].series.agent = "other".into(),
            8 => bad.records[0].occurred.world_ms += 1,
            9 => bad.records[0].occurred.core_step += 1,
            10 => bad.records[0].evidence.clear(),
            11 => bad.records[31].id = "alias".into(),
            12 => bad.records[0].id = "bad id".into(),
            _ => bad.current.at.core_step = LIMIT + 1,
        }
        reject(&mut clock, bad);
    }
    let first = clock.apply(c.clone()).unwrap();
    assert_eq!(first.receipts.iter().filter(|r| !r.duplicate).count(), 1);
    assert_eq!(reason(first).reasons.len(), 2);
    let mut next = cycle(&clock, &[]);
    next.records.push(c.records[0].clone());
    next.records[0].change = Change::Observation(Observation::HeardSpeech);
    reject(&mut clock, next);
    let mut next = cycle(&clock, &[]);
    next.current.at.world_ms = 9;
    reject(&mut clock, next.clone());
    next.current.at.world_ms = LIMIT;
    clock.apply(next).unwrap();
    assert_eq!(clock.position().head.point.world_ms, LIMIT);
}
