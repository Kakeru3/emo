use super::{trace::*, *};

impl Candidate {
    fn utility(&self, weights: Axes<f64>) -> Result<Utility> {
        let mut u = Utility {
            id: self.id.clone(),
            role: self.role,
            payload_id: self.payload_id.clone(),
            admissible: self.feasible && self.permitted && self.emergency_allowed,
            predicted: [false; 8],
            sigma: None,
            gain: 0.,
            loss: 0.,
            u: None,
            comparable: false,
        };
        let mut total = 0.;
        for (j, axis) in self.axes.iter().enumerate() {
            if let Axis::SyntheticControl { mean, uncertainty } = axis {
                signed(*mean)?;
                unit(*uncertainty)?;
                u.predicted[j] = true;
                maximize(&mut u.sigma, *uncertainty);
                let term = weights[j] as f32 * mean;
                total += term;
                u.gain += term.max(0.);
                u.loss += (-term).max(0.);
            }
        }
        if u.admissible && u.sigma.is_some() {
            u.u = Some(clip(total, -1.)?);
        }
        Ok(u)
    }
}
impl Utility {
    fn coverage(&self) -> f32 {
        self.predicted.iter().filter(|x| **x).count() as f32 / 8.
    }
}
impl State {
    pub(super) fn prospects(
        &mut self,
        c: &Cycle,
        f: &mut Frame,
        issue_weights: Axes<f64>,
    ) -> Result {
        let p = &mut f.audit.prospects;
        if let Some(a) = &c.alternatives {
            check(
                a.origin.scope == self.scope && a.origin.context == c.context,
                Error::Scope,
            )?;
            check(a.origin.at == c.at, Error::Clock)?;
            check(
                a.origin.predictor == self.profile.predictor,
                Error::Forecast,
            )?;
            check(a.candidates.len() <= 12, Error::Capacity)?;
            for candidate in &a.candidates {
                ids(&[&candidate.id])?;
                check(
                    self.candidate_ids.insert(candidate.id.clone()),
                    Error::Collision,
                )?;
                self.payload(&candidate.payload_id)?;
                if candidate.role == Role::Base {
                    check(
                        p.base_id.replace(candidate.id.clone()).is_none(),
                        Error::Candidate,
                    )?;
                }
                let u = candidate.utility(self.weights)?;
                if u.u.is_some() {
                    f.forecasts.insert(candidate.payload_id.clone());
                }
                p.utilities.push(u);
            }
            if let Some(id) = &a.incumbent {
                check(a.candidates.iter().any(|x| &x.id == id), Error::Candidate)?;
            }
            p.reference_id = a.incumbent.clone().or_else(|| p.base_id.clone());
            if let Some(issue) = &a.issue {
                self.issue(a, issue, issue_weights)?;
            }
        }
        f.evaluate_candidates()?;
        f.evaluate_relevance(c)
    }
}

impl Frame {
    fn evaluate_candidates(&mut self) -> Result {
        let p = &mut self.audit.prospects;
        let lookup = |id: &Option<String>| {
            p.utilities
                .iter()
                .find(|u| Some(&u.id) == id.as_ref() && u.u.is_some())
                .cloned()
        };
        let reference = lookup(&p.reference_id);
        let base = lookup(&p.base_id);
        let coverage = reference.as_ref().map_or(0., Utility::coverage);
        p.sigma = reference.as_ref().and_then(|u| u.sigma);
        let uncertainty = clip(
            p.sigma.map_or(1., |sigma| sigma / 0.25 + (1. - coverage)),
            0.,
        )?;
        let anchor = base.as_ref().or(reference.as_ref());
        let mut count = 0;
        let mut excluded = false;
        let mut skipped_engage = false;
        let mut skipped_avoidance = false;
        for u in &mut p.utilities {
            if !u.admissible {
                continue;
            }
            let engage = u.role == Role::Engage;
            let avoid = matches!(u.role, Role::Defer | Role::Distance);
            let Some(value) =
                u.u.filter(|_| anchor.is_some_and(|a| a.predicted == u.predicted))
            else {
                excluded = true;
                skipped_engage |= engage;
                skipped_avoidance |= avoid;
                continue;
            };
            count += 1;
            u.comparable = true;
            let [lo, hi] = p.extrema.unwrap_or([value; 2]);
            p.extrema = Some([lo.min(value), hi.max(value)]);
            if let Some(b) = base.as_ref().and_then(|b| b.u) {
                if u.role != Role::Base {
                    maximize(&mut p.impact, (value - b).abs() * 0.5);
                }
                if engage {
                    maximize(&mut p.engage_max, value);
                }
                if avoid {
                    maximize(&mut p.avoidance_max, value);
                }
            }
        }
        let q = anchor.map_or(0., Utility::coverage);
        let [lo, hi] = p.extrema.unwrap_or([0.; 2]);
        let control = (hi - lo) * 0.5 * (1. - uncertainty);
        let cq = if count < 2 { 0. } else { q.min(coverage) };
        let pulls = [
            (APPROACH, p.engage_max, skipped_engage),
            (AVOIDANCE, p.avoidance_max, skipped_avoidance),
        ];
        self.steady(UNCERTAINTY, uncertainty, coverage, coverage < 1.)?;
        self.steady(CONTROL, control, cq, cq < 1. || excluded)?;
        if let Some(r) = reference {
            self.steady(GAIN_AXIS, r.gain, coverage, coverage < 1.)?;
            self.steady(LOSS, r.loss, coverage, coverage < 1.)?;
        }
        for (i, best, skipped) in pulls {
            if let Some((value, b)) = best.zip(base.as_ref().and_then(|u| u.u)) {
                let pull = (value - b).max(0.) * 0.5;
                self.steady(i, pull, q, q < 1. || skipped)?;
                if i == APPROACH && !self.current[i].missing {
                    self.audit.next.approach_pull = Some(pull);
                }
            }
        }
        Ok(())
    }

    fn evaluate_relevance(&mut self, c: &Cycle) -> Result {
        let p = &mut self.audit.prospects;
        let mut total = 0.;
        let mut related = 0.;
        let mut known = 0.;
        for goal in &c.goals {
            unit(goal.priority)?;
            total += goal.priority;
            if let Some(target) = &goal.target {
                ids(&[target])?;
                known += goal.priority;
                if target == &c.scope.target_ref {
                    related += goal.priority;
                }
            } else {
                p.unknown_goals += 1;
            }
        }
        let q_goal = if total > 0. {
            p.overlap = Some(related / total);
            known / total
        } else {
            0.
        };
        let q_impact = if p.impact.is_some() {
            p.utilities
                .iter()
                .find(|u| u.comparable)
                .map_or(0., Utility::coverage)
        } else {
            0.
        };
        let missing = q_goal < 1.
            || q_impact < 1.
            || p.unknown_goals > 0
            || p.utilities.iter().any(|u| u.admissible && !u.comparable);
        let b = (p.overlap.unwrap_or(0.) + p.impact.unwrap_or(0.)) * 0.5;
        self.steady(RELEVANCE, b, (q_goal + q_impact) * 0.5, missing)
    }
}
