//! Synthetic execution reports on a new timeline using the evening fixture.
use emo_interests::{Input, OptionForecast, Scenario, goal_clock::*};
use serde_json::json;

fn condition(id: &str, q: &OptionForecast, permitted: bool) -> Condition {
    let version = if permitted { 1 } else { 2 };
    Condition {
        plan: Plan {
            id: id.into(),
            activity: q.activity.clone(),
            success_predicate: q.success_predicate.clone(),
            measurement_method: q.measurement_method.clone(),
            valid_through_ai_ms: 5000,
        },
        version,
        evidence: format!("conditions.{id}.{version}"),
        feasible: true,
        permitted,
        emergency_allowed: true,
    }
}

fn action(id: &str) -> Action {
    Action {
        action_id: format!("action.{id}"),
        step_id: format!("step.{id}"),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/evening.json"
    ))?;
    let s: Scenario = serde_json::from_slice(&bytes)?;
    let Input::Review(source) = &s.events[3].input else {
        return Err("expected evening forecasts".into());
    };
    let [plot, river] = source.forecasts.as_slice() else {
        return Err("expected two forecasts".into());
    };
    let setup = Setup {
        series: Series {
            agent: s.agent,
            branch: s.branch,
            run: "goal-clock-evening".into(),
            writer_epoch: 1,
            body: "resident.body".into(),
            embodiment_epoch: 1,
            world: "synthetic".into(),
            world_epoch: 1,
            world_boot: "evening.1".into(),
        },
        config: s.config,
        profile: s.profile,
    };
    let mut clock = Clock::new(setup.clone())?;
    let mut resumed = None;
    for t in 1..=31 {
        let head = clock.position().head;
        let at = clock.next_point(100 * t)?;
        let record = |id: &str, occurred, change| Record {
            series: setup.series.clone(),
            id: id.into(),
            occurred,
            source: "synthetic.evening".into(),
            evidence: format!("proof.{id}"),
            change,
        };
        let key = || {
            clock
                .position()
                .slot
                .as_ref()
                .map(|s| Box::new(s.key.clone()))
                .ok_or("missing execution slot")
        };
        let report = |id: &str, event| -> Result<Record, &str> {
            Ok(record(
                id,
                at,
                Change::Execution {
                    key: key()?,
                    report: event,
                },
            ))
        };
        let records = match t {
            2 => vec![report("start.plot", Execution::Start(action("plot")))?],
            3 | 4 => {
                let event = &s.events[(t - 3) as usize];
                let Input::Episode(ep) = &event.input else {
                    return Err("expected evening episode".into());
                };
                vec![record(&event.id, at, Change::Episode(ep.clone()))]
            }
            5 => {
                let Input::PlanBudget {
                    ongoing,
                    free_ms,
                    max_score_loss,
                } = &s.events[2].input
                else {
                    return Err("expected evening budget".into());
                };
                let key = key()?;
                if &key.chosen.plan.activity != ongoing {
                    return Err("unrelated budget".into());
                }
                vec![record(
                    &s.events[2].id,
                    at,
                    Change::Budget {
                        key,
                        action: action("plot"),
                        free_ms: *free_ms,
                        max_score_loss: *max_score_loss,
                    },
                )]
            }
            6 => vec![record(
                "items",
                head.point,
                Change::Observation(Observation::InventoryChange),
            )],
            7 => vec![report(
                "end.plot",
                Execution::End {
                    action: action("plot"),
                    delay: None,
                },
            )?],
            8 => vec![report("start.river", Execution::Start(action("river")))?],
            10 => vec![
                record("damage", at, Change::Observation(Observation::Damage)),
                record("heard", at, Change::Observation(Observation::HeardSpeech)),
            ],
            11 => vec![clock.history()[9].input.records[1].clone()],
            25 => vec![report(
                "unknown.river",
                Execution::Unknown(Some(action("river"))),
            )?],
            26 => vec![report(
                "end.river",
                Execution::End {
                    action: action("river"),
                    delay: None,
                },
            )?],
            31 => vec![report("start.next", Execution::Start(action("next")))?],
            _ => Vec::new(),
        };
        let mut conditions = Vec::new();
        let mut forecasts = Vec::new();
        let mut ordinary = Vec::new();
        let mut offer = |plan: &str, q: &OptionForecast, normal: bool, predicted: bool| {
            let c = condition(plan, q, t != 24);
            if normal {
                ordinary.push(q.activity.clone());
            }
            if predicted {
                forecasts.push(Forecast {
                    id: format!("forecast.{plan}.{t}"),
                    series: setup.series.clone(),
                    base_revision: head.point.revision,
                    goal_epoch: head.goal_epoch,
                    at,
                    profile: setup.profile.clone(),
                    plan_id: plan.into(),
                    dependency_version: c.version,
                    dependency_evidence: c.evidence.clone(),
                    valid_through_ai_ms: at.ai_ms,
                    prediction: q.clone(),
                });
            }
            conditions.push(c);
        };
        if t <= 6 {
            offer("plot.first", plot, true, matches!(t, 1 | 6));
        }
        if (6..=24).contains(&t) {
            offer("river", river, t > 6, matches!(t, 6 | 7 | 10));
        }
        if t >= 30 {
            offer("plot.next", plot, true, t == 30);
        }
        let promise = if t == 6 {
            let mut p = source.promise.clone().ok_or("missing promise")?;
            p.known_at_revision = head.point.revision;
            Some(p)
        } else {
            None
        };
        clock.apply(Cycle {
            expected: head,
            current: Current {
                series: setup.series.clone(),
                at,
                conditions,
            },
            records,
            cue: if t == 6 {
                source.cue.clone()
            } else {
                "quiet".into()
            },
            ordinary,
            forecasts,
            previous_weights: source.previous_weights,
            context_pressure: source.context_pressure,
            promise,
        })?;
        if t == 9 {
            let saved = clock.save()?;
            let checkpoint = clock.position().head;
            clock = Clock::restore(&setup, checkpoint, &saved)?;
            if saved != clock.save()? {
                return Err("restore changed checkpoint".into());
            }
            resumed = Some(checkpoint);
        }
    }

    let reviews: Vec<_> = clock
        .history()
        .iter()
        .filter_map(|f| f.review.as_ref())
        .collect();
    let reasons: Vec<_> = reviews.iter().flat_map(|r| &r.reasons).collect();
    let initial = reasons
        .iter()
        .filter(|r| matches!(r, Reason::Initial))
        .count();
    let periodic = reasons
        .iter()
        .filter(|r| matches!(r, Reason::Periodic))
        .count();
    println!(
        "{}",
        json!({
            "contract": "goal-review-reference 1",
            "mode": "REFERENCE_ONLY", "qualification": "NOT_QUALIFIED", "P02": "NOT_RUN",
            "execution": "synthetic", "worker_latency_ms": null,
            "source": "crates/interests/fixtures/evening.json",
            "setup": setup, "restored_at": resumed,
            "reviews": reviews.len(), "reasons": reasons.len(), "initial": initial,
            "periodic": periodic, "interrupts": reasons.len() - initial - periodic,
            "history": clock.history()
        })
    );
    Ok(())
}
