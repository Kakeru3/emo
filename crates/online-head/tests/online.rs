use emo_online_head::*;
fn setup() -> Setup {
    let scope = |a: &str| Scope {
        agent: a.into(),
        branch: "life".into(),
    };
    Setup {
        fresh: scope("fresh"),
        replay: scope("past"),
        heldout: scope("unseen"),
    }
}
fn seq(s: &State, r: Role, i: u64, a: Action) -> (Event, Event) {
    let scope = s.setup.scope(r).clone();
    let key = hash(&(r, i)).unwrap();
    let id = format!("r{i}");
    let selected = Selection {
        scope: scope.clone(),
        revision: 2 * i,
        sim_ms: i,
        frame: key.clone(),
        message: format!("msg{i}"),
        request: id.clone(),
        action: a,
        before: 895,
        sequence: i - 1,
    };
    let result = Observed {
        scope,
        revision: 2 * i + 1,
        sim_ms: i,
        frame: hash(&("result", r, i)).unwrap(),
        parent: key.clone(),
        message: format!("msg{i}"),
        request: id.clone(),
        input_id: format!("result.{id}"),
        input_sha256: hash(&("observed", r, i)).unwrap(),
        sequence: i,
        after: if a == Action::Recover { 896 } else { 894 },
    };
    (
        Event::Issue { role: r, selected },
        Event::Observe { role: r, result },
    )
}
fn step(s: &mut State, t: u64, e: Event) {
    *s = s.transition(t, &e).unwrap().unwrap();
}
fn pair(s: &mut State, r: Role, i: u64, a: Action) {
    let (se, ob) = seq(s, r, i, a);
    let t = if r == Role::Fresh { i } else { s.now_ms };
    step(s, t, se);
    step(s, t, ob);
}

#[test]
fn readiness_predicts_train_at_the_recorded_time_and_revision() {
    use TrainingBlocker::*;
    let check = |state: &State, due: bool, blocker: Option<TrainingBlocker>| {
        assert_eq!(state.count_or_time_due(), due);
        assert_eq!(state.training_blocker(), blocker);
        assert_eq!(state.ready(), blocker.is_none());
        assert_eq!(
            state.transition(state.now_ms, &Event::Train).is_ok(),
            state.ready()
        );
    };
    let mut count = State::new(setup(), 0).unwrap();
    check(&count, false, Some(NoFreshResults));
    for i in 1..=31 {
        pair(&mut count, Role::Fresh, i, Action::Recover);
    }
    check(&count, false, Some(CountOrTimeGate));
    pair(&mut count, Role::Fresh, 32, Action::Recover);
    check(&count, true, Some(NoReplayResults));
    pair(&mut count, Role::Replay, 1, Action::Recover);
    check(&count, true, None);
    step(&mut count, 32, Event::Train);
    pair(&mut count, Role::Fresh, 33, Action::Recover);
    step(&mut count, 60_032, Event::Tick);
    check(&count, true, Some(PendingCandidate));

    let mut timed = State::new(setup(), 0).unwrap();
    let mut empty = timed.clone();
    step(&mut empty, 60_000, Event::Tick);
    check(&empty, true, Some(NoFreshResults));
    pair(&mut timed, Role::Fresh, 1, Action::Recover);
    step(&mut timed, 59_999, Event::Tick);
    check(&timed, false, Some(CountOrTimeGate));
    step(&mut timed, 60_000, Event::Tick);
    check(&timed, true, Some(NoReplayResults));
    pair(&mut timed, Role::Replay, 1, Action::Recover);
    check(&timed, true, None);
}
#[test]
fn gate_mixing_frozen_weights_delayed_binding_and_commit_boundary() {
    let mut s = State::new(setup(), 0).unwrap();
    assert!(!s.transition(60_000, &Event::Tick).unwrap().unwrap().ready());
    for r in [Role::Heldout, Role::Replay] {
        pair(&mut s, r, 1, Action::Recover);
        pair(&mut s, r, 2, Action::AvoidLoss);
    }
    let old = s.active.clone();
    let baseline = s.versions[&old].clone();
    let frozen = hash(&s.features).unwrap();
    for i in 1..=31 {
        pair(&mut s, Role::Fresh, i, Action::AvoidLoss);
    }
    assert!(!s.ready());
    pair(&mut s, Role::Fresh, 32, Action::Recover);
    assert!(s.ready());
    step(&mut s, 32, Event::Train);
    assert_eq!(s.active, old);
    let c = s.candidate.clone().unwrap();
    let candidate = s.candidates[&c].clone();
    assert_eq!(
        (
            candidate.fresh.len(),
            candidate.replay.len(),
            candidate.heldout.len()
        ),
        (32, 32, 2)
    );
    assert!(
        candidate
            .fresh
            .iter()
            .all(|k| !candidate.replay.contains(k) && !candidate.heldout.contains(k))
    );
    assert!(
        candidate
            .replay
            .iter()
            .all(|k| !candidate.heldout.contains(k))
    );
    assert_eq!(candidate.evaluation.per_action_count, [1, 1]);
    assert!(candidate.evaluation.acceptable);
    let (se, ob) = seq(&s, Role::Fresh, 33, Action::Recover);
    step(&mut s, 33, se);
    let key = match &ob {
        Event::Observe { result, .. } => result.parent.clone(),
        _ => unreachable!(),
    };
    assert_eq!(s.forecasts[&key].read_model, old);
    step(
        &mut s,
        33,
        Event::Gap {
            selection: key.clone(),
            mask: Mask::Censored,
        },
    );
    assert_eq!(s.fresh.len(), 0);
    assert!(
        s.transition(
            33,
            &Event::Decide {
                candidate: c.clone(),
                base: "made-up".into(),
                allow_research: true
            }
        )
        .is_err()
    );
    step(
        &mut s,
        33,
        Event::Decide {
            candidate: c,
            base: old.clone(),
            allow_research: true,
        },
    );
    assert_ne!(s.active, old);
    assert_eq!(s.versions[&old], baseline);
    assert_eq!(hash(&s.features).unwrap(), frozen);
    assert_eq!(s.versions[&s.active].feature_sha256, frozen);
    assert_eq!(s.versions[&s.active].optimizer.step, 1);
    assert!(s.versions[&s.active].weights[0] > 0. && s.versions[&s.active].weights[1] < 0.);
    step(&mut s, 100, ob.clone());
    assert_eq!(s.forecasts[&key].forecast, 0.);
    assert_eq!(s.fresh.len(), 1);
    assert!(s.transition(1000, &ob).unwrap().is_none());
    let mut wrong = ob.clone();
    if let Event::Observe { result, .. } = &mut wrong {
        result.after += 1;
    }
    assert!(s.transition(1000, &wrong).is_err());
    let newer = seq(&s, Role::Fresh, 101, Action::Recover).0;
    step(&mut s, 101, newer);
    assert_eq!(
        s.forecasts
            .values()
            .find(|p| p.selection.sim_ms == 101)
            .unwrap()
            .read_model,
        s.active
    );
}
#[test]
fn time_trigger_needs_one_new_confirmed_label_and_heldout_can_veto() {
    let mut s = State::new(setup(), 0).unwrap();
    pair(&mut s, Role::Replay, 1, Action::Recover);
    pair(&mut s, Role::Fresh, 1, Action::AvoidLoss);
    assert!(s.transition(59_999, &Event::Train).is_err());
    step(&mut s, 60_000, Event::Train);
    let c = s.candidate.clone().unwrap();
    let original = s.active.clone();
    assert!(!s.candidates[&c].evaluation.acceptable);
    step(
        &mut s,
        60_000,
        Event::Decide {
            candidate: c,
            base: original.clone(),
            allow_research: true,
        },
    );
    assert_eq!(s.active, original);
    assert!(!s.decisions[0].applied_in_research);
    assert_eq!(s.replay_cursor, 32);
    assert!(s.transition(200_000, &Event::Train).is_err());
    assert!(serde_json::from_str::<Event>(r#"{"type":"imagined","label":0}"#).is_err());
    assert!(serde_json::from_str::<Event>(r#"{"type":"recall","label":0}"#).is_err());
}

#[test]
fn durable_ingress_is_checked_and_reconstruction_detects_edited_state() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = journal::init(d, setup(), 0, "a".repeat(64)).unwrap();
    let forged = seq(&s, Role::Fresh, 1, Action::Recover).1;
    assert!(journal::control(d, 1, None, forged).is_err());
    let oracle = s.transition(2, &Event::Tick).unwrap().unwrap();
    assert_eq!(
        journal::control(d, 2, Some(0), Event::Tick).unwrap().0,
        oracle
    );
    assert_eq!(journal::read(d, None).unwrap(), oracle);
    assert!(journal::control(d, 3, Some(0), Event::Tick).is_err());
    let path = d.join("commit-00000000000000000001.json");
    let raw = std::fs::read_to_string(&path).unwrap();
    let altered = raw.replacen("\"replay_cursor\":0", "\"replay_cursor\":33", 1);
    assert_ne!(raw, altered);
    std::fs::write(path, altered).unwrap();
    assert!(journal::read(d, None).is_err());
}

#[test]
fn a_worse_heldout_group_blocks_an_otherwise_trained_candidate() {
    let mut s = State::new(setup(), 0).unwrap();
    for (r, i, a) in [
        (Role::Replay, 1, Action::Recover),
        (Role::Heldout, 1, Action::Recover),
        (Role::Heldout, 2, Action::AvoidLoss),
    ] {
        let (issue, mut result) = seq(&s, r, i, a);
        if r == Role::Heldout && a == Action::Recover {
            // Independent stress data: this provider observed loss for the attempted recovery.
            if let Event::Observe { result, .. } = &mut result {
                result.after = 894;
            }
        }
        step(&mut s, 0, issue);
        step(&mut s, 0, result);
    }
    pair(&mut s, Role::Fresh, 1, Action::AvoidLoss);
    step(&mut s, 60_000, Event::Train);
    let id = s.candidate.clone().unwrap();
    let c = &s.candidates[&id];
    let ev = &c.evaluation;
    assert_eq!(ev.per_action_count, [1, 1]);
    assert!(!ev.acceptable);
    assert!(ev.candidate_mae[0] > ev.incumbent_mae[0]);
    assert!(ev.candidate_mae[1] < ev.incumbent_mae[1]);
    let old = s.active.clone();
    step(
        &mut s,
        60_000,
        Event::Decide {
            candidate: id,
            base: old.clone(),
            allow_research: true,
        },
    );
    assert_eq!(s.active, old);
}
#[test]
fn second_update_uses_incumbent_optimizer_and_the_rotation_cursor() {
    let mut s = State::new(setup(), 0).unwrap();
    for (i, a) in [(1, Action::Recover), (2, Action::AvoidLoss)] {
        pair(&mut s, Role::Replay, i, a);
        pair(&mut s, Role::Heldout, i, a);
    }
    pair(&mut s, Role::Fresh, 1, Action::Recover);
    step(&mut s, 60_000, Event::Train);
    let id = s.candidate.clone().unwrap();
    let old = s.active.clone();
    step(
        &mut s,
        60_000,
        Event::Decide {
            candidate: id,
            base: old,
            allow_research: true,
        },
    );
    let prev = s.versions[&s.active].clone();
    assert_eq!(prev.optimizer.step, 1);
    let expected = 1e-4 * 0.75 / (0.75 + 1e-8);
    assert!((prev.weights[0] - expected).abs() < 1e-17);
    pair(&mut s, Role::Fresh, 60_001, Action::AvoidLoss);
    step(&mut s, 120_000, Event::Train);
    let c = &s.candidates[s.candidate.as_ref().unwrap()];
    let next = &s.versions[&c.artifact];
    assert_eq!(next.optimizer.step, 2);
    assert_eq!(s.replay_cursor, 64);
    let mut grad = [0.; 2];
    for id in c.fresh.iter().chain(&c.replay) {
        let p = &s.forecasts[id];
        let i = usize::from(p.selection.action == Action::AvoidLoss);
        grad[i] += (prev.weights[i]
            - f64::from(p.result.as_ref().unwrap().after - p.selection.before))
            / 64.;
    }
    for (i, g) in grad.into_iter().enumerate() {
        assert!(
            (next.optimizer.first[i] - (0.9 * prev.optimizer.first[i] + 0.1 * g)).abs() < 1e-14
        );
        assert!(
            (next.optimizer.second[i] - (0.999 * prev.optimizer.second[i] + 0.001 * g * g)).abs()
                < 1e-14
        );
    }
}
