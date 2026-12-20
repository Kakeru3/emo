//! Private offline verifier integration, real boot, contract registry,
//! registration, capture and terminal. No PG, start or physical hold.
use emo_contracts::{Envelope, sha256};
use prost::Message;
use serde_json::{Value, json};
use std::io::Read;

#[path = "own_deadline/series.rs"]
mod series;
#[path = "../examples/own-deadline/mod.rs"]
mod service;
use series::*;

#[test]
fn fragmented_and_consecutive_frames_bind_the_two_clocks_and_originals() {
    for meal in [false, true] {
        let req = series(meal);
        let bytes = frames(&req);
        for fragment in [1, 3, 37, usize::MAX] {
            let (result, reply) = run(&bytes, fragment);
            result.unwrap();
            assert_eq!(reply.len(), 5);
            let input: Value =
                serde_json::from_str(reply[2]["j"]["json"].as_str().unwrap()).unwrap();
            assert_eq!(input["record"], "input");
            assert_eq!(input["ingress"], 6);
            assert_eq!(input["sync"]["ingress"], 5);
            assert_eq!(input["sync"]["received_ns"], I.to_string());
            assert_eq!(input["sync"]["tick"], 19);
            assert_eq!(input["facts"], req[2]["j"]["facts"]);
            for key in ["f", "u"] {
                let doc = &reply[2][key];
                let wire = hex::decode(doc["wire"].as_str().unwrap()).unwrap();
                let e = Envelope::decode(wire.as_slice()).unwrap();
                assert_eq!(doc["wire_sha256"], sha256(&wire));
                assert_eq!(doc["json"], req[2][key]["json"]);
                assert_eq!(doc["sha256"], req[2][key]["sha256"]);
                assert_eq!(
                    e.payload_utf8_json,
                    doc["json"].as_str().unwrap().as_bytes()
                );
                assert_eq!(e.encode_to_vec(), wire);
            }
            assert_eq!(reply[3]["sample"]["processed"], 7);
            assert_eq!(reply[3]["sample"]["carrier"], json!([5, 19]));
            assert_eq!(reply[3]["outbox"], req[4]["r1"]["payload"]);
            assert_eq!(reply[4]["sample"]["processed"], 9);
            assert_eq!(reply[4]["sample"]["carrier"], json!([8, 39]));
            assert_eq!(reply[4]["sample"]["received_ns"], (D - 3).to_string());
            if meal {
                let anchor: Value =
                    serde_json::from_str(reply[3]["anchor"]["json"].as_str().unwrap()).unwrap();
                assert_eq!(anchor["id"], "r1");
                assert_eq!(anchor["committed_ns"], (J + 1).to_string());
                assert_eq!(anchor["selected_ns"], P.to_string());
                assert_ne!(reply[3]["anchor"]["sha256"], req[3]["r"]["sha256"]);
                assert_eq!(reply[3]["bound_ns"], B.to_string());
                assert_eq!(
                    reply[4]["checked"],
                    json!({
                        "phase":"Selected","X":B.to_string(),"B":B.to_string(),
                        "T":(P+4000*MS).to_string(),"H":(L+8000*MS).to_string(),
                        "not_before":19,"expires":99,"last_upper":98,"point":"Within","span":"Within"
                    })
                );
            } else {
                assert!(reply[3]["anchor"].is_null());
                assert!(reply[3]["bound_ns"].is_null());
                assert!(reply[4]["checked"].is_null());
            }
        }
    }
}

#[test]
fn exact_end_is_too_late_and_does_not_mint_a_second_selection() {
    for at in [B - 1, B, B + 1] {
        let mut req = series(true);
        req[4]["d"]["at_ns"] = json!(at.to_string());
        if at < B {
            let (ok, reply) = run(&frames(&req), 2);
            ok.unwrap();
            assert_eq!(reply[4]["sample"]["upper"], 98);
            assert_eq!(reply[4]["checked"]["last_upper"], 98);
        } else {
            assert!(reject(&req, 4).contains("Deadlines"));
        }
        let mut duplicated = frames(&req);
        duplicated.extend(encode(frame(4, &req[4]).to_string().as_bytes()));
        let (failed, replies) = run(&duplicated, 37);
        assert!(failed.unwrap_err().contains("trailing"));
        assert_eq!(replies.len(), 4);
    }
}

#[test]
fn wrong_origin_unknown_fields_numeric_overflows_and_short_streams_are_closed() {
    assert!(service::identity("not-a-nonce").is_err());
    let hello = frame(0, &Value::Null);
    let reject_first = |encoded: &[u8]| {
        let (failed, replies) = run(encoded, 2);
        assert!(failed.is_err());
        assert!(replies.is_empty());
    };
    let bytes = encode(hello.to_string().as_bytes());
    for n in [0, 1, 3, 4, 5, bytes.len() - 1] {
        reject_first(&bytes[..n]);
    }
    for count in [0, 1 << 20, u32::MAX] {
        reject_first(&count.to_be_bytes());
    }
    for (path, value) in [
        ("/version", json!(2)),
        ("/protocol", json!("other")),
        ("/direction", json!("reply")),
        ("/seq", json!(1)),
        ("/kind", json!("select")),
        ("/peer/child/0", json!(30)),
        ("/peer/parent/2", json!(sha256(b"other"))),
        ("/peer/nonce", json!("changed")),
        ("/peer/domain/1", json!("previous-boot")),
        ("/peer/domain/2", json!("other")),
        ("/peer/domain/3", json!("CLOCK_REALTIME")),
    ] {
        let mut invalid = hello.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        reject_first(&encode(invalid.to_string().as_bytes()));
    }
    for replacement in [
        r#""version":1,"v\u0065rsion":1"#,
        r#""version":1,"unknown":0"#,
        r#""version":1e9999"#,
        r#""version":NaN"#,
        r#""version":18446744073709551616"#,
    ] {
        let invalid = hello.to_string().replace(r#""version":1"#, replacement);
        reject_first(&encode(invalid.as_bytes()));
    }
    let req = series(true);
    for encoded in [bytes.clone(), [bytes.clone(), bytes].concat()] {
        let (failed, replies) = run(&encoded, 17);
        assert!(failed.is_err());
        assert_eq!(replies.len(), 1);
    }
    let mut truncated = frames(&req);
    truncated.pop().unwrap();
    let (failed, replies) = run(&truncated, 17);
    assert!(failed.is_err());
    assert_eq!(replies.len(), 4);
}

#[test]
fn actual_boot_and_every_cut_use_the_registered_domain_and_intake_order() {
    for (i, path, value) in [
        (1, "/L", json!(u64::MAX.to_string())),
        (1, "/cfg/ecs", json!("18446744073709551616")),
        (1, "/actual/binding/clock", json!("other")),
        (1, "/actual/server/1", json!("909011")),
        (1, "/actual/own/1", json!("other")),
        (1, "/actual/profile", json!("other")),
        (2, "/j/actual/controls/6", json!("changed")),
        (2, "/j/actual/ecs", json!("1")),
        (2, "/j/received", json!(7)),
        (2, "/j/login_seq", json!(2)),
        (2, "/j/carrier", json!([4, 18])),
        (2, "/j/exclusive", json!(false)),
        (2, "/j/rows/0/packet/1", json!(72)),
        (2, "/j/rows/1/packet/1", json!(19_f32.to_bits())),
        (2, "/j/rows/2/index", json!(1)),
        (2, "/j/rows/3/packet/2/0/0", json!("another:overworld")),
        (2, "/j/rows/3/packet/2/0/2", json!(1)),
        (2, "/j/rows/3/packet/2/0/1", json!(1u64 << 53)),
        (2, "/j/rows/4/at_ns", json!((I - 1).to_string())),
        (2, "/j/rows/4/cursor", Value::Null),
        (2, "/j/rows/5/at_ns", json!((I - 1).to_string())),
        (2, "/j/rows/5/seq", json!(5)),
        (3, "/p/actual/binding/reservation", json!("another")),
        (3, "/p/rows/0/at_ns", json!((J - 1).to_string())),
        (4, "/d/actual/binding/world/2", json!("later")),
        (4, "/d/rows/0/at_ns", json!((D - 4).to_string())),
        (4, "/d/rows/0/cursor", json!(3)),
        (4, "/d/rows/1/seq", json!(10)),
        (4, "/d/rows/1/facts/inventory/3", json!(256)),
    ] {
        let mut req = series(true);
        *req[i].pointer_mut(path).unwrap() = value;
        reject(&req, i);
    }
    let mut req = series(true);
    req[2]["j"]["rows"] = json!(vec![Value::Null; 4097]);
    assert!(reject(&req, 2).contains("receipt limit"));
}

#[test]
fn f_and_u_are_separate_contracts_and_must_match_the_measured_values() {
    for (role, path, value) in [
        ("f", "/sensor_sequence", json!(3)),
        (
            "f",
            "/clock/received_at",
            json!("2026-12-20T04:01:01+00:00"),
        ),
        ("f", "/clock/game_tick", json!(39)),
        ("f", "/body/health_fraction", json!(0)),
        ("f", "/body/nutrition_fraction", json!(0.4)),
        ("f", "/identity/agent_id", json!("other")),
        ("u", "/source/source_seq", json!(2)),
        ("u", "/record_id", json!("seen")),
        ("u", "/inventory/slots/36/quantity", json!(2)),
        (
            "u",
            "/inventory/slots/36/component_digest",
            json!(sha256(b"changed")),
        ),
    ] {
        let mut req = series(true);
        let mut data: Value = serde_json::from_str(req[2][role]["json"].as_str().unwrap()).unwrap();
        *data.pointer_mut(path).unwrap() = value;
        req[2][role] = raw(&data.to_string());
        reject(&req, 2);
    }
    let mut req = series(true);
    req[2]["f"] = req[2]["u"].clone();
    reject(&req, 2);
    let mut req = series(true);
    req[2]["u"]["sha256"] = json!(sha256(b"wrong"));
    assert!(reject(&req, 2).contains("raw digest"));
}

#[test]
fn time_identity_and_transient_premise_changes_preempt_both_branches() {
    for meal in [false, true] {
        for (n, path, value) in [
            (3, "/r/committed_ns", json!(I + 1)), // I < C < J
            (3, "/r/committed_ns", json!(P + 1)),
            (3, "/r/read_ns", json!(P + 1)),
            (3, "/r/writer", json!(2)),
            (4, "/r1/committed_ns", json!(P - 1)),
            (4, "/r1/read_ns", json!(D + 1)),
            (4, "/r1/writer", json!(2)),
            (4, "/r1/parent", json!("other")),
            (4, "/r1/revision", json!(1)),
            (4, "/r1/step", json!(2)),
            (4, "/r1/claims", json!(1)),
            (4, "/r1/pending", json!(!meal)),
        ] {
            let mut req = series(meal);
            *req[n].pointer_mut(path).unwrap() = value;
            reject(&req, n);
        }
        for (n, cut, seq, at) in [(3, "p", 8, P), (4, "d", 10, D)] {
            for (path, value) in [
                ("/body/0", json!(9)),
                ("/body/4", json!(7)),
                ("/inventory/2", json!(5)),
                ("/inventory/7", json!(1)),
                ("/goal/2", json!(false)),
            ] {
                let mut req = series(meal);
                let t = &mut req[n][cut];
                let facts = t["facts"].clone();
                let rows = t["rows"].as_array_mut().unwrap();
                *rows.last_mut().unwrap()["facts"].pointer_mut(path).unwrap() = value;
                rows.push(row(seq, at, json!(["other"]), None, &facts));
                t["received"] = json!(seq);
                t["processed"] = json!(seq);
                reject(&req, n);
            }
        }
    }
}

#[test]
fn recomputed_digests_do_not_reauthorize_replacement_wires_or_markers() {
    let req = series(true);
    let payload = &req[4]["r1"]["payload"];
    let original = payload["a"]["json"].as_str().unwrap();
    for (path, value) in [
        ("/state/state_revision", json!(2)),
        ("/state/writer_epoch", json!(2)),
        ("/identity/branch_id", json!("other")),
        ("/clock/world_boot_id", json!("other")),
        ("/goal_epoch", json!(22)),
        ("/source/source_seq", json!(2)),
        ("/clock/core_step", json!(1)),
        ("/step_id", json!("replacement")),
        ("/command/quantity", json!(2)),
        ("/expires_game_tick", json!(100)),
        ("/preconditions/0/revision", json!(9)),
        ("/preconditions/1/revision", json!(5)),
        ("/preconditions/2/resource_id", json!("another")),
    ] {
        let mut body: Value = serde_json::from_str(original).unwrap();
        *body.pointer_mut(path).unwrap() = value;
        let mut changed = req.clone();
        changed[4]["r1"]["payload"]["a"] = intent_doc(&body.to_string());
        assert!(reject(&changed, 4).contains("Digest"));
    }
    let mut changed = req.clone();
    changed[4]["r1"]["payload"]["a"] = intent_doc(&format!("{original} "));
    assert!(reject(&changed, 4).contains("Digest"));

    let mut changed = req.clone();
    let a = &mut changed[4]["r1"]["payload"]["a"];
    let mut wire = hex::decode(a["wire"].as_str().unwrap()).unwrap();
    wire.extend_from_slice(&[0x78, 0x00]); // decoded value unchanged
    a["wire"] = json!(hex::encode(&wire));
    a["wire_sha256"] = json!(sha256(&wire));
    assert!(reject(&changed, 4).contains("stored intent bytes"));
    for key in ["press", "release"] {
        let mut changed = req.clone();
        let marker = payload[key]["json"]
            .as_str()
            .unwrap()
            .replace("\"main\"", "\"off\"");
        changed[4]["r1"]["payload"][key] = raw(&marker);
        assert!(reject(&changed, 4).contains("Original"));
    }
    let mut changed = req.clone();
    changed[4]["r1"]["payload"]["press"] = payload["release"].clone();
    assert!(reject(&changed, 4).contains("Original"));
}

#[test]
fn a_new_periodic_sample_cannot_be_used_for_the_original_choice() {
    for meal in [true, false] {
        let mut req = series(meal);
        let p = &mut req[3]["p"];
        let facts = p["facts"].clone();
        p["at_ns"] = json!((D - 3).to_string());
        // Same valid next periodic sample as the positive D case, now
        // received before P. A stale carrier at P cannot conceal it.
        p["rows"] = json!([row(7, D - 3, json!(["time", 39, []]), Some(4), &facts)]);
        assert!(reject(&req, 3).contains("ChangedBeforeCommit"));
        req[3]["p"]["carrier"] = json!([7, 39]);
        reject(&req, 3);
    }
    let mut req = series(true);
    req[2]["j"]["rows"][4]["packet"][2] =
        json!([["minecraft:overworld", 18081, 0, 1_f32.to_bits()]]);
    reject(&req, 2);
    let mut req = series(false);
    req[3]["meal"] = json!(true);
    assert!(reject(&req, 3).contains("Precondition"));
}

#[test]
fn pending_delivery_alone_is_insufficient() {
    let mut req = series(true);
    req[3]["r"]["sha256"] = json!(sha256(b"other state"));
    assert!(reject(&req, 4).contains("Original"));
    for path in [
        "/r1/message_id",
        "/r1/payload/message_id",
        "/r1/payload/a/wire_sha256",
    ] {
        let mut req = series(true);
        *req[4].pointer_mut(path).unwrap() = json!("wrong");
        reject(&req, 4);
    }
    for field in ["payload", "read_ns", "committed_ns", "parent", "claims"] {
        let mut req = series(true);
        req[4]["r1"].as_object_mut().unwrap().remove(field).unwrap();
        reject(&req, 4);
    }
}
