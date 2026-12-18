use super::*;
use std::path::Path;
/// Read identical observed rows once. Keep independent, continuous hidden states
/// for the full model and the intervention on the recall input block.
pub fn heldout(
    path: &Path,
    history: u32,
    mut observe: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
) -> Result<(String, usize)> {
    if !matches!(history, 18 | 28) {
        return Err("only registered validation histories".into());
    }
    let m = Manifest::verified(path)?;
    if m.completed != schedule().len() {
        return Err("only the frozen completed budget may be evaluated".into());
    }
    let d = Device::flex();
    let model = m.model(path, &d)?.valid();
    let spec = spec(Kind::Long, history);
    if spec.split() != Split::Validation {
        return Err("split error".into());
    }
    let source = CycleStream::bounded_study(spec)?;
    let changed = paired(&model, &d, source, 12000, &mut observe)?;
    Ok((m.weights_sha256, changed))
}
pub(crate) fn paired(
    model: &Model,
    d: &Device,
    mut source: impl Iterator<Item = Result<(Row, cycle_encoder::Verified)>>,
    origins: u64,
    mut observe: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
) -> Result<usize> {
    let pass = RecurrentPass::inference(model, d);
    let mut states = [
        Forward::new(Profile::Full, d),
        Forward::new(Profile::Full, d),
    ];
    let mut changed = 0;
    for tick in 1..=origins {
        let (row, source) = source.next().ok_or("early end of validation")??;
        if row.tick != tick {
            return Err("validation discontinuity".into());
        }
        let enc = Encoder::encode_with(&model.encoder, &source, Mode::MaskCurrentReceipt, d)?;
        let mut erased = enc.blocks.clone();
        changed += usize::from(values(erased[3].clone()).into_iter().any(|v| v != 0.));
        erased[3] = Tensor::zeros([1, 128], d);
        let mut output = [[0.; 30]; 2];
        for ((state, input), dst) in states
            .iter_mut()
            .zip([enc.vector(), Tensor::cat(erased.to_vec(), 1)])
            .zip(output.iter_mut())
        {
            state.step_encoded(&pass, input);
            let h = state.joint();
            let z = model.predictions(h.clone(), model.transition(h, row.input.action, d));
            dst.copy_from_slice(&values(readout(z, &row.input, d)));
        }
        observe(&row, &output[0], &output[1])?;
    }
    Ok(changed)
}

#[path = "native.rs"]
pub mod native;

#[path = "action_branches.rs"]
pub mod action_branches;
