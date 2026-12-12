use super::*;
use archive::Body;
use std::sync::OnceLock;

fn inputs() -> Vec<Event> {
    static EVENTS: OnceLock<Vec<Event>> = OnceLock::new();
    EVENTS
        .get_or_init(|| archive::read().expect("sealed G02 projection").0)
        .clone()
}

#[test]
fn historical_projection_and_seven_recoverable_prefixes() -> Result<()> {
    let events = inputs();
    let mut state = state::Snapshot::new()?;
    for (i, e) in events.iter().enumerate() {
        let (next, message) = state.prepare(&e.id, &e.raw)?;
        state = serde_json::from_slice(&serde_json::to_vec(&next)?)?;
        audit::inspect(&state, &events[..=i])?;
        assert_eq!(
            state.last_known.as_ref().unwrap().slots[36].quantity,
            [0, 3, 3, 3, 2, 2, 1][i]
        );
        assert_eq!(state.awaiting_absolute, matches!(i, 3 | 5));
        assert_eq!(message.is_some(), state.awaiting_absolute);
        if let Some(reference) = message {
            assert!(serde_json::from_slice::<Value>(&reference).is_err());
            assert_ne!(reference, e.raw);
        }
    }
    assert_eq!(state.memory.len(), 5);
    assert_eq!(state.gaps.len(), 2);
    assert_eq!(state.core.ledger().record_journal().len(), 2);
    Ok(())
}

#[test]
fn missing_repeated_or_reordered_rows_fail() {
    let events = inputs();
    for i in 0..events.len() {
        let mut bad = events.clone();
        bad.remove(i);
        assert!(archive::validate(&bad).is_err());
        let mut swapped = events.clone();
        swapped.swap(i, (i + 1) % events.len());
        assert!(archive::validate(&swapped).is_err());
        let mut extra = events.clone();
        extra.push(events[i].clone());
        assert!(archive::validate(&extra).is_err());
    }
}

#[test]
fn no_hidden_stage_or_duplicate_key() {
    for i in [0, 3] {
        let e = &inputs()[i];
        let stage = if i == 0 { "ready" } else { "proposal" };
        let row = format!(
            r#"{{"stage":"{stage}","clock":{{"mono_ns":1,"unix_us":2}},"value":{}}}"#,
            std::str::from_utf8(&e.raw).unwrap()
        );
        let (_, _, raw) = archive::split(&row, stage).unwrap();
        assert_eq!(raw, e.raw);
        for forbidden in [
            "after",
            "sent",
            "enqueue",
            "connected",
            "logout",
            "server",
            "received_by_partner",
        ] {
            assert!(archive::split(&row.replacen(stage, forbidden, 1), forbidden).is_err());
        }
        for bad in [
            row.replacen("\"value\":", "\"value\":{},\"value\":", 1),
            row.replacen("\"value\":{", "\"value\":{\"server\":1,", 1),
            row.replacen("\"value\":{", "\"value\":{\"owner\":\"G02Partner\",", 1),
            row.replacen("\"clock\":{", "\"clock\":{\"mono_ns\":0,", 1),
        ] {
            assert!(archive::split(&bad, stage).is_err());
        }
    }
}

#[test]
fn wrong_session_actor_main_hand_or_menu_fails_before_adoption() {
    for (i, pointer, wrong) in [
        (1, "/source_session", json!("other")),
        (1, "/own_events/0/client_packet_seq", json!(181)),
        (1, "/own_events/0/amount", json!(1)),
        (2, "/owner", json!("G02Partner")),
        (2, "/inventory/visibility", json!("external")),
        (2, "/inventory/slot_layout_id", json!("other")),
        (2, "/inventory/slots/36/quantity", json!(2)),
        (2, "/inventory/slots/7/slot_id", json!("slot.6")),
        (2, "/inventory/slots/7/item_ref", json!("minecraft:apple")),
        (2, "/slot_packets/7", json!(500)),
        (2, "/inventory/revision", json!(500)),
        (3, "/session", json!("other")),
        (3, "/actor", json!("G02Partner")),
        (3, "/revision", json!(21)),
        (3, "/quantity", json!(4)),
        (3, "/slot", json!(1)),
        (4, "/source_session", json!(inputs()[2].body.session())),
        (5, "/verb", json!("eat")),
        (6, "/absolute_packet", json!(22)),
        (6, "/inventory/observed_complete", json!(false)),
    ] {
        let mut bad = inputs();
        let mut body = serde_json::to_value(&bad[i].body).unwrap();
        *body.pointer_mut(pointer).unwrap() = wrong;
        bad[i].body = serde_json::from_value(body).unwrap();
        assert!(archive::validate(&bad).is_err(), "accepted {pointer}");
    }
    let mut bad = inputs();
    if let Body::Observation(o) = &mut bad[4].body {
        o.inventory.slots.pop();
    }
    assert!(archive::validate(&bad).is_err());
}

#[test]
fn tampered_memory_receipt_or_credit_is_rejected() -> Result<()> {
    let events = inputs();
    let mut state = state::Snapshot::new()?;
    for e in &events {
        state = state.prepare(&e.id, &e.raw)?.0;
    }
    audit::inspect(&state, &events)?;
    let mut false_credit = state.core.ledger().record_journal()[0].record.clone();
    false_credit.record_id = "altered".into();
    false_credit.new_evidence_credit = true;
    let mut ledger = state.core.ledger().clone();
    assert!(ledger.commit(700, &[false_credit]).is_err());
    assert_eq!(&ledger, state.core.ledger());
    for (pointer, value) in [
        ("/memory/0/value_sha256", json!("unbound")),
        ("/gaps/0/resynchronized_by", json!("wrong")),
        ("/core/ledger/records/0/record/status", json!("Confirmed")),
        (
            "/core/ledger/records/1/record/new_evidence_credit",
            json!(true),
        ),
        ("/core/ledger/records/0/decisions/0", json!("Applied")),
        ("/core/ledger/state/axis_evidence_counts/0", json!(1)),
        ("/core/ledger/state/weight_update_count", json!(1)),
        (
            "/core/ledger/state/total_unique_credited_outcomes",
            json!(1),
        ),
    ] {
        let mut bad = serde_json::to_value(&state)?;
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(
            audit::inspect(&serde_json::from_value(bad)?, &events).is_err(),
            "accepted {pointer}"
        );
    }
    Ok(())
}
