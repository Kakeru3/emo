use super::*;
use emo_workspace_core::appraisal as relevance;

#[test]
fn ac1_clock_scope_identifiers_and_distinct_targets() {
    let mut a = engine();
    assert_eq!(a.state().at, blank(0).at);
    assert_eq!(a.state().weights, [0.125; 8]);
    assert!(a.state().applied.is_empty());
    assert_eq!(a.state().projection.slow.values.array(), [0.; 12]);
    for j in 0..10 {
        let mut c = blank(1);
        match j {
            0 => c.scope.agent_id.push('x'),
            1 => c.scope.branch_id.push('x'),
            2 => c.scope.run_id.push('x'),
            3 => c.scope.world_id.push('x'),
            4 => c.scope.world_epoch += 1,
            5 => c.scope.world_boot_id.push('x'),
            6 => c.scope.body_ref.push('x'),
            7 => c.scope.embodiment_epoch += 1,
            8 => c.scope.target_ref.push('x'),
            _ => c.scope.target_kind = TargetKind::Object,
        }
        reject(&mut a, c, Error::Scope);
    }
    for invalid in ["", "-agent", "a b", "誰", &"a".repeat(129)] {
        let mut s = scope();
        s.branch_id = invalid.into();
        assert_eq!(Appraiser::new(s, profile()).unwrap_err(), Error::Id);
    }
    let mut self_as_other = scope();
    self_as_other.target_ref = "me".into();
    assert_eq!(
        Appraiser::new(self_as_other, profile()).unwrap_err(),
        Error::Scope
    );
    let mut c = blank(1);
    c.scope.target_ref = "porch".into();
    c.scope.target_kind = TargetKind::Place;
    let mut b = Appraiser::new(c.scope.clone(), profile()).unwrap();
    assert!(
        b.advance(c)
            .unwrap()
            .projection
            .current
            .input_missing_mask
            .expected_reciprocity
    );
    assert_eq!(a.state().at.core_step, 0);
    a.advance(blank(1)).unwrap();
    for k in 0..6 {
        let mut c = blank(2);
        match k {
            0 => c.at.revision -= 1,
            1 => c.at.core_step += 1,
            2 => c.at.time.ai_ms += 1,
            3 => c.at.time.world_ms = 199,
            4 => c.at.time.world_ms = 1 << 53,
            _ => c = blank(1),
        }
        reject(&mut a, c, Error::Clock);
    }
    let mut paused = blank(2);
    paused.at.time.world_ms = 200;
    a.advance(paused).unwrap();
    let mut c = blank(3);
    c.at.time.world_ms = (1 << 53) - 1;
    a.advance(c).unwrap();
    reopen(&a);
}

#[test]
fn ac1_ac2_ac5_invalid_forecasts_and_reused_ids_are_not_missing() {
    let mut a = engine();
    for k in 0..15 {
        let mut c = issuing(1);
        let x = c.alternatives.as_mut().unwrap();
        let d = x.issue.as_mut().unwrap().distribution.as_mut().unwrap();
        let reason = match k {
            0 => {
                x.origin.at.revision = 1;
                Error::Clock
            }
            1 => {
                x.origin.predictor.model_sha256 = [9; 32];
                Error::Forecast
            }
            2 => {
                x.origin.scope.body_ref.push('a');
                Error::Scope
            }
            3 => {
                x.origin.context = "play".into();
                Error::Scope
            }
            4 => {
                x.incumbent = Some("unknown".into());
                Error::Candidate
            }
            5 => {
                x.candidates[2].role = Role::Base;
                Error::Candidate
            }
            6 => {
                x.candidates[1].permitted = false;
                Error::Candidate
            }
            7 => {
                x.candidates[1].axes = axes([f32::INFINITY; 8]);
                Error::Range
            }
            8 => {
                x.candidates[2].axes = axes([1.0001; 8]);
                Error::Range
            }
            9 => {
                x.candidates[0].axes[0] = Axis::SyntheticControl {
                    mean: 0.,
                    uncertainty: -0.01,
                };
                Error::Range
            }
            10 => {
                x.candidates[0].payload_id = "p.e.1".into();
                Error::Collision
            }
            11 => {
                x.candidates[2].id = "e.1".into();
                Error::Collision
            }
            12 => {
                d.probabilities[1] = 0.3;
                Error::Range
            }
            13 => {
                d.probabilities.push(0.);
                Error::Contract
            }
            _ => {
                d.continuous_mean = f32::NAN;
                Error::Range
            }
        };
        reject(&mut a, c, reason);
    }
    let mut c = issuing(1);
    c.alternatives
        .as_mut()
        .unwrap()
        .issue
        .as_mut()
        .unwrap()
        .candidate_id = "d.1".into();
    let s = a.advance(c).unwrap();
    assert_eq!(s.audit.prospects.reference_id.as_deref(), Some("e.1"));
    assert_eq!(s.issued["act.1"].prediction.candidate_id, "d.1");
    for k in 0..4 {
        let mut c = issuing(2);
        let x = c.alternatives.as_mut().unwrap();
        match k {
            0 => x.candidates[2].id = "b.1".into(),
            1 => x.issue.as_mut().unwrap().action_id = "act.1".into(),
            2 => x.issue.as_mut().unwrap().prediction_id = "pred.1".into(),
            _ => x.candidates[0].payload_id = "p.e.1".into(),
        }
        reject(&mut a, c, Error::Collision);
    }
}
#[test]
fn ac1_ac6_capacity_edges_reject_the_entire_batch() {
    let mut a = engine();
    let mut full = blank(1);
    let mut x = options(1);
    for i in 3..12 {
        x.candidates
            .push(candidate(&format!("x{i}"), Role::Other, [0.; 8]));
    }
    full.alternatives = Some(x);
    for i in 0..8 {
        let mut g = goal(1, 0.5, None);
        g.terms.id = format!("g{i}");
        g.prediction = None;
        full.goals.push(g);
    }
    full.observations = vec![event(1, 1); 32];
    for k in 0..3 {
        let mut c = full.clone();
        match k {
            0 => c.goals.push(c.goals[0].clone()),
            1 => c.recalls.push(recall(1, 1)),
            _ => c.alternatives.as_mut().unwrap().candidates.push(candidate(
                "extra",
                Role::Other,
                [0.; 8],
            )),
        }
        reject(&mut a, c, Error::Capacity);
    }
    let mut b = a.clone();
    let s = b.advance(full).unwrap();
    assert_eq!(s.audit.deliveries.len(), 32);
    assert_eq!(s.applied.len(), 1);
    assert_eq!(
        s.audit.deliveries.iter().filter(|d| d.duplicate).count(),
        31
    );
    let mut c = blank(1);
    for i in 0..64 {
        c.commitments.push(promise(
            1,
            terms(&format!("promise.{i}"), Basis::WorldSim, 1500),
            1.,
            Some(0.5),
        ));
    }
    let mut extra = c.clone();
    extra.commitments.push(extra.commitments[0].clone());
    reject(&mut a, extra, Error::Capacity);
    let mut extra = c.clone();
    extra.alternatives = Some(options(1));
    reject(&mut a, extra, Error::Capacity);
    let mut boundary = c.clone();
    for (i, x) in boundary.commitments.iter_mut().enumerate() {
        x.terms.revision = 2;
        x.prediction.as_mut().unwrap().terms = x.terms.clone();
        x.read_revision = 4;
        x.counterparties.push("lee".into());
        x.required_authorizers.push("lee".into());
        let ag = x.agreement.as_mut().unwrap();
        ag.terms = x.terms.clone();
        for (rev, by) in [(3, "pat"), (4, "lee")] {
            ag.assents.push(Assent {
                by: by.into(),
                receipt: receipt(&format!("{by}.{i}"), rev),
            });
        }
    }
    let mut overflow = boundary.clone();
    overflow.observations.push(event(1, 1));
    reject(&mut a, overflow, Error::Capacity);
    let s = a.advance(boundary).unwrap();
    assert_eq!(s.projection.current.source_event_ids.len(), 256);
    assert_eq!(s.projection.current.source_forecast_payload_ids.len(), 64);
    reopen(&a);
}

#[test]
fn ac4_beta_at_end_independent_keys_and_capped_effective_evidence() {
    let mut a = engine();
    let mut first = blank(1);
    let mut neg = event(1, 1);
    neg.response = Some(response(&neg, Answer::Negative));
    first.observations = vec![neg.clone(), neg.clone()];
    let s = a.advance(first).unwrap();
    assert_eq!(s.projection.current.values.expected_reciprocity, 0.);
    assert_eq!(s.projection.current.confidence.expected_reciprocity, 0.);
    let b = s.audit.beta_after.as_ref().unwrap();
    assert_eq!((b.a, b.b, b.count), (2., 3., 1));
    let mut a = reopen(&a);
    let mut c = blank(2);
    c.observations.push(neg);
    for (i, answer) in [
        Answer::NoAnswer,
        Answer::Interrupted,
        Answer::Missing,
        Answer::SelfReport,
    ]
    .into_iter()
    .enumerate()
    {
        let mut o = event(2, i as u64 + 2);
        o.response = Some(response(&o, answer));
        c.observations.push(o);
    }
    let s = a.advance(c).unwrap();
    close(s.projection.current.values.expected_reciprocity, -0.2);
    assert_eq!(s.audit.beta_before, s.audit.beta_after);
    for j in 0..4 {
        let mut c = blank(3);
        let mut o = event(3, 7);
        let mut r = response(&o, Answer::Positive);
        let e = match j {
            0 => {
                r.key.person = "lee".into();
                Error::Evidence
            }
            1 => {
                r.key.kind = "reply".into();
                Error::Evidence
            }
            2 => {
                r.key.context = "work".into();
                Error::Evidence
            }
            _ => {
                r.outcome_id = "reply.e1".into();
                Error::Collision
            }
        };
        o.response = Some(r);
        c.observations.push(o);
        reject(&mut a, c, e);
    }
    let mut context = blank(3);
    context.context = "play".into();
    let mut o = event(3, 10);
    o.confidence = 0.5;
    let mut r = response(&o, Answer::Positive);
    r.key.context = "play".into();
    o.response = Some(r);
    context.observations.push(o);
    let s = a.advance(context).unwrap();
    assert_eq!(s.audit.beta_before.as_ref().unwrap().effective, 0.);
    assert_eq!(s.audit.beta_after.as_ref().unwrap().a, 2.5);
    let mut kind = blank(4);
    kind.response_kind = Some("delivery".into());
    assert_eq!(
        a.advance(kind)
            .unwrap()
            .projection
            .current
            .values
            .expected_reciprocity,
        0.
    );
    for t in 5..=100 {
        let mut c = blank(t);
        let mut o = event(t, t + 10);
        o.response = Some(response(
            &o,
            if t == 100 {
                Answer::Positive
            } else {
                Answer::Negative
            },
        ));
        c.observations.push(o);
        let b = a.advance(c).unwrap().audit.beta_after.as_ref().unwrap();
        assert_eq!(b.count, t - 3);
        close(b.effective, (t - 3).min(96) as f64);
    }
    let mut a = reopen(&a);
    let s = a.advance(blank(101)).unwrap();
    let b = s.audit.beta_before.as_ref().unwrap();
    close(b.a, 2. + 96. / 97.);
    close(b.b, 2. + 96. * 96. / 97.);
    close(s.projection.current.confidence.expected_reciprocity, 0.96);
    let mut c = blank(102);
    c.context = "play".into();
    close(
        a.advance(c)
            .unwrap()
            .projection
            .current
            .values
            .expected_reciprocity,
        5. / 4.5 - 1.,
    );
    let mut c = blank(1);
    c.scope.target_ref = "lee".into();
    let mut other = Appraiser::new(c.scope.clone(), profile()).unwrap();
    assert_eq!(
        other
            .advance(c)
            .unwrap()
            .audit
            .beta_before
            .as_ref()
            .unwrap()
            .count,
        0
    );
}

#[test]
fn ac6_body_evidence_time_recall_boundary_and_t08y_equivalence() {
    let mut a = engine();
    let mut c = blank(1);
    let mut o = body(1, 1);
    o.confidence = 0.75;
    o.importance = 0.5;
    c.observations.push(o.clone());
    for k in 0..9 {
        let mut x = c.clone();
        let event = &mut x.observations[0];
        let p = event.body.as_mut().unwrap();
        let e = match k {
            0 => {
                p.before.scope.body_ref = "other".into();
                Error::Scope
            }
            1 => {
                p.after.scope.embodiment_epoch += 1;
                Error::Scope
            }
            2 => {
                p.before.measured = time(1);
                Error::Clock
            }
            3 => {
                p.after.measured = time(0);
                Error::Clock
            }
            4 => {
                p.before.evidence_ref = p.after.evidence_ref.clone();
                Error::Collision
            }
            5 => {
                p.after.nutrition_fraction = Some(f32::NAN);
                Error::Range
            }
            6 => {
                event.received = time(2);
                Error::Clock
            }
            7 => {
                event.confidence = -0.001;
                Error::Range
            }
            _ => {
                x.recalls.push(recall(1, 1));
                Error::Recall
            }
        };
        reject(&mut a, x, e);
    }
    let mut partial = c.clone();
    partial.observations[0]
        .body
        .as_mut()
        .unwrap()
        .before
        .health_fraction = None;
    let s = a.clone().advance(partial).unwrap().clone();
    assert_eq!(s.projection.current.values.relevance, 0.5);
    assert!(s.projection.current.input_missing_mask.relevance);
    let mut legacy = relevance::Relevance::new(
        relevance::Scope {
            agent: "me".into(),
            branch: "home".into(),
            target: "pat".into(),
        },
        0,
    )
    .unwrap();
    let signal = relevance::Signal {
        intensity: 0.75,
        confidence: 0.75,
        importance: 0.5,
    };
    let single = relevance::Event::Observed {
        event_id: "e1".into(),
        episode: "mem1".into(),
        evidence_ref: "src.1".into(),
        signal: signal.clone(),
    };
    let remembered = relevance::Event::Recalled {
        key: "recall.1.2".into(),
        event_id: "e1".into(),
        episode: "mem1".into(),
        signal,
    };
    for t in 1..=3 {
        let mut next = blank(t);
        next.observations.push(o.clone());
        if t > 1 {
            next.recalls.push(recall(2, 1));
        }
        let prior = legacy
            .advance(
                t * 100,
                0.,
                &if t == 1 {
                    vec![single.clone()]
                } else {
                    vec![single.clone(), remembered.clone()]
                },
            )
            .unwrap();
        let s = a.advance(next).unwrap();
        if t > 1 {
            assert_eq!(s.projection.current.values.relevance, 0.);
        }
        for (v, g) in
            prior
                .after
                .into_iter()
                .zip([&s.projection.fast, &s.projection.mid, &s.projection.slow])
        {
            close(g.values.relevance, v);
        }
        if t == 2 {
            a = reopen(&a);
        }
    }
    let mut r = blank(4);
    r.recalls.push(recall(4, 1));
    reject(&mut a, r.clone(), Error::Recall);
    r.recalls[0].episode = "wrong".into();
    reject(&mut a, r.clone(), Error::Recall);
    r.recalls[0].key = recall(2, 1).key;
    reject(&mut a, r, Error::Collision);
    let mut conflict = blank(4);
    conflict.observations.push(o);
    conflict.observations[0].importance = 0.25;
    reject(&mut a, conflict, Error::Collision);
    for t in 4..=301 {
        a.advance(blank(t)).unwrap();
    }
    let mut valid = blank(302);
    valid.recalls.push(recall(302, 1));
    let s = a.advance(valid).unwrap();
    assert_eq!(s.recalled.len(), 2);
    close(s.audit.impulse[0], 0.75 * 0.75 * 0.5 * 0.2);
}

#[test]
fn ac7_checkpoint_digest_and_semantic_corruption() {
    let mut a = engine();
    let mut c = issuing(1);
    let mut o = body(1, 1);
    o.response = Some(response(&o, Answer::Positive));
    c.observations.push(o);
    a.advance(c).unwrap();
    let mut c = blank(2);
    c.recalls.push(recall(2, 1));
    a.advance(c).unwrap();
    let (anchor, bytes) = a.save().unwrap();
    let mut wrong = anchor.clone();
    wrong.sha256[0] ^= 1;
    assert_eq!(
        Appraiser::restore(&wrong, &bytes).unwrap_err(),
        Error::Digest
    );
    for k in 0..4 {
        let mut wrong = anchor.clone();
        match k {
            0 => wrong.format = "old".into(),
            1 => wrong.scope.run_id.push('x'),
            2 => wrong.at.time.world_ms += 1,
            _ => wrong.at.revision += 1,
        }
        assert_eq!(
            Appraiser::restore(&wrong, &bytes).unwrap_err(),
            Error::Snapshot
        );
    }
    let text = String::from_utf8(bytes).unwrap();
    for (old, new, err) in [
        (r#""a":3.0"#, r#""a":2.0"#, Error::Snapshot),
        (
            r#""value_event":null"#,
            r#""value_event":"e1""#,
            Error::Snapshot,
        ),
        (r#""tau_ms":120000"#, r#""tau_ms":120001"#, Error::Snapshot),
        (
            r#""due_ai_ms":1100"#,
            r#""due_ai_ms":1101"#,
            Error::Snapshot,
        ),
        (r#""relevance":0.0"#, r#""relevance":1.1"#, Error::Snapshot),
        (
            r#""recalled":{"recall.1.2":"#,
            r#""recalled":{"different":"#,
            Error::Snapshot,
        ),
        (
            r#""source_seq":1"#,
            r#""source_seq":9007199254740992"#,
            Error::Range,
        ),
        (
            r#""provenance":"Observed""#,
            r#""provenance":"Asserted""#,
            Error::Provenance,
        ),
    ] {
        let altered = text.replace(old, new);
        assert_ne!(altered, text);
        let mut updated = anchor.clone();
        updated.sha256 = persistence::digest(altered.as_bytes());
        assert_eq!(
            Appraiser::restore(&updated, altered.as_bytes()).unwrap_err(),
            err
        );
    }
    reopen(&a);
}

#[test]
fn ac4_ac6_unresolved_reply_and_bound_physical_evidence() {
    let mut a = engine();
    let mut c = blank(1);
    let mut o = body(1, 1);
    let sample = o.body.as_mut().unwrap();
    sample.after.health_fraction = Some(1.);
    sample.after.nutrition_fraction = Some(0.25);
    o.response = Some(response(&o, Answer::NoAnswer));
    c.observations.push(o);
    let mut changed = c.clone();
    changed.observations[0]
        .body
        .as_mut()
        .unwrap()
        .after
        .evidence_ref = "different".into();
    reject(&mut a, changed, Error::Evidence);
    let s = a.advance(c).unwrap();
    assert_eq!(s.audit.deliveries[0].bodily_signal, Some(0.));
    assert_eq!(s.projection.current.confidence.relevance, 1.);
    assert_eq!(s.audit.beta_after.as_ref().unwrap().count, 0);
    let mut c = blank(2);
    let mut o = body(2, 2);
    o.body.as_mut().unwrap().before.evidence_ref = "src.1".into();
    let mut reply = response(&o, Answer::Positive);
    reply.outcome_id = "reply.e1".into();
    o.response = Some(reply);
    c.observations.push(o);
    let mut changed = c.clone();
    changed.observations[0]
        .body
        .as_mut()
        .unwrap()
        .before
        .health_fraction = Some(0.2);
    reject(&mut a, changed, Error::Evidence);
    let s = a.advance(c).unwrap();
    assert_eq!(s.audit.beta_after.as_ref().unwrap().count, 1);
    assert_eq!(s.audit.beta_after.as_ref().unwrap().a, 3.);
}
