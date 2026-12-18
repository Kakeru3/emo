use super::*;
use b::Fault;

#[test]
fn successful_commits_must_bracket_selection_and_cover_the_whole_input() {
    for c in [I + 1, J - 1, P + 1] {
        let mut case = Case::normal();
        case.anchor(c);
        assert_eq!(case.choose().err(), Some(Fault::Chronology));
    }
    for c0 in [Some(P - 1), Some(P + 7 * MS + 1), None] {
        let mut chosen = Case::normal().choose().unwrap();
        chosen.saved.row.committed_ns = c0;
        chosen.saved = seal(chosen.saved.row);
        assert_eq!(chosen.commit().err(), Some(Fault::Chronology));
    }
    // Same instant in actual order, including a later row and the outbox.
    let mut case = Case::new(J, 481);
    case.anchor(J);
    let mut chosen = case.choose().unwrap();
    chosen.saved.row.committed_ns = Some(J);
    chosen.saved = seal(chosen.saved.row);
    chosen.rows[0].arrival.receipt.at = t::Reading::Ns(J);
    chosen.at.at = t::Reading::Ns(J);
    chosen.current.now_ns = Some(J);
    let (d, report) = chosen.commit().unwrap();
    assert_eq!(success(report), Decision::Committed);
    assert_eq!(d.owner.reading().ingress, 8);
}

#[test]
fn sync_changes_only_after_selection_and_does_not_rewrite_input() {
    let mut case = Case::new(NEXT + MS, 481);
    let row = periodic(8, NEXT);
    case.p_reading = row.reading.clone();
    case.before.push(row);
    case.at = boundary(NEXT + MS, &case.p_reading);
    case.choice.cut = case.at.cut;
    assert_eq!(case.choose().err(), Some(Fault::ChangedBeforeCommit));

    let mut chosen = Case::new(NEXT - 2 * MS, 481).choose().unwrap();
    let row = periodic(8, NEXT);
    chosen.at = boundary(NEXT + 5 * MS, &row.reading);
    chosen.current.reading = row.reading.clone();
    chosen.rows = vec![row];
    let (d, r) = chosen.commit().unwrap();
    let e = r.time.as_ref().unwrap().evidence();
    assert_eq!(
        (e.sample.periodic.game_time, e.sample.received.low_ns),
        (419, NEXT)
    );
    assert_eq!(success(r), Decision::Committed);
    assert_eq!(d.owner.selection().own, reading(6));
    assert_eq!(d.owner.choice().sample.periodic.game_time, 399);
    assert_eq!(d.owner.input_sample().checked_seq, 6);
    assert_eq!(d.owner.reading().sync, Some(sync(8, NEXT, 419, 58)));
}

#[test]
fn intermediate_changes_before_commit_cannot_be_erased_by_the_last_row() {
    for field in 0..4 {
        let mut c = Case::normal();
        match field {
            0 => {
                c.before[0]
                    .reading
                    .facts
                    .as_mut()
                    .unwrap()
                    .inventory_revision += 1
            }
            1 => c.before[0].reading.facts.as_mut().unwrap().goal_revision += 1,
            2 => c.before[0].reading.facts.as_mut().unwrap().food += 1,
            _ => c.before[0].reading.signal = Signal::MainOn,
        }
        let restored = other(&reading(7), P, Signal::OtherSample);
        c.p_reading = restored.reading.clone();
        c.before.push(restored);
        c.at = boundary(P, &c.p_reading);
        c.choice.cut = c.at.cut;
        assert_eq!(c.choose().err(), Some(Fault::ChangedBeforeCommit));
    }
    let mut c = Case::normal().choose().unwrap();
    c.rows[0].reading.facts.as_mut().unwrap().body_revision += 1;
    let restored = other(&reading(8), P + 4 * MS, Signal::OtherSample);
    c.current.reading = restored.reading.clone();
    c.at = boundary(P + 7 * MS, &restored.reading);
    c.rows.push(restored);
    assert_eq!(c.commit().err(), Some(Fault::ChangedBeforeCommit));
}

#[test]
fn input_is_byte_exact_and_source_is_assigned_at_receipt() {
    let mut c = Case::normal();
    c.input.original.push(b' ');
    assert_eq!(c.choose().err(), Some(Fault::Input));
    let mut c = Case::normal();
    c.input.id = "different".into();
    assert_eq!(c.choose().err(), Some(Fault::Input));
    let mut c = Case::normal();
    c.input.reading.sync.as_mut().unwrap().cursor.source_seq = Some(52);
    c.selection.own = c.input.reading.clone();
    assert_eq!(c.choose().err(), Some(Fault::Reading));
    let mut c = Case::normal();
    c.input.reading.sync.as_mut().unwrap().ingress = 6;
    assert_eq!(c.choose().err(), Some(Fault::Reading));
    let mut c = Case::normal();
    c.choice.cut = c.j.cut;
    assert_eq!(
        c.choose().err(),
        Some(Fault::Tick(t::Error::Rejected(t::Rejection::Choice)))
    );
    let mut c = Case::normal();
    c.selection.intent_source.source_boot_id = "other-boot".into();
    assert_eq!(c.choose().err(), Some(Fault::Identity));
}

#[test]
fn rehashed_intent_still_has_to_match_state_clock_source_and_dependencies() {
    for (path, wrong) in [
        ("/clock/game_tick", json!(400)),
        ("/clock/world_sim_time_ms", json!(19951)),
        ("/clock/core_step", json!(18)),
        ("/clock/sim_time_ms", json!(1800)),
        ("/clock/received_at", json!("2026-12-18T09:31:03Z")),
        ("/clock/world_epoch", json!(9)),
        ("/clock/world_boot_id", json!("other")),
        ("/state/state_revision", json!(41)),
        ("/state/writer_epoch", json!(15)),
        ("/state/config_digest", json!(sha256(b"other"))),
        ("/state/model_bundle_id", json!("p")),
        ("/identity/agent_id", json!("other")),
        ("/identity/run_id", json!("other")),
        ("/source/source_seq", json!(4)),
        ("/source/source_boot_id", json!("other")),
        ("/goal_epoch", json!(44)),
        ("/embodiment_epoch", json!(88)),
        ("/parent_intent_id", json!("other")),
        ("/record_id", json!("other")),
        ("/step_id", json!("other")),
        ("/action_id", json!("other")),
        ("/goal_ref", json!("other")),
        ("/preconditions/0/revision", json!(78)),
        ("/preconditions/1/resource_id", json!("pack")),
        ("/preconditions/2/revision", json!(33)),
        ("/command/quantity", json!(2)),
        ("/lease_duration_ms", json!(301)),
        ("/command_ttl_ms", json!(3999)),
    ] {
        let mut c = Case::normal();
        let mut value = payload();
        *value.pointer_mut(path).unwrap() = wrong;
        let bytes = envelope(value.to_string().into_bytes());
        contracts().decode_envelope(INTENT, &bytes).unwrap();
        c.replace_intent(bytes);
        assert!(
            matches!(
                c.choose(),
                Err(Fault::Gateway(Error::Binding | Error::Precondition))
            ),
            "{path}"
        );
    }
    let mut c = Case::normal();
    let mut bytes = c.selection.plan.intent.clone();
    bytes.extend_from_slice(&[0x78, 0]);
    c.replace_intent(bytes);
    assert_eq!(c.choose().err(), Some(Fault::Gateway(Error::Wire)));
}

#[test]
fn select_alone_does_not_validate_the_independent_index() {
    for (field, expected) in [
        ("utc", t::Rejection::Clock),
        ("digest", t::Rejection::Digest),
        ("config", t::Rejection::Binding),
        ("operation", t::Rejection::Binding),
    ] {
        let mut c = Case::normal();
        match field {
            "utc" => c.choice.received_at = "invalid".into(),
            "digest" => c.choice.wire_sha256 = "Z".repeat(71),
            "config" => c.choice.config_digest = "Z".repeat(71),
            _ => c.choice.step_id = "another-step".into(),
        }
        let chosen = c.choose().unwrap();
        assert_eq!(chosen.selected.gateway().phase(), Phase::Selected);
        assert_eq!(
            chosen.commit().err(),
            Some(Fault::Tick(t::Error::Rejected(expected)))
        );
    }
}

#[test]
fn outbox_must_be_the_same_wire_plan_and_lineage() {
    let mut c = Case::normal().choose().unwrap();
    let mut raw = payload().to_string().into_bytes();
    raw.push(b' ');
    c.saved.row.outbox = Some(pair(P, envelope(raw)));
    c.saved = seal(c.saved.row);
    assert_eq!(
        c.commit().err(),
        Some(Fault::Tick(t::Error::Rejected(t::Rejection::Digest)))
    );
    let mut c = Case::normal().choose().unwrap();
    c.saved.row.outbox.as_mut().unwrap().intent = vec![0; MAX_ENVELOPE_BYTES + 1];
    assert_eq!(
        c.commit().err(),
        Some(Fault::Tick(t::Error::Rejected(t::Rejection::Size)))
    );
    let mut c = Case::normal().choose().unwrap();
    c.saved.row.outbox = None;
    assert_eq!(c.commit().err(), Some(Fault::Original));
    for invalid in 0..8 {
        let mut c = Case::normal().choose().unwrap();
        match invalid {
            0 => c.saved.row.outbox.as_mut().unwrap().release.push(b' '),
            1 => c.saved.row.parent.as_mut().unwrap().digest = sha256(b"other"),
            2 => c.saved.row.operation.message_id = "wrong".into(),
            3 => c.current.exclusive = false,
            4 => c.current.authority.reservation = "another".into(),
            5 => c.saved.row.revision += 1,
            6 => c.saved.row.sim_ms += 1,
            _ => c.current.writer = Registry::default().peer(Role::Coordinator, "writer"),
        }
        c.saved = seal(c.saved.row);
        let (mut d, report) = c.commit().unwrap();
        assert!(report.outcome.result.is_err());
        assert_eq!(report.outcome.phase, Phase::NotStarted);
        assert_eq!(d.owner.gateway().commits().len(), 1);
        let retry = d.send(P + 9 * MS, Event::Commit);
        assert!(retry.outcome.result.is_err());
        assert!(d.owner.gateway().initial().is_none());
    }
}

#[test]
fn both_originals_must_agree_even_if_the_independent_index_follows_the_replacement() {
    let mut c = Case::normal();
    let mut bytes = payload().to_string().into_bytes();
    bytes.push(b' ');
    let replacement = envelope(bytes);
    c.choice.wire_sha256 = sha256(&replacement);
    let mut chosen = c.choose().unwrap();
    chosen.saved.row.outbox = Some(pair(P, replacement));
    chosen.saved = seal(chosen.saved.row);
    assert_eq!(chosen.commit().err(), Some(Fault::Original));

    let mut c = Case::normal();
    c.reg.gateway = Registry::default().peer(Role::Gateway, "gate");
    assert_eq!(c.choose().err(), Some(Fault::Gateway(Error::Principal)));
}

#[test]
fn matching_rehashed_input_and_anchor_cannot_override_the_receiver_reading() {
    for (path, value) in [
        ("/binding/agent", json!("other")),
        ("/binding/world/1", json!(9)),
        ("/applied_revision", json!(41)),
        ("/ingress", json!(5)),
        ("/sync/ingress", json!(6)),
        ("/sync/tick", json!(400)),
        ("/sync/received_ns", json!((I + 1).to_string())),
        ("/sync/source/5", json!(50)),
        ("/facts/body/0", json!(80)),
    ] {
        let mut c = Case::normal();
        let mut v: Value = serde_json::from_slice(&c.input.original).unwrap();
        *v.pointer_mut(path).unwrap() = value;
        c.input.original = v.to_string().into_bytes();
        c.selection.input = c.input.original.clone();
        c.base.row.input_sha256 = sha256(&c.input.original);
        c.anchor(C);
        assert_eq!(
            c.choose().err(),
            Some(Fault::Gateway(Error::LocalRecord)),
            "{path}"
        );
    }
}
