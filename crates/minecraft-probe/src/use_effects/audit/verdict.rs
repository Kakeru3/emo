//! Acceptance of fixed experiments is separate from the body result.
//! In particular, a measured use can never confirm the ordinary outbox.
use super::*;
use arrivals::Changes;
use observer::Session;
use writes::Stores;

#[derive(Default)]
pub(super) struct Review {
    pub cases: Vec<Value>,
    first: Option<([i32; 2], [i32; 2])>,
    ids: BTreeSet<String>,
}

fn inventory(r: &Reading, count: i32) -> Result<()> {
    let slots = r
        .slots
        .as_ref()
        .ok_or_else(|| eyre!("missing absolute inventory"))?;
    ensure!(
        r.hud.inventory.is_some()
            && slots
                .iter()
                .all(|s| s.count == if s.slot == r.selected + 36 { count } else { 0 }),
        "absolute inventory"
    );
    Ok(())
}

fn level(r: &Reading) -> Option<i32> {
    food(r).map(|n| n as i32)
}

fn reconnect(next: &Attempt, expected: i32, count: i32) -> Result<Option<i32>> {
    ensure!(next.assignment.case == Case::Observe, "missing reconnect");
    let mut found = None;
    for r in [&next.pre, &next.end.post] {
        inventory(r, count)?;
        if let Some(n) = level(r) {
            ensure!(n == expected, "reconnect food contradiction");
            found = Some(n);
        }
    }
    Ok(found)
}

fn received_snapshot(a: &Attempt) -> Value {
    let sample = |r: &Reading| {
        json!({"watermark":r.hud.watermark,"food":level(r),
        "selected":r.selected,"main":r.hud.main,"complete":r.slots.is_some()})
    };
    json!({"login":a.pre.hud.login,"pre":sample(&a.pre),"post":sample(&a.end.post)})
}

// W4 has two distinct final levels. The research-only health_after_writes
// reports the first intermediate and after_eat carriers (or MISSING)
// after ordered level, saturation and time checks against both writes.
// A consistent combined change still leaves food attribution withheld.
fn first_health(a: &Attempt, level: i32) -> Value {
    a.end
        .trace
        .iter()
        .find_map(|p| {
            if p.seq > a.pre.hud.watermark
                && let RxPacket::Health {
                    food, saturation, ..
                } = p.packet
                && food as i32 == level
            {
                Some(json!({"seq":p.seq, "ms":p.ms, "food":food, "saturation":saturation}))
            } else {
                None
            }
        })
        .unwrap_or(json!("MISSING"))
}

impl Review {
    fn measurement(
        &mut self,
        scenario: Scenario,
        w: &World,
        a: &Attempt,
        s: &Session,
        rx: &Changes,
    ) -> Result<Value> {
        let Some(candidate) = &s.measurement else {
            return Ok(Value::Null);
        };
        let id = sha(&(
            "private-use-writes.v1",
            &w.server,
            w.observer,
            candidate.serial,
            &a.assignment,
            &candidate.original,
        ))?;
        ensure!(self.ids.insert(id.clone()), "duplicate measurement");
        let raw = &candidate.data;
        let isolated = scenario != Scenario::Rival;
        let food = rx.food.consistency(raw.food);
        let slot = rx.slot.consistency([raw.slot[2], raw.slot[3]]);
        ensure!(
            !isolated || food == "MATCH",
            "food contradiction or missing"
        );
        ensure!(
            slot == "MATCH"
                || (scenario == Scenario::Meals && raw.slot[2] == 1 && slot == "MISSING"),
            "slot contradiction or missing"
        );
        let op = &a.actions[0];
        // Extract from the authenticated candidate only. Audit and observer
        // identity material are excluded. Isolation and reception are
        // reported independently in the research result below.
        Ok(
            json!({"id":id,"operation":op.id,"food":isolated.then_some(raw.food),
            "slot":raw.slot,"missing_food":(!isolated).then_some("COMPETING_WRITER"),
            "missing_slot":null}),
        )
    }

    fn external(&self, w: &World, i: usize, rx: &Changes, stored: &Stores) -> Result<()> {
        let first = self.first.ok_or_else(|| eyre!("missing first meal"))?;
        let food = stored
            .other_food
            .ok_or_else(|| eyre!("missing external food"))?;
        let slot = stored
            .other_slot
            .ok_or_else(|| eyre!("missing external slot"))?;
        ensure!(
            first == (food, slot) && stored.eaten.is_none() && stored.assigned.is_none(),
            "different net values after release"
        );
        let fresh = reconnect(&w.attempts[i + 1], food[1], slot[1])?;
        // Later absolutes never change what reached the released login.
        ensure!(
            (rx.food.unchanged() && fresh.is_some() || rx.food.consistency(food) == "MATCH")
                && (rx.slot.unchanged() || rx.slot.consistency(slot) == "MATCH"),
            "external absolute contradiction"
        );
        Ok(())
    }

    fn world_cases(
        &mut self,
        plan: &Plan,
        w: &World,
        i: usize,
        rx: &Changes,
        stored: &Stores,
    ) -> Result<Option<Value>> {
        let a = &w.attempts[i];
        let scenario = plan.scenario;
        if a.assignment.case == Case::Interrupt {
            if scenario == Scenario::External {
                self.external(w, i, rx, stored)?;
            } else {
                ensure!(
                    rx.food.unchanged() && rx.slot.unchanged(),
                    "interrupted delta"
                );
            }
            return Ok(None);
        }
        if scenario == Scenario::Control {
            ensure!(
                rx.food.single_change()
                    && rx.food.value > rx.food.before
                    && rx.slot.single_change()
                    && rx.slot.value == rx.slot.before - 1,
                "ordinary control observations"
            );
            return Ok(None);
        }
        let food = stored.eaten.ok_or_else(|| eyre!("missing eat"))?;
        let slot = stored.assigned.ok_or_else(|| eyre!("missing setter"))?;
        if scenario == Scenario::Rival {
            ensure!(
                stored.other_food.is_some()
                    && rx.food.value == food[1]
                    && rx.slot.consistency(slot) == "MATCH",
                "competing write observations"
            );
            return Ok(None);
        }
        ensure!(
            rx.food.consistency(food) == "MATCH",
            "food contradiction or missing"
        );
        if scenario == Scenario::Meals && slot[0] == 1 {
            ensure!(slot[1] == 0, "last raw count");
            reconnect(&w.attempts[i + 1], food[1], 0)?;
            return Ok(None);
        }
        ensure!(
            rx.slot.consistency(slot) == "MATCH",
            "slot contradiction or missing"
        );
        if scenario == Scenario::Meals {
            if i == 3 {
                self.first = Some((food, slot));
            }
            return Ok(Some(rx.controls(a, slot)?));
        }
        Ok(None)
    }

    pub fn world(
        &mut self,
        plan: &Plan,
        w: &World,
        samples: &[Option<Changes>],
        sessions: &[Session],
    ) -> Result<()> {
        let mut late = false;
        for (i, a) in w.attempts.iter().enumerate() {
            let case = a.assignment.case;
            let scenario = plan.scenario;
            let sample = samples[i].as_ref();
            if case.sends() || case == Case::Full {
                let count = if scenario == Scenario::Meals && i > 3 {
                    6 - i as i32
                } else {
                    3
                };
                inventory(&a.pre, count)?;
            }
            let session = sessions.get(i);
            let writes = session
                .map(|s| writes::verify(scenario, w, a, s, sample))
                .transpose()?;
            if case == Case::Prepare {
                arrivals::preparation(a, writes::give_start(w, a, session)?)?;
            } else if case == Case::Wait {
                arrivals::waiter(a)?;
            }
            let mut control = None;
            if let Some(rx) = sample {
                control = self.world_cases(
                    plan,
                    w,
                    i,
                    rx,
                    writes.as_ref().unwrap_or(&Stores::default()),
                )?;
                late |= case == Case::Use && rx.slot_late;
            }
            let measurement = if let (Some(s), Some(rx)) = (session, sample) {
                self.measurement(scenario, w, a, s, rx)?
            } else {
                Value::Null
            };
            let received = session.map(|s| usize::from(s.route.is_some()));
            let audit = if let (Some(s), Some(writes)) = (session, writes) {
                let agreement = sample.map(|rx| {
                    let food = writes.eaten.map(|v| {
                        if writes.other_food.is_some() {
                            "COMPETING_WRITER"
                        } else {
                            rx.food.consistency(v)
                        }
                    });
                    json!({
                    "food":food,
                    "slot":writes.assigned.map(|v|rx.slot.consistency(v))})
                });
                let mut report = json!({"issuer":w.server.pid,"connection":s.connection,
                    "generation":s.route.as_ref().map(|r|r.generation),
                    "candidate_n":s.measurement.as_ref().map(|record|record.serial),
                    "stores":writes,"agreement":agreement});
                if let (Some(other), Some(own)) = (writes.other_food, writes.eaten) {
                    report["health_after_writes"] = json!({
                        "intermediate": first_health(a, other[1]),
                        "after_eat": first_health(a, own[1])
                    });
                }
                report
            } else {
                Value::Null
            };
            let reason = match (case, scenario) {
                (Case::Control, _) => "NO_INSTRUMENTATION",
                (Case::Interrupt, _) => "RELEASED",
                (Case::Use, Scenario::Nearby) => "OTHER_ACTOR_AUDIT_ONLY",
                (Case::Use, Scenario::Rival) => "FOOD_WITHHELD",
                (Case::Use, _) => "MEASURED",
                _ => "NOT_SENT",
            };
            self.cases.push(json!({"scenario":scenario,"case":case,
                "scope":a.assignment.branch,"session":a.pre.hud.session,"actor":a.pre.profile,
                "uses_sent":a.end.events.iter().filter(|e|e.kind=="use").count(),
                "releases":a.end.events.iter().filter(|e|e.kind=="release").count(),
                "uses_received":received, "receiver":received_snapshot(a),"changes":sample,
                "route":reason,"measurement":measurement,"audit":audit,"controls":control,
                "consumption":if case.sends(){"UNKNOWN"}else{"NOT_SENT"},"receipt":null}));
        }
        ensure!(
            plan.scenario != Scenario::Meals || late,
            "no observed packet delay"
        );
        Ok(())
    }
}
