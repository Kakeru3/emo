//! D-T09w-01 §§4.1, 5.4, 6.2. Describe the model from the architecture,
//! independently of the emitted BPK metadata and the loader's template.
//! These are buffers from the actual update, never a path to open or load.
use super::super::err;
use super::{Model, Result, Step, WIDTHS, need};
use burn::{
    module::{Module, ModuleVisitor, Param},
    tensor::{Device, Tensor},
};
use burn_pack::{Bytes, DType, Reader, Scalar};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Head,
    Projection(usize),
    Cross(usize),
    Cell(usize),
}

impl Owner {
    fn active(self, group: usize) -> bool {
        match self {
            Self::Head => true,
            Self::Projection(i) | Self::Cross(i) | Self::Cell(i) => i == group,
        }
    }
}

struct Spec {
    owner: Owner,
    shape: Vec<usize>,
}

type Layout = BTreeMap<String, Spec>;

fn layout() -> Layout {
    let mut result = Layout::new();
    let mut linear = |path: &str, inputs: usize, outputs: usize, owner| {
        for (field, shape) in [("weight", vec![inputs, outputs]), ("bias", vec![outputs])] {
            result.insert(format!("{path}.{field}"), Spec { owner, shape });
        }
    };
    linear("encoder", 32, 128, Owner::Projection(0));
    for (i, n) in WIDTHS.into_iter().enumerate() {
        if i != 0 {
            linear(&format!("pools.{}", i - 1), 3584, 512, Owner::Projection(i));
        }
        linear(&format!("cross.{i}"), 2048 - n, 512, Owner::Cross(i));
        for gate in ["new", "update", "reset"] {
            for (side, incoming) in [("hidden", n), ("input", 512)] {
                let path = format!("cells.{i}.{gate}_gate.{side}_transform");
                linear(&path, incoming, n, Owner::Cell(i));
            }
        }
    }
    linear("transition", 2054, 2048, Owner::Head);
    linear("short", 2048, 18, Owner::Head);
    linear("long", 2048, 12, Owner::Head);
    linear("receipt", 2048, 1, Owner::Head);
    result
}

struct Parameter {
    id: u64,
    bytes: Bytes,
}

type Parameters = BTreeMap<String, Parameter>;

fn reader(bytes: &[u8], cap_mib: usize) -> Result<Reader> {
    need(bytes.len() <= cap_mib << 20, "pack length")?;
    let header = bytes
        .get(..burn_pack::HEADER_SIZE)
        .ok_or("T09w independent: header")?;
    let header = burn_pack::Header::from_bytes(header).map_err(err)?;
    need(
        header.version == 1 && header.metadata_size <= 65536,
        "pack version or metadata",
    )?;
    Reader::from_bytes(Bytes::from_bytes_vec(bytes.to_vec())).map_err(err)
}

fn checked(tensor: burn_pack::Tensor, shape: &[usize], second: bool) -> Result<(Bytes, bool)> {
    // All sizes are determined by the independent table before unpacking.
    let len = 4 * shape.iter().product::<usize>();
    need(
        tensor.dtype == DType::F32 && tensor.shape.to_vec() == shape && tensor.byte_len() == len,
        "parameter dtype, shape or length",
    )?;
    let bytes = tensor.into_bytes().map_err(err)?;
    need(bytes.len() == len, "tensor byte count")?;
    let mut nonzero = false;
    for &bits in bytes.as_chunks::<4>().0 {
        let x = f32::from_le_bytes(bits);
        need(x.is_finite(), "nonfinite parameter")?;
        need(!second || x >= 0., "negative second moment")?;
        nonzero |= x != 0.;
    }
    Ok((bytes, nonzero))
}

fn model(reader: Reader, layout: &Layout) -> Result<Parameters> {
    need(
        reader.metadata().is_empty() && reader.scalars().is_empty(),
        "unexpected model metadata",
    )?;
    let mut params = Parameters::new();
    let mut ids = BTreeSet::new();
    for tensor in reader.into_tensors().map_err(err)? {
        let id = tensor.param_id.ok_or("T09w independent: model ID")?;
        need(ids.insert(id), "duplicate parameter ID")?;
        let name = tensor.name.clone();
        let spec = layout
            .get(&name)
            .ok_or("T09w independent: unknown model parameter")?;
        let bytes = checked(tensor, &spec.shape, false)?.0;
        need(
            params.insert(name, Parameter { id, bytes }).is_none(),
            "duplicate path",
        )?;
    }
    need(params.len() == layout.len(), "missing model parameters")?;
    Ok(params)
}

fn schedule(step: Step) -> (usize, u64) {
    match step {
        Step::Fast1 => (0, 1),
        Step::Fast => (0, 2),
        Step::Mid => (1, 1),
        Step::Slow => (2, 1),
    }
}

fn changes(group: usize, layout: &Layout, before: &Parameters, after: &Parameters) -> Result<()> {
    let mut cell = false;
    let mut projection = false;
    let mut active = 0;
    for (name, spec) in layout {
        let a = &before[name];
        let b = &after[name];
        need(a.id == b.id, "model ID changed")?;
        let changed = a.bytes[..] != b.bytes[..];
        if spec.owner.active(group) {
            active += 1;
            if changed && name.ends_with(".weight") {
                cell |= spec.owner == Owner::Cell(group);
                projection |= spec.owner == Owner::Projection(group);
            }
        } else if changed {
            return Err(format!("T09w independent: frozen parameter {name} changed"));
        }
    }
    need(active == 24 && layout.len() == 56, "ownership counts")?;
    need(projection && cell, "missing projection or cell update")
}

fn moments(step: Step, layout: &Layout, params: &Parameters, reader: Reader) -> Result<()> {
    let (group, time) = schedule(step);
    let mut paths = reader.metadata().clone();
    let mut scalars = reader.scalars().clone();
    let mut slots = BTreeMap::new();
    for tensor in reader.into_tensors().map_err(err)? {
        need(
            slots.insert(tensor.name.clone(), tensor).is_none(),
            "duplicate moment",
        )?;
    }
    let mut projection = false;
    let mut cell = false;
    for (name, spec) in layout.iter().filter(|(_, spec)| spec.owner.active(group)) {
        let id = params[name].id;
        need(
            paths.remove(&id.to_string()).as_ref() == Some(name),
            "AdamW owner",
        )?;
        need(
            scalars.remove(&format!("{id}.__rank")) == Some(Scalar::UInt(spec.shape.len() as u64)),
            "AdamW rank",
        )?;
        need(
            scalars.remove(&format!("{id}.momentum.time")) == Some(Scalar::UInt(time)),
            "AdamW time",
        )?;
        let mut both = true;
        for number in [1, 2] {
            let key = format!("{id}.momentum.moment_{number}");
            let tensor = slots
                .remove(&key)
                .ok_or("T09w independent: missing moment")?;
            need(tensor.param_id == Some(id), "moment ID")?;
            both &= checked(tensor, &spec.shape, number == 2)?.1;
        }
        // The two nonzero moments must belong to the same weight. A
        // changing bias or mere decay cannot witness the gradient.
        if both && name.ends_with(".weight") {
            projection |= spec.owner == Owner::Projection(group);
            cell |= spec.owner == Owner::Cell(group);
        }
    }
    need(
        paths.is_empty() && scalars.is_empty() && slots.is_empty(),
        "extra AdamW data",
    )?;
    need(
        time != 1 || (projection && cell),
        "missing first-step gradient support",
    )
}

pub(super) fn verify(step: Step, before: &[u8], after: &[u8], adam: &[u8]) -> Result<()> {
    let layout = layout();
    let old = model(reader(before, 96)?, &layout)?;
    let new = model(reader(after, 96)?, &layout)?;
    changes(schedule(step).0, &layout, &old, &new)?;
    drop(old);
    moments(step, &layout, &new, reader(adam, 160)?)
}

#[derive(Default)]
struct Plain {
    count: usize,
    bad: bool,
}

impl ModuleVisitor for Plain {
    fn visit_float<const N: usize>(&mut self, p: &Param<Tensor<N>>) {
        let value = p.val();
        self.count += 1;
        self.bad |= value.is_autodiff() || value.device() != Device::flex();
    }
}

// The caller holds this same immutable model for the entire prediction pass.
pub(super) fn frozen(actual: &Model) -> Result<()> {
    let mut visitor = Plain::default();
    actual.visit(&mut visitor);
    need(
        !visitor.bad && visitor.count == 56,
        "frozen Flex parameter set",
    )?;
    let raw = actual.clone().into_record().into_bytes().map_err(err)?;
    model(reader(&raw, 96)?, &layout())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn_pack::{Tensor as Packed, Writer};

    #[test]
    fn full_shapes_and_exactly_24_owned_paths_follow_the_selected_stage() {
        let specs = layout();
        assert_eq!(specs.len(), 56);
        let size = specs
            .values()
            .map(|s| 4 * s.shape.iter().product::<usize>())
            .sum::<usize>();
        assert_eq!(size, 71_690_876);
        assert_eq!(specs["encoder.weight"].shape, [32, 128]);
        assert_eq!(specs["transition.weight"].shape, [2054, 2048]);
        assert_eq!(
            specs["cells.1.reset_gate.input_transform.weight"].shape,
            [512, 1024]
        );
        assert_eq!(
            specs["cells.1.reset_gate.hidden_transform.weight"].shape,
            [1024, 1024]
        );
        assert_eq!(specs["cross.0.weight"].shape, [1536, 512]);
        assert_eq!(specs["cross.1.weight"].shape, [1024, 512]);
        assert_eq!(specs["pools.1.weight"].shape, [3584, 512]);
        for (group, projection) in ["encoder", "pools.0", "pools.1"].into_iter().enumerate() {
            let mut count = 0;
            for (name, spec) in &specs {
                let head = matches!(
                    name.split('.').next(),
                    Some("short" | "long" | "receipt" | "transition")
                );
                let expect = head
                    || name.starts_with(&format!("{projection}."))
                    || name.starts_with(&format!("cells.{group}."))
                    || name.starts_with(&format!("cross.{group}."));
                assert_eq!(spec.owner.active(group), expect, "{name}");
                count += usize::from(expect);
            }
            assert_eq!(count, 24);
        }
    }

    // Tiny BurnPack fixtures exercise the actual parsers without opening a
    // model. Names retain their full architecture roles and all IDs differ.
    fn tiny() -> Layout {
        let mut result = layout();
        for spec in result.values_mut() {
            spec.shape.fill(1);
        }
        result
    }

    fn tensor(name: &str, id: u64, spec: &Spec, value: f32) -> Packed {
        Packed::new(
            name.to_string(),
            DType::F32,
            spec.shape.clone(),
            Some(id),
            Bytes::from_bytes_vec(value.to_le_bytes().to_vec()),
        )
    }

    fn params(specs: &Layout, changed: Option<usize>) -> Parameters {
        let tensors: Vec<_> = specs
            .iter()
            .enumerate()
            .map(|(i, (name, spec))| {
                let changed = changed.is_some_and(|g| spec.owner.active(g));
                tensor(name, i as u64 + 1, spec, f32::from(changed))
            })
            .collect();
        let raw = Writer::new(tensors).into_bytes().unwrap();
        model(reader(&raw, 1).unwrap(), specs).unwrap()
    }

    #[test]
    fn frozen_bits_and_model_id_are_invariant_even_for_same_shapes() {
        let specs = tiny();
        let before = params(&specs, None);
        for (group, frozen) in [
            (0, "pools.0.weight"),
            (1, "encoder.weight"),
            (2, "pools.0.weight"),
        ] {
            let mut after = params(&specs, Some(group));
            changes(group, &specs, &before, &after).unwrap();
            let item = after.get_mut(frozen).unwrap();
            item.bytes = Bytes::from_bytes_vec((-0_f32).to_le_bytes().to_vec());
            assert!(
                changes(group, &specs, &before, &after)
                    .unwrap_err()
                    .contains("frozen")
            );
            after.get_mut(frozen).unwrap().id += 100;
            assert!(
                changes(group, &specs, &before, &after)
                    .unwrap_err()
                    .contains("ID changed")
            );
            assert!(
                changes(group, &specs, &before, &before)
                    .unwrap_err()
                    .contains("missing projection")
            );
        }
    }

    fn adam(step: Step, specs: &Layout, params: &Parameters, mutation: &str) -> Reader {
        let (group, time) = schedule(step);
        let mut tensors = Vec::new();
        let mut paths = Vec::new();
        for (name, spec) in specs.iter().filter(|(_, spec)| spec.owner.active(group)) {
            let id = params[name].id;
            let projection = spec.owner == Owner::Projection(group);
            let cell = spec.owner == Owner::Cell(group);
            let mut rank = spec.shape.len() as u64;
            let mut path = name.as_str();
            if name == "receipt.bias" {
                match mutation {
                    "rank" => rank = 2,
                    "path" => path = "other.bias",
                    _ => {}
                }
            }
            paths.push((id, path, rank));
            for n in 1..=2 {
                let mut value = 1.;
                let mut source = id;
                match mutation {
                    "negative" if n == 2 => value = -1.,
                    "not finite" => value = f32::NAN,
                    "empty projection" if projection && n == 1 && name.ends_with(".weight") => {
                        value = 0.
                    }
                    "split cell"
                        if cell
                            && name.ends_with(".weight")
                            && name.contains(".hidden_") == (n == 1) =>
                    {
                        value = 0.
                    }
                    "missing" if n == 2 => continue,
                    "id" if n == 2 => source += 1000,
                    _ => {}
                }
                let key = format!("{id}.momentum.moment_{n}");
                tensors.push(tensor(&key, source, spec, value));
            }
        }
        let mut writer = Writer::new(tensors);
        for (id, name, rank) in paths {
            writer = writer
                .with_metadata(&id.to_string(), name)
                .with_scalar(&format!("{id}.__rank"), Scalar::UInt(rank))
                .with_scalar(&format!("{id}.momentum.time"), Scalar::UInt(time));
        }
        reader(&writer.into_bytes().unwrap(), 1).unwrap()
    }

    #[test]
    fn adamw_requires_stage_clock_rank_owner_and_both_nonzero_moments_on_one_weight() {
        let specs = tiny();
        let after = params(&specs, None);
        for step in [Step::Fast1, Step::Fast, Step::Mid, Step::Slow] {
            let check = |name| moments(step, &specs, &after, adam(step, &specs, &after, name));
            check("valid").unwrap();
            for (mutation, expected) in [
                ("negative", "negative second"),
                ("not finite", "nonfinite"),
                ("missing", "missing moment"),
                ("id", "moment ID"),
                ("path", "owner"),
                ("rank", "rank"),
            ] {
                let error = check(mutation).unwrap_err();
                assert!(error.contains(expected), "{step:?} {mutation}: {error}");
            }
            if step != Step::Fast {
                for mutation in ["empty projection", "split cell"] {
                    assert!(check(mutation).unwrap_err().contains("gradient support"));
                }
            }
        }
        let stale = adam(Step::Fast1, &specs, &after, "valid");
        assert!(
            moments(Step::Fast, &specs, &after, stale)
                .unwrap_err()
                .contains("time")
        );
        let wrong_group = adam(Step::Mid, &specs, &after, "valid");
        assert!(
            moments(Step::Slow, &specs, &after, wrong_group)
                .unwrap_err()
                .contains("owner")
        );
    }

    #[test]
    fn pack_header_dimensions_dtype_and_finite_values_precede_any_restore() {
        assert!(reader(&[], 1).err().unwrap().contains("header"));
        let specs = tiny();
        let spec = &specs["encoder.weight"];
        let good = || tensor("encoder.weight", 9, spec, 1.);
        assert!(
            checked(good(), &[1], false)
                .err()
                .unwrap()
                .contains("shape")
        );
        let mut bad = good();
        bad.dtype = DType::I32;
        assert!(
            checked(bad, &[1, 1], false)
                .err()
                .unwrap()
                .contains("dtype")
        );
        let bad = tensor("encoder.weight", 9, spec, f32::INFINITY);
        assert!(
            checked(bad, &[1, 1], false)
                .err()
                .unwrap()
                .contains("nonfinite")
        );
        let duplicate = tensor("short.weight", 9, spec, 1.);
        let raw = Writer::new(vec![good(), duplicate]).into_bytes().unwrap();
        assert!(
            model(reader(&raw, 1).unwrap(), &specs)
                .err()
                .unwrap()
                .contains("duplicate parameter ID")
        );
    }
}
