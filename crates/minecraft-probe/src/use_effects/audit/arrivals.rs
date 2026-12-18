//! Reconstruct every sample from the actor's own ordered packet families.
//! A carrier is neither a value change nor proof of a server write.
use super::{series::Series, *};
use emo_minecraft_probe::hud::Stack;

fn indexed(slots: &[Stack]) -> Result<()> {
    ensure!(slots.len() == 46, "sample counts or carrier");
    for (i, s) in slots.iter().enumerate() {
        ensure!(usize::from(s.slot) == i, "sample slot index");
        item(s)?;
    }
    Ok(())
}

fn item(s: &Stack) -> Result<()> {
    ensure!(
        s.slot < 46
            && s.vanilla_patch
            && match s.kind.as_deref() {
                None => s.count == 0,
                Some("minecraft:apple") => (1..=64).contains(&s.count),
                _ => false,
            },
        "item or component"
    );
    Ok(())
}

fn sample(r: &Reading, previous: Option<&Reading>) -> Result<()> {
    let h = &r.hud;
    let seen = |n| h.login.is_some_and(|login| login < n && n <= h.watermark);
    ensure!(
        h.hp.is_none_or(|(n, hp)| seen(n) && hp.is_finite() && hp > 0.)
            && h.hud.is_some() == h.food_changed.is_some()
            && h.food_changed.is_none_or(seen)
            && h.hud.is_none_or(|(n, hp, _, _)| food(r).is_some()
                && h.hp
                    .is_some_and(|(p, value)| p > n || (p == n && value == hp))),
        "contradictory body evidence"
    );
    if let Some(prior) = previous {
        r.follows(prior)?;
        let old = &prior.hud;
        let e = old.watermark;
        ensure!(
            (h.hp == old.hp || h.hp.is_some_and(|(p, _)| p > e))
                && (h.hud == old.hud || h.hud.is_some_and(|(p, ..)| p > e))
                && ((h.food_changed == old.food_changed && food(r) == food(prior))
                    || h.food_changed.is_some_and(|p| p > e)),
            "stale body carrier"
        );
    }
    series::signals(h, previous.map(|r| &r.hud))?;
    ensure!(r.selected < 9, "sample counts or carrier");
    indexed(&r.ecs_slots)?;
    if let Some(slots) = &r.slots {
        indexed(slots)?;
        ensure!(
            slots == &r.ecs_slots
                && h.hands_match_ecs
                && h.own_menu
                && h.main.as_ref() == slots.get(36 + usize::from(r.selected))
                && h.offhand.as_ref() == slots.get(45),
            "sample ECS mismatch"
        );
    } else {
        ensure!(
            h.main.is_none()
                && h.offhand.is_none()
                && !h.hands_match_ecs
                && r.ecs_slots.iter().all(|s| s.packet == 0),
            "sample without inventory"
        );
    }
    Ok(())
}

#[derive(Default)]
struct Projection {
    login: Option<u64>,
    hp: Option<(u64, f32)>,
    hud: Option<(u64, f32, u32, f32)>,
    change: Option<u64>,
    inventory: Option<u64>,
    slots: Option<Vec<Stack>>,
    selected: u8,
}

impl Projection {
    fn apply(&mut self, rx: &Rx, a: &Attempt) -> Result<()> {
        let n = rx.seq;
        let during = n > a.pre.hud.watermark && a.assignment.case.sends();
        let main = a.pre.selected + 36;
        let ordinary = |s: &Stack| -> Result<()> {
            item(s)?;
            ensure!(
                s.packet == n && (!during || s.slot == main || s.count == 0),
                "inventory carrier or unexpected hand"
            );
            Ok(())
        };
        if self.login.is_none() {
            ensure!(
                matches!(rx.packet, RxPacket::Login{entity} if entity == a.pre.entity),
                "login not first"
            );
            self.login = Some(n);
            return Ok(());
        }
        match &rx.packet {
            RxPacket::Health {
                hp,
                food,
                saturation,
            } => {
                ensure!(
                    hp.is_finite() && *hp > 0. && *food <= 20 && (0.0..=20.).contains(saturation),
                    "invalid health trace"
                );
                if self.hud.is_none_or(|(_, _, old, _)| old != *food) {
                    self.change = Some(n);
                }
                self.hp = Some((n, *hp));
                self.hud = Some((n, *hp, *food, *saturation));
            }
            RxPacket::Metadata { hp } => {
                ensure!(hp.is_finite() && *hp > 0., "invalid health metadata");
                self.hp = Some((n, *hp));
            }
            RxPacket::Content { state, slots } => {
                // Pumpkin's next_revision masks to 15 bits, including wrap.
                ensure!(*state <= 32767, "inventory state id");
                indexed(slots)?;
                for s in slots {
                    ordinary(s)?;
                }
                self.slots = Some(slots.clone());
                self.inventory = Some(n);
            }
            RxPacket::Slot { state, stack } => {
                ensure!(*state <= 32767, "inventory state id");
                ordinary(stack)?;
                if let Some(slots) = &mut self.slots {
                    slots[usize::from(stack.slot)] = stack.clone();
                }
            }
            RxPacket::Held { slot } => {
                ensure!(
                    *slot < 9 && (!during || self.selected == *slot),
                    "selection changed"
                );
                self.selected = *slot;
            }
            RxPacket::Invalid { reason } => {
                ensure!(
                    !during
                        && matches!(
                            reason.as_str(),
                            "other_content"
                                | "player_inventory"
                                | "negative_slot"
                                | "screen"
                                | "cursor"
                        ),
                    "lost inventory namespace"
                );
                self.slots = None;
            }
            _ => bail!("broken login trace"),
        }
        Ok(())
    }

    fn compare(&self, r: &Reading) -> Result<()> {
        let h = &r.hud;
        ensure!(
            self.login == h.login
                && self.hp == h.hp
                && self.hud == h.hud
                && self.change == h.food_changed,
            "body trace mismatch"
        );
        ensure!(
            self.inventory == h.inventory && self.slots == r.slots && self.selected == r.selected,
            "inventory trace mismatch"
        );
        Ok(())
    }
}

#[derive(Serialize)]
struct PacketCut {
    through: u64,
    held_carrier: u64,
    count: i32,
    first_slot_change: Option<u64>,
}

#[derive(Serialize)]
pub(super) struct Changes {
    pub food: Series,
    pub slot: Series,
    // A packet cut, not evidence of an intermediate rendering.
    at_first_food: Option<PacketCut>,
    pub slot_late: bool,
    same_batch: Option<bool>,
}

fn selected(rx: &Rx, index: u8) -> Option<i32> {
    match &rx.packet {
        RxPacket::Content { slots, .. } => slots.get(usize::from(index)).map(|s| s.count),
        RxPacket::Slot { stack, .. } if stack.slot == index => Some(stack.count),
        _ => None,
    }
}

// Check every raw own-inventory update, including partial updates before
// the first full content and values later invalidated or overwritten.
fn stacks(rx: &Rx) -> &[Stack] {
    match &rx.packet {
        RxPacket::Content { slots, .. } => slots,
        RxPacket::Slot { stack, .. } => std::slice::from_ref(stack),
        _ => &[],
    }
}

fn give_value(s: &Stack) -> bool {
    s.count == 0 || (s.slot == 36 && s.count == 3)
}

fn give_history(trace: &[Rx], watermark: u64, give_ms: u64) -> Result<()> {
    // The single fixed give targets a new, empty player. Replay has
    // checked item identity, component patches and the post upper bounds.
    let mut given = false;
    for rx in trace {
        for stack in stacks(rx) {
            if stack.count == 0 {
                // Both absolute update forms for this player screen use
                // one FIFO. Nothing removes this stack in Prepare.
                ensure!(stack.slot != 36 || !given, "give stack reverted");
                continue;
            }
            ensure!(
                watermark < rx.seq && give_ms <= rx.ms,
                "inventory before give"
            );
            ensure!(give_value(stack), "unexpected give stack");
            given = true;
        }
    }
    Ok(())
}

pub(super) fn preparation(a: &Attempt, give_ms: u64) -> Result<()> {
    give_history(&a.end.trace, a.pre.hud.watermark, give_ms)?;
    // ECS values are available even without a complete packet projection.
    ensure!(
        a.pre.ecs_slots.iter().all(|s| s.count == 0) && a.end.post.ecs_slots.iter().all(give_value),
        "give sample contradiction"
    );
    Ok(())
}

pub(super) fn waiter(a: &Attempt) -> Result<()> {
    // This fresh player has no give, hunger command or use. Replay
    // already checked packet provenance, both hands and ECS agreement.
    for r in [&a.pre, &a.end.post] {
        ensure!(
            r.slots.is_some() && food(r).is_some(),
            "incomplete waiter sample"
        );
        ensure!(
            r.hud
                .ordinary_use_signals
                .iter()
                .all(|(_, s)| s == "own_using_cleared"),
            "waiter use signal"
        );
    }
    for rx in &a.end.trace {
        ensure!(
            !matches!(rx.packet, RxPacket::Invalid { .. })
                && stacks(rx).iter().all(|s| s.count == 0),
            "waiter inventory"
        );
    }
    let health = a.end.trace.iter().filter_map(|rx| match rx.packet {
        RxPacket::Health {
            food, saturation, ..
        } => Some((rx.ms, food, saturation)),
        _ => None,
    });
    series::nutrition((20, 5.), &[], health).wrap_err("waiter nutrition")
}

impl Changes {
    fn reconstruct(a: &Attempt, use_item: &Enqueue) -> Result<Self> {
        let pre = &a.pre.hud;
        let post = &a.end.post.hud;
        let main = pre
            .main
            .as_ref()
            .ok_or_else(|| eyre!("missing ordinary hand"))?;
        let series = |field, value| {
            Series::new(
                pre.login.unwrap_or(0),
                field,
                pre.watermark,
                use_item.e,
                post.watermark,
                value,
            )
        };
        let (p, _, before, _) = pre.hud.ok_or_else(|| eyre!("missing food carrier"))?;
        let mut food = series(p, before as i32)?;
        let mut slot = series(main.packet, main.count)?;
        let mut at_first_food = None;
        let mut food_batch = None;
        let mut slot_batch = None;
        for rx in a.end.trace.iter().filter(|rx| rx.seq > pre.watermark) {
            if let RxPacket::Health { food: value, .. } = rx.packet {
                food.apply(rx.seq, value as i32)?;
                if food.first_change == Some(rx.seq) {
                    at_first_food = Some(PacketCut {
                        through: rx.seq,
                        held_carrier: slot.carrier,
                        count: slot.value,
                        first_slot_change: slot.first_change,
                    });
                    food_batch = Some(rx.batch);
                }
            }
            if let Some(count) = selected(rx, main.slot) {
                slot.apply(rx.seq, count)?;
                if slot.first_change == Some(rx.seq) {
                    slot_batch = Some(rx.batch);
                }
            }
        }
        ensure!(
            post.hud
                .is_some_and(|(n, _, f, _)| n == food.carrier && f as i32 == food.value)
                && post.main.as_ref().is_some_and(|s| s.slot == main.slot
                    && s.packet == slot.carrier
                    && s.count == slot.value),
            "missing post projection"
        );
        let slot_late = at_first_food
            .as_ref()
            .is_some_and(|cut| cut.first_slot_change.is_none())
            && slot.single_change();
        Ok(Self {
            food,
            slot,
            at_first_food,
            slot_late,
            same_batch: food_batch.zip(slot_batch).map(|(a, b)| a == b),
        })
    }

    // Private copies of the *selected projection only*. Neither the source
    // trace nor game timing changes. The independent write is an input.
    pub fn controls(&self, a: &Attempt, write: [i32; 2]) -> Result<Value> {
        let h = &a.pre.hud;
        let stack = h
            .main
            .as_ref()
            .ok_or_else(|| eyre!("missing test projection"))?;
        let mut delayed = Series::new(
            h.login.unwrap_or(0),
            stack.packet,
            h.watermark,
            a.actions[0].e,
            a.end.post.hud.watermark,
            stack.count,
        )?;
        let mut pending = Vec::new();
        for rx in &a.end.trace {
            if rx.seq > h.watermark
                && let Some(value) = selected(rx, stack.slot)
            {
                if rx.seq > a.actions[0].e {
                    pending.push((rx.seq, value));
                } else {
                    delayed.apply(rx.seq, value)?;
                }
            }
        }
        let missing = delayed.consistency(write);
        ensure!(
            missing == "MISSING" && delayed.unchanged(),
            "verifier missing control"
        );
        let mut contrary = delayed.clone();
        for (n, value) in pending {
            delayed.apply(n, value)?;
            // A fresh packet bearing a different absolute count.
            contrary.apply(n, write[0] + 1)?;
        }
        ensure!(
            delayed == self.slot
                && delayed.consistency(write) == "MATCH"
                && contrary.consistency(write) == "CONTRADICTION",
            "verifier contradiction control"
        );
        Ok(
            json!({"input":"VERIFIER_ONLY","preserved_write":write,"withheld":missing,
            "dropped":missing,"released":delayed.consistency(write),
            "fresh_conflict":contrary.consistency(write),"conflicting_axis":"WITHHELD"}),
        )
    }
}

// issue holds the ECS write lock from the E sample through finished_ms.
// Every retained packet family is recorded under that same exclusion.
fn enqueue_times(trace: &[Rx], actions: impl IntoIterator<Item = (u64, u64)>) -> Result<()> {
    for (e, finished_ms) in actions {
        ensure!(
            trace.iter().all(|rx| rx.seq <= e || finished_ms <= rx.ms),
            "receipt before enqueue finish"
        );
    }
    Ok(())
}

pub(super) fn replay(a: &Attempt) -> Result<Option<Changes>> {
    let trace = &a.end.trace;
    ensure!(!trace.is_empty() && trace.len() <= 4096, "trace length");
    enqueue_times(trace, a.actions.iter().map(|op| (op.e, op.finished_ms)))?;
    let mut state = Projection::default();
    let mut previous = None;
    let mut next = trace.iter().peekable();
    let (mut seq, mut batch, mut ms) = (0, 0, a.before.stamp_ms);
    for r in std::iter::once(&a.pre)
        .chain(a.actions.iter().map(|x| &x.at))
        .chain([&a.end.post])
    {
        sample(r, previous)?;
        let watermark = r.hud.watermark;
        let prior_batch = batch;
        while let Some(rx) = next.next_if(|rx| rx.seq <= watermark) {
            ensure!(
                seq < rx.seq
                    && ms <= rx.ms
                    && rx.ms <= r.hud.stamp_ms
                    && batch <= rx.batch
                    && prior_batch < rx.batch,
                "packet chronology"
            );
            state.apply(rx, a)?;
            (seq, batch, ms) = (rx.seq, rx.batch, rx.ms);
        }
        ms = r.hud.stamp_ms;
        state.compare(r)?;
        // Index 8 and HP index 9 may share a metadata packet. Entity event
        // 9 and the retained packet families cannot share a carrier.
        for (carrier, label) in &r.hud.ordinary_use_signals {
            if let Ok(i) = trace.binary_search_by_key(carrier, |rx| rx.seq) {
                ensure!(
                    label != "own_event_9" && matches!(trace[i].packet, RxPacket::Metadata { .. }),
                    "ordinary signal carrier"
                );
            }
        }
        previous = Some(r);
    }
    ensure!(next.next().is_none(), "trace past post sample");
    a.actions
        .first()
        .map(|op| Changes::reconstruct(a, op))
        .transpose()
}

#[test]
fn prepare_uses_receipt_order_and_the_inner_write_start() {
    let apple = |ms| Rx {
        seq: 9,
        ms,
        batch: 2,
        packet: RxPacket::Slot {
            state: 1,
            stack: Stack {
                slot: 36,
                kind: Some("minecraft:apple".into()),
                count: 3,
                vanilla_patch: true,
                packet: 9,
            },
        },
    };
    assert!(give_history(&[apple(99)], 8, 100).is_err());
    assert!(give_history(&[apple(100)], 9, 100).is_err());
    assert!(give_history(&[apple(100)], 8, 100).is_ok());
    assert!(give_history(&[apple(110)], 8, 100).is_ok());
    assert!(give_history(&[], 8, 100).is_ok());
}

#[test]
fn receipt_at_each_enqueue_boundary() {
    let held = |seq, ms| Rx {
        seq,
        ms,
        batch: seq,
        packet: RxPacket::Held { slot: 3 },
    };
    let actions = [(10, 100), (20, 500)];
    assert!(enqueue_times(&[held(10, 98)], actions).is_ok());
    assert!(
        enqueue_times(
            &[held(10, 98), held(11, 100), held(20, 420), held(21, 500)],
            actions
        )
        .is_ok()
    );
    assert!(enqueue_times(&[held(11, 99), held(20, 420), held(21, 500)], actions).is_err());
    assert!(enqueue_times(&[held(20, 420), held(21, 499)], actions).is_err());
    // With no intervening packets both exclusions can have the same E.
    assert!(enqueue_times(&[held(11, 499)], [(10, 100), (10, 500)]).is_err());
}
