//! Family-macro contrast error with separate observed masks for each body and request.
use super::*;

#[derive(Default, Copy, Clone)]
struct Mean {
    sum: f64,
    n: u32,
}
impl Mean {
    fn add(&mut self, v: f64) {
        self.n += 1;
        self.sum += v;
    }
    fn value(self) -> Option<f64> {
        (self.n > 0).then(|| self.sum / f64::from(self.n))
    }
    fn json(self) -> Value {
        json!({"n":self.n,"sum":self.sum,"mean":self.value()})
    }
}
fn sign(v: f64) -> usize {
    if v < 0. {
        0
    } else if v > 0. {
        2
    } else {
        1
    }
}

#[derive(Default, Copy, Clone)]
struct ErrorSet {
    contrast: Mean,
    predicted_zero: Mean,
    same_sign: Mean,
    equal_outcome_error: Mean,
    observed_sign: [u32; 3],
    predicted_sign: [u32; 3],
    absolute: [Mean; 2],
}
impl ErrorSet {
    fn add(&mut self, y: [Option<f64>; 2], p: [Option<f64>; 2]) {
        for k in 0..2 {
            if let Some((a, b)) = y[k].zip(p[k]) {
                self.absolute[k].add((b - a).abs());
            }
        }
        if let ([Some(e), Some(r)], [Some(eat), Some(rest)]) = (y, p) {
            let target = e - r;
            let prediction = eat - rest;
            let loss = (target - prediction).abs();
            self.contrast.add(loss);
            self.predicted_zero.add(f64::from(prediction == 0.));
            self.same_sign
                .add(f64::from(sign(target) == sign(prediction)));
            self.observed_sign[sign(target)] += 1;
            self.predicted_sign[sign(prediction)] += 1;
            if target == 0. {
                self.equal_outcome_error.add(loss);
            }
        }
    }
    fn json(self) -> Value {
        json!({"contrast_mae":self.contrast.json(),"observed_sign_counts_neg_zero_pos":self.observed_sign,
            "observed_zero_fraction":(self.contrast.n>0).then(||f64::from(self.observed_sign[1])/f64::from(self.contrast.n)),
            "predicted_sign_counts_neg_zero_pos":self.predicted_sign,"predicted_zero_fraction":self.predicted_zero.json(),
            "sign_agreement":self.same_sign.json(),"equal_observed_endpoints_contrast_mae":self.equal_outcome_error.json(),
            "absolute_mae_eat_rest":self.absolute.map(Mean::json)})
    }
}
#[derive(Default, Copy, Clone)]
struct Bound {
    error: Mean,
    outside: u32,
    largest: f64,
}
impl Bound {
    fn add(&mut self, x: f64, y: f64) {
        let gain = 1. - (-1_f64 / 60.).exp();
        let lower = (1. - gain) * x;
        let error = (lower - y).max(y - lower - gain).max(0.);
        self.error.add(error);
        self.outside += u32::from(error > 0.);
        self.largest = self.largest.max(error);
    }
    fn json(self) -> Value {
        json!({"absolute_mae_lower_bound":self.error.json(),"outside":self.outside,"max_excess":self.largest})
    }
}
#[derive(Default, Copy, Clone)]
struct Cell {
    total: u32,
    common_n: u32,
    missing_x: u32,
    missing_y: [u32; 2],
    at_bound: [u32; 2],
    neither_delta: u32,
    common: [ErrorSet; 5],
    available: [ErrorSet; 5],
    bounds: [Bound; 2],
}
impl Cell {
    fn add(&mut self, x: Option<f64>, y: [Option<f64>; 2], p: [[Option<f64>; 2]; 5]) {
        self.total += 1;
        self.missing_x += u32::from(x.is_none());
        let common =
            x.is_some() && y.iter().all(Option::is_some) && p.iter().flatten().all(Option::is_some);
        self.common_n += u32::from(common);
        self.neither_delta += u32::from(y[0].zip(y[1]).is_some_and(|(e, r)| e == r));
        for (i, end) in y.into_iter().enumerate() {
            self.missing_y[i] += u32::from(end.is_none());
            self.at_bound[i] += u32::from(end.is_some_and(|v| v == 0. || v == 1.));
            if let Some((x, y)) = x.zip(end) {
                self.bounds[i].add(x, y);
            }
        }
        for (i, request_predictions) in p.into_iter().enumerate() {
            self.available[i].add(y, request_predictions);
            if common {
                self.common[i].add(y, request_predictions);
            }
        }
    }
    fn json(self) -> Value {
        json!({"origins":self.total,"common_n":self.common_n,"missing_origin":self.missing_x,
        "missing_endpoint_eat_rest":self.missing_y,"normalized_endpoint_at_0_or_1_eat_rest":self.at_bound,
        "equal_observed_endpoints":self.neither_delta,"model_order":METHODS,"each_available":self.available.map(ErrorSet::json),
        "same_pairs":self.common.map(ErrorSet::json),"bounded_readout_by_request":self.bounds.map(Bound::json)})
    }
}

pub(super) fn report(forecasts: &Issued, observed: &Observed) -> Result<Value> {
    if forecasts.origins.len() != 64 || observed.origins.len() != 64 {
        return Err("expected four families with sixteen origins each".into());
    }
    let mut cells = [[[Cell::default(); 2]; 2]; 4]; // family, phase, channel
    let mut family_cells = [[Cell::default(); 2]; 4];
    let mut receipts = [[[[0_u32; 3]; 2]; 2]; 4]; // family, phase, action, result
    let mut divergence = [[0_u32; 2]; 4];
    let mut policy_switch = [[0_u32; 2]; 4];
    for (index, (f, out)) in forecasts.origins.iter().zip(&observed.origins).enumerate() {
        let group = index / 16;
        let phase = index % 2;
        let tick = 98 + ((index % 16) / 2) as u64 * 100 + phase as u64;
        if f.key.family != FAMILIES[group]
            || f.key.tick != tick
            || f.key != out.key
            || out.origin_snapshot_sha256 != f.snapshot_sha256
        {
            return Err("wrong origin or prefix in score".into());
        }
        let mut ends = [[None; 2]; 2];
        for (a, steps) in out.branches.iter().enumerate() {
            if steps.len() != 10
                || steps[0].input.action != ACTIONS[a]
                || steps
                    .iter()
                    .enumerate()
                    .any(|(i, s)| s.tick != tick + i as u64 + 1)
            {
                return Err("wrong action or observation clock".into());
            }
            let class = match steps[0].input.receipt {
                Some(true) => 0,
                Some(false) => 1,
                None => 2,
            };
            receipts[group][phase][a][class] += 1;
            ends[a] = current(&steps[9].input).map(normalized);
            if steps[1..].iter().any(|s| s.input.action != ACTIONS[a]) {
                policy_switch[group][phase] += 1;
            }
        }
        if out.branches[0][1..]
            .iter()
            .zip(&out.branches[1][1..])
            .any(|(e, r)| e.input.action != r.input.action)
        {
            divergence[group][phase] += 1;
        }
        for k in 0..2 {
            let x = normalized(f.current[k]);
            let y = [ends[0][k], ends[1][k]];
            let p = f.body.map(|req| [req[0][k], req[1][k]]);
            if p.iter()
                .flatten()
                .flatten()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
            {
                return Err("invalid body forecast".into());
            }
            cells[group][phase][k].add(x, y, p);
            family_cells[group][k].add(x, y, p);
        }
    }
    let mut values = [[None; 5]; 2];
    for (axis, scores) in values.iter_mut().enumerate() {
        for (method, score) in scores.iter_mut().enumerate() {
            let means: Option<Vec<_>> = family_cells
                .iter()
                .map(|family| family[axis].common[method].contrast.value())
                .collect();
            *score = means.map(|v| v.iter().sum::<f64>() / 4.);
        }
    }
    let required_empty = cells.iter().flatten().flatten().any(|c| c.common_n == 0);
    let comparison = |opponent: usize| -> Option<bool> {
        if required_empty {
            return None;
        }
        values
            .iter()
            .try_fold(true, |ok, axis| Some(ok && axis[0]? < axis[opponent]?))
    };
    let decision = match (comparison(1), comparison(2)) {
        (Some(true), Some(true)) => "local_conditioning_improved_both_axes",
        (None, _) | (_, None) => "inconclusive_empty_required_cell",
        _ => "local_improvement_not_demonstrated",
    };
    let per_family:Vec<_>=FAMILIES.iter().enumerate().map(|(i,f)|json!({"family":f,
        "nutrition_fatigue":family_cells[i].map(Cell::json),"phase98_phase99":cells[i].map(|phase|phase.map(Cell::json)),
        "issued_receipt_accept_reject_missing_by_phase_request":receipts[i],"origins_with_different_subsequent_policy_actions":divergence[i],
        "branches_with_later_policy_action_different_from_request":policy_switch[i]})).collect();
    Ok(
        json!({"score":"mean of the four within-family mean absolute errors of predicted vs observed Eat-minus-Rest, on common support",
        "phases":[98,99],"requests":["eat","rest"],"axes":["nutrition","fatigue"],"methods":METHODS,"families":per_family,
        "macro_contrast_mae_by_axis_method":values,"required_cell_empty":required_empty,"comparison":decision,
        "correct_strictly_lower_on_both_axes":{"correspondence_control":comparison(1),"frozen_parent":comparison(2),"persistence":comparison(3),"train_request_mean_delta":comparison(4)},
        "test_access":false,"independent_families":4,"related_origins_per_family":16,"research_world":"synthetic","new_resident_experience_credit":0}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_receipt_independent_masks_and_absolute_floor() {
        let mut cell = Cell::default();
        let y = [Some(0.630), Some(0.616)];
        let mut p = [[Some(0.62), Some(0.618)]; 5];
        cell.add(Some(0.617), y, p);
        assert_eq!(cell.common_n, 1);
        assert_eq!(cell.bounds[0].outside, 1);
        assert!(cell.bounds[0].error.value().unwrap() > 0.006);
        assert_eq!(cell.bounds[1].outside, 0);
        p[4][0] = None;
        cell.add(Some(0.617), [Some(0.6), None], p);
        assert_eq!(cell.common_n, 1);
        assert_eq!(cell.available[0].absolute[0].n, 2);
        assert_eq!(cell.available[4].absolute[0].n, 1);
        cell.add(None, [Some(0.6), Some(0.6)], p);
        assert_eq!(cell.common_n, 1);
        assert_eq!(cell.available[0].equal_outcome_error.n, 1);
        assert_eq!(cell.missing_x, 1);
    }
}
