//! The ledger is computed before the first clock exists. In particular a
//! missed comparison cannot delete its own due date, key, or execution input.
use crate::{Result, STEP, STEPS, mul, require};
use emo_interests::{Input, Review, Scenario, goal_clock::*};
use serde::Serialize;

pub const CONFIG: &[u8] = include_bytes!("../../../docs/06_reference_config.json");
pub const EVENING: &[u8] = include_bytes!("../../interests/fixtures/evening.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Trigger {
    Initial,
    Periodic,
    Inventory,
}
#[derive(Serialize)]
pub struct Due {
    pub t: u64,
    pub offset_ns: u64,
    pub trigger: Option<Trigger>,
    pub extra: Option<&'static str>,
    pub input: Cycle,
}
#[derive(Serialize)]
pub struct Stage {
    pub level: u64,
    pub setup: Setup,
    pub cycles: Vec<Due>,
    pub requests: Vec<crate::verbal::Request>,
}

fn point(t: u64) -> Point {
    Point {
        revision: t + 1,
        core_step: t,
        ai_ms: 100 * t,
        world_ms: 100 * t,
    }
}
// The selected policy changes on first adoption, every invalidation,
// and every readoption. Derive this and all slot IDs from the table.
fn epoch(t: u64) -> u64 {
    u64::from(t != 0) + (t + 85) / 100 + (t + 70) / 100
}

fn due(level: u64, setup: &Setup, source: &Review, t: u64) -> Result<Due> {
    let trigger = match t {
        1 => Some(Trigger::Initial),
        t if t.is_multiple_of(10) => Some(Trigger::Periodic),
        t if t % 10 == 5 => Some(Trigger::Inventory),
        _ => None,
    };
    let extra = match t % 100 {
        15 => Some("infeasible"),
        20 => Some("unknown"),
        25 => Some("ended"),
        _ => None,
    };
    let generation = (t + 70) / 100;
    let opened = point(if generation == 0 {
        1
    } else {
        generation * 100 - 70
    });
    let at = point(t);
    let base = Head {
        point: point(t - 1),
        goal_epoch: epoch(t - 1),
    };
    let series = &setup.series;
    let disabled = (15..30).contains(&(t % 100));
    let mut current = Current {
        series: series.clone(),
        at,
        conditions: vec![],
    };
    let mut forecasts = vec![];
    for prediction in &source.forecasts {
        let plot = prediction.activity.topic == "plot";
        let feasible = !(plot && disabled);
        let version = if feasible { 1 } else { 2 };
        let id = format!("plan.{level}.{generation}.{}", prediction.activity.topic);
        let evidence = format!("facts.{id}.{version}");
        current.conditions.push(Condition {
            plan: Plan {
                id: id.clone(),
                activity: prediction.activity.clone(),
                success_predicate: prediction.success_predicate.clone(),
                measurement_method: prediction.measurement_method.clone(),
                valid_through_ai_ms: 60_000,
            },
            version,
            evidence: evidence.clone(),
            feasible,
            permitted: true,
            emergency_allowed: true,
        });
        if trigger.is_some() && !disabled && !(plot && t % 100 == 5) {
            forecasts.push(Forecast {
                id: format!("q.{id}.{t}"),
                series: series.clone(),
                base_revision: base.point.revision,
                goal_epoch: base.goal_epoch,
                at,
                profile: setup.profile.clone(),
                plan_id: id,
                dependency_version: version,
                dependency_evidence: evidence,
                valid_through_ai_ms: at.ai_ms,
                prediction: prediction.clone(),
            });
        }
    }
    let mut records = vec![];
    let mut record = |kind: &str, change| {
        records.push(Record {
            series: series.clone(),
            id: format!("{kind}.{level}.{t}"),
            occurred: at,
            source: format!("source.{level}.{kind}"),
            evidence: format!("evidence.{kind}.{level}.{t}"),
            change,
        })
    };
    if trigger == Some(Trigger::Inventory) {
        record("items", Change::Observation(Observation::InventoryChange))
    }
    let action = Action {
        action_id: format!("operation.{level}.{generation}"),
        step_id: format!("step.{level}.{generation}"),
    };
    let execution = match t % 100 {
        _ if t == opened.core_step + 1 => Some(Execution::Start(action)),
        20 => Some(Execution::Unknown(Some(action))),
        25 => Some(Execution::End {
            action,
            delay: None,
        }),
        _ => None,
    };
    if let Some(report) = execution {
        let revision = opened.revision;
        let key = SlotKey {
            series: series.clone(),
            id: format!("slot.{revision}"),
            opened,
            chosen: Chosen {
                id: format!("selection.{revision}"),
                revision,
                goal_epoch: epoch(opened.core_step),
                plan: current.conditions[0].plan.clone(),
            },
        };
        record(
            "execution",
            Change::Execution {
                key: Box::new(key),
                report,
            },
        );
    }
    let input = Cycle {
        expected: base,
        current,
        records,
        cue: source.cue.clone(),
        ordinary: source.fixed_candidates.clone(),
        forecasts,
        previous_weights: source.previous_weights,
        context_pressure: source.context_pressure,
        promise: None,
    };
    Ok(Due {
        t,
        offset_ns: mul(STEP, t)?,
        trigger,
        extra,
        input,
    })
}

pub fn stages() -> Result<Vec<Stage>> {
    let cfg = emo_contracts::parse_bounded_json(CONFIG)?;
    let s = &cfg["scheduler"];
    let r = &cfg["runtime"];
    require(
        cfg["schema_version"] == 2
            && cfg["design_id"] == "emotion-ai-2026-12-08-v2"
            && s["core_dt_ms"] == STEP_MS
            && STEP_MS == 100
            && s["goal_review_ms"] == PERIOD_MS
            && PERIOD_MS == 1000
            && s["important_event_interrupt"] == true
            && r["max_catchup_cycles"] == 4
            && r["resync_if_lag_ms"] == 2000
            && r["max_language_jobs"] == 1
            && r["language_budget_ms"] == 8000,
        "reference configuration changed",
    )?;
    let fixture: Scenario = serde_json::from_slice(EVENING)?;
    let Input::Review(source) = &fixture.events[3].input else {
        return Err("missing evening predictions".into());
    };
    let [plot, river] = source.forecasts.as_slice() else {
        return Err("wrong evening predictions".into());
    };
    require(
        plot.activity.topic == "plot"
            && plot.q == [0.30; 8]
            && river.activity.topic == "river"
            && river.q == [0.28; 8]
            && source.fixed_candidates == [plot.activity.clone(), river.activity.clone()]
            && source.previous_weights == [0.125; 8]
            && source.context_pressure == [0.; 8],
        "evening profile changed",
    )?;
    let contracts = emo_contracts::Contracts::new()?;
    (0..=2)
        .map(|level| {
            let setup = Setup {
                series: Series {
                    agent: fixture.agent.clone(),
                    branch: format!("review.{level}"),
                    run: format!("timed.{level}"),
                    writer_epoch: 1,
                    body: "resident.body".into(),
                    embodiment_epoch: 1,
                    world: "synthetic".into(),
                    world_epoch: 1,
                    world_boot: format!("world.{level}"),
                },
                config: fixture.config.clone(),
                profile: fixture.profile.clone(),
            };
            let cycles = (1..=STEPS)
                .map(|t| due(level, &setup, source, t))
                .collect::<Result<_>>()?;
            Ok(Stage {
                level,
                setup,
                cycles,
                requests: crate::verbal::requests(&contracts, level)?,
            })
        })
        .collect()
}

#[derive(Default, Debug, Serialize, PartialEq)]
pub struct Counts {
    pub reviews: u64,
    pub reasons: u64,
    pub quiet: u64,
    pub adopted: u64,
    pub retained: u64,
    pub deferred: u64,
    pub waiting: u64,
    pub start: u64,
    pub end: u64,
}

/// Independent state machine over actual decisions. No position, chosen
/// action, reason, or counter is inferred from timestamps.
pub fn check_history(frames: &[Frame]) -> Result<Counts> {
    let mut counts = Counts::default();
    let mut chosen = None;
    let mut slot: Option<Slot> = None;
    let mut epoch = 0;
    for (index, f) in frames.iter().enumerate() {
        let t = index as u64 + 1;
        let local = (t - 1) % 100 + 1;
        let level = &f
            .input
            .current
            .series
            .branch
            .strip_prefix("review.")
            .ok_or("series")?;
        let at = point(t);
        let mut reasons = vec![];
        if t == 1 {
            reasons.push(Reason::Initial)
        }
        if t.is_multiple_of(10) {
            reasons.push(Reason::Periodic)
        }
        if t % 10 == 5 {
            reasons.push(Reason::Observation {
                record: format!("items.{level}.{t}"),
                kind: Observation::InventoryChange,
            })
        }
        let report_id = format!("execution.{level}.{t}");
        if t == 2 || local == 31 {
            let target = slot.as_mut().ok_or("start without slot")?;
            let generation = counts.start;
            target.start = Some(Start {
                record: report_id.clone(),
                occurred: at,
                action: Action {
                    action_id: format!("operation.{level}.{generation}"),
                    step_id: format!("step.{level}.{generation}"),
                },
            });
            counts.start += 1;
        }
        match local {
            15 => {
                let old = slot.as_mut().ok_or("missing slot to retire")?;
                reasons.push(Reason::CannotContinue {
                    selection: old.key.chosen.id.clone(),
                    cause: Ineligible::Infeasible,
                });
                old.stop_requested_at = Some(at);
                chosen = None;
                epoch += 1;
            }
            20 => {
                slot.as_mut().ok_or("missing unknown slot")?.unknown_record =
                    Some(report_id.clone());
                reasons.push(Reason::Unknown(report_id));
            }
            25 => {
                reasons.push(Reason::Ended(report_id));
                slot = None;
                counts.end += 1;
            }
            _ => {}
        }
        let expected = if reasons.is_empty() {
            counts.quiet += 1;
            None
        } else if t == 1 || local == 30 {
            require(slot.is_none() && chosen.is_none(), "reused execution")?;
            epoch += 1;
            let plan = f
                .input
                .current
                .conditions
                .first()
                .ok_or("expected plot")?
                .plan
                .clone();
            require(
                plan.id == format!("plan.{level}.{}.plot", counts.adopted),
                "stale plan",
            )?;
            let current = Chosen {
                id: format!("selection.{}", t + 1),
                revision: t + 1,
                goal_epoch: epoch,
                plan,
            };
            slot = Some(Slot {
                key: SlotKey {
                    series: f.input.current.series.clone(),
                    id: format!("slot.{}", t + 1),
                    chosen: current.clone(),
                    opened: at,
                },
                start: None,
                stop_requested_at: None,
                unknown_record: None,
                budget: None,
            });
            chosen = Some(current);
            counts.adopted += 1;
            Some(Outcome::Adopted)
        } else if local == 5 {
            counts.deferred += 1;
            Some(Outcome::DeferredMissingCurrentForecast)
        } else if matches!(local, 15 | 20 | 25) {
            counts.waiting += 1;
            Some(Outcome::Waiting)
        } else {
            counts.retained += 1;
            Some(Outcome::Retained)
        };
        require(
            f.after.head
                == Head {
                    point: at,
                    goal_epoch: epoch,
                }
                && f.after.slot == slot
                && f.after.selected == chosen
                && f.after.next_periodic_ai_ms == (t / 10 + 1) * 1000
                && f.interests.is_empty()
                && f.receipts
                    .iter()
                    .all(|r| !r.late && !r.duplicate && r.first_applied == at)
                && f.review.as_ref().map(|d| d.outcome) == expected,
            "unexpected selection, slot, clock or receipts",
        )?;
        let ranked = matches!(expected, Some(Outcome::Adopted | Outcome::Retained));
        let n = if ranked { 2 } else { usize::from(local == 5) };
        require(
            f.dispositions.len() == n
                && f.dispositions.values().all(|d| {
                    *d == if ranked {
                        Disposition::Ranked
                    } else {
                        Disposition::Deferred
                    }
                }),
            "incorrect candidate disposition",
        )?;
        if let Some(d) = &f.review {
            require(
                d.reasons == reasons
                    && d.id == format!("review.{}", t + 1)
                    && d.comparison.is_some() == ranked
                    && d.generated.len() == n
                    && d.comparison.as_ref().is_none_or(|c| {
                        c.ranking.len() == 2
                            && c.selected.as_ref().is_some_and(|a| a.topic == "plot")
                    }),
                "unexpected comparison or cause",
            )?;
            counts.reviews += 1;
            counts.reasons += reasons.len() as u64;
        }
    }
    if frames.len() == 600 {
        require(
            counts
                == Counts {
                    reviews: 121,
                    reasons: 139,
                    quiet: 479,
                    adopted: 7,
                    retained: 90,
                    deferred: 6,
                    waiting: 18,
                    start: 7,
                    end: 6,
                },
            "profile totals",
        )?;
    }
    Ok(counts)
}
