//! Independent oracles. Operands come from world registers, the frozen
//! observation schedule and archive documents, never transition helpers.
use super::*;
use emo_online_head::{self as head, Event, Role, TrainingBlocker};
use std::collections::BTreeMap;
use value_formation::{
    ledger::{CreditLedger, EmpiricalStatus},
    meaning::ReferenceCore,
};

pub fn close(x: f64, y: f64) {
    assert!((x - y).abs() < 1e-13, "{x} vs {y}");
}
pub fn deficit(e: i32) -> f64 {
    0.6 * (f64::from((800 - e).max(0)) / 800.).powi(2)
}

#[derive(Default)]
struct Meaning {
    signed: [f64; 8],
    quality: [f64; 8],
    count: [u64; 8],
    ids: Vec<(String, usize, u64)>,
}
#[derive(Default)]
pub struct ValueCheck {
    pub cursor: usize,
    pub n: u64,
    pub last: u64,
    pub waiting: u64,
    pub updates: usize,
    salience: [f64; 8],
    contexts: [Meaning; 2],
}
impl ValueCheck {
    pub fn credit(
        &mut self,
        issue: &Issue,
        t: u64,
        axis: usize,
        value: f64,
        c: f64,
        exposed: bool,
    ) {
        let m = &mut self.contexts[exposed as usize];
        if axis == 0 {
            self.n += 1;
            self.waiting += 1;
        }
        m.ids
            .push((format!("outcome.{}", issue.intent.request), axis, t));
        m.signed[axis] += 0.05 * c * (value - m.signed[axis]);
        m.quality[axis] += 0.05 * (c - m.quality[axis]);
        m.count[axis] += 1;
        self.salience[axis] += 0.05 * (value.abs() * c - self.salience[axis]);
    }
    pub fn check(
        &mut self,
        profile: &Profile,
        t: u64,
        core: &ReferenceCore,
        before: [f32; 8],
    ) -> bool {
        let ledger = core.ledger();
        let value = ledger.state();
        let updated = self.waiting >= 20 && t - self.last >= 600_000;
        if updated {
            self.projection(ledger, before, t);
            self.updates += 1;
            self.waiting = 0;
            self.last = t;
        } else {
            assert_eq!(value.learned_weights, before);
        }
        assert_eq!(ledger.weight_journal().len(), self.updates);
        assert_eq!(self.updates as u64, value.weight_update_count);
        assert_eq!(self.n, value.total_unique_credited_outcomes);
        assert_eq!(self.waiting, value.confirmed_outcome_count_since_update);
        assert_eq!(
            (t, self.last),
            (value.last_commit_sim_ms, value.last_update_sim_ms)
        );
        assert_eq!(
            value.empirical_status(),
            if self.n == 0 {
                EmpiricalStatus::Uncalibrated
            } else {
                EmpiricalStatus::GroundedHistory
            }
        );
        assert_eq!(self.cursor, ledger.record_journal().len());
        let counts: [u64; 8] =
            std::array::from_fn(|i| self.contexts.iter().map(|c| c.count[i]).sum());
        assert_eq!(value.axis_evidence_counts, counts);
        assert_eq!(value.observed_axis_mask(), counts.map(|n| n > 0));
        for (a, b) in self.salience.iter().zip(value.history_salience) {
            close(*a, b);
        }
        for (j, m) in self.contexts.iter().enumerate() {
            for name in &profile.places {
                let key = value_formation::meaning::TargetContext {
                    target: name.clone(),
                    context: value_formation::meaning::Context {
                        id: profile.contexts[j].clone(),
                        version: "1".into(),
                    },
                };
                let record = core.significance(&key);
                if m.ids.is_empty() {
                    assert!(record.is_none());
                    continue;
                }
                let actual = record.unwrap();
                assert_eq!(actual.evidence_count_by_axis, m.count);
                assert_eq!(actual.observed_axis_mask, m.count.map(|n| n > 0));
                assert_eq!(actual.last_update_sim_ms, m.ids.last().map(|x| x.2));
                for i in 0..8 {
                    close(actual.predicted_outcome[i], m.signed[i]);
                    close(actual.confidence_by_axis[i], m.quality[i]);
                }
                assert_eq!(actual.grounding.len(), m.ids.len());
                for (g, (id, axis, at)) in actual.grounding.iter().zip(&m.ids) {
                    assert_eq!((&g.canonical, g.axis, g.received_sim_ms), (id, *axis, *at));
                    assert_eq!(g.episode_refs.len(), 1);
                    assert_eq!(g.source_events.len(), if *axis == 6 { 2 } else { 1 });
                }
            }
        }
        updated
    }
    fn projection(&self, ledger: &CreditLedger, before: [f32; 8], t: u64) {
        let journal = ledger.weight_journal().last().unwrap();
        assert_eq!(
            (
                journal.credit_cursor,
                journal.consumed_outcomes,
                journal.sim_ms
            ),
            (self.cursor, self.waiting, t)
        );
        let u = &journal.update;
        assert_eq!(u.before, before);
        assert_eq!(u.after, ledger.state().learned_weights);
        // This experiment stays strictly inside both bounds. The projection
        // then has an analytical solution with one common shift.
        let raw = self.salience.map(|x| (2. * x).exp());
        let normalized = raw.map(|x| x / raw.iter().sum::<f64>());
        let shift = (normalized.iter().sum::<f64>() - 1.) / 8.;
        close(shift, u.lambda);
        let target = normalized.map(|x| x - shift);
        assert!(target.iter().all(|x| (0.02..0.35).contains(x)));
        let distance: f64 = before
            .iter()
            .zip(target)
            .map(|(&a, b)| (f64::from(a) - b).abs())
            .sum();
        let step = if distance == 0. {
            0.
        } else {
            (0.02 / distance).min(1.)
        };
        close(step, u.step_fraction);
        for (i, to) in target.into_iter().enumerate() {
            close(u.target[i], to);
            let ideal = (1. - step) * f64::from(before[i]) + step * to;
            let actual = u.after[i];
            assert!((0.02..=0.35).contains(&f64::from(actual)));
            assert!(f64::from(actual.next_down()) < ideal && ideal < f64::from(actual.next_up()));
        }
        let stored = u.after.map(f64::from);
        assert!((stored.iter().sum::<f64>() - 1.).abs() <= 2. * f64::from(f32::EPSILON));
        assert!(
            stored
                .iter()
                .zip(before)
                .map(|(x, y)| (x - f64::from(y)).abs())
                .sum::<f64>()
                <= 0.02
        );
    }
}
#[derive(Default)]
pub struct HeadCheck {
    pub fresh: Vec<String>,
    pub replay: Vec<String>,
    pub heldout: Vec<String>,
    pub labels: BTreeMap<String, i32>,
    pub trains: usize,
    pub issued: usize,
    pub last: u64,
    pub prior: String,
    pending: Option<String>,
}
impl HeadCheck {
    pub fn archive(&mut self, url: &str, p: &Profile, h: &head::State) -> Result<()> {
        let mut store = Store::connect(url)?;
        let mut db = postgres::Client::connect(url, postgres::NoTls)?;
        self.prior = h.active.clone();
        for role in [Role::Replay, Role::Heldout] {
            let source = if role == Role::Replay {
                &p.setup.replay
            } else {
                &p.setup.heldout
            };
            let scope = Scope {
                agent_id: &source.agent,
                branch_id: &source.branch,
            };
            for rev in [2, 42] {
                let select = store.frame(scope, Some(rev))?.unwrap();
                let settle = store.frame(scope, Some(rev + 1))?.unwrap();
                let id = hex::encode(select.digest);
                let pending = &h.forecasts[&id];
                let observed = pending.result.as_ref().unwrap();
                assert_eq!(pending.role, role);
                assert_eq!(&pending.selection.scope, source);
                assert_eq!(observed.frame, hex::encode(settle.digest));
                let row = db.query_one(
                    "SELECT evidence FROM emo_reference_world.receipts
                    WHERE agent=$1 AND branch=$2 AND action_id=$3",
                    &[&scope.agent_id, &scope.branch_id, &select.message_ids[0]],
                )?;
                let physical: &[u8] = row.get(0);
                assert_eq!(store.input(scope, &settle.inputs[0])?.unwrap(), physical);
                let r: Receipt = serde_json::from_slice(physical)?;
                assert_eq!(pending.selection.before, r.intent.observation.energy);
                assert_eq!(observed.after, r.after.energy);
                self.labels
                    .insert(id.clone(), r.after.energy - r.intent.observation.energy);
                if role == Role::Replay {
                    self.replay.push(id);
                } else {
                    self.heldout.push(id);
                }
            }
        }
        assert_eq!(self.labels.len(), 4);
        Ok(())
    }
    pub fn check(&mut self, s: &Snapshot, t: u64) -> Result<bool> {
        let h = &s.head;
        assert_eq!(h.now_ms, t);
        assert_eq!(h.active, self.prior);
        assert_eq!(head::hash(&h.versions[&h.active])?, h.active);
        assert_eq!(h.versions[&h.active].weights, [0.; 2]);
        assert_eq!(h.versions[&h.active].optimizer.step, 0);
        assert_eq!(h.forecasts.len(), self.issued + 4);
        for (key, f) in &h.forecasts {
            assert_eq!(
                f.result.as_ref().map(|r| r.after - f.selection.before),
                self.labels.get(key).copied()
            );
        }
        let mut trained = false;
        if let Some(pending) = self.pending.take() {
            let d = h.decisions.last().unwrap();
            assert_eq!(d.candidate, pending);
            assert!(d.commit > h.candidates[&pending].created);
            assert_eq!((d.commit, d.sim_ms), (h.revision, t));
            assert!(!d.research_application_requested && !d.applied_in_research);
            assert_eq!(d.prior, d.after);
            assert_eq!(d.prior, h.active);
            assert!(matches!(
                s.events.last(),
                Some(Event::Decide {
                    allow_research: false,
                    ..
                })
            ));
        } else if !self.fresh.is_empty() && (self.fresh.len() >= 32 || t - self.last >= 60_000) {
            trained = true;
            assert!(matches!(s.events.last(), Some(Event::Train)));
            let id = h.candidate.as_ref().unwrap();
            let c = &h.candidates[id];
            assert_eq!(head::hash(c)?, *id);
            assert_eq!(c.created, h.revision);
            assert_eq!(c.base, h.active);
            assert_eq!(
                c.fresh,
                self.fresh
                    .iter()
                    .cycle()
                    .take(32)
                    .cloned()
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                c.replay,
                self.replay
                    .iter()
                    .cycle()
                    .skip(32 * self.trains)
                    .take(32)
                    .cloned()
                    .collect::<Vec<_>>()
            );
            assert_eq!(c.heldout, self.heldout);
            assert_eq!(c.evaluation.per_action_count, [1, 1]);
            let model = &h.versions[&c.artifact];
            assert_eq!(head::hash(model)?, c.artifact);
            assert_eq!(model.optimizer.step, 1);
            for (i, sign) in [1, -1].into_iter().enumerate() {
                let count = c
                    .fresh
                    .iter()
                    .chain(&c.replay)
                    .filter(|id| self.labels[*id] == sign)
                    .count();
                let g = -(count as f64) * f64::from(sign) / 64.;
                close(model.optimizer.first[i], 0.1 * g);
                close(model.optimizer.second[i], 0.001 * g * g);
                close(model.weights[i], -1e-4 * g / (g.abs() + 1e-8));
            }
            self.replay.append(&mut self.fresh);
            self.pending = Some(id.clone());
            self.trains += 1;
            self.last = t;
        }
        assert_eq!(self.trains, h.candidates.len());
        assert_eq!(
            self.trains,
            h.decisions.len() + usize::from(self.pending.is_some())
        );
        assert_eq!(self.pending, h.candidate);
        assert_eq!(self.last, h.last_training_ms);
        assert_eq!(self.fresh, h.fresh);
        assert_eq!(self.replay, h.replay);
        assert_eq!(self.heldout, h.heldout);
        assert_eq!(self.trains as u64 * 32, h.replay_cursor);
        let blocker = if self.pending.is_some() {
            TrainingBlocker::PendingCandidate
        } else if self.fresh.is_empty() {
            TrainingBlocker::NoFreshResults
        } else {
            TrainingBlocker::CountOrTimeGate
        };
        assert_eq!(h.training_blocker(), Some(blocker));
        Ok(trained)
    }
}
