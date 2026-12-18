//! Validate the observed stores, not the requested operations. Samples,
//! branch markers and dynamic writer intervals use different bounds.
use super::*;
use observer::{Route, Session};
use series::NutritionWrite;
use values::intervals;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Write {
    connection: u64,
    site: String,
    pub begin: u64,
    pub finish: u64,
    pub from_ms: u64,
    pub to_ms: u64,
    generation: u64,
    values: Vec<i64>,
}

#[derive(Default, Serialize)]
pub(super) struct Stores {
    pub eaten: Option<[i32; 2]>,
    pub assigned: Option<[i32; 2]>,
    pub other_food: Option<[i32; 2]>,
    pub other_slot: Option<[i32; 2]>,
    food_overlap: Coverage,
    slot_overlap: Coverage,
}

#[derive(Default, Serialize)]
struct Coverage {
    writer: usize,
    active_use: usize,
    sample: usize,
}

impl Coverage {
    fn add(&mut self, a: &Attempt, route: &Route, row: &Write, own: Option<&Write>) -> Result<()> {
        if let Some(own) = own {
            self.writer += usize::from(intervals(row.begin, row.finish, own.begin, own.finish)?);
        }
        self.active_use += usize::from(intervals(
            row.begin,
            row.finish,
            route.marker.order,
            route.clear.order,
        )?);
        self.sample += usize::from(intervals(
            row.from_ms,
            row.to_ms,
            a.pre.hud.stamp_ms,
            a.end.post.hud.stamp_ms,
        )?);
        Ok(())
    }
}

fn intervention(
    w: &World,
    a: &Attempt,
    trigger: observer::Point,
    cmd: &str,
    row: &Write,
) -> Result<()> {
    let command = w
        .commands
        .iter()
        .find(|c| c.request == cmd)
        .ok_or_else(|| eyre!("missing intervention"))?;
    ensure!(
        trigger.observed <= command.started_ms
            && trigger.order < row.begin
            && a.commit
                .admissions
                .last()
                .is_some_and(|p| p.closed_ms <= command.started_ms)
            && row.to_ms <= a.end.post.hud.stamp_ms,
        "intervention order"
    );
    command_interval(row, command.started_ms, command.observed_ms)
}

fn command_interval(row: &Write, started_ms: u64, observed_ms: u64) -> Result<()> {
    ensure!(started_ms <= row.from_ms, "intervention order");
    // clear_player returns before success feedback. A saturation effect
    // can be applied on a later tick after its command was acknowledged.
    if row.site == "clear" {
        ensure!(row.to_ms <= observed_ms, "clear feedback before write end");
    }
    Ok(())
}

// The fixed give inserts one stack. Generic inventory guards identify
// call sites and intervals only. Their rows are emitted in finish order.
pub(super) fn give_start(w: &World, a: &Attempt, session: Option<&Session>) -> Result<u64> {
    let request = format!("give {} apple 3", a.pre.profile);
    let command = w
        .commands
        .iter()
        .find(|c| c.request == request)
        .ok_or_else(|| eyre!("missing give command"))?;
    let Some(s) = session else {
        ensure!(w.observer.is_none(), "missing give session");
        return Ok(command.started_ms);
    };
    let calls: Vec<_> = s
        .writes
        .iter()
        .filter(|row| row.site == "inventory" && matches!(row.values.as_slice(), [338 | 189 | 206]))
        .collect();
    let [slot, add, insert] = calls.as_slice() else {
        bail!("missing or ambiguous give calls")
    };
    ensure!(
        insert.values == [338]
            && add.values == [189]
            && slot.values == [206]
            && insert.begin < add.begin
            && add.begin < slot.begin
            && slot.finish < add.finish
            && add.finish < insert.finish,
        "give call nesting"
    );
    ensure!(
        command.started_ms <= insert.from_ms && insert.to_ms <= command.observed_ms,
        "give chronology"
    );
    // add_stack_to_slot releases its inventory lock before its guard
    // closes. A concurrent update can already reflect the new value.
    Ok(slot.from_ms)
}

fn external_food(
    w: &World,
    a: &Attempt,
    r: &Route,
    row: &Write,
    rival: bool,
    nested: &[&Write],
) -> Result<[i32; 2]> {
    let amp = if rival { 0 } else { 3 };
    let cmd = format!("effect give {ACTOR} minecraft:saturation 1 {amp} true");
    intervention(w, a, if rival { r.active } else { r.clear }, &cmd, row)?;
    let [level, sat] = nested else {
        bail!("saturation writers")
    };
    ensure!(
        level.values == [128]
            && sat.values == [135]
            && row.begin < level.begin
            && level.finish < sat.begin
            && sat.finish < row.finish,
        "saturation writers"
    );
    values::effect(&row.values, amp)
}

// Only the private frozen sources can produce these generic writer rows.
// The source line belongs to the file identified by the insertion table.
fn known_generic(row: &Write) -> Result<bool> {
    let nutrition = match (row.site.as_str(), row.values.as_slice()) {
        ("nutrition", [30 | 110 | 128 | 135 | 141 | 145 | 157 | 173 | 3733 | 3739 | 5877]) => true,
        (
            "inventory",
            [
                48 | 72 | 110 | 120 | 163 | 189 | 206 | 338 | 401 | 420 | 450 | 476 | 502 | 560
                | 577 | 607 | 636 | 32 | 6157 | 8284 | 3102 | 3447 | 3580 | 2170 | 6525 | 6571
                | 7522 | 6667 | 7038 | 8046 | 1387,
            ],
        ) => false,
        _ => bail!("unknown writer"),
    };
    Ok(nutrition)
}

fn changed_at(a: &Attempt, packet: Option<u64>, write: &Write) -> Result<()> {
    if let Some(n) = packet {
        ensure!(
            a.end
                .trace
                .iter()
                .any(|rx| rx.seq == n && rx.ms >= write.from_ms),
            "change before write"
        );
    }
    Ok(())
}

fn uncontested_wait(writes: &[Write], post_ms: u64) -> Result<()> {
    // The initial state also needs to be uncontested. Include writers
    // before pre and the closed sample interval, but allow disconnect
    // offers that start strictly after post.
    ensure!(
        writes.iter().all(|row| row.from_ms > post_ms),
        "waiter writer"
    );
    Ok(())
}

pub(super) fn verify(
    scenario: Scenario,
    w: &World,
    a: &Attempt,
    s: &Session,
    rx: Option<&arrivals::Changes>,
) -> Result<Stores> {
    let mut stores = Stores::default();
    let generation = s.route.as_ref().map_or(0, |r| r.generation);
    let mut special = BTreeMap::new();
    let mut generic = Vec::new();
    for row in &s.writes {
        let own = matches!(row.site.as_str(), "eat" | "slot");
        ensure!(
            row.connection == s.connection
                && if own {
                    generation > 0 && row.generation == generation
                } else {
                    row.generation == 0
                },
            "writer generation"
        );
        if own || matches!(row.site.as_str(), "saturation" | "clear") {
            ensure!(
                special.insert(row.site.as_str(), row).is_none(),
                "duplicate special writer"
            );
        } else {
            generic.push((known_generic(row)?, row));
        }
    }
    let Some(r) = &s.route else {
        ensure!(
            special.is_empty() && s.measurement.is_none(),
            "unowned effects"
        );
        if a.assignment.case == Case::Wait {
            uncontested_wait(&s.writes, a.end.post.hud.stamp_ms)?;
        }
        return Ok(stores);
    };
    let rx = rx.ok_or_else(|| eyre!("missing own reception"))?;
    let rival = scenario == Scenario::Rival;
    let external = scenario == Scenario::External;
    let complete = a.assignment.case == Case::Use;
    let eat = special.remove("eat");
    let slot = special.remove("slot");
    let saturation = special.remove("saturation");
    let clear = special.remove("clear");
    ensure!(
        eat.is_some() == complete
            && slot.is_some() == complete
            && saturation.is_some() == (external || rival)
            && clear.is_some() == external,
        "required writes"
    );
    let mut nested = Vec::new();
    for (food, row) in generic {
        if food {
            stores.food_overlap.add(a, r, row, eat)?;
            if saturation.is_some_and(|src| src.begin < row.begin && row.finish < src.finish) {
                nested.push(row);
            }
        } else {
            stores.slot_overlap.add(a, r, row, slot)?;
        }
    }
    let mut nutrition = Vec::with_capacity(2);
    if let Some(row) = saturation {
        nested.sort_unstable_by_key(|x| x.begin);
        stores.food_overlap.add(a, r, row, eat)?;
        stores.other_food = Some(external_food(w, a, r, row, rival, &nested)?);
        nutrition.push(NutritionWrite {
            before: [row.values[1], row.values[2]],
            after: [row.values[3], row.values[4]],
            to_ms: row.to_ms,
        });
    }
    if let Some(row) = clear {
        stores.slot_overlap.add(a, r, row, slot)?;
        intervention(w, a, r.clear, "clear HudResident minecraft:apple 1", row)?;
        stores.other_slot = Some(values::hand(
            &row.values,
            a.pre.selected,
            r.uid,
            rx.slot.before,
            true,
        )?);
        changed_at(a, rx.slot.first_change, row)?;
    }

    // Count even conservative writers which left the same value. W4
    // requires exactly the parent effect and its two actual nested writes
    // inside the use; W3 requires those three plus clear after the use.
    let food = &stores.food_overlap;
    let hand = &stores.slot_overlap;
    ensure!(food.writer == 0 && hand.writer == 0, "writer overlap");
    ensure!(
        food.active_use == if rival { 3 } else { 0 } && hand.active_use == 0,
        "use overlap"
    );
    ensure!(
        food.sample == if rival || external { 3 } else { 0 }
            && hand.sample == usize::from(external),
        "sample overlap"
    );
    if let (Some(eat), Some(slot)) = (eat, slot) {
        ensure!(
            r.active.order < eat.begin
                && eat.finish < r.branch.order
                && r.branch.order < slot.begin
                && slot.finish < r.clear.order,
            "writer order"
        );
        if let Some(other) = saturation {
            ensure!(other.finish < eat.begin, "intervention before eat");
        }
        changed_at(a, rx.slot.first_change, slot)?;
        let food = values::eat(&eat.values)?;
        let hand = values::hand(&slot.values, a.pre.selected, r.uid, rx.slot.before, false)?;
        nutrition.push(NutritionWrite {
            before: [eat.values[0], eat.values[1]],
            after: [eat.values[12], eat.values[13]],
            to_ms: eat.to_ms,
        });
        stores.eaten = Some(food);
        stores.assigned = Some(hand);
        if let Some(candidate) = &s.measurement {
            let measurement = &candidate.data;
            ensure!(
                measurement.food == food
                    && measurement.slot
                        == [36 + i32::from(a.pre.selected), 1007, hand[0], hand[1], 0, 0],
                "measurement values"
            );
        }
    }
    ensure!(
        s.measurement.is_some() == (complete && a.pre.profile == ACTOR),
        "measurement availability"
    );
    let pre = &a.pre.hud;
    let (_, _, level, sat) = pre.hud.ok_or_else(|| eyre!("missing food carrier"))?;
    let packets = a
        .end
        .trace
        .iter()
        .filter(|p| p.seq > pre.watermark)
        .filter_map(|p| {
            if let RxPacket::Health {
                food, saturation, ..
            } = p.packet
            {
                Some((p.ms, food, saturation))
            } else {
                None
            }
        });
    series::nutrition((level, sat), &nutrition, packets)?;
    Ok(stores)
}

#[test]
fn waiter_keeps_the_initial_state_and_both_boundaries() {
    let writer = |from_ms, to_ms| Write {
        connection: 3,
        site: "inventory".into(),
        begin: 1,
        finish: 2,
        from_ms,
        to_ms,
        generation: 0,
        values: vec![476],
    };
    let (pre, post) = (100, 200);
    assert!(uncontested_wait(&[], post).is_ok());
    assert!(uncontested_wait(&[writer(post + 1, post + 1)], post).is_ok());
    for (start, end) in [(80, 90), (90, pre), (90, 210), (pre, pre), (post, post)] {
        assert!(uncontested_wait(&[writer(start, end)], post).is_err());
    }
}

#[test]
fn clear_and_saturation_feedback_have_different_bounds() {
    let mut row = Write {
        connection: 1,
        site: "clear".into(),
        begin: 2,
        finish: 3,
        from_ms: 100,
        to_ms: 102,
        generation: 0,
        values: vec![],
    };
    for feedback in 99..=103 {
        assert_eq!(
            command_interval(&row, 99, feedback).is_ok(),
            feedback >= 102
        );
    }
    assert!(command_interval(&row, 100, 102).is_ok());
    assert!(command_interval(&row, 101, 102).is_err());
    row.site = "saturation".into();
    for feedback in 99..=103 {
        assert!(command_interval(&row, 99, feedback).is_ok());
    }
    assert!(command_interval(&row, 101, 102).is_err());
}
