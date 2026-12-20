//! Causal source, six observation denominators and the two fixed fast windows.
use super::*;
use crate::{RecurrentPass, Row, values};
use cycle_encoder::{SourceKey, Verified};
use emo_training_data::{HORIZONS, STEP_MS};
use protocol::ROWS;

pub(super) struct State {
    pub model: Model,
    pub opt: ModuleOptimizer,
    pub forward: Forward,
    pub source: CycleStream,
}

pub(super) fn check_row(row: &Row, snapshot: &Verified, tick: u64) -> Result<()> {
    let s = snapshot.snapshot();
    if !(1..=400).contains(&tick)
        || row.tick != tick
        || row.sim_ms != tick * STEP_MS
        || s.source != (SourceKey::C040 { history: 81, tick })
        || s.sim_ms != row.sim_ms
        || row.mid_update != tick.is_multiple_of(10)
        || row.slow_update != tick.is_multiple_of(600)
        || row.future.iter().zip(HORIZONS).any(|(f, h)| {
            f.offset_ticks != h || f.observed.is_some() != (tick + h <= protocol::spec().ticks)
        })
    {
        return Err("invalid observation or teacher clock".into());
    }
    Ok(())
}

fn encode(
    projection: &burn::nn::Linear,
    snapshot: &Verified,
    device: &Device,
) -> Result<burn::tensor::Tensor<2>> {
    let encoded = Encoder::encode_with(projection, snapshot, Mode::MaskCurrentReceipt, device)?;
    let vector = encoded.vector();
    if vector.dims() != [1, 512] || vector.is_autodiff() != device.is_autodiff() {
        return Err("incorrect input width or training device".into());
    }
    Ok(vector)
}

pub(super) fn observe(counts: &mut [usize; 6], row: &Row, index: usize) {
    for (i, y) in training::targets(row).into_iter().enumerate() {
        if y.is_some() {
            counts[[0, 0, 2, 1, 1, 3][i % 6]] += 1;
        }
    }
    let o = &row.input;
    counts[4] += usize::from(o.receipt.is_some());
    // The latent queue is local to the gradient window, including on resume.
    if index >= 10 && (o.nutrition.is_some() || o.fatigue.is_some() || o.project_progress.is_some())
    {
        counts[5] += Profile::Full.dims().iter().sum::<usize>();
    }
}

// Replay a trusted stream; the serialized cursor is opaque comparison data.
// Carry forward this exact stream on resume, including all lookahead readers.
pub(super) fn replay(source: &mut CycleStream, start: u64, snapshot: &[u8]) -> Result<[usize; 6]> {
    if source.spec() != protocol::spec() || source.consumed() != start {
        return Err("invalid replay cursor".into());
    }
    let mut counts = [0; 6];
    for index in 0..ROWS {
        let (row, verified) = source.next().ok_or("incomplete replay")??;
        check_row(&row, &verified, start + index as u64 + 1)?;
        observe(&mut counts, &row, index);
    }
    if source.snapshot()? != snapshot {
        return Err("source prefix mismatch".into());
    }
    if counts[..4].iter().all(|n| *n == 0) || counts[4] == 0 || counts[5] == 0 {
        return Err("insufficient observed support".into());
    }
    Ok(counts)
}

pub(super) fn restore_forward(bytes: &[u8], tick: u64, d: &Device) -> Result<Forward> {
    let saved: crate::SavedForward = serde_json::from_slice(bytes).map_err(err)?;
    if saved.h[2].iter().any(|x| x.to_bits() != 0) {
        return Err("slow hidden state advanced early".into());
    }
    let restored = Forward::restore(saved, Profile::Full, tick, d)?;
    if json(&restored.save())? != bytes {
        return Err("noncanonical forward state".into());
    }
    Ok(restored)
}

impl State {
    pub fn advance(&mut self, d: &Device, start: u64) -> Result<training::Update> {
        if self.source.spec() != protocol::spec()
            || self.source.consumed() != start
            || !matches!(start, 0 | 200)
        {
            return Err("invalid training prefix".into());
        }
        let rows = self
            .source
            .by_ref()
            .take(ROWS)
            .enumerate()
            .map(|(index, item)| {
                let (row, snapshot) = item?;
                check_row(&row, &snapshot, start + index as u64 + 1)?;
                // Use exactly the projection whose parameter IDs receive this step.
                let input = encode(&self.model.encoder, &snapshot, d)?;
                Ok((row, Some(input)))
            });
        let (model, u) = training::train_with_readout(
            self.model.clone(),
            &mut self.opt,
            &mut self.forward,
            rows,
            0,
            d,
            bounded::readout,
        )?;
        if u.rows != ROWS
            || u.end_tick != start + ROWS as u64
            || !u.optimizer_step
            || !u.loss.is_some_and(|loss| loss.is_finite() && loss >= 0.)
        {
            return Err("missing or invalid training update".into());
        }
        self.model = model;
        Ok(u)
    }
}

pub(super) fn probe(plan: &Registration, model: &Model) -> Result<Probe> {
    let d = &Device::flex();
    if model.encoder.weight.val().is_autodiff() {
        return Err("probe requires frozen weights".into());
    }
    let mut source = plan.admit(CycleStream::new)?;
    let mut f = Forward::new(Profile::Full, d);
    let pass = RecurrentPass::inference(model, d);
    for tick in 1..=10 {
        let (row, snapshot) = source.next().ok_or("incomplete probe")??;
        check_row(&row, &snapshot, tick)?;
        f.step_encoded(&pass, encode(&model.encoder, &snapshot, d)?);
        if tick == 10 {
            let h = f.joint();
            let transition = model.transition(h.clone(), row.input.action, d);
            let y = values(bounded::readout(
                model.predictions(h, transition),
                &row.input,
                d,
            ));
            // The last three channels per horizon are logits.
            if y.len() != 30
                || y.iter()
                    .enumerate()
                    .any(|(i, v)| !v.is_finite() || (i % 6 < 3 && !(0.0..=1.0).contains(v)))
            {
                return Err("invalid probe output".into());
            }
            let bytes = json(&f.save())?;
            restore_forward(&bytes, tick, d)?;
            return Ok(Probe {
                tick,
                output_bits: std::array::from_fn(|i| y[i].to_bits()),
                forward: sha(&bytes),
            });
        }
    }
    Err("missing probe".into())
}
