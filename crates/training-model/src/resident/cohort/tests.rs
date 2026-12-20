use super::{
    audit::Input,
    contract::Purpose,
    input::History,
    stream::{Cursor, usage},
    world::Record,
    *,
};
use burn::{
    nn::{Linear, LinearConfig},
    tensor::{Device, Tensor},
};
use cycle_encoder::Content;
use emo_training_data::{Action, Kind, Observation, Promise, Scene, Split};
use serde_json::{Value, json};

pub(super) fn registry() -> Registry {
    let (raw, pin) = Registry::manifest().unwrap();
    Registry::open(&raw, &pin).unwrap()
}

#[test]
fn roster_strict_bytes_and_legacy_identity_are_not_a_grant() {
    let (raw, pin) = Registry::manifest().unwrap();
    let before = usage();
    assert!(Registry::open(&raw, "").is_err());
    let mut extra = raw.clone();
    extra.push(b' ');
    assert!(Registry::open(&extra, &pin).is_err());
    assert!(Registry::open(&extra, &sha(&extra)).is_err());
    let text = std::str::from_utf8(&raw).unwrap();
    for replacement in [
        "-0",
        "-1",
        "+0",
        "00",
        "0.0",
        "18446744073709551616",
        "0,\"history\":0",
    ] {
        let bad = text.replacen("\"history\":0", &format!("\"history\":{replacement}"), 1);
        assert_ne!(bad, text);
        assert!(Registry::open(bad.as_bytes(), &sha(bad.as_bytes())).is_err());
    }
    let mut bad: Value = decode(&raw).unwrap();
    bad["unexpected"] = json!(1);
    let invalid = encode(&bad).unwrap();
    assert!(Registry::open(&invalid, &sha(&invalid)).is_err());
    for k in ["rule", "seed", "generation", "id", "split"] {
        let mut bad: Value = decode(&raw).unwrap();
        bad["entries"][800].as_object_mut().unwrap().remove(k);
        let invalid = encode(&bad).unwrap();
        assert!(Registry::open(&invalid, &sha(&invalid)).is_err());
    }
    for bad in [Vec::new(), vec![b'a'; CAP + 1], vec![0xff]] {
        assert!(Registry::open(&bad, &sha(&bad)).is_err());
    }
    assert_eq!(before, usage());
}

#[test]
fn all_unassigned_and_mutated_grants_fail_before_initialization() {
    let r = registry();
    let before = usage();
    assert_eq!(r.check_reservations().unwrap(), 1040);
    for id in r
        .entries()
        .iter()
        .filter(|entry| entry.split != Split::Train)
    {
        assert!(r.rows(id).is_err() && r.observations(id).is_err());
        let mut fake = id.clone();
        fake.split = Split::Train;
        fake.rule = r.entry(Kind::Long, 0).unwrap().rule;
        assert!(r.rows(&fake).is_err() && r.observations(&fake).is_err());
        assert!(r.restore_observations(id, b"{}", "").is_err());
        assert!(r.restore_rows(id, b"{}", "").is_err());
        assert!(Cursor::replay(&r, id, b"{}", "", "").is_err());
        assert!(independent::Stream::new(id).is_err());
    }
    assert!(r.entry(Kind::Short, 1000).is_err());
    assert!(r.entry(Kind::Long, 40).is_err());
    assert!(r.entry(Kind::Long, u32::MAX).is_err());
    let real = r.entry(Kind::Long, 0).unwrap();
    assert!(r.issue(real, Purpose::Forecast).is_err());
    assert!(r.issue(real, Purpose::Replay).is_err());
    assert!(
        r.issue(r.entry(Kind::Long, 5).unwrap(), Purpose::Fit)
            .is_err()
    );
    for field in 0..10 {
        let mut bad = real.clone();
        match field {
            0 => bad.history = 40,
            1 => bad.family = 2,
            2 => bad.ticks = 200,
            3 => bad.rule.as_mut().unwrap().pair.reverse(),
            4 => bad.generation = emo_training_data::FORMAT.into(),
            5 => bad.scene = Scene::Shared,
            6 => bad.seed += 1,
            7 => bad.kind = Kind::Short,
            8 => bad.id = "long-00".into(),
            _ => bad.split = Split::Validation,
        }
        assert!(r.rows(&bad).is_err() && r.observations(&bad).is_err());
        assert!(r.issue(&bad, Purpose::Fit).is_err());
    }
    assert_ne!(r.input_schema_digest(), sha(cycle_encoder::PROFILE));
    assert_eq!(usage(), before);
}

#[test]
fn raw_and_observation_checkpoints_reconstruct_positions_and_boundaries() {
    let registry = registry();
    let id = registry.entry(Kind::Short, 0).unwrap();
    let mut rows = registry.rows(id).unwrap();
    let mut ordinary = registry.observations(id).unwrap();
    for tick in 0..=1200 {
        let copies = if [0, 1, 199, 200, 599, 600, 1190, 1191, 1199, 1200].contains(&tick) {
            let (a, p) = rows.checkpoint().unwrap();
            let (b, q) = ordinary.checkpoint().unwrap();
            let mut labeled = registry.restore_rows(id, &a, &p).unwrap();
            let mut plain = registry.restore_observations(id, &b, &q).unwrap();
            assert_eq!(labeled.checkpoint().unwrap(), (a, p));
            assert_eq!(plain.checkpoint().unwrap(), (b, q));
            Some((labeled.read().unwrap(), plain.read().unwrap()))
        } else {
            None
        };
        let a = rows.read().unwrap();
        let b = ordinary.read().unwrap();
        if let Some((labeled, plain)) = copies {
            assert_eq!(a, labeled);
            assert_eq!(b, plain);
        }
        if tick == 1200 {
            assert!(a.is_none() && b.is_none());
            assert!(rows.read().unwrap().is_none());
            continue;
        }
        let (sample, row) = a.unwrap();
        assert_eq!(b.as_ref(), Some(&sample));
        assert_eq!(row.tick, tick + 1);
        assert_eq!(row.future[0].observed.is_some(), tick < 1190);
        assert_eq!(row.mid_update, (tick + 1).is_multiple_of(10));
        assert_eq!(row.slow_update, (tick + 1).is_multiple_of(600));
    }
}

#[test]
fn changed_clock_position_and_rehashed_world_are_rejected() {
    let r = registry();
    let id = r.entry(Kind::Short, 0).unwrap();
    let mut rows = r.rows(id).unwrap();
    rows.read().unwrap();
    let (raw, pin) = rows.checkpoint().unwrap();
    let before = usage();
    assert!(r.restore_rows(id, &raw, "").is_err());
    assert!(
        r.restore_rows(r.entry(Kind::Short, 1).unwrap(), &raw, &pin)
            .is_err()
    );
    assert!(r.restore_observations(id, &raw, &pin).is_err());
    for (k, v) in [
        ("id", json!("normal-short-0-0")),
        ("method", json!("branch")),
        ("consumed", json!([1197, pin])),
        ("generation", json!(emo_training_data::FORMAT)),
        ("role", json!("observe")),
        ("tick", json!(1201)),
        ("limit", json!(1199)),
        ("ahead", json!([11, 51, 301, 1199, 1200])),
        ("sim_ms", json!(99)),
        ("state", json!("")),
        ("parent", json!(r.entry(Kind::Short, 1).unwrap())),
        ("registry", json!(pin)),
    ] {
        let mut invalid: Value = decode(&raw).unwrap();
        invalid[k] = v;
        let body = encode(&invalid).unwrap();
        assert!(r.restore_rows(id, &body, &sha(&body)).is_err(), "{k}");
    }
    assert_eq!(usage(), before);
    for k in ["chain", "state", "binding"] {
        let mut invalid: Value = decode(&raw).unwrap();
        invalid[k] = json!(pin);
        let body = encode(&invalid).unwrap();
        assert!(r.restore_rows(id, &body, &sha(&body)).is_err(), "{k}");
    }
    for k in ["chain", "state", "binding", "consumed"] {
        let mut invalid: Value = decode(&raw).unwrap();
        invalid.as_object_mut().unwrap().remove(k);
        let body = encode(&invalid).unwrap();
        assert!(
            r.restore_rows(id, &body, &sha(&body)).is_err(),
            "missing {k}"
        );
    }
    // A coherent set of metadata fields, still bound to the old position.
    let mut moved: Value = decode(&raw).unwrap();
    moved["id"] = json!("normal-short-0-0");
    moved["tick"] = json!(0);
    moved["sim_ms"] = json!(0);
    moved["ahead"] = json!([10, 50, 300, 1200, 1200]);
    let body = encode(&moved).unwrap();
    assert!(r.restore_rows(id, &body, &sha(&body)).is_err());

    let other = r.entry(Kind::Short, 1).unwrap();
    let mut moved: Value = decode(&raw).unwrap();
    moved["id"] = json!("normal-short-1-1");
    moved["parent"] = json!(other);
    let body = encode(&moved).unwrap();
    assert!(r.restore_rows(other, &body, &sha(&body)).is_err());
    assert_eq!(usage(), before);
}

#[test]
fn observation_only_has_no_lookahead_and_read_failure_poisons_stream() {
    let r = registry();
    let id = r.entry(Kind::Short, 0).unwrap();
    let before = usage();
    let mut c = Cursor::open(r.issue(id, Purpose::Observe).unwrap()).unwrap();
    assert!(
        c.advance::<()>(|_, _| Err("forced read failure".into()))
            .is_err()
    );
    assert!(c.state().is_err());
    assert!(c.advance(|_, _| Ok(())).is_err());
    assert_eq!(usage().lookahead, before.lookahead);
    assert_eq!(usage().steps, before.steps + 1);
    assert_eq!(usage().initialized, before.initialized + 1);
}

// Deliberate controls. These are not a source of rows for training.
fn fixture() -> Record {
    Record {
        obs: Observation {
            scene: Scene::Work,
            nutrition: None,
            fatigue: None,
            project_progress: None,
            known_promise: None,
            observed_promise_event: None,
            notice: None,
            last_notice: None,
            project_epoch: None,
            partner_response: None,
            task_succeeded: None,
            action: Action::Eat,
            receipt: None,
            observed_shared_completions: 0,
            observed_replies: 0,
        },
        facts: Facts::default(),
        audit: Trace::default(),
    }
}
fn project(h: &History, s: &Sample, m: &Linear, d: &Device) -> Input {
    h.project(s, h.slots(s).unwrap(), m, d).unwrap().0
}
fn changed(a: &Input, b: &Input) -> Vec<usize> {
    a.vector
        .iter()
        .zip(&b.vector)
        .enumerate()
        .filter_map(|(i, (x, y))| (x != y).then_some(i))
        .collect()
}

#[test]
fn masked_receipt_absence_and_changed_identifiers_do_not_reach_any_value() {
    let d = &Device::flex();
    let m = LinearConfig::new(32, 128).init(d);
    for nutrition in [Some(149), Some(150), None] {
        let mut previous = None;
        for (i, status) in [None, Some(false), Some(true)].into_iter().enumerate() {
            let h = History::new(format!("different-person-{i}"));
            let mut rec = fixture();
            rec.obs.nutrition = nutrition;
            rec.obs.receipt = status;
            rec.audit.rng_end = i as u64;
            let s = h.sample(1, rec).unwrap();
            let input = project(&h, &s, &m, d);
            assert_eq!(input.sample.obs.receipt, status);
            assert_eq!(input.tokens.len(), usize::from(nutrition.is_some()));
            assert_eq!(input.vector[508..510], [0, 0]);
            assert_eq!(input.reads.len(), 3 + usize::from(nutrition.is_some()));
            if let Some(p) = previous {
                assert!(changed(&p, &input).is_empty())
            }
            previous = Some(input);
        }
    }
}

#[test]
fn reply_and_joint_outcome_affect_only_their_prior_slots() {
    let d = &Device::flex();
    let m = LinearConfig::new(32, 128).init(d);
    let stages = |reply, joint| {
        let mut h = History::new("control".into());
        let mut row = fixture();
        row.obs.partner_response = reply;
        row.facts.joint = joint;
        let s = h.sample(1, row).unwrap();
        let now = project(&h, &s, &m, d);
        h.observe(&s);
        let later = project(&h, &h.sample(2, fixture()).unwrap(), &m, d);
        (now, later)
    };
    let (yes, remembered) = stages(Some(true), None);
    let (no, declined) = stages(Some(false), None);
    assert_eq!(yes.vector, no.vector);
    assert_eq!(changed(&remembered, &declined), [360]);
    assert_eq!(declined.vector[360..362], [0, 1f32.to_bits()]);
    let (joint_a, a) = stages(None, Some((0, true)));
    let (joint_b, b) = stages(None, Some((0, false)));
    let (_, unknown) = stages(None, None);
    assert_eq!(joint_a.vector, joint_b.vector);
    assert_eq!(changed(&a, &b), [322]);
    assert_eq!(changed(&a, &unknown), [322, 323]);
    assert_eq!(changed(&b, &unknown), [323]);
    assert_eq!(b.vector[322..324], [0, 1f32.to_bits()]);
}

#[test]
fn action_mean_needs_prior_admission_and_two_observed_endpoints() {
    for missing in [None, Some(1), Some(2), Some(11)] {
        let mut h = History::new("control".into());
        for t in 1..=12 {
            let mut r = fixture();
            if missing != Some(t) {
                r.obs.nutrition = Some(if t == 1 { 300 } else { 312 });
            }
            if t == 1 || (t == 2 && missing != Some(2)) {
                r.obs.receipt = Some(true);
            }
            let s = h.sample(t, r).unwrap();
            let slots = h.slots(&s).unwrap();
            let Content::Action(a) = &slots[4].content else {
                panic!("action")
            };
            assert_eq!(a[11], (missing.is_none() && t == 12).then_some(0.012f32));
            assert_eq!(a[9], Some(((t - 1) * 100) as f32));
            h.observe(&s);
        }
    }
}

#[test]
fn recall_reply_tie_joint_denominator_and_known_zero_masks() {
    let mut h = History::new("control".into());
    for t in 1..=9 {
        let mut r = fixture();
        r.facts.joint = Some((t - 1, t == 1 || t == 2));
        r.obs.nutrition = Some(0);
        if t == 9 {
            r.obs.partner_response = Some(true);
        }
        let s = h.sample(t, r).unwrap();
        h.observe(&s);
    }
    let mut r = fixture();
    r.obs.known_promise = Some(Promise::Awaiting);
    r.obs.nutrition = Some(0);
    let slots = h.slots(&h.sample(10, r).unwrap()).unwrap();
    let Content::Goals(g) = &slots[2].content else {
        panic!("goals")
    };
    assert_eq!(g[4][1], Some(0.125));
    assert_eq!(g[5][..2], [Some(1.), None]);
    let Content::Recall(mem) = &slots[3].content else {
        panic!("recall")
    };
    assert_eq!(mem.len(), 8);
    assert_eq!(mem[0].time_ms, mem[1].time_ms);
    assert_eq!(mem[0].signed_delta, Some(1.));
    assert_eq!(mem[1].signed_delta, Some(0.));
    assert_eq!(slots[1].content.local(1000).unwrap()[..2], [0., 1.]);
}

#[test]
fn forged_slots_foreign_history_future_and_invalid_components_are_rejected() {
    let mut h = History::new("control".into());
    let d = &Device::flex();
    let m = LinearConfig::new(32, 128).init(d);
    for t in [0, 2] {
        assert!(h.sample(t, fixture()).is_err());
    }
    let mut r = fixture();
    r.obs.nutrition = Some(1001);
    assert!(h.sample(1, r.clone()).is_err());
    r.obs.nutrition = Some(0);
    r.obs.project_progress = Some(0);
    for t in 1..=2 {
        let s = h.sample(t, r.clone()).unwrap();
        h.observe(&s);
    }
    let s = h.sample(3, r).unwrap();
    let mut bad = s.clone();
    bad.chain = sha(b"foreign");
    assert!(h.slots(&bad).is_err());
    for test in 0..18 {
        let mut slots = h.slots(&s).unwrap();
        let mut one = slots[1].clone();
        match test {
            0 => slots[0].prediction_use = None,
            1 => slots[0].source_ref.clear(),
            2 => slots[2].pass = 2,
            3 => slots[2].original_ms += 1,
            4 => slots[4].origin = cycle_encoder::Origin::Asserted,
            5 => slots.push(one),
            6 => slots.swap(1, 2),
            7 => slots.clear(),
            8 => slots.resize(17, one),
            9 => {
                if let Content::Action(a) = &mut slots[4].content {
                    a[14] = Some(1.)
                }
            }
            10 => {
                if let Content::Recall(m) = &mut slots[3].content {
                    m.reverse()
                }
            }
            11 => {
                if let Content::Recall(m) = &mut slots[3].content {
                    m[0].time_ms = Some(400)
                }
            }
            12 => {
                if let Content::Events(e) = &mut slots[0].content {
                    e.reverse()
                }
            }
            13 => {
                if let Content::Events(e) = &mut slots[0].content {
                    e[0].kind = "unknown".into()
                }
            }
            14..=16 => {
                if let Content::Body(b) = &mut one.content {
                    b[0] = Some([f32::NAN, -0., 1.1][test - 14]);
                }
                slots[1] = one;
            }
            _ => slots[1].id = 16,
        }
        assert!(h.project(&s, slots, &m, d).is_err(), "{test}");
    }
    assert!(input::bits(Tensor::zeros([512, 1], d), 512).is_err());
    assert!(input::bits(crate::tensor(&[f32::NAN], d), 1).is_err());
}
