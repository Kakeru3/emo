//! Only active transitions advance experience time. Never integrate wall or game time.
use super::*;
use value_formation::ledger::*;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Life {
    pub core_step: u64,
    pub sim_time_ms: u64,
    pub active_life_ms: u64,
    pub lifecycle: String,
    pub ledger: CreditLedger,
}
#[derive(Clone, Copy)]
pub(super) enum Transition {
    Cycle,
    Pause,
    Resume,
}
impl Life {
    pub fn new(scope: Scope, methods: MethodRegistry) -> Result<Self> {
        Ok(Self {
            core_step: 0,
            sim_time_ms: 0,
            active_life_ms: 0,
            lifecycle: "running".into(),
            ledger: CreditLedger::new(scope, 0, methods)?,
        })
    }
    pub fn apply(&mut self, t: Transition) -> Result<()> {
        ensure!(
            self.core_step.checked_mul(100) == Some(self.sim_time_ms)
                && self.active_life_ms == self.sim_time_ms
                && self.ledger.state().last_commit_sim_ms == self.sim_time_ms,
            "clock and ledger diverged"
        );
        match (self.lifecycle.as_str(), t) {
            ("running", Transition::Cycle) => {
                self.core_step += 1;
                self.sim_time_ms += 100;
                self.active_life_ms += 100;
            }
            ("running", Transition::Pause) => self.lifecycle = "paused".into(),
            ("paused", Transition::Resume) => self.lifecycle = "running".into(),
            _ => bail!("invalid lifecycle transition"),
        }
        self.ledger.commit(self.sim_time_ms, &[])?;
        Ok(())
    }
}
fn synthetic(n: u64) -> Result<Life> {
    let scope = Scope {
        instance: "synthetic".into(),
        branch: format!("control.{n}"),
    };
    let method = Method {
        id: "measured".into(),
        version: "1".into(),
        normalization_version: "unit".into(),
    };
    let mut life = Life::new(
        scope.clone(),
        std::array::from_fn(|_| BTreeSet::from([method.clone()])),
    )?;
    let history: Vec<_> = (1..=n)
        .map(|i| {
            let events = BTreeSet::from([format!("observed.{i}")]);
            Outcome {
                scope: scope.clone(),
                record_id: format!("record.{i}"),
                outcome_id: format!("outcome.{i}"),
                milestone_id: None,
                measured_at_sim_ms: i * 100,
                status: Status::Confirmed,
                provenance: Provenance::Observed,
                evidence_provenance: Some(Provenance::Observed),
                event_ids: events.clone(),
                attribution: Attribution::Grounded {
                    basis: AttributionBasis::BodyChange,
                    target_ref: "control.body".into(),
                    contract_ref: "control.measure".into(),
                    causal_events: events.clone(),
                },
                new_evidence_credit: true,
                measurements: std::array::from_fn(|axis| {
                    (axis == 0).then(|| AxisMeasurement {
                        method: method.clone(),
                        source_events: events.clone(),
                        evidence_ref: format!("fixture.{i}"),
                        value: 1.,
                        confidence: 1.,
                    })
                }),
                eligible: std::array::from_fn(|axis| axis == 0),
                revision: Revision::Original,
            }
        })
        .collect();
    life.core_step = 5990;
    life.sim_time_ms = 599_000;
    life.active_life_ms = 599_000;
    life.ledger.commit(life.sim_time_ms, &history)?;
    ensure!(
        life.ledger.state().confirmed_outcome_count_since_update == n
            && life.ledger.state().history_salience[0] > 0.5
            && life.ledger.state().history_salience[1] == 0.,
        "missing synthetic history"
    );
    life.apply(Transition::Pause)?;
    Ok(life)
}
pub(super) struct Control([Life; 2]);
impl Control {
    pub fn pause() -> Result<Self> {
        Ok(Self([synthetic(19)?, synthetic(20)?]))
    }
    pub fn resume(mut self, live: bool) -> Result<Value> {
        let mut result = vec![];
        for life in &mut self.0 {
            let paused = life.ledger.clone();
            life.apply(Transition::Resume)?;
            ensure!(
                life.ledger == paused && life.sim_time_ms == 599_000,
                "pause altered credit"
            );
            result.push(json!({"at_resume":life.ledger.state(),"journal":life.ledger.record_journal(),"steps":[]}));
        }
        for step in 1..=10 {
            if live {
                sleep(Duration::from_millis(100));
            }
            for (i, life) in self.0.iter_mut().enumerate() {
                life.apply(Transition::Cycle)?;
                let v = life.ledger.state();
                let updated = i == 1 && step == 10;
                ensure!(
                    life.sim_time_ms == 599_000 + step * 100
                        && v.weight_update_count == u64::from(updated)
                        && v.last_update_sim_ms == if updated { 600_000 } else { 0 }
                        && (v.learned_weights != [0.125; 8]) == updated
                        && life.ledger.weight_journal().len() == usize::from(updated),
                    "premature or missing weight update"
                );
                result[i]["steps"].as_array_mut().unwrap().push(json!(v));
                result[i]["weights"] = json!(life.ledger.weight_journal());
            }
        }
        Ok(json!(result))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wall_never_steps_a_paused_ledger() {
        let mut l = synthetic(20).unwrap();
        assert!(l.apply(Transition::Cycle).is_err());
        assert!(l.apply(Transition::Pause).is_err());
        l.apply(Transition::Resume).unwrap();
        assert_eq!(l.sim_time_ms, 599_000);
        assert!(l.apply(Transition::Resume).is_err());
    }
    #[test]
    fn both_gate_boundaries() {
        let v = Control::pause().unwrap().resume(false).unwrap();
        assert_eq!(v[0]["steps"][9]["weight_update_count"], 0);
        assert_eq!(v[1]["steps"][8]["weight_update_count"], 0);
        assert_eq!(v[1]["steps"][9]["weight_update_count"], 1);
    }
}
