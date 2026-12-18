use super::{trace::*, *};

impl Belief {
    fn prior(key: ResponseKey) -> Self {
        let prior = body_life::Beta::default();
        Self {
            key,
            a: prior.a,
            b: prior.b,
            effective: 0.,
            count: 0,
            last_event: None,
        }
    }
    fn beta(&self) -> body_life::Beta {
        body_life::Beta {
            a: self.a,
            b: self.b,
        }
    }
    fn apply(&mut self, success: bool, o: &Observation) -> Result {
        let mut beta = self.beta();
        beta.update(success, o.confidence.into())
            .map_err(|_| Error::Range)?;
        self.a = beta.a;
        self.b = beta.b;
        self.effective = (self.a + self.b - 4.).clamp(0., 96.);
        self.count += 1;
        self.last_event = Some(o.event_id.clone());
        positive(self.count)?;
        Ok(())
    }
}

impl State {
    fn response_key(&self, c: &Cycle) -> Result<Option<ResponseKey>> {
        let Some(kind) = &c.response_kind else {
            return Ok(None);
        };
        ids(&[kind])?;
        Ok(
            (self.scope.target_kind == TargetKind::Entity).then(|| ResponseKey {
                person: self.scope.target_ref.clone(),
                context: c.context.clone(),
                kind: kind.clone(),
            }),
        )
    }
    fn belief(&self, k: &ResponseKey) -> Belief {
        self.beliefs
            .iter()
            .find(|b| &b.key == k)
            .cloned()
            .unwrap_or_else(|| Belief::prior(k.clone()))
    }
    fn update_belief(
        &mut self,
        o: &Observation,
        r: &Response,
        key: Option<&ResponseKey>,
        d: &mut Delivery,
    ) -> Result {
        check(
            Some(&r.key) == key && r.evidence_event == o.event_id,
            Error::Evidence,
        )?;
        ids(&[&r.outcome_id])?;
        if matches!(r.answer, Answer::Negative | Answer::Positive) {
            let mut next = self.belief(&r.key);
            next.apply(r.answer == Answer::Positive, o)?;
            d.beta_update = Some(next.clone());
            if let Some(old) = self.beliefs.iter_mut().find(|x| x.key == r.key) {
                *old = next;
            } else {
                self.beliefs.push(next);
            }
        }
        Ok(())
    }
    fn physical(&mut self, o: &Observation) -> Result<(Option<f32>, bool)> {
        let Some(pair) = &o.body else {
            return Ok((None, false));
        };
        let a = &pair.before;
        let b = &pair.after;
        check(a.scope == self.scope && b.scope == self.scope, Error::Scope)?;
        check(b.evidence_ref == o.evidence_ref, Error::Evidence)?;
        check(
            a.measured.by(o.occurred) && a.measured != b.measured && b.measured == o.measured,
            Error::Clock,
        )?;
        check(
            a.evidence_ref != b.evidence_ref && !self.physical.contains_key(&b.evidence_ref),
            Error::Collision,
        )?;
        for sample in [a, b] {
            ids(&[&sample.evidence_ref])?;
            for x in [sample.health_fraction, sample.nutrition_fraction]
                .into_iter()
                .flatten()
            {
                unit(x)?;
            }
            check(
                self.physical
                    .insert(sample.evidence_ref.clone(), sample.clone())
                    .is_none_or(|old| old == *sample),
                Error::Collision,
            )?;
        }
        let mut total = 0.;
        let mut n = 0;
        for (before, after) in [
            a.health_fraction.zip(b.health_fraction),
            a.nutrition_fraction.zip(b.nutrition_fraction),
        ]
        .into_iter()
        .flatten()
        {
            total += (before - after).abs();
            n += 1;
        }
        Ok(((n > 0).then_some(clip(total, 0.)?), n != 2))
    }

    /// One canonical source tuple and one immutable evidence reference per
    /// event. A supplement must be its own observation.
    fn validate_new(&self, o: &Observation, now: Time) -> Result {
        check(o.scope == self.scope, Error::Scope)?;
        check(o.provenance == Provenance::Observed, Error::Provenance)?;
        self.unused_record(&o.event_id)?;
        if let Some(b) = &o.feedback {
            // Neither owner has been registered yet.
            check(b.record_id != o.event_id, Error::Collision)?;
            self.unused_record(&b.record_id)?;
        }
        ids(&[
            &o.episode,
            &o.evidence_ref,
            &o.stream.source_id,
            &o.stream.source_boot_id,
        ])?;
        check(o.stream.source_seq <= MAX_MS, Error::Range)?;
        unit(o.confidence)?;
        unit(o.importance)?;
        check(
            o.occurred.by(o.measured) && o.measured.by(o.received) && o.received.by(now),
            Error::Clock,
        )?;
        check(
            !self.physical.contains_key(&o.evidence_ref),
            Error::Collision,
        )?;
        for a in self.applied.values() {
            let p = &a.observation;
            check(
                o.stream != p.stream && o.evidence_ref != p.evidence_ref,
                Error::Collision,
            )?;
            if let Some(pair) = &o.body
                && pair.before.evidence_ref == p.evidence_ref
            {
                check(
                    p.body.as_ref().is_some_and(|old| old.after == pair.before),
                    Error::Evidence,
                )?;
            }
            if let Some((new, old)) = o.response.as_ref().zip(p.response.as_ref())
                && new.outcome_id == old.outcome_id
            {
                check(
                    old.key == new.key
                        && !matches!(old.answer, Answer::Positive | Answer::Negative),
                    Error::Collision,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn evidence(&mut self, c: &Cycle, f: &mut Frame) -> Result {
        let key = self.response_key(c)?;
        if let Some(k) = &key {
            let b = self.belief(k);
            f.events.extend(b.last_event.iter().cloned());
            f.steady(
                RECIPROCITY,
                b.beta().signed() as f32,
                (b.effective / (4. + b.effective)) as f32,
                false,
            )?;
            f.audit.beta_before = Some(b);
        }

        // Register the fresh causes first. Goal maxima are computed per
        // event before any clip or reduction across the batch.
        let mut batch = Vec::new();
        for o in &c.observations {
            if let Some(old) = self.applied.get(&o.event_id) {
                check(
                    old.observation == *o
                        && serde_json::to_vec(&old.observation).ok() == serde_json::to_vec(o).ok(),
                    Error::Collision,
                )?;
                batch.push((o, Delivery::new(&o.event_id, None, old.at, true), false));
                continue;
            }
            self.validate_new(o, c.at.time)?;
            let (h, partial) = self.physical(o)?;
            self.applied.insert(
                o.event_id.clone(),
                Applied {
                    observation: o.clone(),
                    at: c.at,
                    h,
                },
            );
            let mut d = Delivery::new(&o.event_id, None, c.at, false);
            d.bodily_signal = h;
            f.events.insert(o.event_id.clone());
            batch.push((o, d, partial));
        }
        self.goals(c, f)?;
        for (o, mut d, partial) in batch {
            if !d.duplicate {
                if let Some(feedback) = &o.feedback {
                    self.compare(o, feedback, &mut d, f)?;
                }
                if let Some(r) = &o.response {
                    self.update_belief(o, r, key.as_ref(), &mut d)?;
                }
                f.observe(o, &mut d, partial);
            }
            f.record(d);
        }
        f.current[BLOCK].missing |= f.audit.progress.iter().any(|g| {
            g.status != GoalStatus::Unrelated && g.event_id.is_some() && g.block.is_none()
        });
        f.audit.beta_after = key.as_ref().map(|k| self.belief(k));
        for r in &c.recalls {
            let d = self.recall(r, c.at, f)?;
            f.record(d);
        }
        Ok(())
    }

    fn recall(&mut self, r: &Recall, now: Stamp, f: &mut Frame) -> Result<Delivery> {
        if let Some(old) = self.recalled.get(&r.key) {
            check(old == r, Error::Collision)?;
            return Ok(Delivery::new(
                &r.event_id,
                Some(r.key.clone()),
                old.at,
                true,
            ));
        }
        ids(&[&r.key, &r.event_id, &r.episode])?;
        check(r.scope == self.scope, Error::Scope)?;
        check(r.at == now, Error::Clock)?;
        let a = self.applied.get(&r.event_id).ok_or(Error::Recall)?;
        let o = &a.observation;
        check(
            a.at.revision < now.revision && o.episode == r.episode,
            Error::Recall,
        )?;
        check(
            !self.recalled.values().any(|past| {
                past.episode == r.episode && now.time.ai_ms - past.at.time.ai_ms < 30000
            }),
            Error::Recall,
        )?;
        let mut d = Delivery::new(&r.event_id, Some(r.key.clone()), now, false);
        if let Some(h) = a.h {
            d.bodily_signal = Some(h);
            d.impulse[RELEVANCE] = h * o.importance * o.confidence * RECALL_SCALE as f32;
            let partial = o.body.as_ref().is_some_and(|p| {
                [&p.before, &p.after]
                    .iter()
                    .any(|x| x.health_fraction.is_none() || x.nutrition_fraction.is_none())
            });
            d.confidence_impulse[RELEVANCE] =
                o.importance * o.confidence * RECALL_SCALE as f32 * if partial { 0.5 } else { 1. };
            f.events.insert(r.event_id.clone());
        }
        self.recalled.insert(r.key.clone(), r.clone());
        Ok(d)
    }
}

impl Frame {
    fn observe(&mut self, o: &Observation, d: &mut Delivery, partial: bool) {
        let relevance = &mut self.current[RELEVANCE];
        let h_quality = o.confidence * if partial { 0.5 } else { 1. };
        relevance.missing |= partial;
        if let Some(h) = d.bodily_signal
            && (h > relevance.value || (h == relevance.value && h_quality > relevance.quality))
        {
            relevance.value = h;
            relevance.quality = h_quality;
        }
        for g in &self.audit.progress {
            if g.event_id.as_ref() == Some(&o.event_id)
                && let Some(block) = g.block
            {
                maximize(&mut d.progress_block, block);
            }
        }
        let block = &mut self.current[BLOCK];
        if let Some(value) = d.progress_block
            && (block.quality == 0. && block.missing || value > block.value)
        {
            *block = Point {
                value,
                quality: o.confidence,
                missing: false,
            };
        }

        for (i, value, quality) in [
            (RELEVANCE, d.bodily_signal, h_quality),
            (BLOCK, d.progress_block, o.confidence),
            (
                DISCREPANCY,
                d.self_discrepancy,
                self.current[DISCREPANCY].quality,
            ),
            (
                ERROR,
                d.recent_prediction_error,
                self.current[ERROR].quality,
            ),
        ] {
            if let Some(x) = value {
                d.impulse[i] = x * o.importance * o.confidence;
                d.confidence_impulse[i] = o.importance * quality;
            }
        }
    }
}
