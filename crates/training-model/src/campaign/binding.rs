//! BurnPack identities and AdamW state of the registered CPU campaign.
use super::{Model, Module, Result, err};
use burn_pack::{Bytes, DType, Reader, Scalar};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Layout = BTreeMap<String, (u64, Vec<usize>)>;
pub(super) type Moments = BTreeMap<String, (Vec<usize>, u64, [String; 2])>;

pub(super) fn model_layout(model: &Model) -> Result<Layout> {
    layout(model.clone().into_record().into_bytes().map_err(err)?)
}

/// Apply to authenticated model bytes and to the re-exported, loaded model.
/// The strict Burn ModuleRecord load supplies the full model's names and shapes.
pub(super) fn layout(bytes: Bytes) -> Result<Layout> {
    let reader = Reader::from_bytes(bytes).map_err(err)?;
    let mut ids = BTreeSet::new();
    let mut model = BTreeMap::new();
    for t in reader.into_tensors().map_err(err)? {
        let id = t.param_id.ok_or("missing model parameter ID")?;
        let dims = t.shape.to_vec();
        if t.dtype != DType::F32 || !ids.insert(id) || model.insert(t.name, (id, dims)).is_some() {
            return Err("duplicate model ID or path, or unexpected dtype".into());
        }
    }
    if model.len() != 56 {
        return Err("expected 56 registered model parameters".into());
    }
    Ok(model)
}

/// Count gradient paths, including those with a zero-valued gradient.
/// Each registered window has prediction, receipt and latent support. Other
/// schedules would need a fresh analysis of the trainer's graph and detaches.
#[derive(Default, Debug)]
pub(super) struct Clock {
    group: usize,
    predictions: u64,
    transition: u64,
    receipt: u64,
    recurrent: u64,
}
impl Clock {
    pub(super) fn registered(
        rows: impl IntoIterator<Item = (usize, [usize; 6], bool)>,
    ) -> Result<Self> {
        let mut clock = Self::default();
        for (group, counts, step) in rows {
            if !step || group > 2 || group < clock.group || group > clock.group + 1 {
                return Err("unregistered AdamW step or stage".into());
            }
            if group != clock.group {
                clock = Self {
                    group,
                    ..Default::default()
                };
            }
            let predicted = counts[..4].iter().any(|&n| n > 0);
            let receipt = counts[4] > 0;
            let latent = counts[5] > 0;
            if !predicted || !receipt || !latent {
                return Err("unsupported registered AdamW mask domain".into());
            }
            clock.predictions += u64::from(predicted);
            clock.transition += u64::from(predicted || latent);
            clock.receipt += u64::from(receipt);
            clock.recurrent += u64::from(predicted || receipt);
        }
        if clock.predictions == 0 {
            return Err("empty AdamW history".into());
        }
        Ok(clock)
    }
    fn time(&self, path: &str) -> Option<u64> {
        let g = self.group;
        if path.starts_with(&format!("cells.{g}."))
            || path.starts_with(&format!("cross.{g}."))
            || (g > 0 && path.starts_with(&format!("pools.{}.", g - 1)))
        {
            return Some(self.recurrent);
        }
        match path.split('.').next()? {
            "short" | "long" => Some(self.predictions),
            "receipt" => Some(self.receipt),
            "transition" => Some(self.transition),
            _ => None,
        }
    }
}

/// Check both the original BurnPack before load_record and opt.into_bytes()
/// afterwards. A semantic comparison of returned maps ignores run-local IDs.
pub(super) fn verify(model: &Layout, clock: &Clock, bytes: Bytes) -> Result<Moments> {
    let reader = Reader::from_bytes(bytes).map_err(err)?;
    let scalars = reader.scalars().clone();
    let paths = reader.metadata().clone();
    if paths.is_empty() || scalars.is_empty() {
        return Err("incomplete AdamW optimizer state".into());
    }
    let mut tensors = BTreeMap::new();
    for tensor in reader.into_tensors().map_err(err)? {
        if tensors.insert(tensor.name.clone(), tensor).is_some() {
            return Err("duplicate AdamW key".into());
        }
    }
    let mut moments = BTreeMap::new();
    for (path, (id, dims)) in model {
        let Some(t) = clock.time(path) else { continue };
        if paths.get(&id.to_string()) != Some(path) {
            return Err(format!("AdamW id/path mismatch at {path}"));
        }
        for (key, expect) in [("__rank", dims.len() as u64), ("momentum.time", t)] {
            if scalars.get(&format!("{id}.{key}")) != Some(&Scalar::UInt(expect)) {
                return Err(format!("AdamW {key} mismatch at {path}, expected {expect}"));
            }
        }
        let mut pair = [String::new(), String::new()];
        for i in 1..=2 {
            let tensor = tensors
                .remove(&format!("{id}.momentum.moment_{i}"))
                .ok_or_else(|| format!("AdamW pair missing at {path}"))?;
            if tensor.dtype != DType::F32
                || tensor.param_id != Some(*id)
                || &tensor.shape.to_vec() != dims
            {
                return Err(format!("AdamW dtype/id/shape mismatch at {path}"));
            }
            let raw = tensor.into_bytes().map_err(err)?;
            if raw.as_chunks::<4>().0.iter().any(|v| {
                let val = f32::from_le_bytes(*v);
                !val.is_finite() || (i == 2 && val < 0.)
            }) {
                return Err(format!("AdamW invalid numerical data at {path}"));
            }
            pair[i - 1] = cycle_encoder::sha(&raw);
        }
        moments.insert(path.clone(), (dims.clone(), t, pair));
    }
    // Eight head parameters, twelve GRU parameters, two cross-group
    // parameters and (for mid and slow) two pooling parameters.
    let expected = if clock.group == 0 { 22 } else { 24 };
    if moments.len() != expected
        || paths.len() != moments.len()
        || scalars.len() != moments.len() * 2
        || !tensors.is_empty()
    {
        return Err("AdamW unexpected key/cardinality".into());
    }
    Ok(moments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::campaign::Plan;

    #[test]
    fn registered_clock_resets_only_on_group_change() {
        let plan = Plan::registered().unwrap();
        let windows = plan.windows().unwrap();
        // The clock uses presence, not magnitude. A missing partner label alone
        // does not skip the prediction heads in this curriculum.
        let supported = [1, 0, 0, 0, 1, 1];
        for end in plan.chunk_ends {
            let clock =
                Clock::registered(windows[..end].iter().map(|w| (w.group, supported, true)))
                    .unwrap();
            let (active, start) = match end {
                1..=64 => (0, 0),
                65..=72 => (1, 64),
                _ => (2, 72),
            };
            let t = (end - start) as u64;
            for head in ["short", "long", "transition", "receipt"] {
                assert_eq!(clock.time(&format!("{head}.weight")), Some(t));
            }
            assert_eq!(clock.time("encoder.bias"), None);
            for group in 0..3 {
                for path in [
                    format!("cells.{group}.new_gate.hidden_transform.bias"),
                    format!("cross.{group}.weight"),
                ] {
                    assert_eq!(clock.time(&path), (group == active).then_some(t));
                }
                if group < 2 {
                    assert_eq!(
                        clock.time(&format!("pools.{group}.weight")),
                        (group + 1 == active).then_some(t)
                    );
                }
            }
        }
    }

    #[test]
    fn absent_graph_support_or_missing_step_is_not_an_admissible_clock() {
        let full = [1, 0, 0, 0, 1, 1];
        for index in [0, 4, 5] {
            let mut missing = full;
            missing[index] = 0;
            assert!(Clock::registered([(0, missing, true)]).is_err());
        }
        assert!(Clock::registered([(0, full, false)]).is_err());
        assert!(Clock::registered([(0, full, true), (2, full, true)]).is_err());
        assert!(Clock::registered([]).is_err());
    }
}
