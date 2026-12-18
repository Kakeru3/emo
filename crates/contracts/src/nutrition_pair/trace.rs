//! Ordinary receive projection in processing order. No packet decoding.
use super::{APPLE, Check, Issue, Operation, Reference, Scope, require};
use std::collections::HashSet;

const MAX_ROWS: usize = 65_536;
const MAX_SEQUENCE: u64 = (1 << 53) - 1;
const MIN_SAMPLE_NS: u64 = 3_600_000_000;
const MAX_SESSION_NS: u64 = 45_000_000_000;

/// Opaque local identifiers. Every row carries the same connection, lifetime,
/// body and monotonic clock domain, including the separate exit observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Domain {
    pub host: u64,
    pub host_boot: u64,
    pub monotonic_clock: u64,
    pub connection: u64,
    pub life: u64,
    pub embodiment_epoch: u64,
}

/// Processing order is strictly increasing, even between equal nanoseconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mark {
    pub ns: u64,
    pub order: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Boundary {
    pub at: Mark,
    pub cut: u64,
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub boundary: Boundary,
    /// None records a failed or missing sample.
    pub frame_id: Option<String>,
}

/// Independent record of the adopted sample, pre-submit cut and opportunities.
#[derive(Clone, Debug)]
pub struct Window {
    pub domain: Domain,
    pub start: Mark,
    pub login: Boundary,
    pub before: Boundary,
    pub submit: Option<Boundary>,
    pub submitted: Mark,
    pub opportunities: Vec<Probe>,
    pub exit: Mark,
}

#[derive(Clone, Copy, Debug)]
pub struct Selection {
    pub survival: bool,
    pub main_hand: bool,
    pub selected_slot: u8,
    pub offhand_empty: bool,
}

#[derive(Clone, Debug)]
pub enum Packet {
    Food(i32),
    Hand {
        slot: u8,
        item_ref: Option<String>,
        quantity: u32,
        component_digest: Option<String>,
    },
    /// Only for known packets carrying neither value, never for unknowns.
    Other,
}

#[derive(Clone, Debug)]
pub enum Event {
    Start,
    Login {
        sequence: u64,
    },
    Receive {
        sequence: u64,
        packet: Packet,
    },
    Before {
        cut: u64,
        frame_id: Option<String>,
        selection: Selection,
    },
    Submit {
        cut: u64,
        selection: Selection,
    },
    Submitted,
    Read {
        cut: u64,
        frame_id: Option<String>,
    },
    Exit,
    /// Unclassified input, death, interruption, lost precondition or conflict.
    Break,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub domain: Domain,
    pub at: Mark,
    pub event: Event,
}

pub struct Projection<'a> {
    pub scope: &'a Scope,
    pub rows: &'a [Row],
}

pub(super) struct Sample {
    pub food: i32,
    pub quantity: u32,
    pub food_carrier: u64,
    pub hand_carrier: u64,
    pub cut: u64,
}

pub(super) struct Pair {
    pub before: Sample,
    pub after: Sample,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Start,
    Login,
    Receiving,
    Selected,
    Submitting,
    Sampling,
    Sampled,
    Done,
}

#[derive(Default)]
struct Channel<T> {
    latest: Option<(T, u64)>,
    changed: bool,
}

impl<T: Copy + Eq> Channel<T> {
    fn receive(
        &mut self,
        value: T,
        sequence: u64,
        phase: Phase,
        valid_change: impl FnOnce(T) -> bool,
    ) -> Check {
        if phase != Phase::Receiving {
            let (previous, _) = self.latest.ok_or(Issue::MissingObservation)?;
            if value != previous {
                // The E marker was consumed strictly before any such packet.
                require(
                    phase != Phase::Selected && !self.changed,
                    Issue::WindowOrOrder,
                )?;
                require(valid_change(previous), Issue::Content)?;
                self.changed = true;
            }
        }
        // Equal reissues advance the carrier, never the first real change.
        self.latest = Some((value, sequence));
        Ok(())
    }
}

#[derive(Default)]
struct Carriers {
    food: Channel<i32>,
    hand: Channel<u32>,
}

impl Carriers {
    fn receive(&mut self, packet: &Packet, sequence: u64, phase: Phase, op: &Operation) -> Check {
        match packet {
            Packet::Food(value) => {
                require((0..=20).contains(value), Issue::Range)?;
                self.food
                    .receive(*value, sequence, phase, |old| *value > old)
            }
            Packet::Hand {
                slot,
                item_ref,
                quantity,
                component_digest,
            } => {
                require(*slot == op.selected_slot, Issue::Discontinuity)?;
                require(
                    match quantity {
                        0 => item_ref.is_none() && component_digest.is_none(),
                        1..=64 => {
                            item_ref.as_deref() == Some(APPLE)
                                && component_digest.as_ref() == Some(&op.component_digest)
                        }
                        _ => false,
                    },
                    Issue::Content,
                )?;
                self.hand.receive(*quantity, sequence, phase, |old| {
                    old.checked_sub(1) == Some(*quantity)
                })
            }
            Packet::Other => Ok(()),
        }
    }

    fn sample(&self, cut: u64) -> Check<Sample> {
        let (food, food_carrier) = self.food.latest.ok_or(Issue::MissingObservation)?;
        let (quantity, hand_carrier) = self.hand.latest.ok_or(Issue::MissingObservation)?;
        Ok(Sample {
            food,
            quantity,
            food_carrier,
            hand_carrier,
            cut,
        })
    }
}

fn selection_matches(selection: &Selection, operation: &Operation) -> Check {
    require(
        selection.survival
            && selection.main_hand
            && selection.offhand_empty
            && (36..=44).contains(&selection.selected_slot)
            && selection.selected_slot == operation.selected_slot,
        Issue::Discontinuity,
    )
}

// Earlier probes are local observations only. A recorded frame still needs
// its own identifier, distinct from all the records and artifact targets.
fn earlier_frame_id(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.:-".contains(&ch))
}

pub(super) fn inspect(reference: &Reference, projection: Projection<'_>) -> Check<Pair> {
    use Issue::WindowOrOrder as Order;

    let w = &reference.window;
    let op = &reference.operation;
    require(
        projection.rows.len() <= MAX_ROWS && w.opportunities.len() <= MAX_ROWS,
        Issue::Limit,
    )?;
    require(projection.scope == &reference.scope, Issue::Discontinuity)?;
    let submit = w.submit.ok_or(Order)?;
    require(
        w.exit
            .ns
            .checked_sub(w.start.ns)
            .is_some_and(|d| d <= MAX_SESSION_NS),
        Order,
    )?;
    let mut phase = Phase::Start;
    let mut previous: Option<Mark> = None;
    let mut upper = 0;
    let mut carriers = Carriers::default();
    let mut before = None;
    let mut probes = w.opportunities.iter();
    let mut ids = HashSet::new();

    for row in projection.rows {
        let at = row.at;
        require(row.domain == w.domain, Issue::Discontinuity)?;
        require(
            previous.is_none_or(|last| last.ns <= at.ns && last.order < at.order),
            Order,
        )?;
        previous = Some(at);
        match &row.event {
            Event::Start if phase == Phase::Start => {
                require(at == w.start, Order)?;
                phase = Phase::Login;
            }
            Event::Login { sequence } if phase == Phase::Login => {
                require(
                    (1..=MAX_SEQUENCE).contains(sequence)
                        && w.login == Boundary { at, cut: *sequence },
                    Order,
                )?;
                upper = *sequence;
                phase = Phase::Receiving;
            }
            Event::Receive { sequence, packet }
                if matches!(
                    phase,
                    Phase::Receiving | Phase::Selected | Phase::Submitting | Phase::Sampling
                ) =>
            {
                upper = upper.checked_add(1).ok_or(Order)?;
                require(upper <= MAX_SEQUENCE && upper == *sequence, Order)?;
                carriers.receive(packet, upper, phase, op)?;
            }
            Event::Before {
                cut,
                frame_id,
                selection,
            } if phase == Phase::Receiving => {
                require(
                    *cut == upper && w.before == Boundary { at, cut: upper },
                    Order,
                )?;
                selection_matches(selection, op)?;
                let id = frame_id.as_ref().ok_or(Issue::MissingObservation)?;
                require(
                    id == &reference.originals.before.record_id,
                    Issue::Reference,
                )?;
                let sample = carriers.sample(upper)?;
                require(sample.food < 20 && sample.quantity > 0, Issue::Content)?;
                before = Some(sample);
                phase = Phase::Selected;
            }
            Event::Submit { cut, selection } if phase == Phase::Selected => {
                require(
                    *cut == upper && submit == Boundary { at, cut: upper },
                    Order,
                )?;
                selection_matches(selection, op)?;
                phase = Phase::Submitting;
            }
            Event::Submitted if phase == Phase::Submitting => {
                require(at == w.submitted, Order)?;
                phase = Phase::Sampling;
            }
            Event::Read { cut, frame_id } if phase == Phase::Sampling => {
                let expected = probes.next().ok_or(Order)?;
                require(
                    *cut == upper
                        && expected.boundary == Boundary { at, cut: upper }
                        && *frame_id == expected.frame_id,
                    Order,
                )?;
                let elapsed = at.ns.checked_sub(w.submitted.ns).ok_or(Order)?;
                if elapsed >= MIN_SAMPLE_NS {
                    let id = frame_id.as_ref().ok_or(Issue::MissingObservation)?;
                    require(id == &reference.originals.after.record_id, Issue::Reference)?;
                    require(
                        carriers.food.changed && carriers.hand.changed,
                        Issue::MissingObservation,
                    )?;
                    phase = Phase::Sampled;
                } else if let Some(id) = frame_id {
                    require(id != &reference.originals.after.record_id, Order)?;
                    require(
                        earlier_frame_id(id) && ids.insert(id.as_str()),
                        Issue::Reference,
                    )?;
                }
            }
            Event::Exit if phase == Phase::Sampled => {
                require(at == w.exit && probes.next().is_none(), Order)?;
                phase = Phase::Done;
            }
            Event::Break | Event::Login { .. } => return Err(Issue::Discontinuity),
            _ => return Err(Order),
        }
    }
    require(phase == Phase::Done, Order)?;
    // Every pin below is later matched against the role-specific document.
    let pins = &reference.originals;
    for id in [
        &pins.before.record_id,
        &pins.after.record_id,
        &pins.inventory_before.record_id,
        &pins.inventory_after.record_id,
        &pins.delta.record_id,
        &pins.intent.record_id,
        &pins.receipt.record_id,
        &reference.outcome_record_id,
        &reference.evidence_id,
        &reference.input_id,
        &reference.convention_id,
    ] {
        require(id.len() <= 128 && ids.insert(id.as_str()), Issue::Reference)?;
    }
    Ok(Pair {
        before: before.ok_or(Issue::MissingObservation)?,
        after: carriers.sample(upper)?,
    })
}
