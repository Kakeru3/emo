use super::*;

fn softmax(pressure: [f64; 8]) -> [f64; 8] {
    let raw = pressure.map(|x| x.exp() * 0.125);
    let total = raw.iter().sum::<f64>();
    raw.map(|x| x / total)
}

fn weights(a: &ActiveTargets, expected: [Option<f64>; 5]) -> [f64; 8] {
    let batch = a.journal().last().unwrap();
    let w = &batch.weights;
    let s = &w.signals;
    assert_eq!(w.previous_at, blank(batch.at.core_step - 1).at);
    assert_eq!(w.learned, [0.125; 8]);
    let signals = [
        s.approach_pull,
        s.obligation_gap,
        s.commitment_urgency,
        s.project_urgency,
        s.project_block,
    ];
    let terms = [
        (4, "approach_pull"),
        (5, "obligation_gap"),
        (5, "commitment_urgency"),
        (7, "project_urgency"),
        (7, "project_block"),
    ];
    for ((actual, value), (axis, name)) in signals.into_iter().zip(expected).zip(terms) {
        assert_eq!(
            w.missing_terms[axis].iter().any(|k| k == name),
            value.is_none()
        );
        match value {
            None => assert_eq!(actual, None),
            Some(0.) => assert_eq!(actual, Some(0.)),
            Some(x) => close(actual.unwrap(), x),
        }
    }
    let [approach, gap, commitment, project, block] = expected.map(|v| v.unwrap_or_default());
    let pressure = [
        -0.2,
        -0.2,
        -0.25,
        0.,
        approach - 0.25,
        (gap + commitment - 0.25).min(1.),
        -0.25,
        (project + block - 0.25).min(1.),
    ];
    let predicted = softmax(pressure);
    for j in 0..8 {
        close(w.pressure[j], pressure[j]);
        close(w.current[j], predicted[j]);
    }
    assert_eq!(a.state().weights, w.current);
    for id in batch.evaluated.keys() {
        assert_eq!(a.state().originals[id].audit.weights.as_ref(), Some(w));
    }
    predicted
}

fn job(t: u64, cause: Option<u64>) -> ActiveGoal {
    let mut g = goal(t, if t == 1 { 0.875 } else { 0.375 }, cause);
    g.terms.deadline.as_mut().unwrap().due_ms = 5200;
    g.prediction.as_mut().unwrap().terms = g.terms.clone();
    g
}

fn sequence(engage: f32, reverse: bool) -> ActiveTargets {
    let mut a = individual();
    let mut issued = first();
    issued.goals.push(job(1, None));
    advance(&mut a, 1, vec![issued]);
    let w1 = weights(&a, [None; 5]);
    assert_eq!(
        a.state().originals["pat"].issued["act.1"].evaluation_weights,
        [0.125; 8]
    );
    for t in 2..10 {
        advance(&mut a, t, vec![]);
    }
    let mut rows = group(10, 0..63);
    let mut z = with_options(10, "z");
    z.alternatives.as_mut().unwrap().candidates[1].axes = axes([engage; 8]);
    // z supplies max approach and urgency, but has no known gap.
    z.commitments
        .push(commitment(10, "z", "urgent", 1100, None));
    rows.push(z);
    let mut pat = blank(10);
    pat.goals.push(job(10, Some(2)));
    pat.observations.push(event(10, 2));
    pat.commitments
        .push(commitment(10, "pat", "delivery", 1400, Some(0.5)));
    let mut goal = job(10, None);
    goal.prediction = None;
    for r in &mut rows {
        r.goals.push(goal.clone());
    }
    rows.push(pat);
    if reverse {
        rows.reverse();
    }
    let at10 = advance(&mut a, 10, rows);
    assert_eq!(at10.archived, ["z"]);
    assert_eq!(at10.originals["z"].audit.next.obligation_gap, None);
    assert_eq!(at10.originals["t00"].audit.next.obligation_gap, Some(0.));
    assert_eq!(at10.originals["pat"].audit.next.project_block, Some(0.375));
    let w10 = weights(&a, [None; 5]);
    let mut c = with_options(11, "t00");
    c.alternatives.as_mut().unwrap().issue = issuing(11).alternatives.unwrap().issue;
    advance(&mut a, 11, vec![c, with_options(11, "t01")]);
    let pull = (f64::from(engage) + 0.5) * 0.5;
    let w11 = weights(
        &a,
        [Some(pull), Some(0.3), Some(0.9), Some(0.2), Some(0.375)],
    );
    let saved = &a.state().originals["t00"].issued["act.11"];
    assert_eq!(saved.weights, a.state().weights);
    assert_eq!(saved.evaluation_weights, a.journal()[9].weights.current);
    assert_ne!(saved.weights, saved.evaluation_weights);
    for id in ["t00", "t01"] {
        utility(&a.state().originals[id], w10);
    }
    let mut returning = with_options(12, "pat");
    returning.observations.push(late(3));
    let mut rows = vec![returning, with_options(12, "z"), with_options(12, "new")];
    if reverse {
        rows.reverse();
    }
    advance(&mut a, 12, rows);
    let population = a.state();
    for id in ["pat", "z", "new"] {
        utility(&population.originals[id], w11);
    }
    let pat = &population.originals["pat"];
    let err = pat.audit.deliveries[0].recent_prediction_error.unwrap();
    let expected = -(w11[0] + w11[1]) / 2.;
    close(err, expected);
    for wrong in [w1, w10, population.weights] {
        assert!((expected + (wrong[0] + wrong[1]) / 2.).abs() > 0.000005);
    }
    let feedback = pat.audit.deliveries[0].feedback.as_ref().unwrap();
    assert_eq!(feedback.issued_weights, pat.issued["act.1"].weights);
    assert_eq!(feedback.issued_weights, a.journal()[0].weights.current);
    assert!(a.journal()[11].evaluated["z"].was_archived);
    assert_eq!(
        a.journal()[11].weights.previous,
        a.journal()[10].weights.current
    );
    a
}

fn utility(s: &State, w: [f64; 8]) {
    let gain = w[0] + w[1] * 0.5 + w[4] * 0.5 + w[6];
    let loss = (w[2] + w[5]) * 0.5;
    let e = &s.audit.prospects.utilities[1];
    close(e.gain, gain);
    close(e.loss, loss);
    close(e.u.unwrap(), gain - loss);
    close(s.projection.current.values.anticipated_gain, gain);
    close(s.projection.current.values.anticipated_loss, loss);
}

#[test]
fn ac3_shared_weights_intervention_reaches_next_choice_then_fresh_and_returning_rows() {
    let high = sequence(0.5, false);
    let low = sequence(-0.5, false);
    assert_eq!(high.save().unwrap(), sequence(0.5, true).save().unwrap());
    assert_eq!(high.journal()[9].weights, low.journal()[9].weights);
    assert_ne!(
        high.journal()[10].weights.current,
        low.journal()[10].weights.current
    );
    assert_eq!(high.state().weights, low.state().weights);
    for id in ["pat", "z", "new"] {
        let e = |a: &ActiveTargets| a.state().originals[id].audit.prospects.utilities[1].u;
        assert_ne!(e(&high), e(&low));
    }
}

#[test]
fn ac3_missing_known_zero_and_empty_prior_are_separate() {
    let mut a = individual();
    advance(&mut a, 1, vec![blank(1)]);
    weights(&a, [None; 5]);
    let mut row = blank(2);
    row.commitments
        .push(commitment(2, "pat", "pending", 3000, None));
    advance(&mut a, 2, vec![row]);
    weights(&a, [None, Some(0.), None, None, None]);
    advance(&mut a, 3, vec![]);
    weights(&a, [None, None, Some(0.), None, None]);
    advance(&mut a, 4, vec![blank(4)]);
    weights(&a, [None; 5]);
}
