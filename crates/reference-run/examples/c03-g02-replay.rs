//! D-T06g-01. Private redelivery of seven sealed historical G02 inputs.
#[path = "c03_g02_replay/archive.rs"]
mod archive;
#[path = "c03_g02_replay/audit.rs"]
mod audit;
#[path = "c03_g02_replay/cluster.rs"]
mod cluster;
#[path = "c03_g02_replay/state.rs"]
mod state;
#[cfg(test)]
#[path = "c03_g02_replay/tests.rs"]
mod tests;

use archive::Event;
use persistence::{Commit, Error, FrameStorage, Message, Scope, Store, Writer, digest};
use postgres::{Client, NoTls};
use reference_run::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

const LIFE: Scope = Scope {
    agent_id: "replay.resident",
    branch_id: "c03.historical.v1",
};
const CONTROL: Scope = Scope {
    agent_id: "control",
    branch_id: "isolated",
};
const ARMS: [usize; 3] = [1, 2, 100];

fn check(ok: bool, why: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(why.to_owned().into())
    }
}
fn sha(bytes: &[u8]) -> String {
    hex::encode(digest(bytes))
}
fn save(out: &Path, name: &str, data: &impl Serialize) -> Result<()> {
    fs::File::create_new(out.join(name))?.write_all(&serde_json::to_vec(data)?)?;
    Ok(())
}
fn load(out: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(out.join(name))?)?)
}

fn deliver(
    db: &mut Store,
    w: Writer,
    e: &Event,
    after: bool,
    sequence: &mut Option<i64>,
) -> Result<Value> {
    let ack = db.ingest(w, &e.id, e.source(), &e.raw)?;
    check(
        ack.duplicate == sequence.is_some()
            && ack.sequence == *sequence.get_or_insert(ack.sequence),
        "wrong duplicate ACK",
    )?;
    let pending = db.pending_inputs(w.scope)?;
    check(
        if after {
            pending.is_empty()
        } else {
            pending == [(ack.sequence, e.id.clone())]
        },
        "pending inputs changed on redelivery",
    )?;
    Ok(
        json!({"after_commit":after,"sequence":ack.sequence,"duplicate":ack.duplicate,"pending":pending.len()}),
    )
}

fn run_arm(url: &str, events: &[Event], n: usize, out: &Path) -> Result<()> {
    let mut db = Store::connect(url)?;
    db.init_with_frame_storage(Some(FrameStorage::Raw))?;
    let w = db.acquire(LIFE)?;
    check(
        w.epoch == 1 && db.frame(LIFE, None)?.is_none(),
        "expected empty store",
    )?;
    let mut trace = vec![];
    for e in events {
        let mut sequence = None;
        let mut calls = vec![];
        let before = if n == 1 { 1 } else { n - 1 };
        for _ in 0..before {
            calls.push(deliver(&mut db, w, e, false, &mut sequence)?);
        }
        let pending = db.pending_inputs(LIFE)?;
        let [(_, id)] = pending.as_slice() else {
            return Err("single pending input required".into());
        };
        let input = db.input(LIFE, id)?.ok_or("missing pending bytes")?;
        check(
            *id == e.id && input == e.raw,
            "re-read differs from projection",
        )?;
        let previous = match db.frame(LIFE, None)? {
            None => state::Snapshot::new()?,
            Some(f) => serde_json::from_slice(&f.state)?,
        };
        check(
            previous.core.revision() as i64 == e.rev - 1,
            "previous core revision",
        )?;
        let (candidate, msg) = previous.prepare(id, &input)?;
        let bytes = serde_json::to_vec(&candidate)?;
        let message_id = e.message_id();
        check(message_id.is_some() == msg.is_some(), "wrong outbox count")?;
        let messages: Vec<_> = message_id
            .iter()
            .zip(&msg)
            .map(|(id, payload)| Message { id, payload })
            .collect();
        let rev = db.commit(
            w,
            Commit {
                id: &e.commit_id(),
                expected_revision: e.rev - 1,
                state: &bytes,
                digest: digest(&bytes),
                inputs: &[id],
                messages: &messages,
            },
        )?;
        check(
            rev == e.rev && db.pending_inputs(LIFE)?.is_empty(),
            "input not applied",
        )?;
        let granted = messages.first().map(|m| db.claim(w, m.id)).transpose()?;
        if n > 1 {
            calls.push(deliver(&mut db, w, e, true, &mut sequence)?);
        }
        let claim = if let Some((m, claimed)) = messages.first().zip(granted) {
            check(
                claimed == m.payload && matches!(db.claim(w, m.id), Err(Error::AlreadyClaimed)),
                "one claim required",
            )?;
            json!({"message_id":m.id,"payload_sha256":sha(&claimed),"second":"AlreadyClaimed"})
        } else {
            Value::Null
        };
        let frame = db.frame(LIFE, None)?.ok_or("missing committed frame")?;
        check(
            frame.revision == rev
                && frame.state == bytes
                && frame.inputs == [id.clone()]
                && frame.message_ids == message_id.into_iter().collect::<Vec<_>>(),
            "commit changed",
        )?;
        trace.push(json!({"event_id":id,"revision":rev,"commit_id":frame.commit_id,"state_sha256":sha(&frame.state),"acks":calls,"claim":claim}));
    }
    save(out, &format!("delivery-{n}.json"), &trace)?;
    println!(
        "delivery copies={n} commits={} pid={}",
        trace.len(),
        std::process::id()
    );
    if n == 1 {
        controls(url, &mut db, &events[0], out)?;
    }
    Ok(())
}

// A separate namespace after the one-copy arm. It never enters a resident snapshot.
fn controls(url: &str, db: &mut Store, e: &Event, out: &Path) -> Result<()> {
    let w = db.acquire(CONTROL)?;
    let initial = db.ingest(w, &e.id, e.source(), &e.raw)?;
    check(!initial.duplicate, "control already present")?;
    db.commit(
        w,
        Commit {
            id: "baseline",
            expected_revision: 0,
            state: b"baseline",
            digest: digest(b"baseline"),
            inputs: &[&e.id],
            messages: &[],
        },
    )?;
    let mut quarantine = vec![];
    for (id, bytes) in [(e.id.as_str(), b"different".as_slice()), ("alias", &e.raw)] {
        let Err(Error::ConflictingInput(q)) = db.ingest(w, id, e.source(), bytes) else {
            return Err("collision accepted".into());
        };
        quarantine.push(json!({"quarantine_id":q,"record_id":id,"sha256":sha(bytes)}));
    }
    let mut client = Client::connect(url, NoTls)?;
    let before = audit::sql(&mut client, CONTROL)?;
    let err = db
        .commit(
            w,
            Commit {
                id: "attempt",
                expected_revision: 1,
                state: b"must-rollback",
                digest: digest(b"must-rollback"),
                inputs: &[&e.id],
                messages: &[Message {
                    id: "must-rollback",
                    payload: b"must-rollback",
                }],
            },
        )
        .err()
        .ok_or("reapplication committed")?;
    let Error::Database(error) = err else {
        return Err(err.into());
    };
    let reason = error.as_db_error().ok_or("missing SQL reason")?;
    check(
        reason.code() == &postgres::error::SqlState::UNIQUE_VIOLATION
            && reason.constraint() == Some("applied_inputs_pkey"),
        "wrong rejection reason",
    )?;
    let after = audit::sql(&mut client, CONTROL)?;
    check(
        after == before
            && db.committed_revision(CONTROL, "attempt")?.is_none()
            && db.frame(CONTROL, Some(2))?.is_none()
            && db.pending_inputs(CONTROL)?.is_empty()
            && db.input(CONTROL, &e.id)?.as_deref() == Some(&e.raw)
            && db.outbox(CONTROL, None)?.is_empty(),
        "partial rollback",
    )?;
    save(
        out,
        "controls.json",
        &json!({"quarantined":quarantine,"attempt":{"id":"attempt","expected_revision":1,"record_id":e.id,
        "sqlstate":reason.code().code(),"constraint":reason.constraint(),"message":reason.message(),"detail":reason.detail()},"before":before,"after":after}),
    )
}

fn main() -> Result<()> {
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [mode] if mode == "prove" => cluster::prove(),
        [mode, root] if mode == "read" => cluster::cold(Path::new(root)),
        _ => Err("use prove".into()),
    }
}
