use super::*;

impl State {
    pub(super) fn issue(&mut self, a: &Alternatives, issue: &Issue, weights: Axes<f64>) -> Result {
        ids(&[&issue.action_id, &issue.prediction_id, &issue.milestone])?;
        let candidate = a
            .candidates
            .iter()
            .find(|x| {
                x.id == issue.candidate_id && x.feasible && x.permitted && x.emergency_allowed
            })
            .ok_or(Error::Candidate)?;
        if let Some(d) = &issue.distribution {
            let spec = &self.profile.features;
            check(
                (spec.min..=spec.max).contains(&d.continuous_mean),
                Error::Range,
            )?;
            check(
                spec.categories.len() == d.probabilities.len(),
                Error::Contract,
            )?;
            for p in &d.probabilities {
                unit(*p)?;
            }
            let total: f64 = d.probabilities.iter().copied().map(f64::from).sum();
            check((total - 1.).abs() <= f32::EPSILON as f64, Error::Range)?;
        }
        let prediction = PredictionRef {
            origin: a.origin.clone(),
            payload_id: candidate.payload_id.clone(),
            candidate_id: candidate.id.clone(),
            prediction_id: issue.prediction_id.clone(),
            action_id: issue.action_id.clone(),
            milestone: issue.milestone.clone(),
        };
        let due_ai_ms = a.origin.at.time.ai_ms + a.origin.horizon.milliseconds();
        check(due_ai_ms <= MAX_MS, Error::Clock)?;
        let issued = Issued {
            prediction,
            provenance: Provenance::Simulated,
            direct_external_evidence_credit: false,
            axes: candidate.axes.clone(),
            distribution: issue.distribution.clone(),
            evaluation_weights: self.weights,
            weights,
            due_ai_ms,
            outcome_id: None,
            acceptance: None,
            execution: None,
            comparison_time: None,
            value_event: None,
            self_event: None,
        };
        check(
            !self
                .issued
                .values()
                .any(|x| x.prediction.prediction_id == issue.prediction_id)
                && self
                    .issued
                    .insert(issue.action_id.clone(), issued)
                    .is_none(),
            Error::Collision,
        )
    }

    pub(super) fn compare(
        &mut self,
        o: &Observation,
        b: &Feedback,
        d: &mut Delivery,
        f: &mut Frame,
    ) -> Result {
        ids(&[&b.outcome_id])?;
        check(b.evidence_event == o.event_id, Error::Evidence)?;
        let id = &b.prediction.action_id;
        check(
            !self
                .issued
                .iter()
                .any(|(k, x)| k != id && x.outcome_id.as_ref() == Some(&b.outcome_id)),
            Error::Collision,
        )?;
        let issued = self.issued.get_mut(id).ok_or(Error::Forecast)?;
        check(issued.prediction == b.prediction, Error::Forecast)?;
        check(
            issued
                .outcome_id
                .get_or_insert_with(|| b.outcome_id.clone())
                == &b.outcome_id,
            Error::Collision,
        )?;
        let when = issued.prediction.origin.at;
        check(
            when.time.by(o.occurred) && when.revision <= self.at.revision,
            Error::Clock,
        )?;
        if let Some(a) = b.accepted {
            check(when.time.by(a) && a.by(o.measured), Error::Clock)?;
            check(issued.acceptance.is_none_or(|t| t == a), Error::Collision)?;
        }
        if let Some(e) = b.executed {
            check(
                b.accepted.is_some_and(|a| a.by(e)) && e.by(o.measured),
                Error::Clock,
            )?;
            check(issued.execution.is_none_or(|t| t == e), Error::Collision)?;
        }
        let confirmed = b.attribution == Attribution::OwnConfirmed;
        if confirmed {
            let (a, e) = b.accepted.zip(b.executed).ok_or(Error::Evidence)?;
            // A later measurement cannot make a pre-execution event a
            // consequence of this action. Both clocks must agree.
            check(e.by(o.occurred), Error::Clock)?;
            issued.acceptance = Some(a);
            issued.execution = Some(e);
        }

        let status = if !confirmed {
            Comparison::Unconfirmed
        } else if o.measured.ai_ms != issued.due_ai_ms {
            Comparison::WrongInstant
        } else {
            check(
                issued.comparison_time.is_none_or(|t| t == o.measured),
                Error::Clock,
            )?;
            Comparison::Applied
        };
        let mut detail = Match {
            prediction: b.prediction.clone(),
            outcome_id: b.outcome_id.clone(),
            issued_weights: issued.weights,
            predicted: [false; 8],
            observed: [false; 8],
            comparable: [false; 8],
            terms: [None; 8],
            feature_errors: [None; 2],
            value_status: status,
            self_status: status,
        };
        for (j, axis) in issued.axes.iter().enumerate() {
            detail.predicted[j] = matches!(axis, Axis::SyntheticControl { .. });
            if let Some(x) = &b.axes[j] {
                signed(x.value)?;
                x.measure.validate()?;
                let expected = &self.profile.axes[j];
                check(
                    x.measure.method == expected.method
                        && x.measure.normalization == expected.normalization,
                    Error::Contract,
                )?;
                detail.observed[j] = true;
                if let Axis::SyntheticControl { mean, .. } = axis
                    && expected == &x.measure
                    && status == Comparison::Applied
                {
                    detail.comparable[j] = true;
                    detail.terms[j] = Some(self.weights[j] as f32 * (x.value - mean) * 0.5);
                }
            }
        }
        let feature = feature_error(b, issued, &self.profile, &mut detail)?;
        if status == Comparison::Applied {
            let n = detail.comparable.iter().filter(|x| **x).count();
            if issued.value_event.is_some() {
                detail.value_status = Comparison::AlreadyCompared;
            } else if n == 0 {
                detail.value_status = Comparison::NoCommonAxes;
            } else {
                let error = clip(detail.terms.iter().flatten().sum(), -1.)?;
                d.recent_prediction_error = Some(error);
                issued.value_event = Some(o.event_id.clone());
                f.current[trace::ERROR] = trace::Point {
                    value: error,
                    quality: o.confidence * (n as f32 / 8.),
                    missing: n < 8,
                };
            }
            if issued.self_event.is_some() {
                detail.self_status = Comparison::AlreadyCompared;
            } else if issued.distribution.is_none() {
                detail.self_status = Comparison::NoDistribution;
            } else if !matches!(
                self.profile.calibration,
                Calibration::SyntheticControl { .. }
            ) {
                detail.self_status = Comparison::Uncalibrated;
            } else if let Some((error, quality, partial)) = feature {
                d.self_discrepancy = Some(error);
                issued.self_event = Some(o.event_id.clone());
                f.current[trace::DISCREPANCY] = trace::Point {
                    value: error,
                    quality: o.confidence * quality,
                    missing: partial,
                };
            } else {
                detail.self_status = Comparison::NoPositiveWeight;
            }
            if d.self_discrepancy.is_some() || d.recent_prediction_error.is_some() {
                issued.comparison_time = Some(o.measured);
                f.forecasts.insert(issued.prediction.payload_id.clone());
            }
        }
        d.feedback = Some(detail);
        Ok(())
    }
}

fn feature_error(
    b: &Feedback,
    issued: &Issued,
    profile: &SyntheticProfile,
    detail: &mut Match,
) -> Result<Option<(f32, f32, bool)>> {
    let spec = &profile.features;
    let mut weights = [0.; 2];
    let calibrated = matches!(profile.calibration, Calibration::SyntheticControl { .. });
    let prediction = issued
        .distribution
        .as_ref()
        .filter(|_| calibrated && detail.self_status == Comparison::Applied);
    if let Some(x) = &b.continuous {
        check(x.id == spec.continuous_id, Error::Contract)?;
        check((spec.min..=spec.max).contains(&x.value), Error::Range)?;
        unit(x.confidence)?;
        if let Some(p) = prediction {
            weights[0] = x.confidence;
            detail.feature_errors[0] = Some(clip(
                (x.value - p.continuous_mean).abs() / (spec.max - spec.min),
                0.,
            )?);
        }
    }
    if let Some(x) = &b.category {
        check(x.id == spec.category_id, Error::Contract)?;
        let i = spec
            .categories
            .iter()
            .position(|s| s == &x.value)
            .ok_or(Error::Contract)?;
        unit(x.confidence)?;
        if let Some(p) = prediction {
            weights[1] = x.confidence;
            detail.feature_errors[1] = Some(1. - p.probabilities[i]);
        }
    }
    let max = weights[0].max(weights[1]);
    if max == 0. {
        return Ok(None);
    }
    // Normalize by the largest coefficient first, even for subnormal c.
    let relative = weights.map(|x| x / max);
    let total = relative.iter().sum::<f32>();
    let error = relative
        .iter()
        .zip(detail.feature_errors)
        .map(|(c, e)| c * e.unwrap_or(0.))
        .sum::<f32>()
        / total;
    let quality = (weights[0] + weights[1]) * 0.5;
    Ok(Some((clip(error, 0.)?, quality, weights.contains(&0.))))
}
