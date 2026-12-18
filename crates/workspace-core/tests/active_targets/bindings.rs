use super::*;

// Both target histories have a legitimate issue and a source for recall.
fn paired() -> ActiveTargets {
    let mut a = individual();
    let mut x = row(1, "x");
    x.observations.push(negative_response(1, "x", 9));
    advance(&mut a, 1, vec![first(), x]);
    let mut issued = issuing(2);
    issued.scope.target_ref = "x".into();
    issued.alternatives.as_mut().unwrap().origin.scope = issued.scope.clone();
    advance(&mut a, 2, vec![issued]);
    for t in 3..12 {
        advance(&mut a, t, vec![]);
    }
    a
}
fn owner() -> Cycle {
    let mut c = with_options(12, "pat");
    let mut x = commitment(12, "pat", "offer", 1500, None);
    x.read_revision = 3;
    x.standing = Standing::Fulfilled(receipt("done", 3));
    c.commitments.push(x);
    c.recalls.push(recall(12, 1));
    let mut pending = late(3);
    pending.feedback.as_mut().unwrap().attribution = Attribution::Unknown;
    c.observations
        .extend([negative_response(12, "pat", 5), pending]);
    c
}
fn other(t: u64) -> Cycle {
    let mut c = with_options(t, "x");
    c.commitments
        .push(commitment(t, "x", "other", 1600, Some(0.25)));
    let mut r = recall(t, 9);
    r.scope = c.scope.clone();
    c.recalls.push(r);
    let mut measured = result(12, 2, 4);
    measured.scope = c.scope.clone();
    measured.feedback.as_mut().unwrap().prediction.origin.scope = c.scope.clone();
    c.observations
        .extend([negative_response(12, "x", 6), measured]);
    c
}
fn conflicts(t: u64) -> Vec<Cycle> {
    let mut rows = Vec::new();
    for i in 0..=19 {
        let mut c = other(t);
        let x = &mut c.commitments[0];
        let o = &mut c.observations[0];
        match i {
            0 => o.stream.source_seq = 5,
            1 => {
                o.evidence_ref = "src.5".into();
                o.body.as_mut().unwrap().after.evidence_ref = o.evidence_ref.clone();
            }
            2 => o.body.as_mut().unwrap().before.evidence_ref = "before.5".into(),
            3 => o.body.as_mut().unwrap().before.evidence_ref = "src.3".into(),
            4 => o.response.as_mut().unwrap().outcome_id = "reply.e5".into(),
            5 => o.response.as_mut().unwrap().outcome_id = "out.1".into(),
            6 => c.recalls[0].key = "recall.1.12".into(),
            7 => {
                x.terms.id = "offer".into();
                x.agreement.as_mut().unwrap().terms = x.terms.clone();
                x.prediction.as_mut().unwrap().terms = x.terms.clone();
            }
            8 => x.agreement.as_mut().unwrap().proposal.event_id = "e5".into(),
            9 => x.agreement.as_mut().unwrap().assents[0].receipt.event_id = "record.3".into(),
            10 => {
                x.read_revision = 3;
                x.prediction = None;
                x.standing = Standing::Fulfilled(receipt("e5", 3));
            }
            11..=13 => {
                o.event_id = ["done", "record.3", "e5"][i - 11].into();
                o.response.as_mut().unwrap().evidence_event = o.event_id.clone();
            }
            14 => x.prediction.as_mut().unwrap().payload_id = "p.e.12.pat".into(),
            15 => c.alternatives.as_mut().unwrap().candidates[1].payload_id = "p.b.12.pat".into(),
            _ => {
                let feedback = c.observations[1].feedback.as_mut().unwrap();
                match i {
                    16 => feedback.record_id = "offer.offer".into(),
                    17 => feedback.record_id = "yes.offer".into(),
                    18 => feedback.outcome_id = "out.1".into(),
                    _ => feedback.outcome_id = "reply.e5".into(),
                }
            }
        }
        rows.push(c);
    }
    rows
}

#[test]
fn ac6_cross_target_namespaces_in_one_batch_and_after_eviction_and_restore() {
    let mut a = paired();
    let mut expected = a.clone();
    let mut b = a.clone();
    advance(&mut b, 12, vec![owner()]);
    advance(&mut b, 13, group(13, 0..64));
    assert!(b.state().archived.contains(&"pat".to_string()));
    b = restored(&b);
    for (same, later) in conflicts(12).into_iter().zip(conflicts(14)) {
        // No conflict in x's own stream, including its measurement, votes
        // and action. The only invalidity is cross-target ownership.
        advance(&mut expected.clone(), 12, vec![same.clone()]);
        deny(&mut a, blank(12).at, vec![same, owner()], Error::Collision);
        deny(&mut b, blank(14).at, vec![later], Error::Collision);
    }
    advance(&mut expected, 12, vec![owner(), other(12)]);
    advance(&mut a, 12, vec![other(12), owner()]);
    assert_eq!(a.save().unwrap(), expected.save().unwrap());
    let state = advance(&mut b, 14, vec![other(14)]);
    assert_eq!(
        state.originals["x"].issued["act.2"].value_event.as_deref(),
        Some("e4")
    );
    assert!(
        state.originals["pat"].issued["act.1"]
            .comparison_time
            .is_none()
    );
    println!("20 individually admissible cross-target collisions, immediate and archived");
}

#[test]
fn ac6_old_actions_predictions_pending_results_and_canonical_outcomes_are_bound() {
    let mut a = paired();
    advance(&mut a, 12, vec![owner()]);
    advance(&mut a, 13, group(13, 0..64));
    let mut a = restored(&a);
    for i in 0..4 {
        let mut c = issuing(14);
        c.scope.target_ref = "other".into();
        let alternatives = c.alternatives.as_mut().unwrap();
        alternatives.origin.scope = c.scope.clone();
        let issue = alternatives.issue.as_mut().unwrap();
        match i {
            0 => issue.action_id = "act.1".into(),
            1 => issue.prediction_id = "pred.1".into(),
            2 => alternatives.candidates[0].id = "b.1".into(),
            _ => alternatives.candidates[0].payload_id = "p.e.1".into(),
        }
        deny(&mut a, c.at, vec![c], Error::Collision);
    }
    let mut c = blank(14);
    let mut renamed = late(7);
    renamed.feedback.as_mut().unwrap().outcome_id = "alias".into();
    c.observations.push(renamed);
    deny(&mut a, c.at, vec![c], Error::Collision);
    let mut c = blank(14);
    c.observations.push(late(7));
    let state = advance(&mut a, 14, vec![c]);
    let action = &state.originals["pat"].issued["act.1"];
    assert_eq!(action.outcome_id.as_deref(), Some("out.1"));
    assert_eq!(action.self_event.as_deref(), Some("e7"));
}

#[test]
fn ac6_only_one_recall_per_episode_in_30000_ai_ms_across_targets() {
    let mut a = individual();
    let mut x = row(1, "x");
    let mut source = negative_response(1, "x", 2);
    source.episode = "mem1".into();
    x.observations.push(source);
    advance(&mut a, 1, vec![first(), x]);
    let mut pat = blank(2);
    pat.recalls = vec![recall(2, 1); 2];
    let ask = |t| {
        let mut c = row(t, "x");
        c.recalls.push(Recall {
            scope: c.scope.clone(),
            episode: "mem1".into(),
            ..recall(t, 2)
        });
        c
    };
    deny(&mut a, pat.at, vec![ask(2), pat.clone()], Error::Recall);
    let s = &advance(&mut a, 2, vec![pat]).originals["pat"];
    close(s.audit.impulse[0], 0.2 * 0.75);
    close(s.audit.confidence_impulse[0], 0.2);
    assert!(s.audit.deliveries[1].duplicate);
    advance(&mut a, 3, group(3, 0..64));
    let mut a = restored(&a);
    for t in 4..301 {
        advance(&mut a, t, vec![]);
    }
    deny(&mut a, blank(301).at, vec![ask(301)], Error::Recall);
    let mut wrong = ask(301);
    wrong.recalls[0].event_id = "e1".into();
    deny(&mut a, wrong.at, vec![wrong], Error::Recall);
    let mut wrong = ask(301);
    wrong.recalls[0].episode = "alien".into();
    deny(&mut a, wrong.at, vec![wrong], Error::Recall);
    let mut c = blank(301);
    c.recalls.push(recall(2, 1));
    let s = &advance(&mut a, 301, vec![c]).originals["pat"];
    assert_eq!(s.audit.impulse, [0.; 12]);
    assert_eq!(s.audit.confidence_impulse, [0.; 12]);
    assert!(s.audit.deliveries[0].duplicate);
    assert_eq!(s.audit.deliveries[0].first_at, blank(2).at);
    let s = &advance(&mut a, 302, vec![ask(302)]).originals["x"];
    close(s.audit.impulse[0], 0.15);
    close(s.audit.confidence_impulse[0], 0.2);
    assert_eq!(s.audit.impulse[1..], [0.; 11]);
    assert_eq!(s.beliefs[0].count, 1);
}
