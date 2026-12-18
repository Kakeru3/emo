//! Public black-box controls for D-T08aa-01. All data is synthetic.
use emo_workspace_core::target_appraisal::{
    active_targets::{ACTIVE_CAPACITY, ActiveTargets, Identity, Population},
    *,
};
#[path = "target_appraisal/fixtures.rs"]
mod fixtures;
use fixtures::*;

#[path = "active_targets/population.rs"]
mod population;

fn individual() -> ActiveTargets {
    ActiveTargets::new(Identity::from(&scope()), profile()).unwrap()
}
fn row(step: u64, id: &str) -> Cycle {
    let mut c = blank(step);
    c.scope.target_ref = id.into();
    c
}
fn group(step: u64, range: std::ops::Range<usize>) -> Vec<Cycle> {
    range.map(|i| row(step, &format!("t{i:02}"))).collect()
}
fn advance(a: &mut ActiveTargets, t: u64, rows: Vec<Cycle>) -> &Population {
    a.advance(blank(t).at, rows).unwrap()
}
fn restored(a: &ActiveTargets) -> ActiveTargets {
    let saved = a.save().unwrap();
    let b = ActiveTargets::restore(&saved.0, &saved.1).unwrap();
    assert_eq!(a.state(), b.state());
    assert_eq!(a.journal(), b.journal());
    assert_eq!(b.save().unwrap(), saved);
    b
}
#[track_caller]
fn deny(a: &mut ActiveTargets, at: Stamp, rows: Vec<Cycle>, expected: Error) {
    let saved = a.save().unwrap();
    assert_eq!(a.advance(at, rows).unwrap_err(), expected);
    assert_eq!(a.save().unwrap(), saved);
}
fn negative_response(step: u64, target: &str, id: u64) -> Observation {
    let mut o = body(step, id);
    o.scope.target_ref = target.into();
    let pair = o.body.as_mut().unwrap();
    pair.before.scope = o.scope.clone();
    pair.after.scope = o.scope.clone();
    let mut r = response(&o, Answer::Negative);
    r.key.person = target.into();
    o.response = Some(r);
    o
}
fn first() -> Cycle {
    let mut c = issuing(1);
    c.observations.push(negative_response(1, "pat", 1));
    c
}
fn late(id: u64) -> Observation {
    let mut o = result(11, 1, id);
    o.received = time(12);
    o
}
fn with_options(t: u64, id: &str) -> Cycle {
    let mut c = row(t, id);
    let mut a = options(t);
    a.origin.scope = c.scope.clone();
    for x in &mut a.candidates {
        x.payload_id.push_str(&format!(".{id}"));
    }
    c.alternatives = Some(a);
    c
}

#[test]
fn ac1_consecutive_single_target_matches_every_state_history_and_refusal() {
    let mut many = individual();
    let mut one = engine();
    for t in 1..=14 {
        let mut c = if t == 1 { first() } else { blank(t) };
        c.alternatives.get_or_insert_with(|| options(t));
        c.goals.push(goal(
            t,
            if t == 1 { 1. } else { 0.5 },
            (t == 2).then_some(2),
        ));
        c.commitments.push(promise(
            t,
            terms("p", Basis::AiLogical, 1500),
            1.,
            Some(0.5),
        ));
        match t {
            2 => c
                .observations
                .extend([event(2, 2), negative_response(1, "pat", 1)]),
            12 | 13 => c.observations.push(late(3)),
            _ => (),
        }
        if t >= 13 {
            c.recalls.push(recall(13, 1));
        }
        if t == 12 {
            let mut bad = c.clone();
            bad.observations[0]
                .feedback
                .as_mut()
                .unwrap()
                .prediction
                .action_id = "unknown".into();
            reject(&mut one, bad.clone(), Error::Forecast);
            deny(&mut many, c.at, vec![bad], Error::Forecast);
        }
        let single = one.advance(c.clone()).unwrap();
        let state = advance(&mut many, t, vec![c]);
        assert_eq!(state.originals["pat"], *single);
        assert_eq!(state.active[0], single.projection);
        assert_eq!(state.next, single.audit.next);
        assert_eq!(state.weights, single.weights);
        assert!(many.inputs("pat").eq(one.inputs()));
        if [2, 12].contains(&t) {
            one = reopen(&one);
            many = restored(&many);
        }
    }
}

#[path = "active_targets/decay.rs"]
mod decay;

fn commitment(t: u64, owner: &str, id: &str, due_ms: u64, probability: Option<f32>) -> Commitment {
    let mut x = promise(t, terms(id, Basis::AiLogical, due_ms), 1., probability);
    x.scope.target_ref = owner.into();
    x.counterparties[0] = owner.into();
    x.required_authorizers[1] = owner.into();
    x.agreement.as_mut().unwrap().proposed_by = owner.into();
    x
}

#[path = "active_targets/bindings.rs"]
mod bindings;
#[path = "active_targets/history.rs"]
mod history;
#[path = "active_targets/recovery.rs"]
mod recovery;
#[path = "active_targets/validation.rs"]
mod validation;
#[path = "active_targets/weights.rs"]
mod weights;
