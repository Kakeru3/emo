use super::*;
use value_formation::{MAX_WEIGHT, MIN_WEIGHT, STORAGE_SUM_TOLERANCE};

impl Current {
    fn condition(&self, plan_id: &str) -> Option<&Condition> {
        self.conditions.iter().find(|c| c.plan.id == plan_id)
    }

    fn eligible(&self, plan_id: &str) -> std::result::Result<&Condition, Ineligible> {
        let c = self
            .condition(plan_id)
            .ok_or(Ineligible::MissingConditions)?;
        if self.at.ai_ms > c.plan.valid_through_ai_ms {
            Err(Ineligible::ExpiredPlan)
        } else if !c.feasible {
            Err(Ineligible::Infeasible)
        } else if !c.permitted {
            Err(Ineligible::PermissionDenied)
        } else if !c.emergency_allowed {
            Err(Ineligible::Emergency)
        } else {
            Ok(c)
        }
    }
}

impl Memory {
    fn check_context(&mut self, input: &Cycle) -> Result<()> {
        nonempty(&[&input.cue])?;
        if input.ordinary.len() > CANDIDATE_LIMIT
            || input.forecasts.len() > CANDIDATE_LIMIT
            || input.ordinary.iter().collect::<BTreeSet<_>>().len() != input.ordinary.len()
        {
            return Err("repeated activity or candidate budget exceeded".into());
        }
        for a in &input.ordinary {
            nonempty(&[&a.topic, &a.skill])?;
        }
        // Validate even in a cycle with no ranking. Do not launch a
        // comparison just to check the stored weights.
        let weights = input.previous_weights.map(f64::from);
        if !weights
            .iter()
            .all(|w| (MIN_WEIGHT..=MAX_WEIGHT).contains(w))
            || (weights.iter().sum::<f64>() - 1.).abs() > STORAGE_SUM_TOLERANCE
            || !input
                .context_pressure
                .iter()
                .all(|p| (-0.5..=1.).contains(p))
        {
            return Err("invalid context or previous weights".into());
        }
        if let Some(p) = &input.promise {
            identifiers(&[&p.commitment_id, &p.terms_evidence])?;
            bounded(&[
                p.terms_revision,
                p.due_world_ms,
                p.predicted_delivery_without_trial_world_ms,
            ])?;
            if !(1..=input.expected.point.revision).contains(&p.known_at_revision) {
                return Err("unknown promise knowledge point".into());
            }
            if let Some(old) = self.promises.insert(p.commitment_id.clone(), p.clone())
                && (p.terms_revision < old.terms_revision
                    || p.known_at_revision < old.known_at_revision
                    || (p.terms_revision == old.terms_revision
                        && (p.due_world_ms != old.due_world_ms
                            || p.terms_evidence != old.terms_evidence)))
            {
                return Err("regressed or inconsistent promise terms".into());
            }
        }
        let mut ids = BTreeSet::new();
        for c in &input.current.conditions {
            let plan = &c.plan;
            identifiers(&[&plan.id, &c.evidence])?;
            nonempty(&[
                &plan.activity.topic,
                &plan.activity.skill,
                &plan.success_predicate,
                &plan.measurement_method,
            ])?;
            bounded(&[plan.valid_through_ai_ms, c.version])?;
            if !ids.insert(&plan.id) {
                return Err("ambiguous current plan".into());
            }
            if let Some(old) = self.last_condition.insert(plan.id.clone(), c.clone())
                && (old.plan != *plan
                    || old.version > c.version
                    || (old.version == c.version && &old != c))
            {
                return Err("changed plan or inconsistent current facts".into());
            }
        }
        validate_forecasts(input.forecasts.iter().map(|f| &f.prediction))
    }

    fn forecast(
        &mut self,
        f: &Forecast,
        clock: &Clock,
        current: &Current,
        after: &Position,
    ) -> Result<Option<Disposition>> {
        let head = clock.position.head;
        if f.series != clock.setup.series
            || f.base_revision == 0
            || f.base_revision > head.point.revision
            || f.goal_epoch > head.goal_epoch
        {
            return Err("foreign or invalid forecast origin".into());
        }
        identifiers(&[&f.id, &f.profile, &f.plan_id, &f.dependency_evidence])?;
        bounded(&[f.dependency_version, f.valid_through_ai_ms])?;
        clock.check_point(f.at, current.at)?;
        if let Some(old) = self.forecasts.get(&f.id) {
            if encode(old)? != encode(f)? {
                return Err("candidate ID collision".into());
            }
            return Ok(Some(Disposition::Repeated));
        }
        if current
            .condition(&f.plan_id)
            .is_some_and(|c| f.dependency_version > c.version)
        {
            return Err("future resource version".into());
        }
        self.forecasts.insert(f.id.clone(), f.clone());
        let a = &f.prediction.activity;
        let same_activity = |s: &Chosen| &s.plan.activity == a && s.plan.id != f.plan_id;
        let exclusion = if f.base_revision != head.point.revision {
            Disposition::StaleBase
        } else if f.goal_epoch != head.goal_epoch {
            Disposition::WrongEpoch
        } else if f.at != current.at {
            Disposition::WrongPoint
        } else if f.profile != clock.setup.profile {
            Disposition::WrongProfile
        } else if current.at.ai_ms > f.valid_through_ai_ms {
            Disposition::ExpiredForecast
        } else if self.retired.contains(&f.plan_id) {
            Disposition::Retired
        } else if after.selected.as_ref().is_some_and(same_activity) {
            Disposition::OtherPlan
        } else if clock.position.selected.as_ref().is_some_and(same_activity)
            || after
                .slot
                .as_ref()
                .is_some_and(|s| same_activity(&s.key.chosen))
        {
            Disposition::SameEffect
        } else {
            let c = match current.eligible(&f.plan_id) {
                Ok(c) => c,
                Err(cause) => return Ok(Some(Disposition::Ineligible(cause))),
            };
            let q = &f.prediction;
            if c.plan.activity == *a
                && c.plan.success_predicate == q.success_predicate
                && c.plan.measurement_method == q.measurement_method
                && c.version == f.dependency_version
                && c.evidence == f.dependency_evidence
                && (c.feasible, c.permitted, c.emergency_allowed)
                    == (q.feasible, q.permitted, q.emergency_allowed)
            {
                return Ok(None);
            }
            Disposition::DependencyMismatch
        };
        Ok(Some(exclusion))
    }

    pub(super) fn evaluate(
        &mut self,
        clock: &Clock,
        input: &Cycle,
        after: &mut Position,
        mut reasons: Vec<Reason>,
        started: Option<&mut Option<Instant>>,
    ) -> Result<(BTreeMap<String, Disposition>, Option<Decision>)> {
        self.check_context(input)?;
        if let Some(selected) = &after.selected
            && let Err(cause) = input.current.eligible(&selected.plan.id)
        {
            reasons.push(Reason::CannotContinue {
                selection: selected.id.clone(),
                cause,
            });
            self.retire(after);
        }

        let mut dispositions = BTreeMap::new();
        let mut forecasts = Vec::new();
        for f in &input.forecasts {
            let disposition = match self.forecast(f, clock, &input.current, after)? {
                Some(reason) => reason,
                None if reasons.is_empty() => Disposition::NoReview,
                None => {
                    forecasts.push(f.prediction.clone());
                    Disposition::NotGenerated
                }
            };
            dispositions.insert(f.id.clone(), disposition);
        }
        if reasons.is_empty() {
            return Ok((dispositions, None));
        }
        if let Some(stamp) = started {
            *stamp = Some(Instant::now());
        }
        let decision = self.compare(input, after, &clock.setup.config, reasons, &forecasts)?;
        for f in &input.forecasts {
            if decision.generated.contains(&f.prediction.activity) {
                dispositions.insert(
                    f.id.clone(),
                    if decision.comparison.is_some() {
                        Disposition::Ranked
                    } else {
                        Disposition::Deferred
                    },
                );
            }
        }
        self.commit_choice(clock, input, after, &decision)?;
        after.last_review_ai_ms = Some(after.head.point.ai_ms);
        Ok((dispositions, Some(decision)))
    }

    fn compare(
        &self,
        input: &Cycle,
        after: &Position,
        config: &Config,
        reasons: Vec<Reason>,
        forecasts: &[OptionForecast],
    ) -> Result<Decision> {
        let now = after.head.point;
        let ongoing = after.selected.as_ref().map(|s| &s.plan.activity);
        let available = |a: &Activity| forecasts.iter().any(|f| &f.activity == a);
        let deferred = ongoing.is_some_and(|a| !available(a));
        let mut ordinary = input.ordinary.clone();
        let mut inserted_incumbent = false;
        let mut dropped_tail = None;
        if let Some(a) = ongoing
            && !deferred
            && !ordinary.contains(a)
        {
            inserted_incumbent = true;
            ordinary.insert(0, a.clone());
            if ordinary.len() > CANDIDATE_LIMIT {
                dropped_tail = ordinary.pop();
            }
        }
        let (ordinary, unavailable): (Vec<_>, Vec<_>) = ordinary.into_iter().partition(available);
        let budget = after
            .slot
            .as_ref()
            .filter(|s| Some(&s.key.chosen) == after.selected.as_ref() && s.start.is_some())
            .and_then(|s| s.budget.as_ref())
            .filter(|b| b.applied_revision < now.revision);
        let eval = Evaluation {
            ongoing,
            budget: budget.map(|b| (b.free_ms, b.max_score_loss)),
            forecasts,
            previous_weights: input.previous_weights,
            context_pressure: input.context_pressure,
            promise: input.promise.as_ref(),
            max_world_ms: MAX,
            config,
        };
        let generated = self.probe.generate(&input.cue, &ordinary, now.ai_ms, &eval);
        let mut within_loss_allowance = Vec::new();
        let mut comparison = None;
        let outcome = if deferred {
            Outcome::DeferredMissingCurrentForecast
        } else if generated.pool.is_empty() {
            Outcome::Waiting
        } else {
            let result = self
                .probe
                .selection(&eval, &generated.pool, &generated.recalled, true)?;
            for ranked in &result.selection.ranking {
                if budget.is_some() && result.within_allowance.contains(&ranked.activity.id()) {
                    within_loss_allowance.push(ranked.activity.clone());
                }
            }
            let outcome = if result.selection.reason_episode.is_some() {
                Outcome::InterestTrial
            } else if ongoing.is_none() {
                Outcome::Adopted
            } else if result.selection.selected.as_ref() == ongoing {
                Outcome::Retained
            } else {
                Outcome::Switched
            };
            comparison = Some(result.selection);
            outcome
        };
        Ok(Decision {
            id: format!("review.{}", now.revision),
            reasons,
            incumbent: after.selected.clone(),
            inserted_incumbent,
            dropped_tail,
            ordinary,
            unavailable,
            ordinary_recall: generated.ordinary_recall,
            attention_topics: generated.attention_topics,
            remaining_interest_ms: generated.remaining_interest_ms,
            retrieved_episodes: generated.recalled.into_iter().map(|(id, _)| id).collect(),
            generated: generated.pool,
            budget_record: budget
                .filter(|_| comparison.is_some())
                .map(|b| b.record.clone()),
            within_loss_allowance,
            comparison,
            outcome,
        })
    }

    fn commit_choice(
        &mut self,
        clock: &Clock,
        input: &Cycle,
        after: &mut Position,
        decision: &Decision,
    ) -> Result<()> {
        let now = after.head.point;
        let mut new_plan = None;
        if let Some(result) = &decision.comparison {
            let activity = result
                .selected
                .as_ref()
                .ok_or("ranked eligible pool without selection")?;
            if after
                .selected
                .as_ref()
                .is_none_or(|s| &s.plan.activity != activity)
            {
                let forecast = input
                    .forecasts
                    .iter()
                    .find(|f| &f.prediction.activity == activity)
                    .ok_or("missing selected forecast")?;
                let condition = input
                    .current
                    .condition(&forecast.plan_id)
                    .ok_or("missing selected plan")?;
                self.retire(after);
                new_plan = Some(condition.plan.clone());
            }
            self.probe.consume_trial(result)?;
        }
        if new_plan.is_some() || after.selected != clock.position.selected {
            after.head.goal_epoch = increment(after.head.goal_epoch, 1)?;
        }
        if let Some(plan) = new_plan {
            after.selected = Some(Chosen {
                id: format!("selection.{}", now.revision),
                revision: now.revision,
                goal_epoch: after.head.goal_epoch,
                plan,
            });
        }
        if decision.comparison.is_some()
            && after.slot.is_none()
            && let Some(chosen) = &after.selected
        {
            after.slot = Some(Slot {
                key: SlotKey {
                    series: clock.setup.series.clone(),
                    id: format!("slot.{}", now.revision),
                    chosen: chosen.clone(),
                    opened: now,
                },
                start: None,
                stop_requested_at: None,
                unknown_record: None,
                budget: None,
            });
        }
        Ok(())
    }
}
