//! Long 0. The independent observation-only walk fixes the clocks, values
//! and masks. Fitted rows and their recorded labels are both under test.
use super::{History, Result, Sample, check};
use emo_training_data::{Observation, Promise, Row, Teacher};
use serde_json::{Value, json};

const OFFSETS: [usize; 5] = [10, 50, 300, 6000, 36000];

fn masks(o: &Observation) -> [bool; 10] {
    [
        o.nutrition.is_some(),
        o.fatigue.is_some(),
        o.project_progress.is_some(),
        o.project_epoch.is_some(),
        o.notice.is_some(),
        o.observed_promise_event.is_some(),
        o.partner_response.is_some(),
        o.task_succeeded.is_some(),
        o.receipt.is_some(),
        true,
    ]
}

fn targets(o: &Observation) -> [Option<u32>; 6] {
    let scale = |x: u16| (f32::from(x) / 1000.).to_bits();
    let flag = |x: bool| f32::from(x).to_bits();
    [
        o.nutrition.map(scale),
        o.fatigue.map(scale),
        o.project_progress.map(scale),
        o.task_succeeded.map(flag),
        match o.observed_promise_event {
            Some(Promise::Missed) => Some(flag(false)),
            Some(Promise::Kept) => Some(flag(true)),
            Some(Promise::Awaiting) | None => None,
        },
        o.partner_response.map(flag),
    ]
}

fn teacher(o: &Observation, actual: &Teacher) -> Result<()> {
    check(
        actual.nutrition == o.nutrition
            && actual.fatigue == o.fatigue
            && actual.goal_progress == o.project_progress
            && actual.project_epoch == o.project_epoch
            && actual.observed_notice == o.notice
            && actual.promise == o.observed_promise_event
            && actual.partner_observed_response == o.partner_response
            && actual.task_succeeded == o.task_succeeded
            && actual.observed_receipt == o.receipt
            && actual.shared_completions == o.observed_shared_completions,
        "future observation or mask",
    )
}

#[derive(Default)]
struct Counts {
    observed: [[usize; 10]; 5],
    labels: [[usize; 6]; 5],
    receipts: [usize; 3],
    latent_ticks: Vec<u64>,
}

impl Counts {
    fn row(
        &mut self,
        current: &Observation,
        ends: [&Sample; 5],
        index: usize,
        row: &Row,
        labels: &[Option<u32>; 30],
    ) -> Result<()> {
        let tick = 1 + index as u64;
        check(
            row.tick == tick
                && row.sim_ms == 100 * tick
                && row.mid_update == tick.is_multiple_of(10)
                && !row.slow_update,
            "fit clock or update period",
        )?;
        check(row.input == *current, "current observation or receipt")?;
        self.receipts[match current.receipt {
            Some(false) => 0,
            Some(true) => 1,
            None => 2,
        }] += 1;
        // One latent mask per origin, determined by the observation at
        // t+10 in this very window. The ordinary teacher is not truncated.
        for (k, offset) in OFFSETS.into_iter().enumerate() {
            let future = &row.future[k];
            let end = ends[k];
            check(
                future.offset_ticks == offset as u64 && end.tick == tick + offset as u64,
                "forecast horizon",
            )?;
            teacher(
                &end.obs,
                future
                    .observed
                    .as_ref()
                    .ok_or("T09y oracle: absent horizon")?,
            )?;
            let measured = masks(&end.obs);
            if offset == 10 && end.tick <= 200 && measured[..3].contains(&true) {
                self.latent_ticks.push(end.tick);
            }
            for (count, present) in self.observed[k].iter_mut().zip(measured) {
                *count += usize::from(present);
            }
            let expected = targets(&end.obs);
            check(labels[6 * k..6 * k + 6] == expected, "fit label or mask")?;
            for (count, label) in self.labels[k].iter_mut().zip(expected) {
                *count += usize::from(label.is_some());
            }
        }
        Ok(())
    }

    fn finish(self, denominators: &Value, history: &History) -> Result<Value> {
        let rows = self.receipts.iter().sum::<usize>();
        let [rejected, accepted, _] = self.receipts;
        let mut losses = [
            0,
            0,
            0,
            0,
            rejected + accepted,
            2048 * self.latent_ticks.len(),
        ];
        for [n, f, p, t, a, r] in self.labels {
            losses[0] += n + f;
            losses[1] += t + a;
            losses[2] += p;
            losses[3] += r;
        }
        check(
            !losses.contains(&0) && *denominators == json!(losses),
            "six fit denominators",
        )?;
        Ok(json!({
            "long": 0, "observations": history.tick, "actions": history.tick, "chains": history.tick,
            "end": history.chain, "fit_rows": rows, "horizons": OFFSETS, "teacher_fields": rows * 5 * 10,
            "observed_by_horizon": self.observed, "label_cells": rows * 30, "present_by_horizon": self.labels,
            "awaiting_events_by_horizon": std::array::from_fn::<_, 5, _>(|k| self.observed[k][5] - self.labels[k][4]),
            "receipt_false_true_missing": self.receipts, "latent_target_ticks": self.latent_ticks,
            "latent_origins_in_window": rows.saturating_sub(10), "denominators": losses, "max_abs_f64_bits": 0
        }))
    }
}

pub(super) fn verify(
    samples: &[Sample],
    rows: &[Row],
    denominators: &Value,
    labels: &[[Option<u32>; 30]],
) -> Result<Value> {
    check(
        samples.len() == 36200 && rows.len() == 200 && labels.len() == 200,
        "fit or observation count",
    )?;
    let mut history = History::start(0)?;
    for sample in samples {
        history
            .read(sample, None)
            .map_err(|e| format!("{e} at Long 0 observation {}", sample.tick))?;
    }
    let mut counts = Counts::default();
    for (i, (row, recorded)) in rows.iter().zip(labels).enumerate() {
        counts
            .row(
                &samples[i].obs,
                OFFSETS.map(|h| &samples[i + h]),
                i,
                row,
                recorded,
            )
            .map_err(|e| format!("{e} at Long 0 fit tick {}", i + 1))?;
    }
    // Cross-check the t -> t+10 support on the actual window too. The
    // parent exposes the 2048-wide denominator, not a hidden-state trace.
    let due = rows[10..]
        .iter()
        .filter(|row| {
            let o = &row.input;
            o.nutrition.or(o.fatigue).or(o.project_progress).is_some()
        })
        .map(|row| row.tick);
    check(
        due.eq(counts.latent_ticks.iter().copied()),
        "latent window mask",
    )?;
    counts.finish(denominators, &history)
}

#[cfg(test)]
mod tests {
    use super::super::tests::sample;
    use super::*;
    use emo_training_data::{Forecast, Notice};

    #[test]
    fn last_latent_endpoint_and_the_five_ordinary_masks_are_distinct() {
        let mut current = sample(190).obs;
        current.receipt = Some(false);
        let mut ends = [200, 240, 490, 6190, 36190].map(sample);
        for end in &mut ends {
            end.obs.known_promise = Some(Promise::Kept);
            end.obs.last_notice = Some(Notice::HeardRiver);
            end.obs.task_succeeded = Some(false);
            end.obs.partner_response = Some(false);
            end.obs.project_progress = Some(500);
        }
        ends[0].obs.observed_promise_event = Some(Promise::Awaiting);
        ends[0].obs.known_promise = Some(Promise::Awaiting);
        ends[4].obs.observed_promise_event = Some(Promise::Missed);
        ends[4].obs.known_promise = Some(Promise::Missed);
        let mut row = Row {
            tick: 190,
            sim_ms: 19000,
            mid_update: true,
            slow_update: false,
            input: current.clone(),
            future: [10, 50, 300, 6000, 36000].map(|offset_ticks| Forecast {
                offset_ticks,
                observed: Some(Teacher {
                    nutrition: Some(0),
                    fatigue: None,
                    goal_progress: Some(500),
                    project_epoch: None,
                    observed_notice: None,
                    promise: None,
                    partner_observed_response: Some(false),
                    task_succeeded: Some(false),
                    observed_receipt: None,
                    shared_completions: 0,
                }),
            }),
        };
        row.future[0].observed.as_mut().unwrap().promise = Some(Promise::Awaiting);
        row.future[4].observed.as_mut().unwrap().promise = Some(Promise::Missed);
        let mut labels = [None; 30];
        for cells in labels.as_chunks_mut::<6>().0 {
            cells.copy_from_slice(&[
                Some(0),
                None,
                Some(0.5_f32.to_bits()),
                Some(0),
                None,
                Some(0),
            ]);
        }
        labels[28] = Some(0);
        let inspect = |r: &Row, y: &[Option<u32>; 30]| {
            let mut counts = Counts::default();
            counts.row(&current, ends.each_ref(), 189, r, y)?;
            Ok::<_, String>(counts)
        };
        let counts = inspect(&row, &labels).unwrap();
        assert_eq!(counts.latent_ticks, [200]);
        let losses = json!([5, 6, 5, 5, 1, 2048]);
        counts.finish(&losses, &History::default()).unwrap();
        let wrong = json!([5, 6, 5, 5, 1, 4096]);
        assert!(
            inspect(&row, &labels)
                .unwrap()
                .finish(&wrong, &History::default())
                .unwrap_err()
                .contains("denominators")
        );
        labels[4] = Some(0);
        assert!(matches!(inspect(&row, &labels), Err(e) if e.contains("label or mask")));
        labels[4] = None;
        let mut changed = row.clone();
        changed.future[2].observed.as_mut().unwrap().observed_notice = Some(Notice::HeardRiver);
        assert!(matches!(inspect(&changed, &labels), Err(e) if e.contains("future observation")));
        changed = row.clone();
        changed.future[1].observed.as_mut().unwrap().promise = Some(Promise::Kept);
        assert!(matches!(inspect(&changed, &labels), Err(e) if e.contains("future observation")));
        changed = row.clone();
        changed.future[4].offset_ticks -= 1;
        assert!(matches!(inspect(&changed, &labels), Err(e) if e.contains("forecast horizon")));
        row.tick += 1;
        row.sim_ms += 100;
        row.mid_update = false;
        for end in &mut ends {
            end.tick += 1;
        }
        let mut later = Counts::default();
        later
            .row(&current, ends.each_ref(), 190, &row, &labels)
            .unwrap();
        assert!(later.latent_ticks.is_empty());
        assert_eq!(later.labels[4][4], 1);
    }
}
