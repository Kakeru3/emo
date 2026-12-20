use super::super::{contract::Purpose, input::History, tests::registry};
use super::*;
use burn::{nn::LinearConfig, tensor::Device};
use emo_training_data::{Action::*, Kind, Teacher};

fn world(history: u32) -> World {
    let reg = registry();
    let grant = reg
        .issue(reg.entry(Kind::Long, history).unwrap(), Purpose::Observe)
        .unwrap();
    World::new(&grant).unwrap()
}

#[test]
fn ordered_preparation_requires_its_own_history_and_is_consumed_only_on_yes() {
    for pair in PAIRS {
        for condition in 0..4 {
            let rule = Rule { pair, condition };
            let mut p = Partner::default();
            assert_eq!(p.clone().reserve(1, 2).answer, Some(false));
            assert!(!willing(&rule, [pair[1], pair[0]], condition));
            assert!(!willing(&rule, pair, (condition + 1) % 4));
            assert!(!p.see(&rule, pair[0]));
            assert!(!p.ready);
            assert!(p.see(&rule, pair[1]));
            assert_eq!(p.clone().reserve(2, 2).answer, Some(false));
            assert!(p.mark(&rule, condition));
            for (i, reply) in [None, Some(false), Some(true), Some(false)]
                .into_iter()
                .enumerate()
            {
                assert_eq!(p.reserve(10 + 10 * i as u64, i as u64).answer, reply);
                assert_eq!((p.ready, p.history), (i < 2, i < 2));
                p.pending = None;
            }
        }
    }
}

#[test]
fn rejected_and_unseen_actions_do_not_prepare_and_an_offer_cannot_complete_itself() {
    let mut w = world(0);
    w.advance(Some(Work), [3; 12]);
    for missing in [0, 7] {
        let mut draws = [3; 12];
        draws[missing] = 0;
        let r = w.advance(Some(Explore), draws);
        assert!(!r.audit.seen);
    }
    let r = w.advance(Some(Cooperate), [3; 12]);
    assert!(r.audit.prepared);
    assert_eq!(r.audit.reserved, Some(false));
    assert_eq!(w.partner.previous, Some(Cooperate));
}

#[test]
fn both_witnesses_needed_and_unheard_declines_do_not_satisfy_history() {
    let w = world(0);
    for i in [6, 7] {
        let mut draws = [3; 12];
        draws[i] = 0;
        let mut trial = w.clone();
        let r = trial.advance(Some(Work), draws);
        assert!(r.audit.completed && !r.audit.matched && !trial.partner.history)
    }
    let mut w = world(1);
    w.tick = 13;
    let r = w.advance(Some(Ask), [1; 12]);
    assert_eq!(r.audit.reserved, Some(false));
    w.advance(None, [1; 12]);
    assert_eq!(w.advance(None, [1; 12]).audit.spoken, Some((14, false)));
    assert!(!w.partner.history);
    let mut draws = [1; 12];
    draws[9] = 0;
    let mut quiet = w.clone();
    let r = quiet.advance(None, draws);
    assert!(r.obs.partner_response.is_none() && !quiet.partner.history);
    let r = w.advance(None, [1; 12]);
    assert_eq!(
        (r.obs.partner_response, r.facts.reply_to, r.audit.matched),
        (Some(false), Some(14), true)
    );
}

#[test]
fn private_reservation_and_speech_do_not_change_input_or_label_before_hearing() {
    let mut w = world(0);
    w.partner.ready = true;
    w.partner.history = true;
    let mut worlds = [w.clone(), w.clone(), w];
    let d = &Device::flex();
    let projection = LinearConfig::new(32, 128).init(d);
    let mut history = History::new("test-only".into());
    for t in 1..=3 {
        let samples: Vec<_> = worlds
            .iter_mut()
            .enumerate()
            .map(|(i, w)| {
                let mut draws = [3; 12];
                draws[8] = i as u64;
                history.sample(t, w.advance(Some(Ask), draws)).unwrap()
            })
            .collect();
        if t == 1 {
            assert!(samples[0].audit.reserved_silence);
            assert_eq!(samples[1].audit.reserved, Some(false));
            assert_eq!(samples[2].audit.reserved, Some(true));
        }
        let mut vectors = Vec::new();
        for s in &samples {
            let slots = history.slots(s).unwrap();
            let (input, _) = history.project(s, slots, &projection, d).unwrap();
            vectors.push(input.vector);
            assert_eq!(s.chain, samples[0].chain);
            assert_eq!(
                Teacher::from(s.obs.clone()),
                Teacher::from(samples[0].obs.clone())
            );
        }
        assert!(vectors.windows(2).all(|pair| pair[0] == pair[1]));
        history.observe(&samples[0]);
    }
    assert_eq!(
        worlds.map(|mut w| w.advance(None, [3; 12]).obs.partner_response),
        [None, Some(false), Some(true)]
    );
}

#[test]
fn one_joint_result_only_after_explicit_yes_and_confirmed_task_then_revisit() {
    let mut w = world(0);
    for _ in 1..=13 {
        w.advance(None, [3; 12]);
    }
    assert!(!w.observer.together);
    assert_eq!(w.observer.last_notice, Some(Notice::HeardRiver));
    w.partner.ready = true;
    w.partner.history = true;
    let first = w.advance(None, [3; 12]);
    assert_eq!(first.audit.reserved, Some(true));
    assert!(first.facts.reunited);
    w.advance(None, [3; 12]);
    let heard_later = w.advance(None, [3; 12]);
    assert_eq!(heard_later.audit.spoken, Some((14, true)));
    assert!(heard_later.facts.corrected);
    let mut unheard = w.clone();
    let mut draws = [3; 12];
    draws[9] = 0;
    assert_eq!(unheard.advance(None, draws).obs.partner_response, None);
    let yes = w.advance(None, [3; 12]);
    assert_eq!(
        (
            yes.obs.partner_response,
            yes.obs.observed_shared_completions
        ),
        (Some(true), 0)
    );
    for _ in 18..=19 {
        for trial in [&mut w, &mut unheard] {
            let x = trial.advance(None, [3; 12]);
            assert_eq!(x.facts.joint, None);
            assert_eq!(x.audit.reserved, None);
        }
    }
    assert_eq!(unheard.advance(None, [3; 12]).facts.joint, None);
    let mut hidden = [3; 12];
    hidden[10] = 0;
    assert_eq!(w.clone().advance(None, hidden).facts.joint, None);
    let mut interrupted = [3; 12];
    interrupted[5] = 0;
    assert_eq!(
        w.clone().advance(None, interrupted).facts.joint,
        Some((14, false))
    );
    let r = w.advance(None, [3; 12]);
    assert_eq!(
        (r.obs.action, r.facts.joint, r.audit.reserved),
        (Cooperate, Some((14, true)), None)
    );
    let r = w.advance(Some(Ask), [1; 12]);
    assert!(r.audit.reserved.is_some() && r.facts.joint.is_none());
    for _ in 22..70 {
        w.advance(None, [1; 12]);
    }
    let r = w.advance(None, [1; 12]);
    assert!(r.facts.revisited && r.obs.action == Explore && !w.observer.revisit);
    assert_eq!(r.obs.observed_shared_completions, 1);
}

#[test]
fn agreement_revision_and_delayed_ledger_never_infer_missed_from_silence() {
    let mut a = None;
    assert_eq!(promise(&mut a, 1, 1, false, false), Some(Promise::Awaiting));
    assert_eq!(a.unwrap().deadline, 66);
    assert_eq!(promise(&mut a, 19, 19, false, true), None);
    assert_eq!(
        promise(&mut a, 20, 20, false, false),
        Some(Promise::Awaiting)
    );
    assert_eq!(a.unwrap().deadline, 81);
    for t in 21..81 {
        assert_eq!(promise(&mut a, t, t, false, true), None);
        assert_eq!(a.unwrap().known, Promise::Awaiting);
    }
    let mut kept = a;
    assert_eq!(promise(&mut kept, 81, 81, true, true), Some(Promise::Kept));
    assert_eq!(promise(&mut a, 81, 81, false, false), None);
    assert_eq!(promise(&mut a, 82, 82, true, false), None);
    assert_eq!(promise(&mut a, 121, 1, true, false), None);
    assert_eq!(a.unwrap().start, 1);
    assert_eq!(promise(&mut a, 122, 2, true, true), Some(Promise::Missed));
    assert_eq!(promise(&mut a, 123, 3, true, true), None);
}

#[test]
fn old_effect_survives_rejection_and_saturates_after_costs() {
    let mut b = world(0).body;
    b.food = 0;
    assert!(!b.step(2, Eat, true).accepted);
    b.food = 1;
    b.nutrition = 999;
    assert!(b.step(7, Eat, true).accepted);
    assert_eq!(b.food, 0);
    assert!(!b.step(8, Rest, true).accepted);
    assert_eq!(b.step(9, Eat, true).effect, None);
    let r = b.step(10, Rest, false);
    assert_eq!(
        (r.accepted, r.nutrition, r.effect, r.saturated),
        (false, 1000, Some((7, Eat)), [true, false])
    );
    assert!(!b.step(16, Rest, true).accepted);
    assert!(b.step(17, Rest, true).accepted);
    b.nutrition = 0;
    b.fatigue = 10;
    let r = b.step(20, Rest, true);
    assert_eq!(
        (r.nutrition, r.fatigue, r.effect, r.saturated),
        (0, 0, Some((17, Rest)), [true, true])
    );
    assert_eq!(b.step(21, Explore, true).effect, None);
    b.fatigue = 1000;
    assert!(!b.step(24, Explore, false).saturated[1]);
    assert!(b.step(32, Explore, true).saturated[1]);
    assert_eq!(b.step(121, Work, true).food, 3);
}

#[test]
fn receipt_measurement_and_execution_have_separate_masks() {
    let mut w = world(0);
    for index in [4, 1, 2, 0] {
        let mut draws = [3; 12];
        draws[index] = 0;
        let r = w.clone().advance(Some(Eat), draws);
        assert_eq!(r.audit.accepted, index != 0);
        assert_eq!(r.obs.receipt, (index != 4).then_some(index != 0));
        assert_eq!(r.obs.nutrition.is_some(), index != 1);
        assert_eq!(r.obs.fatigue.is_some(), index != 2);
    }
    let mut draws = [3; 12];
    draws[4] = 0;
    let first = w.advance(Some(Eat), draws);
    assert!(first.audit.accepted);
    w.advance(None, [3; 12]);
    w.advance(None, [3; 12]);
    draws[1] = 0;
    let end = w.advance(None, draws);
    assert_eq!(
        (end.audit.effect, end.obs.nutrition),
        (Some((1, Eat)), None)
    );
}

#[test]
fn pending_body_and_partner_cross_the_scene_boundary() {
    let mut w = world(0);
    for _ in 1..1199 {
        w.step().unwrap();
    }
    let before = w.rng;
    let old = w.body.nutrition;
    let r = w.advance(Some(Eat), [3; 12]);
    assert!(r.audit.accepted);
    let r = w.advance(Some(Ask), [1; 12]);
    assert_eq!(r.obs.scene, Scene::Work);
    assert_eq!(w.partner.pending.unwrap().request, 1200);
    let r = w.step().unwrap();
    assert_ne!(w.rng, before);
    assert_eq!(r.obs.scene, Scene::Shared);
    assert_eq!(w.partner.pending.unwrap().request, 1200);
    assert_eq!(w.body.due, Some((1199, Eat)));
    let r = w.step().unwrap();
    assert_eq!(r.audit.spoken, Some((1200, false)));
    assert_eq!(r.audit.effect, Some((1199, Eat)));
    assert_eq!(r.audit.nutrition, (old - 1 + 12).min(1000));
}
