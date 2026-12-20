//! Independent audit of bytes and causal position. The upstream collector
//! reconstructs the body and F/U from the raw events, the coordinator checks
//! R and R+1 and replays the ranking. Here we derive the expected IPC replies
//! from those inputs, without using any authorization or result flags.
use super::*;

const TICK: u64 = 50_000_000;
const HORIZON: u64 = 8_000_000_000;

fn profile() -> Value {
    json!({
        "revision":"78a398a077bf4dbc74e42f718a9b042478a47a65",
        "source_tree":"66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659",
        "lock":"c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4",
        "executable":"220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9",
        "input_config":"8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf",
        "effective_config":"b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e",
        "client_revision":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7",
        "client_lock":"6aec4c6ab16e7243da337c1f2685c664dc235ce04b3d1300710f13d6f89949a9",
        "java_version":"26.3","protocol":777,"rate_bits":20_f32.to_bits(),"step_ns":TICK,
        "frozen":false,"steps":0,"sprint":false,"initial_count":0,"initial_age":0,
        "initial_world_ms":0,"fresh_world":true
    })
}

fn num(v: &Value) -> Result<u64> {
    v.as_u64().ok_or_else(|| eyre!("missing unsigned integer"))
}

fn raw(v: Value) -> Result<Value> {
    let json = String::from_utf8(compact(v)?)?;
    Ok(json!({"json":json,"sha256":hash(json.as_bytes())}))
}

// Compare the complete canonical, four-field protobuf. This audit encoder is
// never used to issue an Envelope. The child uses prost and emo_contracts.
fn envelope(role: &str, record: &Value) -> Result<Value> {
    let payload = record["json"]
        .as_str()
        .ok_or_else(|| eyre!("record bytes"))?;
    let digest = hash(payload.as_bytes());
    ensure!(record["sha256"] == digest, "record digest changed");
    let urn = format!("urn:emotion-ai:contracts:2026-12-08-v2#/$defs/{role}");
    let schema = hash(include_bytes!(
        "../../../../../docs/05_contracts.schema.json"
    ));
    let mut wire = vec![];
    for (tag, value) in [
        (10, urn.as_str()),
        (18, schema.as_str()),
        (26, digest.as_str()),
        (34, payload),
    ] {
        wire.push(tag);
        let mut size = value.len();
        while size >= 128 {
            wire.push((size as u8 & 127) | 128);
            size >>= 7;
        }
        wire.push(size as u8);
        wire.extend_from_slice(value.as_bytes());
    }
    ensure!(wire.len() <= 8 << 20, "oversized envelope");
    Ok(json!({"json":payload,"sha256":digest,"wire":hex(&wire),"wire_sha256":hash(&wire)}))
}

fn upper(l: u64, t: u64) -> Result<u64> {
    let elapsed = t.checked_sub(l).ok_or_else(|| eyre!("before launch"))?;
    ensure!(elapsed < HORIZON, "past horizon");
    Ok(1 + elapsed / TICK)
}

#[derive(Default)]
struct ReceiptLog {
    n: u64,
    batch: u64,
    index: u64,
    last: u64,
    login: Option<u64>,
    state: bool,
    step: bool,
    individual: bool,
    periodic: Option<(u64, u64, u64)>,
}

impl ReceiptLog {
    fn packet(&mut self, row: &Value, l: u64, cfg: &Value) -> Result<()> {
        self.n += 1;
        let at = decimal(&row["at_ns"])?;
        let batch = num(&row["batch"])?;
        let index = num(&row["index"])?;
        ensure!(
            self.n <= 4096
                && row["seq"] == self.n
                && at >= self.last
                && batch >= self.batch
                && batch != 0
                && index
                    == if batch == self.batch {
                        self.index + 1
                    } else {
                        1
                    },
            "receipt order, batch or limit",
        );
        self.last = at;
        self.batch = batch;
        self.index = index;
        let u = upper(l, at)?;
        let p = &row["packet"];
        if p == &json!(["other"]) {
            // No time update.
        } else if p == &json!(["login", cfg["entity"], "minecraft:overworld", true]) {
            ensure!(self.login.replace(self.n).is_none(), "multiple logins");
        } else if p == &json!(["state", 20_f32.to_bits(), false]) {
            ensure!(self.login.is_some() && !self.state, "unexpected state");
            self.state = true;
        } else if p == &json!(["step", 0]) {
            ensure!(self.state && !self.step, "unexpected step");
            self.step = true;
        } else {
            ensure!(
                self.step && p[0] == "time" && p.as_array().is_some_and(|a| a.len() == 3),
                "time packet"
            );
            let g = num(&p[1])?;
            if p[2] == json!([]) {
                let (expected, cursor) = match self.periodic {
                    None => (19, 1),
                    Some((_, 19, _)) => (39, 4),
                    _ => return Err(eyre!("extra periodic clock")),
                };
                ensure!(
                    self.individual && g == expected && g < u && row["cursor"] == cursor,
                    "periodic clock or source",
                );
                self.periodic = Some((self.n, g, at));
                return Ok(());
            }
            ensure!(
                !self.individual
                    && g == 18
                    && g <= u
                    && p[2]
                        == json!([["minecraft:overworld", num(&p[2][0][1])?, 0, 1_f32.to_bits()]]),
                "individual clock",
            );
            self.individual = true;
        }
        ensure!(row["cursor"].is_null(), "spurious periodic cursor");
        Ok(())
    }

    fn cut(&mut self, requests: &Messages, seq: usize, l: u64) -> Result<Value> {
        let v = &requests[seq][["", "", "j", "p", "d"][seq]];
        let cfg = &requests[1]["cfg"];
        let facts = &requests[2]["j"]["facts"];
        ensure!(
            v["actual"] == *cfg && v["facts"] == *facts && v["exclusive"] == true,
            "boundary changed"
        );
        for row in v["rows"].as_array().ok_or_else(|| eyre!("missing rows"))? {
            ensure!(
                if seq == 2 {
                    row["facts"].is_null()
                } else {
                    row["facts"] == *facts
                },
                "intermediate body, goal or inventory change",
            );
            self.packet(row, l, cfg)?;
        }
        let at = decimal(&v["at_ns"])?;
        let (periodic, g, received) = self
            .periodic
            .ok_or_else(|| eyre!("missing periodic clock"))?;
        ensure!(
            self.last <= at
                && self.login.is_some_and(|n| v["login_seq"] == n)
                && v["processed"] == self.n
                && v["received"] == self.n
                && v["carrier"] == json!([periodic, g])
                && g == if seq == 4 { 39 } else { 19 },
            "cut, login or carrier mismatch",
        );
        self.last = at;
        Ok(
            json!({"at_ns":at.to_string(),"received_ns":received.to_string(),"processed":self.n,
            "carrier":[periodic,g],"upper":upper(l,at)?}),
        )
    }
}

fn own_input(requests: &Messages, sample: &Value, clock: &Value) -> Result<Value> {
    let cfg = &requests[1]["cfg"];
    let b = &cfg["binding"];
    let w = &b["world"];
    let own = &cfg["own"];
    raw(json!({"type":"own","record":cfg["j"],"binding":b,
        "ingress":sample["processed"],"sync":{
            "source":[w[0],w[1],w[2],own[0],own[1],1],"clock":b["clock"],
            "login":b["login"],"connection":b["connection"],"ingress":sample["carrier"][0],
            "received_ns":sample["received_ns"],"tick":19,"world_ms":950},
        "received_at":clock["received_at"],"applied_revision":1,"facts":requests[2]["j"]["facts"]}))
}

fn proposal(requests: &Messages, clock: &Value, input: &Value) -> Result<(Value, Value)> {
    let cfg = &requests[1]["cfg"];
    let binding = &cfg["binding"];
    let who = &cfg["coordinator"];
    let facts = &requests[2]["j"]["facts"];
    let r = &requests[3]["r"];
    let p = &requests[3]["p"]["at_ns"];
    let key = hash(&compact(json!([
        binding["run"],
        r["commit_id"],
        r["sha256"],
        p
    ]))?);
    let id = |prefix: &str| format!("{prefix}.{}", &key[7..]);
    let op = json!({"message":id("message"),"record":id("intent"),"step":id("step"),
        "parent":id("parent"),"action":id("action"),"goal":cfg["goal"]});
    let state = compact(
        json!({"binding":binding,"operation":op,"revision":1,"step":0,"sim_ms":0,
        "model":cfg["model"],"config":cfg["config"],"input":input["sha256"],"applied_revision":1,
        "status":"Selected"}),
    )?;
    let anchor = raw(
        json!({"id":r["commit_id"],"revision":1,"kind":"Anchor","parent":null,
        "selected_ns":p,"committed_ns":num(&r["committed_ns"])?.to_string(),
        "state":hash(&state),"outbox":null}),
    )?;
    let a = raw(json!({
        "schema_version":2,"kind":"action_intent","record_id":op["record"],
        "identity":{"agent_id":binding["agent"],"branch_id":binding["branch"],"run_id":binding["run"]},
        "source":{"source_id":who[0],"source_boot_id":who[1],"source_seq":1},
        "action_id":op["action"],"step_id":op["step"],"parent_intent_id":op["parent"],"goal_ref":cfg["goal"],
        "state":{"agent_id":binding["agent"],"branch_id":binding["branch"],"state_revision":1,
            "writer_epoch":r["writer"],"model_bundle_id":cfg["model"],"config_digest":cfg["config"]},
        "clock":clock,"embodiment_epoch":binding["epochs"][1],"goal_epoch":binding["epochs"][2],
        "lease_duration_ms":300,"command_ttl_ms":4000,"not_before_game_tick":19,"expires_game_tick":99,
        "command":{"type":"consume","item_ref":"minecraft:apple","quantity":1},
        "preconditions":[{"resource_type":"body","resource_id":binding["body"],"revision":facts["body"][0]},
            {"resource_type":"inventory","resource_id":cfg["inventory"],"revision":facts["inventory"][2]},
            {"resource_type":"goal","resource_id":cfg["goal"],"revision":cfg["goal_revision"]}],
        "retry_policy":"reconcile_before_retry"
    }))?;
    let action = envelope("ActionIntent", &a)?;
    let marker = |kind: &str| {
        raw(json!({
            "type":kind,"binding":binding,"operation":op,"selected_ns":p,
            "intent":action["wire_sha256"],"hand":"main","slot":facts["inventory"][3]
        }))
    };
    let outbox = json!({"message_id":op["message"],"a":action,
        "press":marker("press")?,"release":marker("conditional_release")?});
    Ok((anchor, outbox))
}

pub(super) fn reply(requests: &Messages, seq: usize) -> Result<Value> {
    if seq == 0 {
        return Ok(json!({"ready":true}));
    }
    let cfg = &requests[1]["cfg"];
    let l = decimal(&requests[1]["L"])?;
    let h = l
        .checked_add(HORIZON)
        .ok_or_else(|| eyre!("horizon overflow"))?;
    ensure!(
        cfg == &requests[1]["actual"]
            && cfg["profile"] == "T05ad.fixed"
            && cfg["config"] == hash(hud::PROFILE.as_bytes())
            && cfg["model"] == "hud.choice.v1",
        "registration or policy",
    );
    if seq == 1 {
        return Ok(json!({"L":l.to_string(),"H":h.to_string(),"profile":profile()}));
    }
    let mut log = ReceiptLog::default();
    let j = log.cut(requests, 2, l)?;
    let f = &requests[2]["f"];
    let frame: Value = serde_json::from_str(f["json"].as_str().ok_or_else(|| eyre!("F"))?)?;
    let input = own_input(requests, &j, &frame["clock"])?;
    if seq == 2 {
        return Ok(
            json!({"sample":j,"j":input,"f":envelope("PerceptionFrame",f)?,
            "u":envelope("InventorySnapshot",&requests[2]["u"])?}),
        );
    }
    let p = log.cut(requests, 3, l)?;
    let r = &requests[3]["r"];
    ensure!(r["writer"] == cfg["binding"]["epochs"][0], "base writer");
    let meal = requests[3]["meal"]
        .as_bool()
        .ok_or_else(|| eyre!("decision missing"))?;
    let (anchor, outbox, bound, checked) = if meal {
        let t = log
            .last
            .checked_add(4_000_000_000)
            .ok_or_else(|| eyre!("TTL overflow"))?;
        let x = l + (99 - 1) * TICK;
        let b = t.min(x).min(h);
        let last = upper(l, b - 1)?;
        ensure!(
            log.last < b && b == x && last == 98 && upper(l, b)? == 99,
            "selection expiry"
        );
        let (anchor, outbox) = proposal(requests, &frame["clock"], &input)?;
        let checked = json!({"phase":"Selected","X":x.to_string(),"H":h.to_string(),
            "T":t.to_string(),"B":b.to_string(),"last_upper":last,"not_before":19,
            "expires":99,"point":"Within","span":"Within"});
        (anchor, outbox, Some(b), checked)
    } else {
        (Value::Null, Value::Null, None, Value::Null)
    };
    if seq == 3 {
        return Ok(json!({"sample":p,"anchor":anchor,"outbox":outbox,
            "bound_ns":bound.map(|ns| ns.to_string())}));
    }
    let d = log.cut(requests, 4, l)?;
    let saved = &requests[4]["r1"];
    ensure!(
        bound.is_none_or(|b| log.last < b)
            && saved["parent"] == r["commit_id"]
            && saved["commit_id"] != r["commit_id"]
            && saved["writer"] == r["writer"]
            && saved["revision"] == 2
            && saved["step"] == 1
            && saved["claims"] == 0
            && saved["pending"] == meal
            && saved["message_id"] == outbox["message_id"]
            && saved["payload"] == outbox,
        "selection, saved outbox or D time mismatch",
    );
    Ok(json!({"sample":d,"checked":checked}))
}
