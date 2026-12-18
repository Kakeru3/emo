//! Attack a reserialized copy of the captured bytes, never the run, DB,
//! observed world or external digest. Every case must reach its own check.
use super::*;

fn payload(copy: &Value, i: usize) -> Value {
    serde_json::from_str(copy["worlds"][0]["messages"][i]["body"].as_str().unwrap()).unwrap()
}

fn message(copy: &mut Value, i: usize, f: impl FnOnce(&mut Value)) {
    let mut payload = payload(copy, i);
    f(&mut payload);
    copy["worlds"][0]["messages"][i]["body"] = json!(serde_json::to_string(&payload).unwrap());
}

pub(super) fn verify(original: &[u8]) {
    let source: Value = serde_json::from_slice(original).unwrap();
    let canonical = serde_json::to_vec(&source).unwrap();
    let result = check_copy(&canonical, &hash(&canonical));
    assert!(
        result.status.success(),
        "unchanged structural replay failed {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let reject_bytes = |label: &str, guard: &str, raw: Vec<u8>| {
        assert_ne!(canonical, raw, "mutation missing {label}");
        let digest = hash(&raw);
        let out = check_copy(&raw, &digest);
        let reason = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && reason.contains(guard) && !reason.contains("external digest"),
            "{label} expected {guard}, got {reason}"
        );
        eprintln!("rehashed {label} {digest} rejected by {guard}");
    };
    let reject = |label: &str, guard: &str, change: fn(&mut Value)| {
        let mut copy = source.clone();
        change(&mut copy);
        reject_bytes(label, guard, serde_json::to_vec(&copy).unwrap());
    };
    // Exercise just the structural checker. Equal milliseconds are valid
    // with advancing world age. Two inbound actions may share a tick.
    for (label, active, targets, field) in [
        ("same millisecond completion", 7, 8..=9, "ms"),
        ("same tick release", 2, 3..=4, "tick"),
    ] {
        let mut copy = source.clone();
        let value = payload(&copy, active)[field].clone();
        for target in targets {
            message(&mut copy, target, |row| row[field] = value.clone());
        }
        let raw = serde_json::to_vec(&copy).unwrap();
        let digest = hash(&raw);
        let out = check_copy(&raw, &digest);
        assert!(
            out.status.success(),
            "{label} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            json!({"structure_only":true})
        );
        eprintln!("positive control {label} {digest} structurally accepted");
    }
    reject_bytes(
        "duplicate nested claim",
        "duplicate JSON field",
        std::str::from_utf8(&canonical)
            .unwrap()
            .replacen(
                r#""claimed_epoch":1"#,
                r#""\u0063laimed_epoch":0,"claimed_epoch":1"#,
                1,
            )
            .into_bytes(),
    );
    for (label, index, field) in [
        ("conflicting branch in one event", 8, r#""kind":"release""#),
        ("duplicate generation", 7, r#""generation":99"#),
        ("duplicate packet body", 6, r#""body":[]"#),
        ("duplicate nonce", 5, r#""nonce":"other""#),
        ("duplicate version", 15, r#""v":0"#),
        ("duplicate escaped hand", 7, r#""\u0068and":"off""#),
        ("duplicate sender", 15, r#""pid":0"#),
    ] {
        let mut copy = source.clone();
        let body = &mut copy["worlds"][0]["messages"][index]["body"];
        *body = json!(
            body.as_str()
                .unwrap()
                .replacen('{', &format!("{{{field},"), 1)
        );
        reject_bytes(
            label,
            "duplicate JSON field",
            serde_json::to_vec(&copy).unwrap(),
        );
    }
    reject("nonce reuse", "nonce conflict", |p| {
        p["registration"]["plans"][0]["cases"][4][1] =
            p["registration"]["plans"][0]["cases"][3][1].clone()
    });
    reject("other world", "operation binding", |p| {
        p["worlds"][0]["attempts"][3]["assignment"]["world"] =
            p["registration"]["plans"][1]["world"].clone()
    });
    reject("new connection same sequence", "connection changed", |p| {
        message(p, 6, |row| {
            row["connection"] = json!(row["connection"].as_u64().unwrap() + 100)
        })
    });
    reject("other peer", "server identity", |p| {
        message(p, 12, |row| row["peer"] = json!("127.0.0.1:1"))
    });
    reject("other actor", "server identity", |p| {
        message(p, 7, |row| row["uuid"] = json!("other"))
    });
    reject("other hand", "active generation or item", |p| {
        message(p, 7, |row| row["hand"] = json!("off"))
    });
    reject("other item", "active generation or item", |p| {
        message(p, 8, |row| row["item"] = json!("minecraft:bread"))
    });
    reject("stale active", "active generation or item", |p| {
        message(p, 13, |row| row["generation"] = json!(2))
    });
    reject("stale body", "wrong ordinary body", |p| {
        p["worlds"][0]["attempts"][4]["actions"][0]["at"]["hud"]["generation"] = json!(2)
    });
    reject("receiver payload", "server packet bytes", |p| {
        message(p, 6, |row| row["body"][0] = json!(1))
    });
    reject("marker payload", "server packet bytes", |p| {
        message(p, 5, |row| row["body"][10] = json!(256))
    });
    reject("intervening packet", "server receive order", |p| {
        message(p, 6, |row| {
            row["rx"] = json!(row["rx"].as_u64().unwrap() + 1)
        })
    });
    reject("inverted delivery", "observer order", |p| {
        p["worlds"][0]["messages"]
            .as_array_mut()
            .unwrap()
            .swap(8, 9)
    });
    reject("discovery before departure", "observer discovery", |p| {
        let world = &mut p["worlds"][0];
        world["messages"][0]["observed_ms"] =
            json!(world["attempts"][2]["departed_ms"].as_u64().unwrap() - 1)
    });
    reject("completion omitted", "missing observer record", |p| {
        p["worlds"][0]["messages"]
            .as_array_mut()
            .unwrap()
            .remove(13);
    });
    reject("completion replay", "missing observer record", |p| {
        let copied = p["worlds"][0]["messages"][8].clone();
        p["worlds"][0]["messages"]
            .as_array_mut()
            .unwrap()
            .push(copied);
    });
    reject("completion after cancellation", "branch order", |p| {
        message(p, 3, |row| row["kind"] = json!("complete"))
    });
    reject("completion at active tick", "completion tick order", |p| {
        let active = payload(p, 7);
        message(p, 8, |row| {
            row["tick"] = active["tick"].clone();
            row["ms"] = active["ms"].clone();
        })
    });
    reject("completion tick alone", "completion tick order", |p| {
        let active = payload(p, 12);
        message(p, 13, |row| row["tick"] = active["tick"].clone())
    });
    reject("lost release", "session chronology", |p| {
        p["worlds"][0]["attempts"][2]["actions"]
            .as_array_mut()
            .unwrap()
            .pop();
    });
    reject("release on other operation", "local permit or E", |p| {
        p["worlds"][0]["attempts"][2]["actions"][1]["id"] = json!("other.release")
    });
    reject(
        "release under different permit",
        "admission chronology",
        |p| p["worlds"][0]["attempts"][2]["commit"]["admissions"][1]["id"] = json!("other.release"),
    );
    reject(
        "unauthorized launch",
        "unowned or ambiguous Java listener",
        |p| p["worlds"][0]["attempts"][2]["before"]["rows"][0]["owner"] = json!(0),
    );
    reject(
        "wildcard listener",
        "unowned or ambiguous Java listener",
        |p| p["worlds"][0]["attempts"][2]["before"]["rows"][0]["local"] = json!("00000000:8F34"),
    );
    reject(
        "ipv6 ambiguity",
        "unowned or ambiguous Java listener",
        |p| {
            let rows = p["worlds"][0]["attempts"][2]["before"]["rows"]
                .as_array_mut()
                .unwrap();
            let mut extra = rows[0].clone();
            extra["family"] = json!("tcp6");
            rows.push(extra);
        },
    );
    reject("expired", "local permit or E", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["until_ms"] = json!(0)
    });
    reject("deadline after request window", "permit start", |p| {
        let a = &mut p["worlds"][0]["attempts"][3];
        a["actions"][0]["until_ms"] =
            json!(a["commit"]["admissions"][0]["request_ms"].as_u64().unwrap() + 601)
    });
    reject("extended release deadline", "permit start", |p| {
        let a = &mut p["worlds"][0]["attempts"][2];
        a["actions"][1]["until_ms"] =
            json!(a["commit"]["admissions"][1]["request_ms"].as_u64().unwrap() + 610)
    });
    reject("deadline before durable instruction", "permit start", |p| {
        let a = &mut p["worlds"][0]["attempts"][3];
        a["actions"][0]["until_ms"] = json!(a["commit"]["durable_ms"].as_u64().unwrap() + 599)
    });
    reject(
        "premature release authority",
        "early release request",
        |p| {
            let a = &mut p["worlds"][0]["attempts"][2];
            a["actions"][1]["until_ms"] =
                json!(a["actions"][0]["finished_ms"].as_u64().unwrap() + 379 + 600)
        },
    );
    reject("dead post sample", "contradictory body evidence", |p| {
        p["worlds"][0]["attempts"][3]["end"]["post"]["hud"]["hp"][1] = json!(0.0)
    });
    reject("discarded body carriers", "stale body carrier", |p| {
        let hud = &mut p["worlds"][0]["attempts"][3]["end"]["post"]["hud"];
        hud["hp"] = Value::Null;
        hud["hud"] = Value::Null;
        hud["food_changed"] = Value::Null;
    });
    reject("truncated post sample", "sample counts or carrier", |p| {
        p["worlds"][0]["attempts"][3]["end"]["post"]["ecs_slots"]
            .as_array_mut()
            .unwrap()
            .pop();
    });
    reject("duplicate post ECS slot", "sample slot index", |p| {
        let slots = &mut p["worlds"][0]["attempts"][3]["end"]["post"]["ecs_slots"];
        slots[9] = slots[8].clone()
    });
    reject("duplicate post receiver slot", "sample slot index", |p| {
        let a = &mut p["worlds"][0]["attempts"][3];
        // If absent, inject a malformed copy from the captured pre-sample
        // into the negative control only.
        if a["end"]["post"]["slots"].is_null() {
            a["end"]["post"]["slots"] = a["pre"]["slots"].clone();
        }
        let slots = &mut a["end"]["post"]["slots"];
        slots[9] = slots[8].clone()
    });
    reject("changed watermark", "local permit or E", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["e"] = json!(0)
    });
    reject("changed outgoing", "local send event", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["events"][1]["body"][0] = json!(1)
    });
    reject("stale writer", "operation binding", |p| {
        p["worlds"][0]["attempts"][3]["assignment"]["writer"] = json!(2)
    });
    reject("missing claim", "PG outbox claim or admission", |p| {
        p["store"]["dispatch"][0]["claimed_epoch"] = json!(0)
    });
    reject("other actuator", "PG outbox claim or admission", |p| {
        p["store"]["dispatch"][3]["actuator_pid"] = json!(0)
    });
    reject("changed outbox", "PG outbox claim or admission", |p| {
        p["store"]["dispatch"][1]["payload"] = json!("{}")
    });
    reject("open admission", "PG outbox claim or admission", |p| {
        p["store"]["dispatch"][2]["closed_by"] = Value::Null
    });
    reject("extra admission", "extra operation", |p| {
        let rows = p["store"]["dispatch"].as_array_mut().unwrap();
        rows.push(rows[0].clone())
    });
    reject("changed origin", "PG journal or frame", |p| {
        p["store"]["rows"][3]["input"] = json!("{}")
    });
    reject("false issuer", "observer issuer", |p| {
        p["worlds"][0]["messages"][1]["sender"] = json!(0)
    });
    reject("missing end", "observer termination", |p| {
        message(p, 15, |row| row["kind"] = json!("more"))
    });
    reject("old observer", "observer order", |p| {
        message(p, 13, |row| row["v"] = json!(0))
    });
    reject("swapped binary", "child provenance", |p| {
        p["worlds"][0]["server"]["exe"] = p["worlds"][1]["server"]["exe"].clone()
    });
    reject("observed control", "unexpected control observer", |p| {
        p["worlds"][1]["observer"] = json!(1)
    });
    reject("console timestamp overflow", "console chronology", |p| {
        p["worlds"][0]["commands"][0]["started_ms"] = json!(u64::MAX)
    });
    reject("extra console command", "console count", |p| {
        let commands = p["worlds"][1]["commands"].as_array_mut().unwrap();
        commands.push(commands[0].clone())
    });
    reject("wrong console command", "console proof", |p| {
        p["worlds"][0]["commands"][0]["request"] = json!("other")
    });
}
