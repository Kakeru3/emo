//! Rehashed copies only. Derive carriers and clocks from this run, even
//! when no give was delivered or several observations shared a millisecond.
use super::*;

fn n(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

// Preserve the real pre prefix and construct a new suffix on the copy.
fn suffix(a: &mut Value) -> &mut Value {
    let pre = a["pre"].clone();
    let end = &mut a["end"];
    let stamp = end["post"]["hud"]["stamp_ms"].clone();
    end["trace"]
        .as_array_mut()
        .unwrap()
        .retain(|rx| n(&rx["seq"]) <= n(&pre["hud"]["watermark"]));
    end["post"] = pre;
    end["post"]["hud"]["stamp_ms"] = stamp;
    end
}

fn append(end: &mut Value, ms: u64, packet: Value) -> u64 {
    let seq = n(&end["post"]["hud"]["watermark"]) + 1;
    end["post"]["hud"]["watermark"] = json!(seq);
    let trace = end["trace"].as_array_mut().unwrap();
    let batch = n(&trace.last().unwrap()["batch"]) + 1;
    trace.push(json!({"seq":seq, "batch":batch, "ms":ms, "packet":packet}));
    seq
}

fn stack(seq: u64, slot: usize, count: u32) -> Value {
    json!({"slot":slot, "packet":seq, "count":count,
        "kind":(count != 0).then_some("minecraft:apple"), "vanilla_patch":true})
}

// An intermediate single-slot update, followed by a full projection.
fn slot(end: &mut Value, ms: u64, index: usize, count: u32) {
    let seq = n(&end["post"]["hud"]["watermark"]) + 1;
    append(
        end,
        ms,
        json!({"slot":{"state":1,"stack":stack(seq, index, count)}}),
    );
}

fn content(end: &mut Value, ms: u64, values: &[(usize, u32)]) {
    let seq = n(&end["post"]["hud"]["watermark"]) + 1;
    let mut slots: Vec<_> = (0..46).map(|i| stack(seq, i, 0)).collect();
    for &(i, count) in values {
        slots[i] = stack(seq, i, count);
    }
    append(end, ms, json!({"content":{"state":2,"slots":slots}}));
    let p = &mut end["post"];
    p["hud"]["main"] = slots[36 + n(&p["selected"]) as usize].clone();
    p["hud"]["offhand"] = slots[45].clone();
    p["hud"]["hands_match_ecs"] = json!(true);
    p["hud"]["own_menu"] = json!(true);
    p["hud"]["inventory"] = json!(seq);
    p["slots"] = json!(slots);
    p["ecs_slots"] = json!(slots);
}

fn lose_screen(end: &mut Value, ms: u64) {
    append(end, ms, json!({"invalid":{"reason":"screen"}}));
    let post = &mut end["post"];
    post["slots"] = Value::Null;
    post["hud"]["main"] = Value::Null;
    post["hud"]["offhand"] = Value::Null;
    post["hud"]["hands_match_ecs"] = json!(false);
    post["ecs_slots"] = json!((0..46).map(|i| stack(0, i, 0)).collect::<Vec<_>>());
}

fn give_lower(w: &mut Value) -> u64 {
    if w["observer"].is_null() {
        let cmd = w["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["request"].as_str().unwrap().starts_with("give "))
            .unwrap();
        return n(&cmd["started_ms"]);
    }
    let join: Value = serde_json::from_str(field(w, "join", 0).as_str().unwrap()).unwrap();
    w["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| serde_json::from_str::<Value>(m["body"].as_str().unwrap()).unwrap())
        .find(|r| {
            r["connection"] == join["connection"]
                && r["site"] == "inventory"
                && r["values"] == json!([206])
        })
        .map(|row| n(&row["from_ms"]))
        .unwrap()
}

fn preparation(c: &Copies) {
    for i in 0..5 {
        let mut p = c.source.clone();
        let w = &mut p["worlds"][i];
        let t = give_lower(w);
        let a = &mut w["attempts"][0];
        let pre = n(&a["pre"]["hud"]["stamp_ms"]);
        let end = suffix(a);
        let post = n(&end["post"]["hud"]["stamp_ms"]);
        slot(end, pre, 36, 0);
        slot(end, t, 36, 3);
        slot(end, t, 35, 0);
        content(end, t, &[(36, 3)]);
        content(end, post, &[(36, 3)]);
        positive(
            &format!("world {i} give at lower bound and post"),
            &serde_json::to_vec(&p).unwrap(),
        );
        c.change(
            &format!("world {i} wrong give count"),
            "unexpected give stack",
            |p| {
                let end = suffix(&mut p["worlds"][i]["attempts"][0]);
                slot(end, t, 36, 20);
                content(end, post, &[(36, 3)]);
            },
        );
    }

    for (label, index, count) in [
        ("short give", 36, 1),
        ("partial give", 36, 2),
        ("other slot", 37, 3),
    ] {
        c.change(label, "unexpected give stack", |p| {
            let end = suffix(&mut p["worlds"][4]["attempts"][0]);
            let ms = n(&end["post"]["hud"]["stamp_ms"]);
            content(end, ms, &[(36, 3), (index, count)]);
            content(end, ms, &[(36, 3)]);
        });
    }
    c.change(
        "temporary give followed by empty content",
        "give stack reverted",
        |p| {
            let end = suffix(&mut p["worlds"][0]["attempts"][0]);
            let ms = n(&end["post"]["hud"]["stamp_ms"]);
            slot(end, ms, 36, 3);
            content(end, ms, &[]);
            content(end, ms, &[(36, 3)]);
        },
    );
    c.change("invalidated give slot", "unexpected give stack", |p| {
        let end = suffix(&mut p["worlds"][0]["attempts"][0]);
        let ms = n(&end["post"]["hud"]["stamp_ms"]);
        append(end, ms, json!({"invalid":{"reason":"screen"}}));
        slot(end, ms, 36, 1);
        content(end, ms, &[]);
    });
    // Force equal integer timestamps. A packet included in pre still
    // cannot come from the subsequent give, even on the control server.
    c.change("give already in pre", "inventory before give", |p| {
        let w = &mut p["worlds"][4];
        let t = n(&w["attempts"][0]["connected"]["stamp_ms"]);
        for cmd in w["commands"].as_array_mut().unwrap() {
            let request = cmd["request"].as_str().unwrap();
            let give = request.starts_with("give ");
            if give || request.starts_with("data get entity ") {
                cmd["started_ms"] = json!(t);
                cmd["observed_ms"] = json!(t);
            }
            if give {
                break;
            }
        }
        let a = &mut w["attempts"][0];
        let end = suffix(a);
        content(end, t, &[(36, 3)]);
        a["pre"] = end["post"].clone();
        a["pre"]["hud"]["stamp_ms"] = json!(t);
    });
    let mut p = c.source.clone();
    let end = suffix(&mut p["worlds"][0]["attempts"][0]);
    let ms = n(&end["post"]["hud"]["stamp_ms"]);
    slot(end, ms, 36, 3);
    lose_screen(end, ms);
    positive(
        "packet zero is no new receipt",
        &serde_json::to_vec(&p).unwrap(),
    );
    p["worlds"][0]["attempts"][0]["end"]["post"]["ecs_slots"][36] = stack(0, 36, 2);
    c.rejected(
        "unprojected give ECS",
        "give sample contradiction",
        &serde_json::to_vec(&p).unwrap(),
    );
}

fn health(end: &mut Value, ms: u64, food: u32, saturation: f32) {
    let seq = append(
        end,
        ms,
        json!({"health":{"hp":19.0,"food":food,"saturation":saturation}}),
    );
    let h = &mut end["post"]["hud"];
    if h["hud"][2] != food {
        h["food_changed"] = json!(seq);
    }
    h["hud"] = json!([seq, 19.0, food, saturation]);
    h["hp"] = json!([seq, 19.0]);
}

fn waiter(c: &Copies) {
    let mut p = c.source.clone();
    let end = suffix(&mut p["worlds"][3]["attempts"][1]);
    let ms = n(&end["post"]["hud"]["stamp_ms"]);
    slot(end, ms, 36, 0);
    content(end, ms, &[]);
    health(end, ms, 20, 5.);
    positive(
        "waiter restatements with independent HP",
        &serde_json::to_vec(&p).unwrap(),
    );
    c.change("incomplete waiter", "incomplete waiter sample", |p| {
        lose_screen(suffix(&mut p["worlds"][3]["attempts"][1]), ms);
    });
    c.change("waiter wrong since login", "waiter nutrition", |p| {
        let a = &mut p["worlds"][3]["attempts"][1];
        a["pre"]["hud"]["hud"][3] = json!(2.4);
        for rx in suffix(a)["trace"].as_array_mut().unwrap() {
            if rx["packet"]["health"].is_object() {
                rx["packet"]["health"]["saturation"] = json!(2.4);
            }
        }
    });
    for (label, food, sat) in [("food", 10, 5.), ("saturation", 20, 2.4)] {
        c.change(
            &format!("waiter temporary {label}"),
            "waiter nutrition",
            |p| {
                let end = suffix(&mut p["worlds"][3]["attempts"][1]);
                health(end, ms, food, sat);
                health(end, ms, 20, 5.);
            },
        );
    }
    for case in ["slot", "content", "screen"] {
        c.change(
            &format!("waiter temporary {case}"),
            "waiter inventory",
            |p| {
                let end = suffix(&mut p["worlds"][3]["attempts"][1]);
                match case {
                    "slot" => slot(end, ms, 36, 2),
                    "content" => content(end, ms, &[(45, 3)]),
                    _ => {
                        append(end, ms, json!({"invalid":{"reason":"screen"}}));
                    }
                }
                content(end, ms, &[]);
            },
        );
    }
    for signal in ["own_event_9", "own_using_item", "own_using_cleared"] {
        let mut p = c.source.clone();
        let end = suffix(&mut p["worlds"][3]["attempts"][1]);
        let h = &mut end["post"]["hud"];
        let seq = n(&h["watermark"]) + 1;
        h["watermark"] = json!(seq);
        let signals = h["ordinary_use_signals"].as_array_mut().unwrap();
        signals.push(json!([seq, signal]));
        if signals.len() > 16 {
            signals.remove(0);
        }
        let raw = serde_json::to_vec(&p).unwrap();
        if signal == "own_using_cleared" {
            positive(signal, &raw);
        } else {
            c.rejected(signal, "waiter use signal", &raw);
        }
    }
}

fn delays(c: &Copies) {
    let mut p = c.source.clone();
    let actors = &mut p["worlds"][3]["attempts"];
    actors[2]["before"]["stamp_ms"] = actors[1]["commit"]["durable_ms"].clone();
    positive(
        "visitor without intermission",
        &serde_json::to_vec(&p).unwrap(),
    );
    for (label, reason) in [
        ("startup", "login startup delay"),
        ("single reentry", "reentry delay"),
        ("paired spawn", "spawn before departure delay"),
        ("single stop", "stop delay"),
        ("paired stop", "stop delay"),
    ] {
        for early in [0, 1] {
            let mut p = c.source.clone();
            let w = &mut p["worlds"][if label.starts_with("paired") { 3 } else { 4 }];
            let gap = 400 - early;
            match label {
                "startup" => {
                    let a = &mut w["attempts"][0];
                    let login = n(&a["pre"]["hud"]["stamp_ms"]) - (2650 - early);
                    for r in a["end"]["trace"].as_array_mut().unwrap() {
                        r["ms"] = json!(n(&r["ms"]).max(login));
                    }
                }
                "single reentry" => {
                    let before = n(&w["attempts"][1]["before"]["stamp_ms"]);
                    w["attempts"][0]["departed_ms"] = json!(before - gap);
                }
                "paired spawn" => {
                    let ms = n(&w["attempts"][0]["departed_ms"]) + gap;
                    let cmd = w["commands"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|row| {
                            row["request"]
                                .as_str()
                                .unwrap()
                                .ends_with("setworldspawn 8 200 8")
                        })
                        .unwrap();
                    cmd["started_ms"] = json!(ms);
                    cmd["observed_ms"] = json!(ms);
                }
                _ => w["attempts"][1]["departed_ms"] = json!(n(&w["stopping_ms"]) - gap),
            }
            let raw = serde_json::to_vec(&p).unwrap();
            if early == 0 {
                positive(label, &raw);
            } else {
                c.rejected(label, reason, &raw);
            }
        }
    }
}

pub(super) fn verify(c: &Copies) {
    preparation(c);
    waiter(c);
    delays(c);
}
