use emo_training_data::*;
fn spec(ticks: u64) -> Spec {
    Spec {
        kind: Kind::Long,
        history: 7,
        dataset_seed: 713,
        ticks,
    }
}
#[test]
fn horizons_match_observations_including_masks_and_the_terminal_tick() {
    let n = 36_023;
    let mut s = Stream::new(spec(n)).unwrap();
    let first = s.next().unwrap();
    for row in s {
        if let Some(index) = HORIZONS.iter().position(|&h| h + first.tick == row.tick) {
            let gold = first.future[index].observed.as_ref().unwrap();
            let o = row.input;
            assert_eq!(gold.nutrition, o.nutrition);
            assert_eq!(gold.fatigue, o.fatigue);
            assert_eq!(gold.goal_progress, o.project_progress);
            assert_eq!(gold.project_epoch, o.project_epoch);
            assert_eq!(gold.promise, o.observed_promise_event);
            assert_eq!(gold.partner_observed_response, o.partner_response);
            assert_eq!(gold.task_succeeded, o.task_succeeded);
            assert_eq!(gold.observed_receipt, o.receipt);
            assert_eq!(gold.shared_completions, o.observed_shared_completions);
            assert_eq!(gold.observed_notice, o.notice);
        }
        for (target, h) in row.future.iter().zip(HORIZONS) {
            assert_eq!(target.offset_ticks, h);
            assert_eq!(target.observed.is_some(), row.tick + h <= n);
        }
    }
}
#[test]
fn branches_of_different_duration_have_identical_causal_prefix() {
    let mut short = Stream::new(spec(1234)).unwrap();
    let mut long = Stream::new(spec(36023)).unwrap();
    for t in 1..=1234 {
        let a = short.next().unwrap();
        let b = long.next().unwrap();
        assert_eq!(a.input, b.input);
        assert_eq!(a.tick, t);
        assert_eq!(a.sim_ms, t * 100);
        assert_eq!(a.slow_update, t % 600 == 0);
        assert_eq!(a.mid_update, t % 10 == 0);
        for (a, b) in a.future.iter().zip(b.future) {
            if a.observed.is_some() {
                assert_eq!(a.observed, b.observed);
            }
        }
    }
    assert!(short.next().is_none());
}
#[test]
fn history_split_and_short_scene_allocation() {
    let mut counts = [0; 3];
    let mut scene = [0; 5];
    for h in 0..1000 {
        let s = Spec {
            kind: Kind::Short,
            history: h,
            dataset_seed: 56,
            ticks: 1,
        };
        let partition = match s.split() {
            Split::Train => 0,
            Split::Validation => 1,
            Split::Test => 2,
        };
        counts[partition] += 1;
        assert_eq!(
            s.split(),
            Spec::standard(Kind::Long, s.family(), 715).split()
        );
        let category = Stream::new(s).unwrap().next().unwrap().input.scene;
        scene[match category {
            Scene::Work => 0,
            Scene::Shared => 1,
            Scene::Uncertain => 2,
            Scene::Explore => 3,
            Scene::Recovery => 4,
        }] += 1;
    }
    assert_eq!(counts, [800, 100, 100]);
    assert_eq!(scene, [350, 250, 200, 100, 100]);
    let n = (0..40)
        .map(|h| Spec::standard(Kind::Long, h, 0).split())
        .collect::<Vec<_>>();
    assert_eq!(n.iter().filter(|&&s| s == Split::Train).count(), 32);
    assert_eq!(n.iter().filter(|&&s| s == Split::Validation).count(), 4);
    assert_eq!(n.iter().filter(|&&s| s == Split::Test).count(), 4);
}
#[test]
fn restore_nonboundary_and_terminal_cursor_reproduces_exact_suffix() {
    let mut s = Stream::new(spec(37111)).unwrap();
    let first = s.checkpoint().unwrap();
    s.by_ref().take(1203).for_each(drop);
    let saved = s.checkpoint().unwrap();
    assert!(saved.len() < 5000 && first.len() < 5000);
    let mut r = Stream::restore(&saved).unwrap();
    assert_eq!(r.spec(), s.spec());
    assert_eq!(r.consumed(), 1203);
    for a in s.by_ref() {
        assert_eq!(Some(a), r.next());
    }
    assert!(r.next().is_none());
    assert_eq!(s.checkpoint().unwrap(), r.checkpoint().unwrap());
    assert!(
        Stream::restore(&r.checkpoint().unwrap())
            .unwrap()
            .next()
            .is_none()
    );
    let mut corrupt: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    corrupt["state"]["input"]["tick"] = 1236.into();
    assert!(Stream::restore(&serde_json::to_vec(&corrupt).unwrap()).is_err());
}
#[test]
fn continuous_body_and_history_cross_scene_boundaries_and_uncertainty_is_masked() {
    let mut prev: Option<Row> = None;
    let mut boundaries = 0;
    let mut missing = 0;
    let mut replies = 0;
    for row in Stream::new(spec(28000)).unwrap() {
        if let Some(p) = prev.as_ref() {
            assert!(row.input.observed_replies >= p.input.observed_replies);
            assert!(row.input.observed_shared_completions >= p.input.observed_shared_completions);
            if p.tick.is_multiple_of(1200) {
                boundaries += 1;
                if let (Some(before), Some(after)) = (p.input.nutrition, row.input.nutrition) {
                    assert_eq!(before, after);
                }
                assert_eq!(p.input.known_promise, row.input.known_promise);
            }
        }
        if row.input.partner_response.is_none() {
            missing += 1
        } else {
            replies += 1
        }
        if row.input.observed_promise_event == Some(Promise::Missed) {
            assert!(row.input.known_promise.is_some());
        }
        prev = Some(row);
    }
    assert_eq!(boundaries, 23);
    assert!(missing > replies && replies > 0);
}
