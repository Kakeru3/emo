//! BurnPack verification at a stage boundary. A parameter ID is meaningful
//! within one run. Comparisons across runs use the path, shape and raw values.
use super::{Result, Step, err, sha};
use crate::{Model, Profile, checkpoint};
use burn::{
    module::Module,
    nn::LinearConfig,
    optim::{AdamWConfig, ModuleOptimizer, OptimizerRecord},
    store::ModuleRecord,
    tensor::Device,
};
use burn_pack::{Bytes, DType, Reader, Scalar, Writer};
use cycle_encoder::model::Encoder;
use serde::{Deserialize, Serialize};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};

pub(super) type Ids = BTreeMap<String, u64>;
type Paths = BTreeMap<String, Parameter>;
pub(super) type Changes = BTreeMap<String, bool>;
pub(super) type Moments = BTreeMap<String, Moment>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    shape: Vec<usize>,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Weights {
    pub model: String,
    pub projection: String,
    paths: Paths,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Moment {
    time: u64,
    sha256: [String; 2],
    nonzero: [bool; 2],
}

fn reader(bytes: Bytes) -> Result<Reader> {
    let prefix = bytes
        .get(..burn_pack::HEADER_SIZE)
        .ok_or("short BurnPack")?;
    let header = burn_pack::Header::from_bytes(prefix).map_err(err)?;
    if header.version != 1 || header.metadata_size > 65536 {
        return Err("BurnPack header".into());
    }
    Reader::from_bytes(bytes).map_err(err)
}

// This path only writes records from a model or optimizer. Rebuilding the
// writer normalizes iteration order, including the optimizer's ID map.
fn sorted(bytes: Bytes) -> Result<Bytes> {
    let input = reader(bytes)?;
    let names = input.metadata().clone();
    let scalars = input.scalars().clone();
    let mut out = Writer::new(input.into_tensors().map_err(err)?);
    for (key, value) in names {
        out = out.with_metadata(&key, &value);
    }
    for (key, value) in scalars {
        out = out.with_scalar(&key, value);
    }
    out.into_bytes().map_err(err)
}

pub(super) fn model_bytes(model: &Model) -> Result<Bytes> {
    sorted(model.clone().into_record().into_bytes().map_err(err)?)
}

pub(super) fn adam_bytes(opt: &ModuleOptimizer) -> Result<Bytes> {
    sorted(opt.into_bytes().map_err(err)?)
}

// Shape and product come only from the in-process template, never an
// externally supplied shape. Resolve byte buffers after the comparison.
fn values(t: burn_pack::Tensor, shape: &[usize], second: bool) -> Result<(String, bool)> {
    if t.dtype != DType::F32
        || t.shape.to_vec() != shape
        || t.byte_len() != shape.iter().product::<usize>() * 4
    {
        return Err("tensor dtype, shape or length".into());
    }
    let bytes = t.into_bytes().map_err(err)?;
    let mut nonzero = false;
    for &bits in bytes.as_chunks::<4>().0 {
        let x = f32::from_le_bytes(bits);
        if !x.is_finite() || (second && x < 0.) {
            return Err("nonfinite tensor or negative second moment".into());
        }
        nonzero |= x != 0.;
    }
    Ok((sha(&bytes), nonzero))
}

fn parameters(bytes: Bytes, template: Option<&Weights>) -> Result<(Ids, Paths)> {
    let input = reader(bytes)?;
    if !input.metadata().is_empty()
        || !input.scalars().is_empty()
        || input.tensor_names().len() != 56
    {
        return Err("model metadata or count".into());
    }
    let mut unique = BTreeSet::new();
    let mut ids = Ids::new();
    let mut paths = Paths::new();
    for t in input.into_tensors().map_err(err)? {
        let path = t.name.clone();
        let id = t.param_id.ok_or("missing model id")?;
        if !unique.insert(id) || ids.insert(path.clone(), id).is_some() {
            return Err("duplicate model id or path".into());
        }
        let shape = match template {
            None => t.shape.to_vec(), // Only for the fixed seed produced below.
            Some(w) => w.paths.get(&path).ok_or("model path")?.shape.clone(),
        };
        let (sha256, _) = values(t, &shape, false)?;
        paths.insert(path, Parameter { shape, sha256 });
    }
    if paths.len() != 56 {
        return Err("missing model path".into());
    }
    Ok((ids, paths))
}

fn identify(m: &Model, paths: Paths) -> Weights {
    Weights {
        model: format!("sha256:{}", checkpoint::weight_hash(m)),
        projection: format!("sha256:{}", Encoder::linear_digest(&m.encoder)),
        paths,
    }
}

// A single seed template per command thread. Validating a staged copy in B
// must not reseed the device or replace the live model between updates.
#[derive(Clone)]
pub(super) struct Seeded {
    pub model: Model,
    pub weights: Weights,
    pub ids: Ids,
}
thread_local! {
    static TEMPLATE: OnceCell<Result<Seeded>> = const { OnceCell::new() };
}
pub(super) fn seeded(d: &Device) -> Result<Seeded> {
    TEMPLATE.with(|cell| {
        cell.get_or_init(|| {
            d.seed(super::super::WEIGHT_SEED);
            let model = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d);
            // Realize all lazy parameters before exporting or opening a world.
            let _ = checkpoint::weight_hash(&model);
            let (ids, paths) = parameters(model_bytes(&model)?, None)?;
            let weights = identify(&model, paths);
            Ok(Seeded {
                model,
                weights,
                ids,
            })
        })
        .clone()
    })
}

pub(super) fn current(model: &Model, bytes: Bytes, ids: &Ids, shape: &Weights) -> Result<Weights> {
    let (found, paths) = parameters(bytes, Some(shape))?;
    if &found != ids {
        return Err("parameter IDs changed".into());
    }
    Ok(identify(model, paths))
}

fn selected(step: Step) -> (&'static str, &'static str, &'static str) {
    match step {
        Step::Fast1 | Step::Fast => ("cells.0.", "cross.0.", "encoder."),
        Step::Mid => ("cells.1.", "cross.1.", "pools.0."),
        Step::Slow => ("cells.2.", "cross.2.", "pools.1."),
    }
}

fn active(step: Step, path: &str) -> bool {
    let (cell, cross, projection) = selected(step);
    [
        cell,
        cross,
        projection,
        "transition.",
        "short.",
        "long.",
        "receipt.",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

pub(super) fn changes(step: Step, before: &Weights, after: &Weights) -> Result<Changes> {
    let (cell, _, projection) = selected(step);
    let projection_weight = format!("{projection}weight");
    let mut changes = Changes::new();
    let mut changed_cell = false;
    let mut changed_projection = false;
    for (path, p) in &before.paths {
        let q = after.paths.get(path).ok_or("missing parameter")?;
        let changed = p.sha256 != q.sha256;
        if p.shape != q.shape || (changed && !active(step, path)) {
            return Err(format!("shape or frozen state changed at {path}"));
        }
        changed_cell |= changed && path.starts_with(cell) && path.ends_with(".weight");
        changed_projection |= changed && path.as_str() == projection_weight;
        changes.insert(path.clone(), changed);
    }
    if before.model == after.model
        || !changed_cell
        || !changed_projection
        || (before.projection != after.projection) != matches!(step, Step::Fast1 | Step::Fast)
    {
        return Err("missing cell or projection update".into());
    }
    Ok(changes)
}

fn moment(
    input: &Reader,
    tensors: &mut BTreeMap<String, burn_pack::Tensor>,
    path: &str,
    id: u64,
    shape: &[usize],
    time: u64,
) -> Result<Moment> {
    if input.metadata().get(&id.to_string()).map(String::as_str) != Some(path) {
        return Err("AdamW path or id".into());
    }
    for (key, value) in [("__rank", shape.len() as u64), ("momentum.time", time)] {
        if input.scalars().get(&format!("{id}.{key}")) != Some(&Scalar::UInt(value)) {
            return Err(format!("AdamW {key}"));
        }
    }
    let mut sha256 = [String::new(), String::new()];
    let mut nonzero = [false; 2];
    for i in 0..2 {
        let t = tensors
            .remove(&format!("{id}.momentum.moment_{}", i + 1))
            .ok_or("missing moment")?;
        if t.param_id != Some(id) {
            return Err("AdamW tensor id".into());
        }
        (sha256[i], nonzero[i]) = values(t, shape, i == 1)?;
    }
    Ok(Moment {
        time,
        sha256,
        nonzero,
    })
}

fn unique_tensors(
    items: impl IntoIterator<Item = burn_pack::Tensor>,
) -> Result<BTreeMap<String, burn_pack::Tensor>> {
    let mut tensors = BTreeMap::new();
    for t in items {
        if tensors.insert(t.name.clone(), t).is_some() {
            return Err("duplicate moment".into());
        }
    }
    Ok(tensors)
}

pub(super) fn moments(bytes: Bytes, step: Step, ids: &Ids, weights: &Weights) -> Result<Moments> {
    let input = reader(bytes.clone())?;
    if input.metadata().len() != 24 || input.scalars().len() != 48 {
        return Err("AdamW metadata".into());
    }
    let time = if step == Step::Fast { 2 } else { 1 };
    let mut tensors = unique_tensors(reader(bytes)?.into_tensors().map_err(err)?)?;
    let mut moments = Moments::new();
    let (cell, _, projection) = selected(step);
    let projection_weight = format!("{projection}weight");
    let mut cell_gradient = false;
    let mut projection_gradient = false;
    for (path, p) in &weights.paths {
        if !active(step, path) {
            continue;
        }
        let id = *ids.get(path).ok_or("unknown AdamW id")?;
        let pair = moment(&input, &mut tensors, path, id, &p.shape, time)?;
        if pair.nonzero == [true, true] {
            cell_gradient |= path.starts_with(cell) && path.ends_with(".weight");
            projection_gradient |= path.as_str() == projection_weight;
        }
        moments.insert(path.clone(), pair);
    }
    if !tensors.is_empty() || moments.len() != 24 {
        return Err("unexpected AdamW state".into());
    }
    if time == 1 && !(cell_gradient && projection_gradient) {
        return Err("initial moment support".into());
    }
    Ok(moments)
}

// The file layer has authenticated these same buffers. Match the trusted
// shape template and run IDs before asking Burn to allocate model storage.
pub(super) fn load(
    seed: &Seeded,
    step: Step,
    ids: &Ids,
    expected: &Weights,
    slots: &Moments,
    model: &[u8],
    adam: &[u8],
) -> Result<(Model, ModuleOptimizer)> {
    if model.len() > 96 << 20 || adam.len() > 160 << 20 {
        return Err("BurnPack size".into());
    }
    let model_bytes_in = Bytes::from_bytes_vec(model.to_vec()).shared();
    let adam_bytes_in = Bytes::from_bytes_vec(adam.to_vec()).shared();
    let (found, paths) = parameters(model_bytes_in.clone(), Some(&seed.weights))?;
    if &found != ids || paths != expected.paths {
        return Err("wrong model IDs or values".into());
    }
    if moments(adam_bytes_in.clone(), step, ids, expected)? != *slots {
        return Err("wrong AdamW moments".into());
    }
    let record = ModuleRecord::from_bytes(model_bytes_in).map_err(err)?;
    let loaded = seed.model.clone().try_load_record(record).map_err(err)?;
    let record = OptimizerRecord::from_bytes(adam_bytes_in).map_err(err)?;
    let opt = AdamWConfig::new().init().load_record(record);
    if identify(&loaded, paths) != *expected {
        return Err("loaded model digest".into());
    }
    reexport(&model_bytes(&loaded)?, model)?;
    reexport(&adam_bytes(&opt)?, adam)?;
    Ok((loaded, opt))
}

fn reexport(bytes: &[u8], original: &[u8]) -> Result<()> {
    if bytes != original {
        return Err("BurnPack re-export".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use burn_pack::Tensor;

    fn tensor(name: &str, id: u64, dims: &[usize], value: f32) -> Tensor {
        Tensor::new(
            name.to_string(),
            DType::F32,
            dims.to_vec(),
            Some(id),
            Bytes::from_bytes_vec(value.to_le_bytes().repeat(dims.iter().product())),
        )
    }

    fn pair() -> Vec<Tensor> {
        [1, 2]
            .into_iter()
            .map(|i| tensor(&format!("7.momentum.moment_{i}"), 7, &[2, 1], 0.5))
            .collect()
    }

    fn check(tensors: Vec<Tensor>, path: &str, rank: u64, time: u64) -> Result<Moment> {
        let bytes = Writer::new(Vec::new())
            .with_metadata("7", path)
            .with_scalar("7.__rank", Scalar::UInt(rank))
            .with_scalar("7.momentum.time", Scalar::UInt(time))
            .into_bytes()
            .map_err(err)?;
        moment(
            &reader(bytes)?,
            &mut unique_tensors(tensors)?,
            "encoder.weight",
            7,
            &[2, 1],
            1,
        )
    }

    #[test]
    fn moment_pair_checks_keys_rank_clock_shape_type_and_finite_values() {
        let path = "encoder.weight";
        assert_eq!(check(pair(), path, 2, 1).unwrap().nonzero, [true, true]);
        assert_eq!(
            check(pair(), "encoder.bias", 2, 1).unwrap_err(),
            "AdamW path or id"
        );
        assert_eq!(check(pair(), path, 3, 1).unwrap_err(), "AdamW __rank");
        assert_eq!(
            check(pair(), path, 2, 2).unwrap_err(),
            "AdamW momentum.time"
        );
        let mut missing = pair();
        missing.pop();
        assert_eq!(check(missing, path, 2, 1).unwrap_err(), "missing moment");
        let mut duplicate = pair();
        duplicate.extend(pair());
        assert_eq!(
            check(duplicate, path, 2, 1).unwrap_err(),
            "duplicate moment"
        );
        let name = "7.momentum.moment_2";
        let mut integer = tensor(name, 7, &[2, 1], 0.5);
        integer.dtype = DType::I32;
        for (bad, reason) in [
            (tensor(name, 8, &[2, 1], 0.5), "AdamW tensor id"),
            (
                tensor(name, 7, &[1, 2], 0.5),
                "tensor dtype, shape or length",
            ),
            (integer, "tensor dtype, shape or length"),
            (
                tensor(name, 7, &[2, 1], -0.1),
                "nonfinite tensor or negative second moment",
            ),
            (
                tensor(name, 7, &[2, 1], f32::NAN),
                "nonfinite tensor or negative second moment",
            ),
            (
                tensor(name, 7, &[2, 1], f32::INFINITY),
                "nonfinite tensor or negative second moment",
            ),
        ] {
            let mut v = pair();
            v[1] = bad;
            assert_eq!(check(v, path, 2, 1).unwrap_err(), reason);
        }
    }

    fn parameters_for_test() -> (Ids, Weights) {
        let mut names = Vec::new();
        for module in [
            "encoder",
            "pools.0",
            "pools.1",
            "transition",
            "short",
            "long",
            "receipt",
            "cross.0",
            "cross.1",
            "cross.2",
        ] {
            for param in ["weight", "bias"] {
                names.push(format!("{module}.{param}"));
            }
        }
        for stage in 0..3 {
            for n in 0..6 {
                for suffix in ["weight", "bias"] {
                    names.push(format!("cells.{stage}.{n}.{suffix}"));
                }
            }
        }
        let ids: Ids = names
            .into_iter()
            .enumerate()
            .map(|(i, p)| (p, i as u64 + 1))
            .collect();
        let paths = ids
            .keys()
            .map(|p| {
                (
                    p.clone(),
                    Parameter {
                        shape: vec![1],
                        sha256: sha(b"before"),
                    },
                )
            })
            .collect();
        (
            ids,
            Weights {
                model: sha(b"initial"),
                projection: sha(b"encoder"),
                paths,
            },
        )
    }

    fn tiny_optimizer(step: Step, ids: &Ids, zero: &str) -> Bytes {
        let time = if step == Step::Fast { 2 } else { 1 };
        let mut tensors = Vec::new();
        for (p, &id) in ids.iter().filter(|(p, _)| active(step, p)) {
            for i in 1..=2 {
                let v = if p.starts_with(zero) && i == 2 {
                    0.
                } else {
                    1.
                };
                tensors.push(tensor(&format!("{id}.momentum.moment_{i}"), id, &[1], v));
            }
        }
        let mut w = Writer::new(tensors);
        for (p, id) in ids.iter().filter(|(p, _)| active(step, p)) {
            w = w
                .with_metadata(&id.to_string(), p)
                .with_scalar(&format!("{id}.__rank"), Scalar::UInt(1))
                .with_scalar(&format!("{id}.momentum.time"), Scalar::UInt(time));
        }
        w.into_bytes().unwrap()
    }

    #[test]
    fn only_the_active_twenty_four_own_moments_and_both_gradients_are_required() {
        let (ids, weights) = parameters_for_test();
        assert_eq!(ids.len(), 56);
        for (step, i, projection) in [
            (Step::Fast1, 0, "encoder.weight"),
            (Step::Fast, 0, "encoder.weight"),
            (Step::Mid, 1, "pools.0.weight"),
            (Step::Slow, 2, "pools.1.weight"),
        ] {
            let entries =
                moments(tiny_optimizer(step, &ids, "none"), step, &ids, &weights).unwrap();
            assert_eq!(entries.len(), 24);
            assert!(entries.contains_key(projection));
            for j in 0..3 {
                assert_eq!(entries.contains_key(&format!("cells.{j}.3.weight")), i == j);
                assert_eq!(entries.contains_key(&format!("cross.{j}.bias")), i == j);
            }
            if step != Step::Fast {
                for zero in [projection, "cells."] {
                    let bad = tiny_optimizer(step, &ids, zero);
                    assert_eq!(
                        moments(bad, step, &ids, &weights).unwrap_err(),
                        "initial moment support"
                    );
                }
            }
            let mut updated = weights.clone();
            updated.model = sha(b"updated");
            updated.paths.get_mut(projection).unwrap().sha256 = sha(b"new projection");
            if i == 0 {
                updated.projection = sha(b"new encoder");
            }
            assert!(changes(step, &weights, &updated).is_err());
            updated
                .paths
                .get_mut(&format!("cells.{i}.0.weight"))
                .unwrap()
                .sha256 = sha(b"new cell");
            assert_eq!(
                changes(step, &weights, &updated)
                    .unwrap()
                    .values()
                    .filter(|&&b| b)
                    .count(),
                2
            );
            let frozen = format!("cross.{}.weight", (i + 1) % 3);
            updated.paths.get_mut(&frozen).unwrap().sha256 = sha(b"frozen");
            assert_eq!(
                changes(step, &weights, &updated).unwrap_err(),
                format!("shape or frozen state changed at {frozen}")
            );
        }
    }

    #[test]
    fn model_requires_complete_paths_unique_ids_and_canonical_length() {
        let (ids, weights) = parameters_for_test();
        let fixture = |id: u64, name: &str, shape: &[usize]| {
            let tensors: Vec<_> = ids
                .iter()
                .map(|(p, &n)| {
                    if n == 1 {
                        tensor(name, id, shape, 0.5)
                    } else {
                        tensor(p, n, &[1], 0.5)
                    }
                })
                .collect();
            Writer::new(tensors).into_bytes().unwrap()
        };
        let first = ids.iter().find(|&(_, id)| *id == 1).unwrap().0;
        let good = fixture(1, first, &[1]);
        assert_eq!(parameters(good.clone(), Some(&weights)).unwrap().0, ids);
        assert_eq!(
            parameters(fixture(2, first, &[1]), Some(&weights)).unwrap_err(),
            "duplicate model id or path"
        );
        assert_eq!(
            parameters(fixture(1, "unknown", &[1]), Some(&weights)).unwrap_err(),
            "model path"
        );
        assert_eq!(
            parameters(fixture(1, first, &[1, 1]), Some(&weights)).unwrap_err(),
            "tensor dtype, shape or length"
        );
        let mut tail = good.to_vec();
        tail.push(0);
        assert_eq!(reexport(&good, &tail).unwrap_err(), "BurnPack re-export");
        assert_eq!(
            reader(Bytes::from_bytes_vec(vec![0; 3])).err().unwrap(),
            "short BurnPack"
        );
    }
}
