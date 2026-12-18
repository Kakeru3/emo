//! Replay only the observed training labels. No network, encoder, model or optimizer is run.
use super::{Profile, RATES, Result, Split, Window, training};
use emo_training_data::Stream;

#[derive(Default)]
pub(super) struct Replay {
    source: Option<Stream>,
}

impl Replay {
    pub(super) fn verify(&mut self, w: Window, recorded: [usize; 6]) -> Result<()> {
        if w.source.split() != Split::Train {
            return Err("mask replay requires a registered training source".into());
        }
        if w.start == 0 || self.source.is_none() {
            let mut source = Stream::new(w.source)?;
            // A resume may start with the second fast window. Only its prefix is skipped.
            source.by_ref().take(w.start as usize).for_each(drop);
            self.source = Some(source);
        }
        let source = self.source.as_mut().ok_or("missing mask source")?;
        if source.spec() != w.source || source.consumed() != w.start {
            return Err("mask replay is not at the registered window start".into());
        }
        let rate = RATES[w.group] as u64;
        let latent_width: usize = Profile::Full.dims().into_iter().sum();
        let mut expected = [0; 6];
        for row in source.by_ref().take((w.end - w.start) as usize) {
            if !row.tick.is_multiple_of(rate) {
                continue;
            }
            for (channel, label) in training::targets(&row).iter().enumerate() {
                if label.is_some() {
                    expected[[0, 0, 2, 1, 1, 3][channel % 6]] += 1;
                }
            }
            expected[4] += usize::from(row.input.receipt.is_some());
            // The latent target at this active row needs its estimate from t−10.
            // The trainer clears that queue at each window, including same-family continuations.
            if row.tick - w.start > 10
                && (row.input.nutrition.is_some()
                    || row.input.fatigue.is_some()
                    || row.input.project_progress.is_some())
            {
                expected[5] += latent_width;
            }
        }
        if source.consumed() != w.end || expected != recorded {
            return Err(format!(
                "objective mask counts differ for {:?} ({}..={}): expected {expected:?}, recorded {recorded:?}",
                w.source,
                w.start + 1,
                w.end
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::campaign::Plan;

    #[test]
    fn registered_windows_reject_false_counts_and_reset_the_latent_queue() {
        let plan = Plan::registered().unwrap().windows().unwrap();
        let first = [1136, 28, 294, 0, 107, 387072];
        let second = [1127, 25, 304, 0, 97, 389120];
        let mut replay = Replay::default();
        replay.verify(plan[0], first).unwrap();
        replay.verify(plan[1], second).unwrap();
        Replay::default().verify(plan[1], second).unwrap();
        let mut swapped = first;
        swapped[0] -= 1;
        swapped[1] += 1;
        assert!(Replay::default().verify(plan[0], swapped).is_err());
        assert!(Replay::default().verify(plan[0], [0; 6]).is_err());
    }
}
