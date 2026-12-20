//! One private App and one immutable journal per capture. The host uses a
//! fresh message queue, a single Update reader, and exclusive World samples.
mod subject;

use super::{TIMES, sound};
use azalea::{
    app::{App, Update},
    ecs as bevy_ecs,
    ecs::prelude::{Add, Entity, Event, MessageReader, Messages, Mut, On, ResMut, Resource, World},
    packet::game::{ReceiveGamePacketEvent as Incoming, SendGamePacketEvent},
    protocol::packets::{ProtocolPacket, game::ClientboundGamePacket as P},
};
use eyre::{Result, ensure, eyre};
use std::sync::Arc;
use subject::Witness;

const LIMIT: usize = 4096;

pub(super) struct Receipt {
    pub seq: usize,
    pub packet: Arc<P>,
    sound_body: Option<Vec<u8>>,
    batch: usize,
    destination: Entity,
}

impl Receipt {
    fn verify_body(&self) -> Result<()> {
        if let P::Sound(sound) = self.packet.as_ref() {
            let raw = self
                .sound_body
                .as_deref()
                .ok_or_else(|| eyre!("missing sound body"))?;
            ensure!(
                sound::decode(self.packet.id(), raw)? == *sound && sound::encode(sound)? == raw,
                "sound receipt"
            );
        } else {
            ensure!(self.sound_body.is_none(), "unexpected sound body");
        }
        Ok(())
    }
}

struct Boundary {
    subject: Witness,
    high: usize,
}

fn queue_high(w: &World) -> Result<usize> {
    let queue = w
        .get_resource::<Messages<Incoming>>()
        .ok_or_else(|| eyre!("missing queue"))?;
    queue
        .oldest_message_count()
        .checked_add(queue.len())
        .ok_or_else(|| eyre!("queue size"))
}

#[derive(Resource, Default)]
pub(super) struct Journal {
    registration: Option<Witness>,
    rows: Vec<Receipt>,
    cuts: Vec<Boundary>,
    updates: usize,
    pub sent: usize,
    invalid: bool,
}

impl Journal {
    fn actor(&self) -> Result<&Witness> {
        ensure!(!self.invalid && self.sent == 0, "invalid window");
        self.registration
            .as_ref()
            .ok_or_else(|| eyre!("missing registration"))
    }

    pub fn received(&self) -> usize {
        self.rows.len()
    }

    fn record(&mut self, event: &Incoming, id: usize) -> Result<()> {
        ensure!(
            event.entity == self.actor()?.entity && id == self.rows.len() && id < LIMIT,
            "receipt identity or sequence"
        );
        let sound_body = if let P::Sound(s) = event.packet.as_ref() {
            let raw = sound::encode(s)?;
            ensure!(
                sound::decode(event.packet.id(), &raw)? == *s,
                "sound roundtrip"
            );
            Some(raw)
        } else {
            None
        };
        self.rows.push(Receipt {
            seq: id.checked_add(1).ok_or_else(|| eyre!("receipt count"))?,
            batch: self.updates,
            destination: event.entity,
            packet: Arc::clone(&event.packet),
            sound_body,
        });
        Ok(())
    }

    fn boundary(&self, w: &mut World) -> Result<Boundary> {
        let actor = self.actor()?;
        let subject = Witness::read(w, actor.entity)?;
        let high = queue_high(w)?;
        ensure!(
            &subject == actor && high == self.rows.len(),
            "subject change or unread tail"
        );
        Ok(Boundary { subject, high })
    }

    // Validate the reader's IDs against the independent queue samples on
    // every projection, including re-verification after the App was dropped.
    pub fn batches(&self) -> Result<[&[Receipt]; 3]> {
        let actor = self.actor()?;
        ensure!(
            self.updates == TIMES.len()
                && self.cuts.len() == TIMES.len()
                && self.rows.len() <= LIMIT,
            "batch count"
        );
        let mut result = [&self.rows[..0]; 3];
        let mut start = 0;
        for (batch, cut) in self.cuts.iter().enumerate() {
            ensure!(
                &cut.subject == actor && cut.high > start && cut.high <= self.rows.len(),
                "receipt boundary"
            );
            for (id, row) in self.rows.iter().enumerate().take(cut.high).skip(start) {
                ensure!(
                    row.seq.checked_sub(1) == Some(id)
                        && row.batch == batch
                        && row.destination == actor.entity,
                    "receipt audit"
                );
                row.verify_body()?;
            }
            result[batch] = &self.rows[start..cut.high];
            start = cut.high;
        }
        ensure!(start == self.rows.len(), "receipt tail");
        Ok(result)
    }

    pub fn pose(&self) -> Result<([f64; 3], f32, f32)> {
        self.actor()?.pose()
    }
}

fn read(mut inputs: MessageReader<Incoming>, mut journal: ResMut<Journal>) {
    if journal.updates != journal.cuts.len() || journal.updates >= TIMES.len() {
        journal.invalid = true;
        return;
    }
    for (event, id) in inputs.read_with_id() {
        if journal.record(event, id.id).is_err() {
            journal.invalid = true;
            return;
        }
    }
    // The update index was bounded above by the fixed three-batch schedule.
    journal.updates += 1;
}

// Transient losses known to the synthetic host must also invalidate the
// window when they would no longer be visible at the next ECS sample.
#[derive(Event)]
struct Lost;

fn setup() -> (App, Entity) {
    let mut app = App::new();
    let actor = subject::spawn(app.world_mut());
    app.add_message::<Incoming>()
        .init_resource::<Journal>()
        .add_observer(
            |_: On<Add<azalea::entity::Dead>>, mut journal: ResMut<Journal>| journal.invalid = true,
        )
        .add_observer(
            |_: On<Add<azalea::entity::LocalEntity>>, mut journal: ResMut<Journal>| {
                journal.invalid = true
            },
        )
        .add_observer(|_: On<Lost>, mut journal: ResMut<Journal>| journal.invalid = true)
        .add_observer(|_: On<SendGamePacketEvent>, mut journal: ResMut<Journal>| {
            journal.invalid = true;
            journal.sent = journal.sent.saturating_add(1);
        })
        .add_systems(Update, read);
    (app, actor)
}

fn register(w: &mut World, entity: Entity) -> Result<()> {
    ensure!(w.contains_resource::<Journal>(), "closed window");
    w.resource_scope(|w, mut journal: Mut<Journal>| {
        ensure!(!journal.invalid, "invalid window");
        journal.invalid = true;
        ensure!(
            journal.registration.is_none() && journal.updates == 0 && queue_high(w)? == 0,
            "registration"
        );
        journal.registration = Some(Witness::read(w, entity)?);
        w.increment_change_tick();
        journal.invalid = false;
        Ok(())
    })
}

fn feed(app: &mut App, entity: Entity, packets: Vec<P>) -> Result<()> {
    let result = try_feed(app, entity, packets);
    if result.is_err() && app.world().contains_resource::<Journal>() {
        app.world_mut().trigger(Lost);
    }
    result
}

fn try_feed(app: &mut App, entity: Entity, packets: Vec<P>) -> Result<()> {
    let w = app.world_mut();
    let journal = w
        .get_resource::<Journal>()
        .ok_or_else(|| eyre!("closed window"))?;
    let high = queue_high(w)?;
    let expected = high
        .checked_add(packets.len())
        .ok_or_else(|| eyre!("queue size"))?;
    ensure!(
        journal.actor()?.entity == entity
            && journal.updates < TIMES.len()
            && high == journal.rows.len()
            && expected > high
            && expected <= LIMIT,
        "invalid batch"
    );
    for packet in packets {
        // Admit only a sound that actually survived the fixed codec. The
        // independent reader still records and checks what the queue delivered.
        let packet = match packet {
            P::Sound(s) => P::Sound(sound::decode(119, &sound::encode(&s)?)?),
            other => other,
        };
        w.write_message(Incoming {
            entity,
            packet: Arc::new(packet),
        })
        .ok_or_else(|| eyre!("missing queue"))?;
    }
    app.update();
    let w = app.world_mut();
    w.resource_scope(|w, mut journal: Mut<Journal>| {
        let boundary = journal.boundary(w)?;
        ensure!(
            boundary.high == expected && journal.updates.checked_sub(1) == Some(journal.cuts.len()),
            "batch update"
        );
        journal.cuts.push(boundary);
        Ok(())
    })
}

fn close(w: &mut World) -> Result<Journal> {
    // Consume first, including on failure. Check again for an unread tail
    // inserted between the last Update sample and this exclusive cut.
    let journal = w
        .remove_resource::<Journal>()
        .ok_or_else(|| eyre!("closed window"))?;
    journal.boundary(w)?;
    journal.batches()?;
    Ok(journal)
}

pub(super) fn receive(batches: [Vec<P>; 3]) -> Result<Journal> {
    let (mut app, entity) = setup();
    register(app.world_mut(), entity)?;
    for batch in batches {
        feed(&mut app, entity, batch)?;
    }
    close(app.world_mut())
}

#[cfg(test)]
mod tests;
