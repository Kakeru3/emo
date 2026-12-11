use super::*;
use emo_training_data::{Spec, Stream};

#[test]
fn scene_changes_inside_first_v1_segment_and_rules_cannot_alias() {
    // Every v1 long family's segment index is (tick-1)/1200. V1 short lives
    // have a single scene. This argument needs no train/test trajectory.
    for f in FAMILIES {
        let mut w = World::new(f);
        let scene = w.next().scene;
        assert_eq!(scene, Scene::Work);
        for _ in 1..f.rules().scene_ends[0] {
            assert_eq!(w.next().scene, scene);
        }
        assert_ne!(w.next().scene, scene);
    }
    let [a, b] = FAMILIES;
    assert_ne!(a.fingerprint(), b.fingerprint());
    assert_ne!(a.rules().reply_delay, b.rules().reply_delay);
    for invalid in [
        serde_json::json!(8),
        serde_json::json!("short"),
        serde_json::json!("train"),
    ] {
        assert!(serde_json::from_value::<Family>(invalid).is_err());
    }
    let key = SourceKey::C040NativeValidationV1 {
        family: a,
        seed: a.seed(),
        rule_sha256: a.fingerprint(),
        tick: 1,
    };
    assert!(serde_json::from_value::<Spec>(serde_json::to_value(&key).unwrap()).is_err());
    assert!(Stream::restore(&serde_json::to_vec(&key).unwrap()).is_err());
}

#[test]
fn future_teachers_equal_exact_future_observation_and_preserve_censoring() {
    const END: u64 = 36011;
    for family in FAMILIES {
        let mut ordinary = World::new(family);
        let trajectory: Vec<_> = (0..END).map(|_| ordinary.next()).collect();
        let mut rows = ValidationRows::with_duration(family, END);
        for tick in 1..=11 {
            let (row, src) = rows.next().unwrap().unwrap();
            assert_eq!(row.input, trajectory[(tick - 1) as usize]);
            for (j, offset) in HORIZONS.iter().enumerate() {
                assert_eq!(
                    row.future[j].observed,
                    Some(Teacher::from(
                        trajectory[(tick + offset - 1) as usize].clone()
                    ))
                );
            }
            if tick == 11 {
                assert!(crate::verify(src.snapshot()).is_ok());
                let mut altered = src.snapshot().clone();
                if let SourceKey::C040NativeValidationV1 { seed, .. } = &mut altered.source {
                    *seed += 1;
                }
                assert!(crate::verify(&altered).is_err());
            }
        }
        let (twelve, _) = rows.next().unwrap().unwrap();
        assert!(twelve.future[4].observed.is_none());
        // Small episode uses the same production end-censoring expression for each offset.
        let last = ValidationRows::with_duration(family, 13)
            .last()
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(last.tick, 13);
        assert!(last.future.iter().all(|v| v.observed.is_none()));
    }
}

#[test]
fn participant_reply_is_delayed_and_inventory_controls_actual_meals() {
    for family in FAMILIES {
        let mut w = World::new(family);
        let mut replies = 0;
        let mut observed_shortage = false;
        for _ in 0..4000 {
            let pending = w.pending;
            let step = w.next();
            if step.partner_response.is_some() {
                assert_eq!(pending.unwrap().0, w.tick);
                replies += 1;
            }
            if let Some((due, _, _)) = w.pending
                && pending.is_none()
            {
                assert_eq!(due, w.tick + family.rules().reply_delay);
            }
            if w.tick % 10 == 9 {
                let mut empty = w.clone();
                let mut full = w.clone();
                empty.stock = 0;
                full.stock = 2;
                empty.food = 300;
                full.food = 300;
                empty.seen_food = Some(300);
                full.seen_food = Some(300);
                let a = empty.next();
                let b = full.next();
                if a.action == Action::Eat && b.action == Action::Eat && full.food != empty.food {
                    assert_eq!(full.food - empty.food, family.rules().meal_gain);
                    observed_shortage = true;
                }
            }
        }
        assert!(replies > 0 && observed_shortage);
    }
}
