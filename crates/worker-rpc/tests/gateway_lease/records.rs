use super::*;

fn reject(raw: Vec<u8>, error: Error) {
    let mut d = Data::new();
    d.s.plan.intent = raw;
    d.markers();
    assert_eq!(d.register().err(), Some(error));
}

#[test]
fn original_digest_and_strict_encoding_are_both_required() {
    let mut data = Data::new();
    let original = data.s.plan.intent.clone();
    let mut e = Envelope::decode(original.as_slice()).unwrap();
    e.payload_utf8_json.push(b' ');
    reject(e.encode_to_vec(), Error::Digest);
    e.payload_sha256 = sha256(&e.payload_utf8_json);
    e.schema_digest = sha256(b"wrong");
    reject(e.encode_to_vec(), Error::Digest);
    e.schema_digest = contracts().schema_digest(INTENT).unwrap().into();
    e.schema_id.push('x');
    reject(e.encode_to_vec(), Error::Envelope);
    reject([original.clone(), vec![40, 0]].concat(), Error::Wire);
    reject([original.clone(), original].concat(), Error::Wire);
    reject(vec![0; MAX_ENVELOPE_BYTES + 1], Error::Size);
    let duplicate = intent()
        .to_string()
        .replacen('{', r#"{"action_id":"apple","#, 1);
    reject(encode(duplicate.into_bytes()), Error::Envelope);
    let fractional = intent().to_string().replace(
        r#""quantity":1"#,
        r#""quantity":1.000000000000000000000000001"#,
    );
    reject(encode(fractional.into_bytes()), Error::Envelope);
    let integral = intent()
        .to_string()
        .replace(r#""quantity":1"#, r#""quantity":1.0"#)
        .replace(r#""state_revision":40"#, r#""state_revision":4e1"#);
    data.s.plan.intent = encode(integral.into_bytes());
    data.markers();
    data.scenario().start();
}

#[test]
fn rehashed_semantic_substitutions_do_not_replace_selection() {
    for (key, replacement) in [
        ("/record_id", json!("alias")),
        ("/identity/agent_id", json!("two")),
        ("/identity/branch_id", json!("north")),
        ("/identity/run_id", json!("B")),
        ("/action_id", json!("pear")),
        ("/step_id", json!("other")),
        ("/parent_intent_id", json!("else")),
        ("/goal_ref", Value::Null),
        ("/state/agent_id", json!("two")),
        ("/state/branch_id", json!("north")),
        ("/state/writer_epoch", json!(1)),
        ("/state/model_bundle_id", json!("test")),
        ("/state/config_digest", json!(sha256(b"x"))),
        ("/state/state_revision", json!(41)),
        ("/embodiment_epoch", json!(1)),
        ("/goal_epoch", json!(1)),
        ("/source/source_id", json!("other")),
        ("/source/source_boot_id", json!("B")),
        ("/source/source_seq", json!(31)),
        ("/clock/world_id", json!("other")),
        ("/clock/world_epoch", json!(1)),
        ("/clock/world_boot_id", json!("B")),
        ("/clock/game_tick", json!(51)),
        ("/clock/world_sim_time_ms", json!(323)),
        ("/clock/core_step", json!(10)),
        ("/clock/sim_time_ms", json!(901)),
        ("/clock/received_at", json!("2026-12-08T00:00:00Z")),
    ] {
        let mut v = intent();
        *v.pointer_mut(key).unwrap() = replacement;
        reject(encode(bytes(v)), Error::Binding);
    }
    for (key, value) in [
        ("/lease_duration_ms", json!(301)),
        ("/not_before_game_tick", json!(49)),
        ("/expires_game_tick", json!(99)),
        ("/command_ttl_ms", json!(4001)),
        ("/command/item_ref", json!("minecraft:bread")),
        ("/command/quantity", json!(2)),
        ("/preconditions/1/resource_id", json!("other")),
        ("/preconditions/0/revision", json!(18)),
        ("/preconditions/2/resource_type", json!("model")),
        ("/preconditions/2", intent()["preconditions"][0].clone()),
        ("/preconditions", json!([])),
    ] {
        let mut v = intent();
        *v.pointer_mut(key).unwrap() = value;
        reject(encode(bytes(v)), Error::Precondition);
    }
    let mut v = intent();
    v["preconditions"]
        .as_array_mut()
        .unwrap()
        .push(intent()["preconditions"][0].clone());
    reject(encode(bytes(v)), Error::Precondition);
    for (key, value) in [
        ("/clock/received_at", json!("2026-02-29T00:00:00Z")),
        ("/retry_policy", json!("retry")),
        ("/goal_epoch", json!(MAX + 1)),
    ] {
        let mut v = intent();
        *v.pointer_mut(key).unwrap() = value;
        reject(encode(bytes(v)), Error::Envelope);
    }
}

#[test]
fn local_input_and_conditional_marker_require_the_correct_original() {
    let mut d = Data::new();
    d.s.input.push(b' ');
    assert_eq!(d.register().err(), Some(Error::Digest));
    let mut d = Data::new();
    let mut input = d.s.input_value();
    input["type"] = json!("audit");
    d.s.input = bytes(input);
    d.base.row.input_sha256 = sha256(&d.s.input);
    seal(&mut d.base);
    d.s.base = d.base.head.clone();
    assert_eq!(d.register().err(), Some(Error::LocalRecord));
    let mut d = Data::new();
    d.s.plan.release = d.s.plan.press.clone();
    assert_eq!(d.register().err(), Some(Error::LocalRecord));
    let mut d = Data::new();
    d.s.plan.press =
        d.s.marker_value(false)
            .to_string()
            .replacen('{', r#"{"hand":"main","#, 1)
            .into_bytes();
    assert_eq!(d.register().err(), Some(Error::LocalRecord));
    let mut d = Data::new();
    d.s.intent_source = d.s.own.sync.as_ref().unwrap().cursor.clone();
    assert_eq!(d.register().err(), Some(Error::Binding));
}

#[test]
fn actual_values_rechecked_before_receipt_and_before_start() {
    let changes: &[fn(&mut Facts)] = &[
        |f| f.alive = false,
        |f| f.ordinary_survival = false,
        |f| f.can_act = false,
        |f| f.food = 20,
        |f| f.food = 17,
        |f| f.selected_slot = 35,
        |f| f.selected_slot = 45,
        |f| f.main_hand = false,
        |f| f.count = 0,
        |f| f.count = 2,
        |f| f.count = 65,
        |f| f.ordinary_stack = false,
        |f| f.item = "minecraft:pear".into(),
        |f| f.owner = "two".into(),
        |f| f.inventory = "other".into(),
        |f| f.off_hand_empty = false,
        |f| f.goal = "other".into(),
        |f| f.active = false,
        |f| f.inventory_revision -= 1,
        |f| f.body_revision += 1,
        |f| f.goal_revision += 1,
    ];
    for change in changes {
        for accepted in [false, true] {
            let mut s = Data::new().scenario();
            if accepted {
                s.accept()
            } else {
                s.claim()
            }
            s.c.reading.ingress += 1;
            change(s.c.reading.facts.as_mut().unwrap());
            let p = s.p.clone();
            let receipt = s.receipt.clone();
            let req = request(&receipt.plan.intent);
            let o = if accepted {
                s.run(
                    20 * MS,
                    Event::Start {
                        press: &receipt.plan.press,
                        ingress: 6,
                    },
                )
            } else {
                s.run(
                    5 * MS,
                    Event::Submit {
                        call: p.call(&req, RPC),
                        receipt: Some(&receipt),
                    },
                )
            };
            assert!(o.result.is_err() && o.release.is_none());
            assert_eq!(o.phase, Phase::NotStarted);
        }
    }
    let mut s = Data::new().scenario();
    s.accept();
    s.c.reading.facts = None;
    assert_eq!(s.local(20 * MS).phase, Phase::NotStarted);
}

#[test]
fn commit_lineage_and_outbox_are_not_inferred_from_a_claim() {
    let changes: &[fn(&mut Row)] = &[
        |r| r.parent = None,
        |r| r.parent.as_mut().unwrap().digest = sha256(b"wrong"),
        |r| r.id = "commit-40".into(),
        |r| r.revision += 1,
        |r| r.committed_ns = None,
        |r| r.committed_ns = Some(1),
        |r| r.sim_ms += 1,
        |r| r.input_sha256 = sha256(b"else"),
        |r| r.applied_revision += 1,
        |r| r.binding.fence.writer_epoch = Some(1),
        |r| r.operation.message_id = "alias".into(),
        |r| r.outbox = None,
        |r| r.outbox.as_mut().unwrap().press.push(b' '),
        |r| r.outbox.as_mut().unwrap().release.clear(),
        |r| r.outbox.as_mut().unwrap().intent.push(1),
        |r| r.selected_ns = 1,
        |r| r.status = Status::Unknown,
        |r| r.model = "old".into(),
        |r| r.config_digest = sha256(b"old"),
    ];
    for change in changes {
        let mut s = Data::new().scenario();
        change(&mut s.row.row);
        seal(&mut s.row);
        assert!(s.run(0, Event::Commit).result.is_err());
        assert_eq!(s.gw.head().head.revision, 40);
        assert_eq!(s.gw.phase(), Phase::NotStarted);
    }
    let mut s = Data::new().scenario();
    s.row.original.push(b' ');
    assert_eq!(s.run(0, Event::Commit).result, Err(Error::Digest));
    let mut s = Data::new().scenario();
    assert_eq!(
        s.run(0, Event::Claim(&s.claim.clone())).result,
        Err(Error::Head)
    );
}

#[test]
fn single_claim_and_separate_saved_receipt() {
    let changes: &[fn(&mut Claim)] = &[
        |c| c.count = 2,
        |c| c.binding.receiver = "foreign".into(),
        |c| c.delivery = Delivery::Pending,
        |c| c.delivery = Delivery::Confirmed,
        |c| c.at_ns = 1,
        |c| c.head.revision -= 1,
        |c| c.binding.fence.writer_epoch = Some(1),
    ];
    for change in changes {
        let mut s = Data::new().scenario();
        s.commit_outbox();
        let mut claim = s.claim.clone();
        change(&mut claim);
        assert_eq!(s.run(0, Event::Claim(&claim)).result, Err(Error::Claim));
    }
    let mut s = Data::new().scenario();
    s.claim();
    assert_eq!(s.run(0, Event::Apply).result, Err(Error::Phase));
    assert_eq!(
        s.run(0, Event::Claim(&s.claim.clone())).result,
        Err(Error::Claim)
    );
    let changes: &[fn(&mut Receipt)] = &[
        |r| r.count = 2,
        |r| r.claim.ticket = "old".into(),
        |r| r.plan.release.push(0),
        |r| r.status = Status::Unknown,
        |r| r.status = Status::Succeeded,
        |r| r.saved_ns = None,
        |r| r.saved_ns = Some(0),
    ];
    for i in 0..=changes.len() {
        let mut s = Data::new().scenario();
        s.claim();
        let p = s.p.clone();
        let req = request(&s.receipt.plan.intent);
        let mut r = s.receipt.clone();
        let receipt = changes.get(i).map(|change| {
            change(&mut r);
            &r
        });
        assert_eq!(
            s.run(
                5 * MS,
                Event::Submit {
                    call: p.call(&req, RPC),
                    receipt
                }
            )
            .result,
            Err(Error::Ledger)
        );
        assert!(s.gw.latest().is_none());
    }
}

#[test]
fn start_preserves_original_marker_and_last_ingress_and_never_repeats() {
    let mut s = Data::new().scenario();
    s.accept();
    let receipt = s.receipt.clone();
    assert_eq!(
        s.run(
            20 * MS,
            Event::Start {
                press: &receipt.plan.release,
                ingress: 5
            }
        )
        .result,
        Err(Error::Plan)
    );
    assert_eq!(
        s.run(
            20 * MS,
            Event::Start {
                press: &receipt.plan.press,
                ingress: 4
            }
        )
        .result,
        Err(Error::Plan)
    );
    assert_eq!(
        s.ok(
            20 * MS,
            Event::Start {
                press: &receipt.plan.press,
                ingress: 5
            }
        ),
        Decision::Started
    );
    s.c.status = Status::Running;
    assert_eq!(
        s.run(
            20 * MS,
            Event::Start {
                press: &receipt.plan.press,
                ingress: 5
            }
        )
        .result,
        Err(Error::Phase)
    );
    let p = s.p.clone();
    let mut alias = intent();
    alias["action_id"] = json!("another");
    assert_eq!(
        s.run(
            21 * MS,
            Event::Submit {
                call: p.call(&request(&encode(bytes(alias))), RPC),
                receipt: None
            }
        )
        .result,
        Err(Error::Conflict)
    );
    assert_eq!(
        s.ok(
            22 * MS,
            Event::Submit {
                call: p.call(&request(&receipt.plan.intent), RPC),
                receipt: None
            }
        ),
        Decision::Known
    );
    assert_eq!(s.gw.start().unwrap().at_ns, 20 * MS);
    assert_eq!(s.gw.latest().unwrap().expires_ns, 310 * MS);
}

#[test]
fn core_progress_must_be_durable_complete_and_fresh() {
    let issue = || Event::Issue {
        request_id: "one",
        sequence: 0,
        deadline_ns: RPC,
    };
    for control in [true, false] {
        let mut s = running();
        if control {
            s.commit(100 * MS, Kind::Control)
        }
        let o = s.run(110 * MS, issue());
        released(&o, Error::Progress, 110 * MS);
    }
    let changes: &[fn(&mut Row)] = &[
        |r| {
            r.step -= 1;
            r.sim_ms -= 100
        },
        |r| {
            r.step += 1;
            r.sim_ms += 100
        },
        |r| r.revision -= 1,
        |r| r.status = Status::Unknown,
        |r| r.committed_ns = Some(19 * MS),
        |r| r.committed_ns = Some(111 * MS),
        |r| r.operation.action_id = "other".into(),
        |r| r.parent.as_mut().unwrap().id = "other".into(),
    ];
    for change in changes {
        let mut s = running();
        s.row = next(&s.row, Kind::Core, Status::Running, 110 * MS);
        change(&mut s.row.row);
        seal(&mut s.row);
        let o = s.run(110 * MS, Event::Commit);
        assert!(o.result.is_err() && o.release.is_some());
        assert_eq!(s.gw.commits().len(), 2);
        assert!(s.run(110 * MS, issue()).result.is_err());
    }
    let mut s = running();
    s.commit(90 * MS, Kind::Control);
    s.commit(100 * MS, Kind::Core);
    assert!(matches!(s.ok(110 * MS, issue()), Decision::Issued(_)));
    assert_eq!(s.gw.head().row.step, 11);
    assert_eq!(s.gw.head().head.revision, 43);
}

#[test]
fn selection_has_to_be_ordinary_self_input_even_when_all_hashes_match() {
    let changes: &[fn(&mut Facts)] = &[
        |f| f.alive = false,
        |f| f.can_act = false,
        |f| f.ordinary_survival = false,
        |f| f.owner = "other".into(),
        |f| f.main_hand = false,
        |f| f.count = 65,
        |f| f.item = "minecraft:bread".into(),
        |f| f.food = 20,
        |f| f.off_hand_empty = false,
        |f| f.selected_slot = 45,
        |f| f.active = false,
        |f| f.ordinary_stack = false,
    ];
    for change in changes {
        let mut d = Data::new();
        change(d.s.own.facts.as_mut().unwrap());
        d.s.input = bytes(d.s.input_value());
        d.base.row.input_sha256 = sha256(&d.s.input);
        seal(&mut d.base);
        d.s.base = d.base.head.clone();
        d.markers();
        assert_eq!(d.register().err(), Some(Error::Precondition));
    }
    let mut d = Data::new();
    let f = d.s.own.facts.as_mut().unwrap();
    f.food = 0;
    f.count = 64;
    f.selected_slot = 44;
    d.s.input = bytes(d.s.input_value());
    d.base.row.input_sha256 = sha256(&d.s.input);
    seal(&mut d.base);
    d.s.base = d.base.head.clone();
    d.markers();
    d.scenario().start();
}
