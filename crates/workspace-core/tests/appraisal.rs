use emo_workspace_core::appraisal::*;

fn scope() -> Scope {
    Scope {
        agent: "agent".into(),
        branch: "a".into(),
        target: "project-4".into(),
    }
}

fn signal() -> Signal {
    Signal {
        intensity: 0.5,
        importance: 0.25,
        confidence: 0.8,
    }
}

fn observed(id: &str, intensity: f64) -> Event {
    Event::Observed {
        event_id: id.into(),
        episode: "episode".into(),
        evidence_ref: "source".into(),
        signal: Signal {
            intensity,
            ..signal()
        },
    }
}

fn recalled(key: &str, episode: &str) -> Event {
    Event::Recalled {
        key: key.into(),
        event_id: "e".into(),
        episode: episode.into(),
        signal: signal(),
    }
}

#[test]
fn arbitrary_dt_batch_then_restore_preserves_distinct_namespaces() {
    let mut r = Relevance::new(scope(), 444).unwrap();
    let e = observed("e", 0.5);
    let update = r.advance(1944, 0.2, &[e.clone(), e.clone()]).unwrap();
    assert_eq!(update.dt_ms, 1500);
    for (i, (tau, gain)) in [(2_f64, 0.2), (120., 0.05), (7200., 0.01)]
        .into_iter()
        .enumerate()
    {
        let expected = (1. - (-1.5 / tau).exp()) * 0.2 + gain * 0.1;
        assert!((update.after[i] - expected).abs() < 1e-15);
    }
    assert!(update.deliveries[1].duplicate);
    let memory = recalled("e", "episode");
    let recall = r.advance(1945, 0., std::slice::from_ref(&memory)).unwrap();
    assert!(!recall.deliveries[0].duplicate);
    for (actual, expected) in recall.deliveries[0]
        .impulse
        .into_iter()
        .zip([0.004, 0.001, 0.0002])
    {
        assert!((actual - expected).abs() < 1e-15);
    }
    let bytes = postcard::to_allocvec(r.snapshot()).unwrap();
    let mut next = Relevance::restore(&scope(), postcard::from_bytes(&bytes).unwrap()).unwrap();
    let replay = next.advance(3445, 0., &[e, memory]).unwrap();
    assert_eq!(replay.before, recall.after);
    assert!(
        replay
            .deliveries
            .iter()
            .all(|d| d.duplicate && d.impulse == [0.; 3])
    );
    assert_eq!(
        replay.after,
        std::array::from_fn(|i| replay.rho[i] * replay.before[i])
    );
    assert_eq!(next.snapshot().applied.len(), 2);
}

#[test]
fn rejects_bad_values_time_keys_and_unresolved_recalls_atomically() {
    let mut r = Relevance::new(scope(), 0).unwrap();
    let first = observed("e", 0.5);
    assert_eq!(
        r.advance(1, 0., &[first.clone(), recalled("k", "episode")]),
        Err(Error::UngroundedRecall)
    );
    r.advance(1, 0., &[first]).unwrap();
    r.advance(2, 1., &[recalled("k", "episode")]).unwrap();
    let old = r.snapshot().clone();
    for t in [1, 2] {
        assert_eq!(r.advance(t, 0., &[]), Err(Error::Clock));
    }
    for x in [-0.1, 1.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(r.advance(3, x, &[]), Err(Error::Range));
        assert_eq!(r.advance(3, 0., &[observed("next", x)]), Err(Error::Range));
        for invalid in [
            Signal {
                importance: x,
                ..signal()
            },
            Signal {
                confidence: x,
                ..signal()
            },
        ] {
            let mut memory = recalled("next", "episode");
            if let Event::Recalled { signal, .. } = &mut memory {
                *signal = invalid;
            }
            assert_eq!(r.advance(3, 0., &[memory]), Err(Error::Range));
        }
    }
    let mut changed = recalled("k", "episode");
    if let Event::Recalled { signal, .. } = &mut changed {
        signal.confidence = 0.9;
    }
    for (bad, err) in [
        (observed("", 1.), Error::Id),
        (observed("no whitespace", 1.), Error::Id),
        (observed(&"x".repeat(129), 1.), Error::Id),
        (changed, Error::Collision),
        (observed("e", 1.), Error::Collision),
        (observed("other", 0.), Error::Collision),
        (recalled("k", "unbound"), Error::UngroundedRecall),
        (recalled("", "episode"), Error::Id),
    ] {
        assert_eq!(r.advance(3, 0., &[observed("other", 1.), bad]), Err(err));
        assert_eq!(r.snapshot(), &old);
    }
    for bad in [
        {
            let mut x = old.clone();
            x.scope.branch = "b".into();
            x
        },
        {
            let mut x = old.clone();
            x.format.clear();
            x
        },
        {
            let mut x = old.clone();
            x.applied.remove(0);
            x
        },
        {
            let mut x = old.clone();
            x.applied.push(x.applied[1].clone());
            x
        },
        {
            let mut x = old.clone();
            x.sim_ms = 1;
            x
        },
        {
            let mut x = old.clone();
            x.values[1] = f64::NAN;
            x
        },
    ] {
        assert!(Relevance::restore(&scope(), bad).is_err());
    }
}

#[test]
fn clips_after_summing_even_when_already_saturated() {
    let mut r = Relevance::new(scope(), 0).unwrap();
    let events = (0..32)
        .map(|n| observed(&n.to_string(), 1.))
        .collect::<Vec<_>>();
    let u = r.advance(100_000_000, 1., &events).unwrap();
    assert_eq!(u.after, [1.; 3]);
    assert_eq!(r.snapshot().applied.len(), 32);
    assert_eq!(
        r.advance(200_000_000, 0., &events).unwrap().after,
        [0., 0., (-100_000_f64 / 7200.).exp()]
    );
}

#[test]
fn clock_and_batch_contract_boundaries() {
    assert!(matches!(
        Relevance::new(scope(), MAX_MS + 1),
        Err(Error::Clock)
    ));
    let mut r = Relevance::new(scope(), MAX_MS - 1).unwrap();
    let old = r.snapshot().clone();
    assert_eq!(r.advance(MAX_MS + 1, 1., &[]), Err(Error::Clock));
    assert_eq!(
        r.advance(MAX_MS, 0., &vec![observed("e", 1.); 33]),
        Err(Error::Capacity)
    );
    assert_eq!(r.snapshot(), &old);
    r.advance(MAX_MS, 0., &vec![observed("e", 1.); 32]).unwrap();
    assert_eq!(
        r.snapshot().values,
        [0.20, 0.05, 0.01].map(|g| 0.25 * 0.8 * g)
    );
}
