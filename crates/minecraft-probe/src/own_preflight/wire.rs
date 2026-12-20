//! Private, single-series transport. The child runs the actual contract
//! registry and bound receiver. A separate byte and time audit runs both
//! before returning each reply and on cold reread without starting a child.
mod pipe;
mod proof;
#[cfg(test)]
mod tests;

use super::now;
use crate::hud;
use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};

const MAX_BODY: usize = (1 << 20) - 4;
const REQUESTS: [&str; 5] = ["hello", "boot", "capture", "select", "finish"];
type Messages = [Value; 5];

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        write!(result, "{byte:02x}").expect("String");
    }
    result
}

fn hash(bytes: &[u8]) -> String {
    format!("sha256:{}", hud::hash(bytes))
}

fn decimal(v: &Value) -> Result<u64> {
    let text = v.as_str().ok_or_else(|| eyre!("expected decimal string"))?;
    let number = text.parse::<u64>()?;
    ensure!(text == number.to_string(), "unsigned decimal encoding");
    Ok(number)
}

fn compact(mut value: Value) -> Result<Vec<u8>> {
    // The two locked workspaces have different serde_json map features.
    // Opaque record strings keep their exact original byte order.
    value.sort_all_objects();
    Ok(serde_json::to_vec(&value)?)
}

/// Independent, synthetic pre-start registration. The actual client and
/// control premises must be checked separately at boot and each later cut.
pub fn registration(entity: i32, ecs: u64, writer: u64) -> Result<Value> {
    ensure!(writer == 1, "expected first writer");
    let series = pipe::nonce()?;
    let id = |name: &str| format!("{name}.{series}");
    Ok(json!({
        "binding":{"agent":id("agent"),"branch":id("branch"),"run":id("run"),
            "world":[id("world"),1,id("boot")],"epochs":[writer,1,1],"gateway":id("gateway"),
            "receiver":id("receiver"),"connection":id("connection"),"login":id("login"),
            "reservation":id("reservation"),"body":id("body"),"clock":id("clock")},
        "entity":entity,"ecs":ecs.to_string(),"own":[id("own"),id("own.boot")],
        "coordinator":[id("coordinator"),id("coordinator.boot")],"goal":id("goal"),
        "goal_revision":1,"inventory":id("inventory"),"f":id("frame"),"u":id("inventory.snapshot"),
        "j":id("sample"),"model":"hud.choice.v1","config":hash(hud::PROFILE.as_bytes()),
        "server":[7221,"909010"],"profile":"T05ad.fixed",
        "controls":["ticker","overworld","configuration","writers","management",
                    "commands","plugins","packs","tests","timing"]
    }))
}

fn boot_request(cfg: &Value, actual: &Value, l: u64) -> Value {
    json!({"cfg":cfg,"actual":actual,"L":l.to_string()})
}

fn capture_request(j: &Value, f: &Value, u: &Value) -> Value {
    let record = |value: &Value| {
        let json = value.to_string();
        json!({"json":json,"sha256":hash(json.as_bytes())})
    };
    json!({"j":j,"f":record(f),"u":record(u)})
}

fn select_request(p: &Value, r: &Value, meal: bool) -> Value {
    json!({"p":p,"r":r,"meal":meal})
}

fn finish_request(d: &Value, r1: &Value) -> Result<Value> {
    // The coordinator compares the entire stored bytea to the original
    // serialized outbox before exposing this object to the wire interface.
    ensure!(
        serde_json::to_vec(&r1["payload"])? == compact(r1["payload"].clone())?,
        "stored payload has a different encoding",
    );
    Ok(json!({"d":d,"r1":r1}))
}

fn frame(peer: &Value, seq: usize, reply: bool, body: &Value) -> Result<Vec<u8>> {
    let encoded = compact(json!({
        "protocol":"private-own-preflight","version":1,"peer":peer,
        "seq":seq,"kind":REQUESTS[seq],"direction":if reply {"reply"} else {"request"},
        "body":body
    }))?;
    framed(&encoded)
}

fn framed(encoded: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        (1..=MAX_BODY).contains(&encoded.len()),
        "invalid frame length"
    );
    let mut bytes = Vec::with_capacity(4 + encoded.len());
    bytes.extend_from_slice(&u32::try_from(encoded.len())?.to_be_bytes());
    bytes.extend_from_slice(encoded);
    Ok(bytes)
}

fn check_reply(peer: &Value, seq: usize, expected: &Value, bytes: &[u8]) -> Result<()> {
    ensure!(
        frame(peer, seq, true, expected)? == bytes,
        "invalid {} reply",
        REQUESTS[seq]
    );
    Ok(())
}

fn record(bytes: &[u8]) -> Result<Value> {
    let header = bytes
        .get(..4)
        .ok_or_else(|| eyre!("missing frame header"))?;
    let length = usize::try_from(u32::from_be_bytes(header.try_into()?))?;
    ensure!(
        (1..=MAX_BODY).contains(&length) && bytes.len() - 4 == length,
        "expected one complete IPC frame"
    );
    Ok(
        json!({"length_be":hex(header),"json":std::str::from_utf8(&bytes[4..])?,
        "sha256":hash(bytes)}),
    )
}

fn timing(seq: usize, req: &Value, last: u64, start: u64, end: u64) -> Result<()> {
    ensure!(last <= start && start <= end, "IPC monotonic chronology");
    let after_read = |v: &Value, cut: &Value| -> Result<()> {
        let committed = v["committed_ns"]
            .as_u64()
            .ok_or_else(|| eyre!("missing confirmation"))?;
        let read = v["read_ns"]
            .as_u64()
            .ok_or_else(|| eyre!("missing reread"))?;
        let sampled = decimal(&cut["at_ns"])?;
        ensure!(
            last <= committed && committed <= read && read <= sampled && sampled <= start,
            "IPC, commit, reread and observation order",
        );
        Ok(())
    };
    match seq {
        0 => (),
        1 | 2 => {
            let sampled = decimal(if seq == 1 {
                &req["L"]
            } else {
                &req["j"]["at_ns"]
            })?;
            ensure!(
                last <= sampled && sampled <= start,
                "future or stale observation"
            );
        }
        3 => after_read(&req["r"], &req["p"])?,
        4 => after_read(&req["r1"], &req["d"])?,
        _ => return Err(eyre!("unexpected IPC step")),
    }
    Ok(())
}

/// One private verifier per registration. No retry or reconnect operation.
pub struct Wire {
    pipe: pipe::Pipe,
    requests: Messages,
    turns: Vec<Value>,
    last: u64,
    failed: bool,
}

impl Wire {
    pub fn open() -> Result<Self> {
        let mut this = Self {
            pipe: pipe::Pipe::open()?,
            requests: Messages::default(),
            turns: Vec::new(),
            last: 0,
            failed: false,
        };
        this.call(0, Value::Null)?;
        Ok(this)
    }

    pub fn boot(&mut self, cfg: &Value, actual: &Value, l_ns: u64) -> Result<Value> {
        self.call(1, boot_request(cfg, actual, l_ns))
    }

    pub fn capture(&mut self, j: &Value, f: &Value, u: &Value) -> Result<Value> {
        self.call(2, capture_request(j, f, u))
    }

    pub fn select(&mut self, p: &Value, r: &Value, meal: bool) -> Result<Value> {
        self.call(3, select_request(p, r, meal))
    }

    pub fn finish(mut self, d: &Value, r1: &Value) -> Result<Value> {
        let mut response = self.call(4, finish_request(d, r1)?)?;
        response["audit"] = json!({"peer":self.pipe.peer,"turns":self.turns,"exit":0});
        Ok(response)
    }

    fn call(&mut self, seq: usize, request: Value) -> Result<Value> {
        ensure!(!self.failed, "closed own-deadline session");
        self.failed = true;
        let result = self.exchange(seq, request);
        if result.is_err() {
            self.pipe.stop()?;
        } else {
            self.failed = false;
        }
        result
    }

    fn exchange(&mut self, seq: usize, request: Value) -> Result<Value> {
        ensure!(self.turns.len() == seq, "wrong request order");
        let tx = frame(&self.pipe.peer, seq, false, &request)?;
        let start = now()?;
        let body = self.pipe.exchange(seq, &tx)?;
        let end = now()?;
        timing(seq, &request, self.last, start, end)?;
        self.last = end;
        self.requests[seq] = request;
        let rx = framed(&body)?;
        // Compare complete canonical frames before exposing anything to the
        // caller. Duplicates, unknown fields and alternate numbers cannot
        // survive a byte comparison with this independent encoding.
        let expected = proof::reply(&self.requests, seq)?;
        check_reply(&self.pipe.peer, seq, &expected, &rx)?;
        self.turns.push(
            json!({"start_ns":start.to_string(),"end_ns":end.to_string(),
            "request":record(&tx)?,"reply":record(&rx)?}),
        );
        let mut received: Value = serde_json::from_slice(&body)?;
        Ok(received["body"].take())
    }
}

/// After external pin verification, compare the independently reconstructed
/// series, PG reads and the archived raw packets. Uses no current time,
/// activation, child, authorization or issuance.
#[expect(
    clippy::too_many_arguments,
    reason = "each independent original is required"
)]
pub fn verify(
    cfg: &Value,
    actual: &Value,
    l_ns: u64,
    j: &Value,
    f: &Value,
    u: &Value,
    p: &Value,
    r: &Value,
    meal: bool,
    d: &Value,
    r1: &Value,
    boot: &Value,
    capture: &Value,
    select: &Value,
    end: &Value,
) -> Result<()> {
    let requests = [
        Value::Null,
        boot_request(cfg, actual, l_ns),
        capture_request(j, f, u),
        select_request(p, r, meal),
        finish_request(d, r1)?,
    ];
    let audit = &end["audit"];
    let peer = &audit["peer"];
    pipe::archived_peer(peer)?;
    ensure!(
        audit.as_object().is_some_and(|a| a.len() == 3)
            && audit["exit"] == 0
            && audit["turns"].as_array().is_some_and(|a| a.len() == 5),
        "incomplete IPC series",
    );
    let mut finished = end.clone();
    finished
        .as_object_mut()
        .ok_or_else(|| eyre!("terminal reply"))?
        .remove("audit")
        .ok_or_else(|| eyre!("missing audit"))?;
    let ready = json!({"ready":true});
    let mut last = 0;
    for (seq, reply) in [&ready, boot, capture, select, &finished]
        .into_iter()
        .enumerate()
    {
        let item = &audit["turns"][seq];
        let start = decimal(&item["start_ns"])?;
        let stop = decimal(&item["end_ns"])?;
        timing(seq, &requests[seq], last, start, stop)?;
        last = stop;
        let expected = proof::reply(&requests, seq)?;
        ensure!(
            compact(reply.clone())? == compact(expected)?
                && item.as_object().is_some_and(|o| o.len() == 4)
                && item["request"] == record(&frame(peer, seq, false, &requests[seq])?)?
                && item["reply"] == record(&frame(peer, seq, true, reply)?)?,
            "IPC originals disagree at {}",
            REQUESTS[seq],
        );
    }
    Ok(())
}
