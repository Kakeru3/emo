//! In-memory counterfactuals only. No database, original trial, or pin override.
use super::{
    Cue, Query,
    lifecycle::{receipt, verify},
    store::{Entry, local_config},
};
use clap::Parser;
use serde_json::{Value, json};

fn query(revision: u8) -> Query {
    Query {
        agent: "example".into(),
        branch: "test".into(),
        revision,
        cue: Cue::Position,
    }
}

fn fixture() -> Vec<Entry> {
    let mut slots: Vec<_> = (0..46)
        .map(|index| {
            json!({"slot_id":format!("slot.{index}"),
        "quantity":0,"item_ref":null,"component_digest":null})
        })
        .collect();
    slots[5]["item_ref"] = json!("minecraft:bread");
    slots[5]["quantity"] = json!(2);
    let memory = json!({"kind":"observed_episode","source_session":"client","packet_seq":8,
        "position":[1,[1,2,3]],"own_inventory_before_first_death":slots});
    let packets = [8, 18, 20, 40, 40, 50, 55, 64, 70, 90, 90, 96];
    let phases = [
        "alive",
        "dead",
        "respawn_committed",
        "recovering",
        "resynchronized",
        "alive",
    ];
    let mut history = Vec::new();
    for rev in 1..=12 {
        let stage = (rev - 1) % 6;
        let epoch = [1, 2, 2, 3, 3, 3, 3, 4, 4, 5, 5, 5][rev - 1];
        let dead = matches!(stage, 1 | 2);
        let death = (rev > 1).then_some(if rev <= 7 { 12 } else { 60 });
        let event = death.map(|d| format!("client.death.{d}"));
        let respawn = match epoch {
            3 => Some(30),
            5 => Some(80),
            _ => None,
        };
        let base = respawn.unwrap_or(0);
        let scheduled = matches!(rev, 3 | 7 | 9).then(|| json!({}));
        let health = match rev {
            1 => json!([2, 10, 1, 1]),
            2 | 3 | 8 | 9 => json!([death, 0, 1, 1]),
            _ => Value::Null,
        };
        let frame = json!({
            "version": 1, "revision": rev, "agent": "example", "branch": "test",
            "phase": phases[stage], "observation_id": format!("obs.{rev}"),
            "source_session": "client", "embodiment_epoch": epoch, "death_event_id": event,
            "retained_memory": memory, "scheduled_action": scheduled
        });
        let input = json!({
            "epoch": epoch, "actor": "example", "source_session": "client", "monotonic_ms": rev,
            "death_seq": death, "death_event_id": event, "respawn_seq": respawn,
            "normal_admitted": matches!(stage,0|5), "resynced": respawn.is_some(),
            "enqueued": respawn.is_some(), "outbound_respawn_packets": (epoch-1)/2,
            "health": health, "game_time": null, "packet_seq": packets[rev-1],
            "absolute_pos": [base+1,[1,2,3]],
            "absolute_health": [death.filter(|_|dead).unwrap_or(base+2),
                if dead {0} else {10}, if rev==1 {"set_health"} else {"own_living_metadata_9"}],
            "absolute_inventory_seq": base+3, "inventory_seq": base+4, "slots": slots
        });
        history.push(Entry {
            frame,
            input,
            frame_hash: format!("frame-test-{rev}"),
            input_hash: format!("input-test-{rev}"),
        });
    }
    history
}

#[test]
fn changing_only_current_observations_preserves_old_facts() {
    let mut history = fixture();
    for rev in [6, 12] {
        let current = &mut history[rev - 1].input;
        current["absolute_pos"][1] = json!([4, 5, 6]);
        current["slots"][5]["item_ref"] = json!("minecraft:stone");
        let episode = verify(&history, &query(rev as u8)).unwrap();
        assert_eq!(
            episode.recall(&Cue::Position).unwrap()["answer"]["position"],
            json!([1, [1, 2, 3]])
        );
        assert_eq!(
            episode.recall(&Cue::Slot { index: 5 }).unwrap()["answer"]["slot"]["item_ref"],
            "minecraft:bread"
        );
        for (item, status) in [
            ("bread", "found"),
            ("stone", "absent"),
            ("brea", "absent"),
            ("Bread", "absent"),
        ] {
            let response = episode
                .recall(&Cue::Item {
                    item_ref: format!("minecraft:{item}"),
                })
                .unwrap();
            assert_eq!(response["answer"]["status"], status);
            assert_eq!(response["provenance"]["reference"]["revision"], rev);
            assert_eq!(response["provenance"]["packet_seq"], 8);
        }
        assert_eq!(
            episode.recall(&Cue::Slot { index: 0 }).unwrap()["answer"]["status"],
            "empty"
        );
        assert!(episode.recall(&Cue::Slot { index: 46 }).is_err());
    }
}

#[test]
fn changing_source_and_all_retained_copies_changes_the_answer() {
    let mut history = fixture();
    history[0].input["absolute_pos"][1] = json!([7, 8, 9]);
    history[0].input["slots"][5]["quantity"] = json!(3);
    assert!(verify(&history, &query(6)).is_err());
    for entry in &mut history {
        let memory = &mut entry.frame["retained_memory"];
        memory["position"][1] = json!([7, 8, 9]);
        memory["own_inventory_before_first_death"][5]["quantity"] = json!(3);
    }
    for rev in [6, 12] {
        let episode = verify(&history, &query(rev)).unwrap();
        assert_eq!(
            episode.recall(&Cue::Position).unwrap()["answer"]["position"][1],
            json!([7, 8, 9])
        );
        assert_eq!(
            episode.recall(&Cue::Slot { index: 5 }).unwrap()["answer"]["slot"]["quantity"],
            3
        );
    }
}

#[test]
fn no_fallback_to_original_or_current_input_without_retained_memory() {
    for missing in 0..12 {
        let mut history = fixture();
        history[missing]
            .frame
            .as_object_mut()
            .unwrap()
            .remove("retained_memory");
        assert!(
            [6, 12]
                .iter()
                .all(|rev| verify(&history, &query(*rev)).is_err())
        );
    }
}

#[test]
fn rejects_wrong_identity_session_application_and_future_references() {
    for (index, path, replacement) in [
        (0, "/branch", json!("other")),
        (3, "/agent", json!("other")),
        (1, "/source_session", json!("different")),
        (5, "/observation_id", json!("obs.12")),
        (11, "/revision", json!(6)),
        (8, "/death_event_id", json!("client.death.12")),
        (5, "/retained_memory/packet_seq", json!(96)),
    ] {
        let mut history = fixture();
        *history[index].frame.pointer_mut(path).unwrap() = replacement;
        assert!(verify(&history, &query(6)).is_err(), "{index} {path}");
    }
    let mut history = fixture();
    history.swap(0, 5);
    assert!(verify(&history, &query(6)).is_err());
}

#[test]
fn rejects_old_body_future_packets_early_release_and_incomplete_inventory() {
    for (index, path, replacement) in [
        (2, "/normal_admitted", json!(true)),
        (3, "/normal_admitted", json!(true)),
        (10, "/normal_admitted", json!(true)),
        (11, "/normal_admitted", json!(false)),
        (3, "/absolute_health/0", json!(30)),
        (5, "/absolute_health/1", json!(0)),
        (9, "/absolute_health/2", json!("other")),
        (9, "/absolute_pos/0", json!(31)),
        (9, "/respawn_seq", json!(30)),
        (11, "/absolute_inventory_seq", json!(33)),
        (11, "/inventory_seq", json!(100)),
        (5, "/slots/45/slot_id", json!("slot.44")),
        (11, "/slots", json!([])),
        (4, "/packet_seq", json!(39)),
        (9, "/epoch", json!(3)),
        (9, "/outbound_respawn_packets", json!(1)),
        (9, "/source_session", json!("other")),
        (5, "/actor", json!("other")),
        (8, "/death_seq", json!(12)),
    ] {
        let mut history = fixture();
        *history[index].input.pointer_mut(path).unwrap() = replacement;
        assert!(verify(&history, &query(12)).is_err(), "{index} {path}");
    }
}

#[test]
fn new_body_does_not_confirm_the_last_request() {
    let history = fixture();
    assert!(verify(&history, &query(12)).is_ok());
    assert!(receipt(&history, 9, None, None).is_ok());
    assert!(receipt(&history, 9, Some(1), Some(b"confirmed")).is_err());
    assert!(receipt(&history, 3, None, None).is_err());
    assert!(receipt(&history, 7, Some(1), Some(b"{}")).is_err());
}

#[test]
fn query_is_scoped_and_cannot_traverse_arbitrary_fields() {
    for rev in [0, 1, 5, 7, 11, 13] {
        assert!(query(rev).authorize("example", "test").is_err());
    }
    assert!(query(6).authorize("another", "test").is_err());
    assert!(query(12).authorize("example", "other").is_err());
    for cue in [
        "health",
        "server_rotation",
        "/input/health",
        "claim",
        "receipt",
        "/future",
    ] {
        assert!(
            Query::try_parse_from([
                "recall",
                "--agent",
                "example",
                "--branch",
                "test",
                "--revision",
                "6",
                cue
            ])
            .is_err()
        );
    }
    for name in [
        "",
        ":minecraft",
        "*",
        "minecraft:b*",
        "minecraft:../audit",
        "minecraft:app le",
    ] {
        let mut q = query(6);
        q.cue = Cue::Item {
            item_ref: name.into(),
        };
        assert!(q.authorize("example", "test").is_err());
    }
}

#[test]
fn rejects_tcp_host_overrides_and_missing_database_before_connect() {
    for url in [
        "host=localhost port=1234 dbname=emo_respawn_1",
        "hostaddr=127.0.0.1 port=1234 dbname=emo_respawn_1",
        "dbname=emo_respawn_1",
        "host=localhost port=1234",
    ] {
        assert!(local_config(url).is_err());
    }
}
