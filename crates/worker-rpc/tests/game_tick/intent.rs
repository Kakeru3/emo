use super::*;

fn reject(bytes: Vec<u8>, reason: Rejection) {
    let mut r = fresh();
    r.initial();
    assert_eq!(r.bind(bytes), Err(Error::Rejected(reason)));
    assert_eq!(
        r.check(P, None).unwrap_err(),
        Error::Pending(Need::Original)
    );
}

#[test]
fn selection_must_precede_original_and_match_the_independent_anchor() {
    let mut r = fresh();
    let bytes = wire(payload());
    assert_eq!(
        r.session.bind(&r.host, contracts(), &bytes),
        Err(Error::Pending(Need::Selection))
    );
    r.initial();
    let changes: &[fn(&mut Choice)] = &[
        |a| a.at = Reading::Ns(L + P + 1),
        |a| a.scope.own.boot.push('y'),
        |a| a.scope.connection.push('y'),
        |a| a.scope.login.push('y'),
        |a| a.cut.received += 1,
        |a| a.cut.processed -= 1,
        |a| a.cut.login_seq = None,
        |a| a.cut.carrier.as_mut().unwrap().seq += 1,
        |a| a.cut.carrier.as_mut().unwrap().game_time += 1,
        |a| a.source_seq = MAX + 1,
    ];
    for change in changes {
        let mut a = r.choice(&bytes);
        change(&mut a);
        assert_eq!(
            r.session.select(&r.host, &r.current(P), &a),
            Err(Error::Rejected(Rejection::Choice))
        );
        assert!(r.session.selection().is_none());
    }
    for (world, sim, core, why) in [
        (20_050, 1700, 17, Rejection::Clock),
        (19_950 + 1000, 1700, 17, Rejection::Clock),
        (6123, 1700, 17, Rejection::Clock),
        (1700, 19_950, 17, Rejection::Clock),
        (19_950, 1701, 17, Rejection::Clock),
        (19_950, 1700, u64::MAX, Rejection::Overflow),
        (
            19_950,
            (MAX / 100 + 1) * 100,
            MAX / 100 + 1,
            Rejection::Clock,
        ),
    ] {
        let a = Choice {
            world_sim_time_ms: world,
            sim_time_ms: sim,
            core_step: core,
            ..r.choice(&bytes)
        };
        assert_eq!(
            r.session.select(&r.host, &r.current(P), &a),
            Err(Error::Rejected(why))
        );
    }
    r.session
        .select(&r.host, &r.current(P), &r.choice(&bytes))
        .unwrap();
    assert_eq!(
        r.check(P, None).unwrap_err(),
        Error::Pending(Need::Original)
    );
    let mut updated = payload();
    updated["expires_game_tick"] = json!(482);
    assert_eq!(
        r.session.bind(&r.host, contracts(), &wire(updated)),
        Err(Error::Rejected(Rejection::Digest))
    );
    r.session.bind(&r.host, contracts(), &bytes).unwrap();
    r.saved = bytes;
    assert_eq!(r.check(P, None).unwrap().evidence().deadlines.expires, 481);
}

#[test]
fn rehashed_substitutions_fail_semantic_binding() {
    for (path, value) in [
        ("/identity/agent_id", json!("other")),
        ("/identity/branch_id", json!("other")),
        ("/identity/run_id", json!("other")),
        ("/source/source_id", json!("hud")),
        ("/source/source_boot_id", json!("other")),
        ("/source/source_seq", json!(5)),
        ("/record_id", json!("other")),
        ("/action_id", json!("other")),
        ("/step_id", json!("other")),
        ("/parent_intent_id", json!("other")),
        ("/goal_ref", Value::Null),
        ("/state/agent_id", json!("other")),
        ("/state/branch_id", json!("other")),
        ("/state/state_revision", json!(30)),
        ("/state/model_bundle_id", json!("other")),
        ("/state/config_digest", json!(sha256(b"different"))),
        ("/state/writer_epoch", json!(3)),
        ("/embodiment_epoch", json!(4)),
        ("/goal_epoch", json!(5)),
    ] {
        let mut p = payload();
        *p.pointer_mut(path).unwrap() = value;
        reject(wire(p), Rejection::Binding);
    }
    for (field, value) in [
        ("world_id", json!("other")),
        ("world_boot_id", json!("old")),
        ("world_epoch", json!(1)),
        ("game_tick", json!(401)),
        ("game_tick", json!(419)),
        ("world_sim_time_ms", json!(20_000)),
        ("world_sim_time_ms", json!(1_700)),
        ("world_sim_time_ms", json!(6_123)),
        ("world_sim_time_ms", json!(19_950 + 90_000)),
        ("core_step", json!(0)),
        ("sim_time_ms", json!(19_950)),
        ("received_at", json!("2026-12-18T10:00:00.121Z")),
    ] {
        let mut p = payload();
        p["clock"][field] = value;
        reject(wire(p), Rejection::Clock);
    }
    for utc in [
        "2026-02-30T00:00:00Z",
        "2026-01-01T00:00:60Z",
        "2026-12-18T10:00:00+00:00",
    ] {
        let mut p = payload();
        p["clock"]["received_at"] = json!(utc);
        reject(wire(p), Rejection::Envelope);
    }
}

#[test]
fn matching_new_operation_is_accepted_as_an_independent_selection() {
    let mut p = payload();
    p["record_id"] = json!("second");
    p["action_id"] = json!("action-2");
    p["step_id"] = json!("step-2");
    p["source"]["source_seq"] = json!(313);
    p["expires_game_tick"] = json!(407);
    let bytes = wire(p);
    let mut r = fresh();
    r.initial();
    let choice = Choice {
        record_id: "second".into(),
        action_id: "action-2".into(),
        step_id: "step-2".into(),
        source_seq: 313,
        ..r.choice(&bytes)
    };
    r.session.select(&r.host, &r.current(P), &choice).unwrap();
    r.session.bind(&r.host, contracts(), &bytes).unwrap();
    r.saved = bytes;
    assert_eq!(
        r.check(P, None).unwrap().evidence().deadlines.bound_ns,
        L + 20_300 * MS
    );
}

#[test]
fn exact_original_bytes_are_distinct_from_exact_integer_semantics() {
    let plain = wire(payload());
    let json = payload().to_string();
    let spelled = json
        .replace("\"game_tick\":399", "\"game_tick\":3.99e2")
        .replace("\"command_ttl_ms\":4000", "\"command_ttl_ms\":4000.0")
        .replace("\"world_epoch\":0", "\"world_epoch\":0e0");
    assert_ne!(spelled, json);
    let bytes = envelope(spelled.into_bytes()).encode_to_vec();
    let over = vec![0; 8 * 1024 * 1024 + 1];
    for (wrong, reason) in [(&plain, Rejection::Original), (&over, Rejection::Size)] {
        let mut r = fresh();
        r.initial();
        r.bind(bytes.clone()).unwrap();
        let selected = r.session.selection().unwrap().clone();
        assert_eq!(
            r.session.bind(&r.host, contracts(), wrong),
            Err(Error::Rejected(reason))
        );
        for at in [P, END] {
            let rejected = r.session.check(
                &r.host,
                &r.current(at),
                Request {
                    issuer: &r.issuer,
                    scope: &scope(),
                    bytes: wrong,
                },
                None,
            );
            assert_eq!(rejected.unwrap_err(), Error::Rejected(reason));
            if at == P {
                let valid = r.check(P, None).unwrap();
                assert_eq!(valid.evidence().point, Timing::Within);
                assert_eq!(valid.evidence().deadlines.bound_ns, L + END);
                assert_eq!(r.finish(P, &valid).unwrap().timing, Completion::TimeWithin);
            }
        }
        assert_eq!(r.session.selection(), Some(&selected));
        assert_eq!(r.check(P, None).unwrap_err(), Error::Lost(Loss::Regression));
        assert_eq!(
            r.check(END + 1, None).unwrap_err(),
            Error::Lost(Loss::Regression)
        );
    }
    for bad in [
        json.replace("\"game_tick\":399", "\"game_tick\":399.0000000000000000001"),
        json.replace(
            "\"expires_game_tick\":481",
            "\"expires_game_tick\":9007199254740992",
        ),
        json.replace("\"source_seq\":312", "\"source_seq\":-1"),
        json.replace(
            "\"game_tick\":399",
            r#""game_tick":399,"game_\u0074ick":399"#,
        ),
        json.replace(
            "\"action_id\":\"use\"",
            "\"action_id\":\"use\",\"action_id\":\"use\"",
        ),
        json.replace("\"schema_version\":2", "\"schema_version\":1"),
    ] {
        assert_ne!(bad, json);
        reject(
            envelope(bad.into_bytes()).encode_to_vec(),
            Rejection::Envelope,
        );
    }
}

#[test]
fn schema_and_original_wire_are_both_pinned() {
    let valid = envelope(payload().to_string().into_bytes());
    let bytes = valid.encode_to_vec();
    let mut bad = valid.clone();
    bad.schema_id.push('x');
    reject(bad.encode_to_vec(), Rejection::Envelope);
    let mut bad = valid.clone();
    bad.schema_digest = sha256(b"other");
    reject(bad.encode_to_vec(), Rejection::Digest);
    let mut bad = valid;
    bad.payload_utf8_json.push(b' ');
    reject(bad.encode_to_vec(), Rejection::Digest);
    reject(vec![0xff], Rejection::Envelope);
    reject([bytes.as_slice(), &[0x78, 1]].concat(), Rejection::Wire);
    reject(
        [bytes.as_slice(), bytes.as_slice()].concat(),
        Rejection::Wire,
    );
    assert_eq!(bytes[0], 10);
    reject([&[0x8a, 0][..], &bytes[1..]].concat(), Rejection::Wire);
}

#[test]
fn wire_size_limit_counts_every_byte_before_decode() {
    const CAP: usize = 8 * 1024 * 1024;
    let mut text = payload().to_string().into_bytes();
    let overhead = envelope(text.clone()).encoded_len() - text.len();
    // 文字列本体の長さは 2 バイト varint から 4 バイト varint へ。
    text.resize(CAP - overhead - 2, b' ');
    let exact = envelope(text).encode_to_vec();
    assert_eq!(exact.len(), CAP);
    let mut over = exact.clone();
    over.push(0);
    reject(over, Rejection::Size);
    let mut run = fresh();
    run.initial();
    run.bind(exact).unwrap();
    assert_eq!(run.check(P, None).unwrap().evidence().point, Timing::Within);
}
