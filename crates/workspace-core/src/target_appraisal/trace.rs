use super::*;

pub(super) const RELEVANCE: usize = 0;
pub(super) const GAIN_AXIS: usize = 1;
pub(super) const LOSS: usize = 2;
pub(super) const CONTROL: usize = 3;
pub(super) const UNCERTAINTY: usize = 4;
pub(super) const BLOCK: usize = 5;
pub(super) const GAP: usize = 6;
pub(super) const DISCREPANCY: usize = 7;
pub(super) const APPROACH: usize = 8;
pub(super) const AVOIDANCE: usize = 9;
pub(super) const RECIPROCITY: usize = 10;
pub(super) const ERROR: usize = 11;
fn lower(i: usize) -> f32 {
    if i >= RECIPROCITY { -1. } else { 0. }
}

#[derive(Clone, Copy)]
pub(super) struct Point {
    pub value: f32,
    pub quality: f32,
    pub missing: bool,
}
impl Default for Point {
    fn default() -> Self {
        Self {
            value: 0.,
            quality: 0.,
            missing: true,
        }
    }
}

#[derive(Default)]
pub(super) struct Frame {
    pub audit: Audit,
    pub current: [Point; 12],
    pub forecasts: BTreeSet<String>,
    pub events: BTreeSet<String>,
    pub last_impulse: Option<String>,
}
impl Frame {
    pub fn steady(&mut self, i: usize, value: f32, quality: f32, missing: bool) -> Result {
        let value = clip(value, lower(i))?;
        unit(quality)?;
        self.current[i] = Point {
            value,
            quality,
            missing,
        };
        self.audit.continuous[i] = value;
        self.audit.continuous_confidence[i] = quality;
        Ok(())
    }
    pub fn record(&mut self, d: Delivery) {
        if d.impulse.iter().any(|x| *x != 0.) {
            self.last_impulse = Some(d.event_id.clone());
        }
        for i in 0..12 {
            self.audit.impulse[i] += d.impulse[i];
            self.audit.confidence_impulse[i] += d.confidence_impulse[i];
        }
        self.audit.deliveries.push(d);
    }
    pub fn integrate(&self, old: &TargetAppraisalState, ms: u64) -> Result<TargetAppraisalState> {
        check(
            self.events.len() <= 256 && self.forecasts.len() <= 64,
            Error::Capacity,
        )?;
        let missing = self.current.map(|x| x.missing).into();
        let current = AppraisalEstimate {
            values: self.current.map(|x| x.value).into(),
            confidence: self.current.map(|x| x.quality).into(),
            input_missing_mask: missing,
            stale_mask: [false; 12].into(),
            calculated_sim_time_ms: ms,
            source_forecast_payload_ids: self.forecasts.iter().cloned().collect(),
            source_event_ids: self.events.iter().cloned().collect(),
        };
        let advance = |trace: &AppraisalTrace, g: usize| -> Result<AppraisalTrace> {
            let alpha = -(-(STEP_MS as f32 / 1000.) / TAU_SECONDS[g] as f32).exp_m1();
            let mut v = trace.values.array();
            let mut q = trace.confidence.array();
            let a = &self.audit;
            for i in 0..12 {
                v[i] = clip(
                    v[i] + alpha * (a.continuous[i] - v[i]) + GAIN[g] as f32 * a.impulse[i],
                    lower(i),
                )?;
                q[i] = clip(
                    q[i] + alpha * (a.continuous_confidence[i] - q[i])
                        + GAIN[g] as f32 * a.confidence_impulse[i],
                    0.,
                )?;
            }
            Ok(AppraisalTrace {
                values: v.into(),
                confidence: q.into(),
                input_missing_mask: missing,
                last_update_sim_time_ms: ms,
                tau_ms: trace.tau_ms,
                last_impulse_event_id: self
                    .last_impulse
                    .clone()
                    .or_else(|| trace.last_impulse_event_id.clone()),
            })
        };
        Ok(TargetAppraisalState {
            target_ref: old.target_ref.clone(),
            target_kind: old.target_kind,
            last_accessed_sim_time_ms: ms,
            last_evidence_event_ids: current.source_event_ids.clone(),
            current,
            fast: advance(&old.fast, 0)?,
            mid: advance(&old.mid, 1)?,
            slow: advance(&old.slow, 2)?,
        })
    }
}
impl TargetAppraisalState {
    pub(super) fn initial(scope: &Scope) -> Self {
        let values = [0.; 12].into();
        let missing = [true; 12].into();
        let empty = |g: usize| AppraisalTrace {
            values,
            confidence: values,
            input_missing_mask: missing,
            last_update_sim_time_ms: 0,
            tau_ms: (TAU_SECONDS[g] * 1000.) as u64,
            last_impulse_event_id: None,
        };
        Self {
            target_ref: scope.target_ref.clone(),
            target_kind: scope.target_kind,
            current: AppraisalEstimate {
                values,
                confidence: values,
                input_missing_mask: missing,
                stale_mask: [false; 12].into(),
                calculated_sim_time_ms: 0,
                source_forecast_payload_ids: vec![],
                source_event_ids: vec![],
            },
            last_accessed_sim_time_ms: 0,
            last_evidence_event_ids: vec![],
            fast: empty(0),
            mid: empty(1),
            slow: empty(2),
        }
    }
}
