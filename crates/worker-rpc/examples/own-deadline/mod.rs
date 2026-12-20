//! The same service runs in the private example and in offline integration
//! tests. No future observations are needed to prepare an earlier answer.
mod input;
mod originals;
mod selection;

use emo_contracts::{Contracts, parse_bounded_json, sha256};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
};
use worker_rpc::{
    game_tick as t,
    gateway_lease::{self as g, bound as b},
    wire::StreamCursor,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAX_BODY: usize = (1 << 20) - 4;
const REQUESTS: [&str; 5] = ["hello", "boot", "capture", "select", "finish"];

fn require(ok: bool, reason: &'static str) -> Result {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn fields(value: &Value, names: &str) -> Result {
    let fields = value.as_object().ok_or("object required")?;
    require(
        fields.len() == names.split_whitespace().count()
            && names.split_whitespace().all(|k| fields.contains_key(k)),
        "unexpected or missing field",
    )
}

fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or_else(|| "string required".into())
}

fn number(v: &Value) -> Result<u64> {
    v.as_u64()
        .filter(|n| *n < 1 << 53)
        .ok_or_else(|| "bounded integer required".into())
}

fn decimal(v: &Value) -> Result<u64> {
    let raw = text(v)?;
    let n = raw.parse::<u64>()?;
    require(raw == n.to_string(), "noncanonical unsigned decimal")?;
    Ok(n)
}

fn gateway<T>(result: std::result::Result<T, b::Fault>) -> Result<T> {
    result.map_err(|fault| format!("receiver {fault:?}").into())
}

fn process(pid: u32) -> Result<(u32, Value)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let (_, rest) = stat.rsplit_once(") ").ok_or("process stat")?;
    let mut fields = rest.split_whitespace();
    let parent: u32 = fields.nth(1).ok_or("parent")?.parse()?;
    let start = fields.nth(17).ok_or("process start")?;
    let digest = sha256(&fs::read(format!("/proc/{pid}/exe"))?);
    Ok((parent, json!([pid, start, digest])))
}

/// Read both executable images and process identities from this end as well.
/// These checks presume the dedicated user and the two pinned builds.
pub(crate) fn identity(nonce: &str) -> Result<Value> {
    require(
        nonce.len() == 32 && hex::encode(hex::decode(nonce)?) == nonce,
        "invalid launch nonce",
    )?;
    let (parent_pid, child) = process(std::process::id())?;
    let (_, parent) = process(parent_pid)?;
    let ns = fs::metadata("/proc/self/ns/time")?.ino();
    require(
        ns == fs::metadata(format!("/proc/{parent_pid}/ns/time"))?.ino(),
        "time namespace",
    )?;
    let host = sha256(&fs::read("/proc/sys/kernel/hostname")?);
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(json!({"nonce":nonce,"parent":parent,"child":child,
        "domain":[host,boot.trim(),ns.to_string(),"CLOCK_MONOTONIC","ns"]}))
}

fn message(peer: &Value, seq: usize, reply: bool, body: &Value) -> Value {
    json!({"protocol":"private-own-preflight","version":1,"peer":peer,
        "seq":seq,"kind":REQUESTS[seq],"direction":if reply {"reply"} else {"request"},"body":body})
}

struct Pipe<'a, R, W> {
    peer: &'a Value,
    rx: R,
    tx: W,
}

impl<R: Read, W: Write> Pipe<'_, R, W> {
    fn request(&mut self, seq: usize) -> Result<Value> {
        let mut header = [0; 4];
        self.rx.read_exact(&mut header)?;
        let n = u32::from_be_bytes(header) as usize;
        require((1..=MAX_BODY).contains(&n), "frame length")?;
        let mut bytes = vec![0; n];
        self.rx.read_exact(&mut bytes)?;
        let frame = parse_bounded_json(&bytes)?;
        let body = &frame["body"];
        require(
            message(self.peer, seq, false, body).to_string().as_bytes() == bytes,
            "frame identity, order, direction or encoding",
        )?;
        Ok(body.clone())
    }

    fn reply(&mut self, seq: usize, body: &Value) -> Result {
        let bytes = serde_json::to_vec(&message(self.peer, seq, true, body))?;
        require(bytes.len() <= MAX_BODY, "reply length")?;
        self.tx
            .write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
        self.tx.write_all(&bytes)?;
        self.tx.flush()?;
        Ok(())
    }
}

pub(crate) fn serve(peer: &Value, rx: impl Read, tx: impl Write) -> Result {
    let mut pipe = Pipe { peer, rx, tx };
    require(pipe.request(0)?.is_null(), "unexpected greeting")?;
    static FIXED: std::sync::OnceLock<std::result::Result<Contracts, String>> =
        std::sync::OnceLock::new();
    let contracts = FIXED
        .get_or_init(|| Contracts::new().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)?;
    pipe.reply(0, &json!({"ready":true}))?;

    let (mut intake, boot) = input::Intake::boot(&peer["domain"], &pipe.request(1)?)?;
    pipe.reply(1, &boot)?;
    let (captured, records) = originals::capture(contracts, &mut intake, &pipe.request(2)?)?;
    pipe.reply(2, &records)?;
    let (chosen, proposal) = captured.select(contracts, &mut intake, &pipe.request(3)?)?;
    pipe.reply(3, &proposal)?;
    let request = pipe.request(4)?;
    require(pipe.rx.read(&mut [0])? == 0, "trailing request bytes")?;
    let report = chosen.finish(contracts, &mut intake, &request)?;
    pipe.reply(4, &report)
}
