//! T05af. A bounded, single-owner intake of already decoded Azalea packets.
//! Install before receiving. Samples are J, P and D in order. No operation
//! or clock authority can be obtained here, including through replay.
use super::now;
use crate::hud;
use azalea::{
    app::{App, Update},
    ecs as bevy_ecs,
    ecs::{
        entity::Entity,
        prelude::{MessageReader, Messages, On, ResMut, Resource},
        world::World,
    },
    packet::game::{ReceiveGamePacketEvent, SendGamePacketEvent},
    protocol::packets::game::ClientboundGamePacket as Incoming,
};
use eyre::{Result, bail, ensure, eyre};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

mod body;
mod decoded;
mod subject;
mod synthetic;
mod timeline;
pub use subject::Status;
pub use synthetic::Collector;
use timeline::Timeline;

const WORLD: &str = "minecraft:overworld";
const LIMIT: u64 = 4096;

fn decimal(s: &str) -> Result<u64> {
    let n = s.parse::<u64>()?;
    ensure!(n.to_string() == s, "noncanonical unsigned integer");
    Ok(n)
}

fn text(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| eyre!("missing ID"))
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hud::hash(bytes))
}

fn utc() -> Result<String> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let date = chrono::DateTime::from_timestamp(stamp.as_secs().try_into()?, stamp.subsec_nanos())
        .ok_or_else(|| eyre!("UTC unavailable"))?;
    Ok(date.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    seq: u64,
    batch: u64,
    index: u64,
    at_ns: String,
    order: u64,
    ecs: String,
    connection: String,
    login: String,
    decoded: decoded::Packet,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    at_ns: String,
    utc: String,
    order: u64,
    actual: Value,
    subject: subject::Current,
    batch: u64,
    oldest: u64,
    len: u64,
    processed: u64,
    login_seq: u64,
    carrier: (u64, u64),
    sent: u64,
}

#[derive(Resource)]
struct Intake {
    entity: Entity,
    synthetic: bool,
    history: Timeline,
    records: Vec<Record>,
    batch: u64,
    login: Option<u64>,
    time: Option<(u64, u64)>,
    sent: u64,
    failure: Option<String>,
}

impl Intake {
    fn healthy(&self) -> Result<()> {
        if let Some(reason) = &self.failure {
            bail!("invalidated intake: {reason}")
        }
        Ok(())
    }

    fn receive(&mut self, event: &ReceiveGamePacketEvent, id: usize, index: u64) -> Result<()> {
        let at_ns = now()?;
        let seq = u64::try_from(id)?
            .checked_add(1)
            .ok_or_else(|| eyre!("message ID"))?;
        ensure!(
            seq <= LIMIT && event.entity == self.entity,
            "receiver or count"
        );
        // References seen by the reader independently of the clock projection.
        match event.packet.as_ref() {
            Incoming::Login(_) => self.login = Some(seq),
            Incoming::SetTime(p) => self.time = Some((seq, p.game_time)),
            _ => (),
        }
        let binding = &self.history.cfg["binding"];
        let row = Record {
            seq,
            batch: self.batch,
            index,
            at_ns: at_ns.to_string(),
            order: self.history.next_order(),
            ecs: event.entity.to_bits().to_string(),
            connection: text(&binding["connection"])?.into(),
            login: text(&binding["login"])?.into(),
            decoded: decoded::Packet::decode(&event.packet)?,
        };
        self.history.accept(&row)?;
        self.records.push(row);
        Ok(())
    }

    fn sample(&mut self, w: &World, actual: &Value) -> Result<Value> {
        self.healthy()?;
        let subject = subject::Current::read(w, self.entity, self.synthetic)?;
        let queued = w
            .get_resource::<Messages<ReceiveGamePacketEvent>>()
            .ok_or_else(|| eyre!("receive queue lost"))?;
        let at = Sample {
            actual: actual.clone(),
            subject,
            oldest: queued.oldest_message_count().try_into()?,
            len: queued.len().try_into()?,
            processed: self.history.seq,
            login_seq: self.login.ok_or_else(|| eyre!("no actor login"))?,
            carrier: self.time.ok_or_else(|| eyre!("no actor time"))?,
            sent: self.sent,
            batch: self.batch,
            at_ns: now()?.to_string(),
            utc: utc()?,
            order: self.history.next_order(),
        };
        self.history.finish(&at, &std::mem::take(&mut self.records))
    }
}

fn receive(mut inputs: MessageReader<ReceiveGamePacketEvent>, mut intake: ResMut<Intake>) {
    intake.batch = intake.batch.saturating_add(1);
    for (index, (event, id)) in inputs.read_with_id().enumerate() {
        if intake.failure.is_none()
            && let Err(e) = intake.receive(event, id.id, index as u64 + 1)
        {
            intake.failure = Some(format!("message {}: {e:#}", id.id));
        }
    }
}

fn sent(_: On<SendGamePacketEvent>, mut intake: ResMut<Intake>) {
    intake.sent = intake.sent.saturating_add(1);
    intake
        .failure
        .get_or_insert_with(|| "unexpected transmission".into());
}

fn install(app: &mut App, entity: Entity, cfg: &Value, synthetic: bool) -> Result<()> {
    if app.world().contains_resource::<Intake>() {
        invalidate(app.world_mut())?;
        bail!("receiver already installed")
    }
    ensure!(
        decimal(text(&cfg["ecs"])?)? == entity.to_bits() && app.world().get_entity(entity).is_ok(),
        "unexpected entity"
    );
    if let Some(queue) = app
        .world()
        .get_resource::<Messages<ReceiveGamePacketEvent>>()
    {
        ensure!(
            queue.oldest_message_count() == 0 && queue.is_empty(),
            "late install"
        );
    } else {
        app.add_message::<ReceiveGamePacketEvent>();
    }
    app.insert_resource(Intake {
        entity,
        synthetic,
        history: Timeline::new(cfg)?,
        batch: 0,
        records: Vec::new(),
        login: None,
        time: None,
        sent: 0,
        failure: None,
    })
    .add_observer(sent)
    .add_systems(Update, receive);
    Ok(())
}

/// Attach to a single receiver. Its host supplies current Status on the
/// player's ECS entity and notifies any transient loss through invalidate.
/// The supported packet subset is intentionally too narrow for general play.
pub fn attach(app: &mut App, entity: Entity, cfg: &Value) -> Result<()> {
    install(app, entity, cfg, false)
}

/// Report loss even if it would no longer be visible at the next sample.
pub fn invalidate(w: &mut World) -> Result<()> {
    let mut intake = w
        .get_resource_mut::<Intake>()
        .ok_or_else(|| eyre!("no intake"))?;
    intake.failure.get_or_insert_with(|| "host loss".into());
    Ok(())
}

/// Read the next boundary under an exclusive borrow of the ECS World.
/// No waiting, process calls or persistence operations occur in this section.
pub fn sample(w: &mut World, actual: &Value) -> Result<Value> {
    ensure!(w.contains_resource::<Intake>(), "no intake");
    w.resource_scope(|w, mut intake: bevy_ecs::prelude::Mut<Intake>| {
        let result = intake.sample(w, actual);
        if let Err(e) = &result {
            intake.failure.get_or_insert_with(|| format!("{e:#}"));
        }
        result
    })
}

/// IPC projection. Source records, current ECS values and private observation
/// provenance stay in the trusted host journal.
pub fn cut(v: &Value) -> Value {
    let mut selected = json!({});
    for name in [
        "actual",
        "at_ns",
        "exclusive",
        "received",
        "processed",
        "login_seq",
        "carrier",
        "facts",
        "rows",
    ] {
        selected[name] = v[name].clone();
    }
    selected
}

/// Audit only. The caller separately pins original bytes, independently
/// verifies the registration and checks the T05ad clock and W exchange.
/// A D sample is required even for non-meal choices.
pub fn replay(cfg: &Value, j: &Value, p: &Value, d: Option<&Value>) -> Result<()> {
    let mut history = Timeline::new(cfg)?;
    for value in [j, p, d.ok_or_else(|| eyre!("missing D"))?] {
        let raw = value["records"]
            .as_array()
            .ok_or_else(|| eyre!("missing receipts"))?;
        ensure!(raw.len() <= LIMIT as usize, "receipt count");
        let mut records = Vec::with_capacity(raw.len());
        for entry in raw {
            let row = serde_json::from_value(entry.clone())?;
            history.accept(&row)?;
            records.push(row);
        }
        let at = serde_json::from_value(value["sample"].clone())?;
        ensure!(
            history.finish(&at, &records)? == *value,
            "observation replay mismatch"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
