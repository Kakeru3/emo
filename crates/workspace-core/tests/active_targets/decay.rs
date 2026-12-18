use super::*;

fn prepared() -> ActiveTargets {
    let mut a = individual();
    let mut start = first();
    start.goals.push(goal(1, 0.875, None));
    advance(&mut a, 1, vec![start]);
    for t in 2..12 {
        advance(&mut a, t, vec![]);
    }
    let mut c = with_options(12, "pat");
    c.goals.push(goal(12, 0.25, Some(2)));
    c.commitments.push(promise(
        12,
        terms("job", Basis::AiLogical, 1600),
        1.,
        Some(0.25),
    ));
    c.observations.extend([event(12, 2), late(3)]);
    let original = &advance(&mut a, 12, vec![c]).originals["pat"];
    let p = &original.projection;
    assert_eq!(original.audit.progress[0].status, GoalStatus::Compared);
    close(p.current.values.progress_block, 0.75 * (0.875 - 0.25));
    for trace in [&p.fast, &p.mid, &p.slow] {
        assert!(trace.values.array().into_iter().all(|x| x != 0.));
        assert!(trace.values.expected_reciprocity < 0.);
        assert!(trace.values.recent_prediction_error < 0.);
        assert!(trace.confidence.array().into_iter().all(|x| x > 0.));
        assert_eq!(trace.last_impulse_event_id.as_deref(), Some("e3"));
    }
    restored(&a)
}

#[derive(Default)]
struct Contributions {
    steady: [f64; 12],
    quality: [f64; 12],
    impulse: [f64; 12],
    impulse_quality: [f64; 12],
}

fn traces(
    old: &TargetAppraisalState,
    p: &TargetAppraisalState,
    t: u64,
    additions: &Contributions,
    last: &str,
) {
    let elapsed = (t - 12) as f64 / 10.;
    for (previous, actual, tau, gain) in [
        (&old.fast, &p.fast, 2., 0.2),
        (&old.mid, &p.mid, 120., 0.05),
        (&old.slow, &p.slow, 7200., 0.01),
    ] {
        let rho = (-elapsed / tau).exp();
        let alpha = 1. - (-0.1 / tau).exp();
        assert_eq!(actual.last_update_sim_time_ms, t * 100);
        assert_eq!(actual.input_missing_mask, p.current.input_missing_mask);
        assert_eq!(actual.last_impulse_event_id.as_deref(), Some(last));
        if elapsed >= 30. {
            assert!(f64::from(previous.values.relevance) * (1. - rho) > 0.000005);
        }
        for i in 0..12 {
            let expected = f64::from(previous.values.array()[i]) * rho
                + alpha * additions.steady[i]
                + gain * additions.impulse[i];
            let q = f64::from(previous.confidence.array()[i]) * rho
                + alpha * additions.quality[i]
                + gain * additions.impulse_quality[i];
            close(
                actual.values.array()[i],
                expected.clamp(if i >= 10 { -1. } else { 0. }, 1.),
            );
            close(actual.confidence.array()[i], q.clamp(0., 1.));
        }
    }
}

fn omitted(a: &ActiveTargets, original: &State, t: u64) {
    let p = a
        .state()
        .active
        .iter()
        .find(|s| s.target_ref == "pat")
        .unwrap();
    let c = &p.current;
    assert_eq!(p.last_accessed_sim_time_ms, 1200);
    assert_eq!(
        p.last_evidence_event_ids,
        original.projection.last_evidence_event_ids
    );
    assert!(!p.last_evidence_event_ids.is_empty());
    assert_eq!(a.state().originals["pat"], *original);
    assert_eq!(c.calculated_sim_time_ms, t * 100);
    assert_eq!(c.values.array(), [0.; 12]);
    assert_eq!(c.confidence.array(), [0.; 12]);
    assert_eq!(c.input_missing_mask.array(), [true; 12]);
    assert_eq!(c.stale_mask.array(), [false; 12]);
    assert!(c.source_event_ids.is_empty() && c.source_forecast_payload_ids.is_empty());
    traces(&original.projection, p, t, &Contributions::default(), "e3");
}

fn returned(old: &TargetAppraisalState, s: &State, t: u64, w: [f64; 8], fresh: bool) {
    // Directly from the input means. No goals, one fully predicted engage,
    // base=-0.5, defer=0.5, negative answer retained from the initial row.
    let mut gain = 0.;
    let mut loss = 0.;
    for (weight, mean) in w.into_iter().zip(MEANS.map(f64::from)) {
        gain += weight * mean.max(0.);
        loss += weight * (-mean).max(0.);
    }
    let u = gain - loss;
    let control = (0.5_f64.max(u) - (-0.5_f64).min(u)) * 0.5 * 0.75;
    let relevance = (u + 0.5).abs().max(1.) * 0.25;
    let mut expected = Contributions {
        steady: [
            relevance,
            gain,
            loss,
            control,
            0.25,
            0.,
            0.,
            0.,
            (u + 0.5).max(0.) / 2.,
            0.5,
            -0.2,
            0.,
        ],
        quality: [0.5, 1., 1., 1., 1., 0., 1., 0., 1., 1., 0.2, 0.],
        ..Default::default()
    };
    if fresh {
        expected.impulse[0] = 0.75;
        expected.impulse_quality[0] = 1.;
    }
    let p = &s.projection;
    assert_eq!(p.current.calculated_sim_time_ms, t * 100);
    assert_eq!(p.last_accessed_sim_time_ms, t * 100);
    assert_eq!(
        p.current.input_missing_mask.array(),
        [
            true, false, false, false, false, true, false, true, false, false, false, true
        ]
    );
    assert_eq!(p.current.stale_mask.array(), [false; 12]);
    for i in 0..12 {
        close(s.audit.continuous[i], expected.steady[i]);
        close(s.audit.continuous_confidence[i], expected.quality[i]);
        close(s.audit.impulse[i], expected.impulse[i]);
        close(s.audit.confidence_impulse[i], expected.impulse_quality[i]);
    }
    traces(old, p, t, &expected, if fresh { "e4" } else { "e3" });
}

#[test]
fn ac5_all_signed_values_and_confidences_with_or_without_eviction() {
    let initial = prepared();
    let old = &initial.state().originals["pat"];
    for gap in [0, 1, 5, 300] {
        let mut resident = initial.clone();
        let mut evicted = initial.clone();
        let end = 13 + gap;
        for t in 13..end {
            let displace = t == 14 || gap == 1;
            let n = usize::from(displace);
            advance(&mut resident, t, group(t, 0..n));
            advance(&mut evicted, t, group(t, 0..n * 64));
            assert_eq!(resident.state().weights, evicted.state().weights);
            assert_eq!(evicted.state().originals["pat"], *old);
            if t == 13 || t == end - 1 {
                omitted(&resident, old, t);
            }
            if displace {
                assert_eq!(evicted.state().archived, ["pat"]);
                evicted = restored(&evicted);
            }
        }
        let weights = resident.state().weights;
        for fresh in [true, false] {
            let mut left = resident.clone();
            let mut right = evicted.clone();
            let mut c = with_options(end, "pat");
            c.observations
                .push(if fresh { body(end, 4) } else { late(3) });
            let s = &advance(&mut left, end, vec![c.clone()]).originals["pat"];
            assert_eq!(*s, advance(&mut right, end, vec![c]).originals["pat"]);
            let update = &right.journal().last().unwrap().evaluated["pat"];
            assert_eq!(update.previous_access, Some(blank(12).at));
            assert_eq!(update.was_archived, gap > 0);
            assert_eq!(update.idle_ms, gap * 100);
            assert_eq!(s.audit.deliveries[0].duplicate, !fresh);
            returned(&old.projection, s, end, weights, fresh);
        }
    }
    println!(
        "36 values + 36 confidences per transition, gaps 0/100/500/30000 AI ms, new and duplicate evidence"
    );
}

#[test]
fn ac5_no_row_and_explicit_empty_cycle_are_distinct_under_both_world_clocks() {
    let initial = prepared();
    let old = &initial.state().originals["pat"];
    let mut paths = Vec::new();
    for world_ms in [2400, 9_007_199_254_740_991] {
        let mut a = initial.clone();
        for t in 13..=16 {
            let at = a.state().at.next(world_ms).unwrap();
            a.advance(at, vec![]).unwrap();
            omitted(&a, old, t);
        }
        let mut empty = blank(17);
        empty.at.time.world_ms = world_ms;
        let mut absent = a.clone();
        absent.advance(empty.at, vec![]).unwrap();
        omitted(&absent, old, 17);
        let s = &a.advance(empty.at, vec![empty]).unwrap().originals["pat"];
        let mut expected = Contributions::default();
        expected.steady[4] = 1.;
        expected.steady[10] = -0.2;
        expected.quality[6] = 1.;
        expected.quality[10] = 0.2;
        traces(&old.projection, &s.projection, 17, &expected, "e3");
        assert_ne!(
            absent.state().active[0].slow.values.uncertainty,
            s.projection.slow.values.uncertainty
        );
        paths.push((absent.state().active.clone(), s.projection.clone()));
    }
    assert_eq!(paths[0], paths[1]);
}
