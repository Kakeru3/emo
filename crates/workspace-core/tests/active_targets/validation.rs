use super::*;

const TOO_BIG: u64 = 1 << 53;

#[test]
fn ac2_identity_and_profile_checked_before_any_target() {
    let valid = Identity::from(&scope());
    let mut i = valid.clone();
    i.agent_id.clear();
    assert_eq!(ActiveTargets::new(i, profile()).unwrap_err(), Error::Id);
    for world in [true, false] {
        let mut i = valid.clone();
        if world {
            i.world_epoch = TOO_BIG;
        } else {
            i.embodiment_epoch = TOO_BIG;
        }
        assert_eq!(ActiveTargets::new(i, profile()).unwrap_err(), Error::Range);
    }
    let mut p = profile();
    p.axes[7].method.push(' ');
    assert_eq!(ActiveTargets::new(valid.clone(), p).unwrap_err(), Error::Id);
    let mut p = profile();
    p.features.min = f32::NEG_INFINITY;
    assert_eq!(
        ActiveTargets::new(valid.clone(), p).unwrap_err(),
        Error::Range
    );
    let mut p = profile();
    p.calibration = Calibration::SyntheticControl {
        assumption_id: "@".into(),
    };
    assert_eq!(ActiveTargets::new(valid.clone(), p).unwrap_err(), Error::Id);
    let mut a = restored(&individual());
    let s = a.state();
    assert_eq!(s.at, blank(0).at);
    assert_eq!(s.weights, [0.125; 8]);
    assert!(s.originals.is_empty());
    assert!(a.journal().is_empty());
    let mut me = blank(1);
    me.scope = valid.scope("me".into(), TargetKind::SelfTarget);
    deny(&mut a, me.at, vec![row(1, "me")], Error::Scope);
    let mut other = blank(1);
    other.scope.target_kind = TargetKind::SelfTarget;
    deny(&mut a, me.at, vec![other], Error::Scope);
    let mut edge = row(1, &"x".repeat(128));
    edge.at.time.world_ms = TOO_BIG - 1;
    me.at = edge.at;
    a.advance(me.at, vec![me, edge]).unwrap();
    let next = a.state().at.next(TOO_BIG - 1).unwrap();
    a.advance(next, vec![]).unwrap();
}

#[test]
fn ac2_scope_clock_range_and_bad_final_row_are_atomic_then_correctable() {
    let mut a = individual();
    advance(&mut a, 1, vec![first()]);
    let mut expected = a.clone();
    let next = blank(2).at;
    let good = || {
        let mut c = blank(2);
        c.recalls.push(recall(2, 1));
        let mut e = row(2, "a");
        e.observations.push(negative_response(2, "a", 2));
        let mut z = row(2, "z");
        z.observations.push(negative_response(2, "z", 3));
        vec![e, c, z]
    };
    for i in 0..=16 {
        let mut rows = good();
        let c = &mut rows[2];
        let error = match i {
            0..=7 => {
                match i {
                    0 => c.scope.agent_id.push('x'),
                    1 => c.scope.branch_id.push('x'),
                    2 => c.scope.run_id.push('x'),
                    3 => c.scope.world_id.push('x'),
                    4 => c.scope.world_epoch += 1,
                    5 => c.scope.world_boot_id.push('x'),
                    6 => c.scope.body_ref.push('x'),
                    _ => c.scope.embodiment_epoch += 1,
                }
                c.observations.clear();
                Error::Scope
            }
            8 => {
                c.at.time.world_ms += 1;
                Error::Clock
            }
            9 => {
                c.scope.target_ref = "x".repeat(129);
                Error::Id
            }
            10 => {
                c.observations[0].confidence = f32::NAN;
                Error::Range
            }
            11 => {
                c.observations[0].importance = f32::INFINITY;
                Error::Range
            }
            12 => {
                c.observations[0].received.ai_ms += 1;
                Error::Clock
            }
            13 => {
                c.observations[0].stream.source_seq = TOO_BIG;
                Error::Range
            }
            14 => {
                c.observations[0].confidence = 1.1;
                Error::Range
            }
            15 => {
                c.at.revision += 1;
                Error::Clock
            }
            _ => {
                c.at.time.ai_ms -= 1;
                Error::Clock
            }
        };
        deny(&mut a, next, rows, error);
    }
    for i in 0..7 {
        let mut at = next;
        match i {
            0 => at.revision += 1,
            1 => at.core_step -= 1,
            2 => at.time.ai_ms += 1,
            3 => at.time.world_ms = 199,
            4 => at.time.world_ms = TOO_BIG,
            5 => at = blank(3).at,
            _ => at = blank(0).at,
        }
        deny(&mut a, at, vec![], Error::Clock);
    }
    deny(&mut a, next, vec![blank(2), blank(2)], Error::Collision);
    let mut switched = blank(2);
    switched.scope.target_kind = TargetKind::Place;
    deny(
        &mut a,
        next,
        vec![blank(2), switched.clone()],
        Error::Collision,
    );
    deny(&mut a, next, vec![switched.clone()], Error::Scope);
    advance(&mut expected, 2, good());
    advance(&mut a, 2, good());
    deny(&mut a, next, good(), Error::Clock);
    assert_eq!(a.save().unwrap(), expected.save().unwrap());
    advance(&mut a, 3, group(3, 0..64));
    switched.at = blank(4).at;
    deny(&mut a, switched.at, vec![switched], Error::Scope);
}

#[test]
fn ac2_observations_and_recalls_count_repeats_and_keep_inner_order() {
    let mut a = individual();
    advance(&mut a, 1, vec![first()]);
    let mut pat = blank(2);
    pat.recalls = vec![recall(2, 1); 16];
    let mut row = row(2, "x");
    row.observations = vec![negative_response(2, "x", 2); 15];
    row.observations.insert(0, negative_response(2, "x", 3));
    let mut extra = pat.clone();
    extra.recalls.push(recall(2, 1));
    deny(&mut a, pat.at, vec![row.clone(), extra], Error::Capacity);
    let s = advance(&mut a, 2, vec![row, pat]);
    let recalls = &s.originals["pat"].audit.deliveries;
    assert!(!recalls[0].duplicate && recalls[1..].iter().all(|d| d.duplicate));
    let observed = &s.originals["x"].audit.deliveries;
    assert_eq!(observed[0].event_id, "e3");
    assert_eq!(observed[1].event_id, "e2");
    assert!(observed[2..].iter().all(|d| d.duplicate));
    assert_eq!(s.originals["x"].beliefs[0].count, 2);
    assert_eq!(a.journal()[1].rows[1].observations[0].event_id, "e3");
}

#[test]
fn ac2_shared_candidates_permissions_budget_and_issue() {
    let mut a = individual();
    let mut pat = issuing(1);
    let mut x = with_options(1, "x");
    let alternatives = x.alternatives.as_mut().unwrap();
    alternatives.candidates[1].role = Role::Distance;
    alternatives.candidates[1].axes = axes([-0.5; 8]);
    for i in 0..9 {
        let extra = candidate(&format!("extra.{i}"), Role::Other, [0.; 8]);
        if i < 5 {
            alternatives.candidates.push(extra);
        } else {
            pat.alternatives.as_mut().unwrap().candidates.push(extra);
        }
    }
    for i in 0..5 {
        let mut bad = x.clone();
        let related = bad.alternatives.as_mut().unwrap();
        let error = match i {
            0 => {
                related.candidates[0].feasible = false;
                Error::Candidate
            }
            1 => {
                related.candidates[0].permitted = false;
                Error::Candidate
            }
            2 => {
                related.candidates[0].emergency_allowed = false;
                Error::Candidate
            }
            3 => {
                related
                    .candidates
                    .push(candidate("thirteen", Role::Other, [0.; 8]));
                Error::Capacity
            }
            _ => {
                let mut issue = pat.alternatives.as_ref().unwrap().issue.clone().unwrap();
                issue.action_id.push('x');
                issue.prediction_id.push('x');
                related.issue = Some(issue);
                Error::Capacity
            }
        };
        deny(&mut a, pat.at, vec![bad, pat.clone()], error);
    }
    advance(&mut a, 1, vec![pat, x]);
    let mut future = with_options(2, "later");
    future.alternatives.as_mut().unwrap().candidates[1].id = "extra.7".into();
    deny(&mut a, future.at, vec![future], Error::Collision);
}

#[test]
fn ac2_goal_set_is_common_but_cause_and_prediction_are_local() {
    let mut a = individual();
    let mut pat = blank(1);
    let mut x = row(1, "x");
    pat.observations.push(event(1, 1));
    for i in 0..8 {
        let mut g = goal(1, 0.5, Some(1));
        g.terms.id = format!("task.{i}");
        g.prediction = Some(completion(1, &g.terms, 0.5));
        pat.goals.push(g.clone());
        g.cause_event = None;
        g.prediction = None;
        x.goals.insert(0, g);
    }
    for i in 0..7 {
        let mut bad = x.clone();
        let goal = &mut bad.goals[0];
        match i {
            0 => goal.terms.success.push('x'),
            1 => goal.terms.revision += 1,
            2 => goal.priority = 0.25,
            3 => goal.expected_duration_ms += 1,
            4 => goal.project = false,
            5 => goal.target = None,
            _ => {
                bad.goals.pop();
            }
        }
        deny(&mut a, pat.at, vec![pat.clone(), bad], Error::Contract);
    }
    let mut ninth = x.clone();
    let mut g = x.goals[0].clone();
    g.terms.id = "ninth".into();
    ninth.goals.push(g);
    deny(&mut a, x.at, vec![ninth], Error::Capacity);
    let s = advance(&mut a, 1, vec![x, pat]);
    assert_eq!(s.originals["pat"].audit.prospects.overlap, Some(1.));
    assert_eq!(s.originals["x"].audit.prospects.overlap, Some(0.));
}

#[test]
fn ac2_commitments_bound_each_row_and_the_complete_batch() {
    let mut a = individual();
    let mut rows = group(1, 0..65);
    for row in &mut rows {
        let owner = &row.scope.target_ref;
        let count = if owner == "t64" { 1 } else { 64 };
        for i in 0..count {
            row.commitments
                .push(commitment(1, owner, &format!("{owner}.{i}"), 200, None));
        }
    }
    let mut too_many = rows[0].clone();
    too_many
        .commitments
        .push(commitment(1, "t00", "extra", 200, None));
    deny(&mut a, blank(1).at, vec![too_many], Error::Capacity);
    deny(&mut a, blank(1).at, rows.clone(), Error::Capacity);
    rows.pop();
    let s = advance(&mut a, 1, rows);
    assert_eq!(
        s.originals
            .values()
            .map(|s| s.commitments.len())
            .sum::<usize>(),
        4096
    );
}
