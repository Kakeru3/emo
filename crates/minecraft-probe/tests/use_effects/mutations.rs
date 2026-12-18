//! Read-only mutations of copies of a full fresh run. Each copy gets a
//! new external digest and must reach the specified structural guard.
use super::*;

#[path = "preflight.rs"]
mod preflight;

struct Copies {
    source: Value,
    canonical: Vec<u8>,
}

impl Copies {
    fn rejected(&self, label: &str, check: &str, raw: &[u8]) {
        assert_ne!(self.canonical, raw, "mutation absent: {label}");
        let digest = hash(raw);
        let out = check_copy(raw, &digest);
        let reason = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && reason.contains(check) && !reason.contains("external digest"),
            "{label} expected {check}, got {reason}"
        );
        eprintln!("rehashed {label} {digest} rejected by {check}");
    }

    fn change(&self, label: &str, check: &str, f: impl FnOnce(&mut Value)) {
        let mut p = self.source.clone();
        f(&mut p);
        self.rejected(label, check, &serde_json::to_vec(&p).unwrap());
    }

    fn event(
        &self,
        label: &str,
        check: &str,
        kind: &str,
        which: usize,
        f: impl FnOnce(&mut Value),
    ) {
        self.change(label, check, |p| edit(&mut p["worlds"][0], kind, which, f));
    }
}

fn positive(label: &str, raw: &[u8]) {
    let digest = hash(raw);
    let out = check_copy(raw, &digest);
    assert!(
        out.status.success(),
        "{label} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"structure_only":true})
    );
    eprintln!("structural control {label} {digest}");
}

fn field<'a>(w: &'a mut Value, kind: &str, which: usize) -> &'a mut Value {
    if kind == "effect" {
        return &mut w["effects"][which]["raw"]["body"];
    }
    let row = w["messages"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|m| {
            let header: Value = serde_json::from_str(m["body"].as_str().unwrap()).unwrap();
            header["kind"] == kind || (header["kind"] == "write" && header["site"] == kind)
        })
        .nth(which)
        .unwrap();
    &mut row["body"]
}

fn edit(w: &mut Value, kind: &str, which: usize, f: impl FnOnce(&mut Value)) {
    let body = field(w, kind, which);
    let mut header: Value = serde_json::from_str(body.as_str().unwrap()).unwrap();
    f(&mut header);
    *body = json!(serde_json::to_string(&header).unwrap());
}

fn duplicates(c: &Copies) {
    c.rejected(
        "duplicate nested claim",
        "duplicate JSON field",
        std::str::from_utf8(&c.canonical)
            .unwrap()
            .replacen(
                r#""claimed_epoch":1"#,
                r#""\u0063laimed_epoch":0,"claimed_epoch":1"#,
                1,
            )
            .as_bytes(),
    );
    for (kind, key) in [
        ("effect", r#""generation":2"#),
        ("effect", r#""\u006e":0"#),
        ("slot", r#""values":[]"#),
        ("eat", r#""\u0062egin":0"#),
        ("active", r#""\u0068and":"off""#),
        ("complete", r#""kind":"release""#),
        ("end", r#""v":1"#),
    ] {
        for suffix in [false, true] {
            c.change(
                &format!("{kind} duplicate {key} suffix={suffix}"),
                "duplicate JSON field",
                |p| {
                    let b = field(&mut p["worlds"][0], kind, 0);
                    let text = b.as_str().unwrap();
                    let inner = &text[1..text.len() - 1];
                    *b = json!(if suffix {
                        format!("{{{inner},{key}}}")
                    } else {
                        format!("{{{key},{inner}}}")
                    });
                },
            );
        }
    }
}

fn observer(c: &Copies) {
    let mut copy = c.source.clone();
    let w = &mut copy["worlds"][0];
    let active: Value = serde_json::from_str(field(w, "active", 0).as_str().unwrap()).unwrap();
    for kind in ["release", "clear"] {
        edit(w, kind, 0, |row| row["tick"] = active["tick"].clone());
    }
    positive("same tick release", &serde_json::to_vec(&copy).unwrap());

    c.change(
        "measurement on research channel",
        "measurement channel",
        |p| {
            let w = &mut p["worlds"][0];
            let raw = w["effects"][0]["raw"].clone();
            w["messages"].as_array_mut().unwrap().push(raw);
        },
    );
    c.change("visitor as measurement", "measurement channel", |p| {
        p["worlds"][0]["effects"][0]["raw"]["body"] = p["worlds"][3]["messages"][0]["body"].clone();
    });
    c.change("research event relabeled", "measurement channel", |p| {
        edit(&mut p["worlds"][3], "complete", 0, |r| {
            r["kind"] = json!("effect")
        });
    });
    c.change("false issuer", "observer issuer", |p| {
        p["worlds"][0]["effects"][0]["raw"]["sender"] = json!(0)
    });
    c.change("wrong uid", "observer issuer", |p| {
        p["worlds"][0]["messages"][0]["uid"] = json!(u32::MAX)
    });
    c.change("witness before occurrence", "observer order", |p| {
        p["worlds"][0]["messages"][0]["observed_ms"] = json!(0)
    });
    c.change("missing effect", "observer order", |p| {
        p["worlds"][0]["effects"].as_array_mut().unwrap().remove(0);
    });
    c.change("missing award detail", "observer order", |p| {
        p["worlds"][0]["messages"].as_array_mut().unwrap().remove(1);
    });
    c.change("replayed effect", "observer order", |p| {
        let effects = p["worlds"][0]["effects"].as_array_mut().unwrap();
        effects.push(effects[0].clone());
    });
    c.change("inverted delivery", "observer order", |p| {
        p["worlds"][0]["messages"]
            .as_array_mut()
            .unwrap()
            .swap(1, 2)
    });
    c.event("wrong version", "observer order", "end", 0, |r| {
        r["v"] = json!(1)
    });
    c.event("wrong final count", "observer termination", "end", 0, |r| {
        r["writes"] = json!(0)
    });
    c.event("no terminal", "observer termination", "end", 0, |r| {
        r["kind"] = json!("pending")
    });
    c.event("another peer", "server identity", "join", 0, |r| {
        r["peer"] = json!("other")
    });
    c.event("other actor", "server identity", "active", 1, |r| {
        r["uuid"] = json!(uuid(VISITOR))
    });
    c.event(
        "other hand",
        "active generation or item",
        "active",
        1,
        |r| r["hand"] = json!("off"),
    );
    c.event(
        "other item",
        "active generation or item",
        "complete",
        0,
        |r| r["item"] = json!("minecraft:bread"),
    );
    c.event(
        "stale active generation",
        "active generation or item",
        "complete",
        0,
        |r| r["generation"] = json!(1),
    );
    c.event("release as completion", "branch order", "release", 0, |r| {
        r["kind"] = json!("complete")
    });
    c.event(
        "new connection same sequence",
        "connection changed",
        "use",
        1,
        |r| r["connection"] = json!(r["connection"].as_u64().unwrap().wrapping_add(1)),
    );
    c.event("marker bytes", "server packet bytes", "marker", 1, |r| {
        r["body"][10] = json!(256)
    });
    c.event("receiver bytes", "server packet bytes", "use", 1, |r| {
        r["body"][0] = json!(1)
    });
    c.event(
        "intervening packet",
        "server receive order",
        "use",
        1,
        |r| r["rx"] = json!(r["rx"].as_u64().unwrap() + 1),
    );
    c.change("completion in active tick", "completion tick order", |p| {
        let w = &mut p["worlds"][0];
        let active: Value = serde_json::from_str(field(w, "active", 1).as_str().unwrap()).unwrap();
        edit(w, "complete", 0, |r| r["tick"] = active["tick"].clone());
    });
    for (kind, which) in [("active", 1), ("clear", 0), ("clear", 1)] {
        c.event(
            &format!("{kind} {which} in later tick"),
            "callback tick mismatch",
            kind,
            which,
            |row| row["tick"] = json!(row["tick"].as_u64().unwrap() + 1),
        );
    }
}

fn writers(c: &Copies) {
    c.change(
        "swapped measurement while preserving numbers",
        "measurement authority",
        |p| {
            let w = &mut p["worlds"][0];
            let second: Value =
                serde_json::from_str(field(w, "effect", 1).as_str().unwrap()).unwrap();
            edit(w, "effect", 0, |r| {
                for key in ["generation", "connection", "nonce", "food", "slot"] {
                    r[key] = second[key].clone();
                }
            });
        },
    );
    c.event(
        "another operation",
        "measurement authority",
        "effect",
        0,
        |r| r["nonce"] = json!("other"),
    );
    c.event("different use", "measurement authority", "effect", 0, |r| {
        r["generation"] = json!(1)
    });
    c.event(
        "extra measurement field",
        "measurement shape",
        "effect",
        0,
        |r| r["authority"] = json!("audit"),
    );
    for (axis, index) in [
        ("food", 0),
        ("food", 1),
        ("slot", 0),
        ("slot", 1),
        ("slot", 2),
        ("slot", 3),
        ("slot", 4),
        ("slot", 5),
    ] {
        c.event(
            &format!("candidate {axis}[{index}]"),
            "measurement values",
            "effect",
            0,
            |r| r[axis][index] = json!(-1),
        );
    }
    c.event("writer generation", "writer generation", "eat", 0, |r| {
        r["generation"] = json!(1)
    });
    c.event("writer clock", "writer boundaries", "eat", 0, |r| {
        r["from_ms"] = json!(u64::MAX)
    });
    c.event("writer order", "writer boundaries", "slot", 0, |r| {
        r["finish"] = r["begin"].clone()
    });
    c.event("unidentified writer", "unknown writer", "slot", 0, |r| {
        r["generation"] = json!(0);
        r["site"] = json!("other")
    });
    c.event("missing raw setter", "required writes", "slot", 0, |r| {
        r["generation"] = json!(0);
        r["site"] = json!("inventory");
        r["values"] = json!([110]);
    });
    c.event("missing raw food", "required writes", "eat", 0, |r| {
        r["generation"] = json!(0);
        r["site"] = json!("nutrition");
        r["values"] = json!([110]);
    });
    for (kind, i, guard) in [
        ("eat", 2, "eat arguments"),
        ("eat", 3, "eat arguments"),
        ("eat", 4, "eat calculation"),
        ("eat", 5, "eat calculation"),
        ("eat", 6, "eat stores"),
        ("eat", 9, "eat stores"),
        ("eat", 10, "eat stores"),
        ("eat", 13, "eat stores"),
        ("eat", 15, "eat stores"),
        ("slot", 0, "slot selection"),
        ("slot", 1, "slot selection"),
        ("slot", 4, "remainder or setter argument"),
        ("slot", 12, "remainder or setter argument"),
        ("slot", 14, "locked slot stores"),
        ("slot", 15, "locked slot stores"),
        ("slot", 17, "locked slot stores"),
        ("slot", 20, "locked slot stores"),
    ] {
        c.event(&format!("raw {kind} field {i}"), guard, kind, 0, |r| {
            r["values"][i] = json!(r["values"][i].as_i64().unwrap() ^ 1)
        });
    }
    c.change("competing store", "saturation stores", |p| {
        edit(&mut p["worlds"][2], "saturation", 0, |r| {
            r["values"][3] = json!(0)
        })
    });
    c.change("clear after value", "locked slot stores", |p| {
        edit(&mut p["worlds"][1], "clear", 1, |r| {
            r["values"][8] = json!(3)
        })
    });
}

fn authorities(c: &Copies) {
    for actor in [false, true] {
        c.change(
            &format!("postmaster shared live PID actor={actor}"),
            "overlapping PostgreSQL process",
            |p| {
                let w = &p["worlds"][0];
                p["pg"]["process"]["pid"] = if actor {
                    w["attempts"][3]["process"]["pid"].clone()
                } else {
                    w["server"]["pid"].clone()
                };
            },
        );
    }
    c.change("missing PG settings", "PostgreSQL registration", |p| {
        p["pg"]["configs"] = json!([]);
    });
    c.change("impossible PG successor", "PostgreSQL registration", |p| {
        p["pg"]["started_us"] = json!(i64::MAX);
    });
    for issuer in [false, true] {
        c.change(
            &format!("private endpoint is a Java socket issuer={issuer}"),
            "Java and private endpoint alias",
            |p| {
                let w = &mut p["worlds"][0];
                let inode = w["attempts"][3]["connected"]["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["state"] == "01")
                    .unwrap()["inode"]
                    .clone();
                if issuer {
                    w["observer"] = inode;
                } else {
                    w["attempts"][3]["authority"] = inode;
                }
            },
        );
    }
    // Both endpoints can look valid in isolation with a new inode. The
    // participant waiting through the visitor's join must remain connected.
    for client in [true, false] {
        c.change(
            &format!("replaced waiting socket client={client}"),
            "paired session continuity",
            |p| {
                let attempts = &mut p["worlds"][3]["attempts"];
                let target = attempts[1]["process"]["pid"].clone();
                let rows = attempts[2]["before"]["rows"].as_array_mut().unwrap();
                let row = rows
                    .iter_mut()
                    .find(|r| r["state"] == "01" && (r["owner"] == target) == client)
                    .unwrap();
                row["inode"] = json!(u64::MAX);
            },
        );
    }
    c.change("fresh predictor skipped", "prediction sequence", |p| {
        let a = &mut p["worlds"][4]["attempts"][1];
        a["actions"][0]["seq"] = json!(0);
        // No marker or observer on the ordinary control path. Also
        // change both copies of the UseItem body's sequence varint.
        a["actions"][0]["events"][0]["body"][1] = json!(0);
        a["end"]["events"][0]["body"][1] = json!(0);
    });
    c.change("insertion coordinate", "observer manifest", |p| {
        p["registration"]["build"]["insertions"][0]["before"][0] = json!(0)
    });
    c.change("replacement recorder", "observer manifest", |p| {
        p["registration"]["build"]["recorder_sha256"] = json!("other")
    });
    c.change("nonce reuse", "nonce conflict", |p| {
        p["registration"]["plans"][0]["cases"][4][1] =
            p["registration"]["plans"][0]["cases"][3][1].clone();
    });
    c.change("other world", "operation binding", |p| {
        p["worlds"][0]["attempts"][3]["assignment"]["world"] =
            p["registration"]["plans"][1]["world"].clone();
    });
    c.change("changed writer", "operation binding", |p| {
        p["worlds"][0]["attempts"][3]["assignment"]["writer"] = json!(2)
    });
    c.change("other body", "operation binding", |p| {
        let mut copy = p["worlds"][3]["attempts"][2]["pre"].clone();
        copy["hud"]["session"] = p["worlds"][3]["attempts"][1]["pre"]["hud"]["session"].clone();
        p["worlds"][3]["attempts"][1]["pre"] = copy;
    });
    c.change("wrong server", "child provenance", |p| {
        p["worlds"][0]["server"]["exe"] = p["worlds"][4]["server"]["exe"].clone()
    });
    c.change(
        "unauthorized launch",
        "unowned or ambiguous Java listener",
        |p| {
            p["worlds"][0]["attempts"][2]["before"]["rows"][0]["owner"] = json!(0);
        },
    );
    c.change(
        "wildcard listener",
        "unowned or ambiguous Java listener",
        |p| {
            p["worlds"][0]["attempts"][2]["before"]["rows"][0]["local"] = json!("00000000:8F34");
        },
    );
    c.change(
        "ambiguous ipv6",
        "unowned or ambiguous Java listener",
        |p| {
            let rows = p["worlds"][0]["attempts"][2]["before"]["rows"]
                .as_array_mut()
                .unwrap();
            let mut row = rows[0].clone();
            row["family"] = json!("tcp6");
            rows.push(row);
        },
    );
    c.change("lost release", "session chronology", |p| {
        p["worlds"][0]["attempts"][2]["actions"]
            .as_array_mut()
            .unwrap()
            .pop();
    });
    c.change(
        "release under different permit",
        "admission chronology",
        |p| p["worlds"][0]["attempts"][2]["commit"]["admissions"][1]["id"] = json!("other.release"),
    );
    c.change("release on different operation", "local permit or E", |p| {
        p["worlds"][0]["attempts"][2]["actions"][1]["id"] = json!("other.release")
    });
    for (case, step) in [(2, 1), (3, 0)] {
        c.change(
            &format!("extended permit step {step}"),
            "permit start",
            |p| {
                let a = &mut p["worlds"][0]["attempts"][case];
                a["actions"][step]["until_ms"] = json!(
                    a["commit"]["admissions"][step]["request_ms"]
                        .as_u64()
                        .unwrap()
                        + 601
                )
            },
        );
    }
    c.change("before durable", "permit start", |p| {
        let a = &mut p["worlds"][0]["attempts"][3];
        a["actions"][0]["until_ms"] = json!(a["commit"]["durable_ms"].as_u64().unwrap() + 599)
    });
    c.change("early release", "early release request", |p| {
        let a = &mut p["worlds"][0]["attempts"][2];
        a["actions"][1]["until_ms"] =
            json!(a["actions"][0]["finished_ms"].as_u64().unwrap() + 379 + 600)
    });
    c.change("expired", "local permit or E", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["until_ms"] = json!(0)
    });
    c.change("watermark", "local permit or E", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["e"] = json!(0)
    });
    c.change("outgoing packet", "local send event", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["events"][1]["body"][0] = json!(1)
    });
    c.change("observed control", "unexpected control observer", |p| {
        p["worlds"][4]["observer"] = json!(u64::MAX)
    });
    c.change("extra command", "console count", |p| {
        let commands = p["worlds"][4]["commands"].as_array_mut().unwrap();
        commands.push(commands[0].clone());
    });
    c.change("command time overflow", "console chronology", |p| {
        p["worlds"][0]["commands"][0]["started_ms"] = json!(u64::MAX)
    });
    c.change("other command", "console proof", |p| {
        p["worlds"][0]["commands"][0]["request"] = json!("other")
    });
    for (name, bad) in [
        ("claimed_epoch", json!(0)),
        ("actuator_pid", json!(0)),
        ("payload", json!("{}")),
        ("closed_by", Value::Null),
        ("agent_id", json!("other")),
    ] {
        c.change(name, "PG outbox claim or admission", |p| {
            p["store"]["dispatch"][0][name] = bad
        });
    }
    c.change("extra admission", "extra operation", |p| {
        let messages = p["store"]["dispatch"].as_array_mut().unwrap();
        messages.push(messages[0].clone());
    });
    for name in ["input", "state", "source_boot_id"] {
        c.change(name, "PG journal or frame", |p| {
            p["store"]["rows"][3][name] = json!("{}")
        });
    }
}

fn receiver(c: &Copies) {
    c.change("observer label in HUD", "ordinary signal source", |p| {
        let hud = &mut p["worlds"][0]["attempts"][3]["end"]["post"]["hud"];
        hud["ordinary_use_signals"] = json!([[hud["watermark"], "observer-measurement"]]);
    });
    c.change("invalid state id", "inventory state id", |p| {
        let end = &mut p["worlds"][0]["attempts"][3]["end"];
        let content = end["trace"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find_map(|r| r["packet"].get_mut("content"))
            .unwrap();
        content["state"] = json!(32_768);
    });
    // Keep the re-read and all intermediate stores arithmetically
    // consistent while contradicting the actual actor's initial value.
    c.event(
        "coherent different saturation",
        "nutrition baseline",
        "eat",
        0,
        |r| {
            let values = &mut r["values"];
            let old = if values[1] == 0 { 1_f32 } else { 0_f32 };
            let new = (old + 2.4_f32).min(values[4].as_f64().unwrap() as f32);
            for i in [1, 7, 9, 15] {
                values[i] = json!(old.to_bits());
            }
            for i in [5, 11, 13] {
                values[i] = json!(new.to_bits());
            }
        },
    );
    for (world, i) in [(0, 3), (2, 1)] {
        c.change(
            &format!("fresh false saturation in world {world}"),
            "nutrition contradiction",
            |p| {
                let end = &mut p["worlds"][world]["attempts"][i]["end"];
                let n = end["post"]["hud"]["hud"][0].clone();
                let row = end["trace"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|r| r["seq"] == n)
                    .unwrap();
                row["packet"]["health"]["saturation"] = json!(19.5);
                end["post"]["hud"]["hud"][3] = json!(19.5);
            },
        );
    }
    c.change("stale body", "wrong ordinary body", |p| {
        p["worlds"][0]["attempts"][3]["actions"][0]["at"]["hud"]["generation"] = json!(2)
    });
    c.change("dead post sample", "contradictory body evidence", |p| {
        p["worlds"][0]["attempts"][3]["end"]["post"]["hud"]["hp"][1] = json!(0.)
    });
    c.change("discarded body carriers", "stale body carrier", |p| {
        let h = &mut p["worlds"][0]["attempts"][3]["end"]["post"]["hud"];
        h["hp"] = Value::Null;
        h["hud"] = Value::Null;
        h["food_changed"] = Value::Null;
    });
    c.change("truncated post sample", "sample counts or carrier", |p| {
        p["worlds"][0]["attempts"][3]["end"]["post"]["ecs_slots"]
            .as_array_mut()
            .unwrap()
            .pop();
    });
    for slots in ["slots", "ecs_slots"] {
        c.change(slots, "sample slot index", |p| {
            let s = &mut p["worlds"][0]["attempts"][3]["end"]["post"][slots];
            s[9] = s[8].clone();
        });
    }
    c.change("replayed trace row", "packet chronology", |p| {
        let trace = p["worlds"][0]["attempts"][3]["end"]["trace"]
            .as_array_mut()
            .unwrap();
        trace.insert(1, trace[0].clone());
    });
    c.change("lost login", "login not first", |p| {
        p["worlds"][0]["attempts"][3]["end"]["trace"]
            .as_array_mut()
            .unwrap()
            .remove(0);
    });
    c.change("missing trace carrier", "body trace mismatch", |p| {
        let a = &mut p["worlds"][0]["attempts"][3];
        let n = a["end"]["post"]["hud"]["hud"][0].clone();
        a["end"]["trace"]
            .as_array_mut()
            .unwrap()
            .retain(|r| r["seq"] != n);
    });
    c.change("lost slot namespace", "lost inventory namespace", |p| {
        let end = &mut p["worlds"][0]["attempts"][3]["end"];
        let n = end["post"]["hud"]["main"]["packet"].clone();
        let r = end["trace"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["seq"] == n)
            .unwrap();
        r["packet"] = json!({"invalid":{"reason":"negative_slot"}});
    });
}

fn edit_writes(world: &mut Value, mut f: impl FnMut(&mut Value)) {
    for message in world["messages"].as_array_mut().unwrap() {
        let mut row: Value = serde_json::from_str(message["body"].as_str().unwrap()).unwrap();
        if row["kind"] == "write" {
            f(&mut row);
            message["body"] = json!(row.to_string());
        }
    }
}

fn give(c: &Copies) {
    let mut p = c.source.clone();
    let w = &mut p["worlds"][3];
    let join: Value = serde_json::from_str(field(w, "join", 0).as_str().unwrap()).unwrap();
    let belongs =
        |row: &Value| row["connection"] == join["connection"] && row["site"] == "inventory";
    let cmd = w["commands"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|cmd| cmd["request"] == "give HudVisitor apple 3")
        .unwrap();
    let t = cmd["started_ms"].as_u64().unwrap();
    cmd["observed_ms"] = json!(t);
    let mut begins = std::collections::BTreeMap::new();
    edit_writes(w, |row| {
        if belongs(row)
            && let Some(site @ (338 | 189 | 206)) = row["values"][0].as_u64()
        {
            begins.insert(site, row["begin"].clone());
            row["from_ms"] = json!(t);
            row["to_ms"] = json!(t);
        }
    });
    positive("visitor give in one ms", &serde_json::to_vec(&p).unwrap());

    for (label, key, value, guard) in [
        (
            "insert before give",
            "from_ms",
            json!(t - 1),
            "give chronology",
        ),
        (
            "insert after feedback",
            "to_ms",
            json!(t + 1),
            "give chronology",
        ),
        (
            "missing insert",
            "values",
            json!([120]),
            "missing or ambiguous give calls",
        ),
        ("duplicate add", "values", json!([189]), "give call nesting"),
    ] {
        let mut copy = p.clone();
        edit_writes(&mut copy["worlds"][3], |row| {
            if belongs(row) && row["values"] == json!([338]) {
                row[key] = value.clone();
            }
        });
        c.rejected(label, guard, &serde_json::to_vec(&copy).unwrap());
    }
    edit_writes(&mut p["worlds"][3], |row| {
        if belongs(row) {
            match row["values"][0].as_u64() {
                Some(189) => row["begin"] = begins[&206].clone(),
                Some(206) => row["begin"] = begins[&189].clone(),
                _ => {}
            }
        }
    });
    c.rejected(
        "swapped give starts with unchanged finish order",
        "give call nesting",
        &serde_json::to_vec(&p).unwrap(),
    );
}

fn chronology(c: &Copies) {
    let ms = |v: &Value| v.as_u64().unwrap();
    // Compare occurrence, even if the parent recorded the datagram later.
    // Include a passive participant and the second, overlapping W5 login.
    for (world, actor) in [(0, 3), (3, 1), (3, 2)] {
        let mut p = c.source.clone();
        let w = &mut p["worlds"][world];
        let join: Value = serde_json::from_str(field(w, "join", actor).as_str().unwrap()).unwrap();
        let start = ms(&join["ms"]);
        let label = format!("world {world} actor {actor} login");
        p["worlds"][world]["attempts"][actor]["end"]["trace"][0]["ms"] = json!(start);
        positive(
            &format!("{label} at join"),
            &serde_json::to_vec(&p).unwrap(),
        );
        p["worlds"][world]["attempts"][actor]["end"]["trace"][0]["ms"] = json!(start - 1);
        c.rejected(
            &label,
            "login before join",
            &serde_json::to_vec(&p).unwrap(),
        );
    }

    for (world, actor, step, label) in [(4, 1, 0, "control use"), (0, 2, 1, "release")] {
        let mut p = c.source.clone();
        let a = &mut p["worlds"][world]["attempts"][actor];
        let op = &a["actions"][step];
        let e = ms(&op["e"]);
        let finish = ms(&op["finished_ms"]);
        let end = &mut a["end"];
        let trace = end["trace"].as_array().unwrap();
        let i = trace.partition_point(|r| ms(&r["seq"]) <= e);
        if i == trace.len() {
            // An interrupted use need not deliver another tracked packet.
            // Add one unchanged selection on the verifier copy alone.
            assert_eq!(step, 1);
            let batch = ms(&trace.last().unwrap()["batch"]) + 1;
            let seq = ms(&end["post"]["hud"]["watermark"]) + 1;
            let slot = end["post"]["selected"].clone();
            end["post"]["hud"]["watermark"] = json!(seq);
            end["trace"].as_array_mut().unwrap().push(json!({
                "seq":seq, "batch":batch, "packet":{"held":{"slot":slot}}
            }));
        }
        end["trace"][i]["ms"] = json!(finish);
        positive(
            &format!("{label} at finish"),
            &serde_json::to_vec(&p).unwrap(),
        );
        p["worlds"][world]["attempts"][actor]["end"]["trace"][i]["ms"] = json!(finish - 1);
        c.rejected(
            label,
            "receipt before enqueue finish",
            &serde_json::to_vec(&p).unwrap(),
        );
        if step == 0 {
            let trace = &mut p["worlds"][world]["attempts"][actor]["end"]["trace"];
            for row in &mut trace.as_array_mut().unwrap()[i..] {
                row["ms"] = json!(finish - 1);
            }
            c.rejected(
                "control change and subsequent carriers",
                "receipt before enqueue finish",
                &serde_json::to_vec(&p).unwrap(),
            );
        }
    }

    let mut p = c.source.clone();
    let w = &mut p["worlds"][1];
    let clear: Value = serde_json::from_str(field(w, "clear", 1).as_str().unwrap()).unwrap();
    let finish = ms(&clear["to_ms"]);
    let commands = w["commands"].as_array_mut().unwrap();
    let i = commands
        .iter()
        .position(|cmd| cmd["request"] == "clear HudResident minecraft:apple 1")
        .unwrap();
    commands[i]["observed_ms"] = json!(finish);
    positive(
        "clear feedback at write end",
        &serde_json::to_vec(&p).unwrap(),
    );
    // Stretch the interval past feedback, preserving recorder order for
    // any subsequent endpoints that shared the original millisecond.
    edit_writes(&mut p["worlds"][1], |row| {
        for (order, time) in [("begin", "from_ms"), ("finish", "to_ms")] {
            if ms(&row[order]) >= ms(&clear["finish"]) && ms(&row[time]) == finish {
                row[time] = json!(finish + 1);
            }
        }
    });
    c.rejected(
        "early clear feedback",
        "clear feedback before write end",
        &serde_json::to_vec(&p).unwrap(),
    );
}

pub(super) fn verify(original: &[u8]) {
    let old = check_with(env!("CARGO_BIN_EXE_use-route"), original, &hash(original));
    let reason = String::from_utf8_lossy(&old.stderr);
    assert!(
        !old.status.success()
            && !reason.contains("external digest")
            && (reason.contains("unknown field") || reason.contains("unknown variant")),
        "old format accepted new records or rejected before decoding: {reason}"
    );
    let source: Value = serde_json::from_slice(original).unwrap();
    let canonical = serde_json::to_vec(&source).unwrap();
    positive("unchanged copy", &canonical);
    let c = Copies { source, canonical };
    duplicates(&c);
    observer(&c);
    writers(&c);
    authorities(&c);
    receiver(&c);
    chronology(&c);
    give(&c);
    preflight::verify(&c);
    stale_and_fresh(&c);
}

fn stale_and_fresh(c: &Copies) {
    for lag in [0, 1] {
        c.change(
            &format!("food change at E minus {lag}"),
            "stale body carrier",
            |p| {
                let a = &mut p["worlds"][0]["attempts"][3];
                let n = a["actions"][0]["e"].as_u64().unwrap() - lag;
                a["end"]["post"]["hud"]["food_changed"] = json!(n);
            },
        );
    }
    // Retain the packet order and make the ECS, HUD, receiver snapshots
    // and all post-enqueue carriers agree with the false count. The
    // disagreement is only detectable by comparison with the write.
    for count in [3, 4] {
        c.change(
            &format!("fresh selected count {count}"),
            "slot contradiction or missing",
            |p| {
                let a = &mut p["worlds"][0]["attempts"][3];
                let e = a["actions"][0]["e"].as_u64().unwrap();
                let index = a["pre"]["hud"]["main"]["slot"].as_u64().unwrap() as usize;
                let end = &mut a["end"];
                for r in end["trace"].as_array_mut().unwrap() {
                    if r["seq"].as_u64().unwrap() > e {
                        let packet = &mut r["packet"];
                        if packet["content"].is_object() {
                            packet["content"]["slots"][index]["count"] = json!(count);
                        } else if packet["slot"]["stack"]["slot"] == index {
                            packet["slot"]["stack"]["count"] = json!(count);
                        }
                    }
                }
                end["post"]["hud"]["main"]["count"] = json!(count);
                end["post"]["slots"][index]["count"] = json!(count);
                end["post"]["ecs_slots"][index]["count"] = json!(count);
            },
        );
    }
}
