//! The optimizer keys are run-local IDs. Join them to model paths before
//! interpreting slots, and verify the entire join before Burn loads records.
use super::*;
use burn::{optim::OptimizerRecord, store::ModuleRecord};
use burn_pack::{Bytes, DType, Reader, Scalar, Writer};
use protocol::{Digests, SEED};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Parameter {
    id: u64,
    shape: Vec<usize>,
    adam: bool,
}

pub(super) type Layout = BTreeMap<String, Parameter>;
type Hashes = BTreeMap<String, String>;

fn active(path: &str) -> bool {
    [
        "encoder.",
        "cells.0.",
        "cross.0.",
        "transition.",
        "short.",
        "long.",
        "receipt.",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

fn raw_reader(bytes: Bytes) -> Result<Reader> {
    let header = bytes
        .get(..burn_pack::HEADER_SIZE)
        .ok_or("truncated BurnPack")?;
    let header = burn_pack::Header::from_bytes(header).map_err(err)?;
    if header.version != 1 || header.metadata_size > 65536 {
        return Err("unsupported BurnPack version or metadata length".into());
    }
    Reader::from_bytes(bytes).map_err(err)
}

// Only called on Burn-produced records, never on unchecked external shapes.
// Sorting makes padding, offsets, order and the complete metadata reproducible.
fn sorted(bytes: Bytes) -> Result<Bytes> {
    let reader = raw_reader(bytes)?;
    let metadata = reader.metadata().clone();
    let scalars = reader.scalars().clone();
    let mut out = Writer::new(reader.into_tensors().map_err(err)?);
    for (key, value) in metadata {
        out = out.with_metadata(&key, &value);
    }
    for (key, value) in scalars {
        out = out.with_scalar(&key, value);
    }
    out.into_bytes().map_err(err)
}

pub(super) fn encode_model(model: &Model) -> Result<Bytes> {
    sorted(model.clone().into_record().into_bytes().map_err(err)?)
}

pub(super) fn encode_adam(opt: &ModuleOptimizer) -> Result<Bytes> {
    sorted(opt.into_bytes().map_err(err)?)
}

fn values(tensor: burn_pack::Tensor, shape: &[usize], second: bool) -> Result<(String, bool)> {
    if tensor.dtype != DType::F32
        || tensor.shape.to_vec() != shape
        || tensor.byte_len() != shape.iter().product::<usize>() * 4
    {
        return Err(format!("dtype/shape/size mismatch at {}", tensor.name));
    }
    let bytes = tensor.into_bytes().map_err(err)?;
    let mut nonzero = false;
    for bits in bytes.as_chunks::<4>().0 {
        let v = f32::from_le_bytes(*bits);
        if !v.is_finite() {
            return Err("nonfinite tensor value".into());
        }
        if second && v < 0. {
            return Err("negative second moment".into());
        }
        nonzero |= v != 0.;
    }
    Ok((sha(&bytes), nonzero))
}

fn inspect_model(bytes: Bytes, template: Option<&Seeded>) -> Result<(Layout, Hashes)> {
    let reader = raw_reader(bytes)?;
    if !reader.metadata().is_empty()
        || !reader.scalars().is_empty()
        || reader.tensor_names().len() != 56
    {
        return Err("unexpected model metadata or path count".into());
    }
    let mut layout = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut hashes = BTreeMap::new();
    for tensor in reader.into_tensors().map_err(err)? {
        let path = tensor.name.clone();
        let id = tensor.param_id.ok_or("missing model ID")?;
        if !ids.insert(id) {
            return Err("duplicate model ID".into());
        }
        let shape = if let Some(seed) = template {
            seed.layout
                .get(&path)
                .ok_or("unknown model path")?
                .shape
                .clone()
        } else {
            // Only the in-process, fixed model supplies the expected shapes.
            tensor.shape.to_vec()
        };
        let (hash, _) = values(tensor, &shape, false)?;
        let adam = active(&path);
        if !adam && template.is_some_and(|seed| seed.hashes.get(&path) != Some(&hash)) {
            return Err(format!("inactive parameter changed at {path}"));
        }
        hashes.insert(path.clone(), hash);
        layout.insert(path, Parameter { id, shape, adam });
    }
    if layout.values().filter(|p| p.adam).count() != 24 {
        return Err("unexpected trainable path count".into());
    }
    Ok((layout, hashes))
}

fn digests(model: &Model, layout: &Layout, hashes: &Hashes) -> Result<Digests> {
    let paths: BTreeMap<_, _> = layout
        .iter()
        .map(|(name, p)| (name, (&p.shape, &hashes[name])))
        .collect();
    Ok(Digests {
        weights: format!("sha256:{}", checkpoint::weight_hash(model)),
        projection: format!("sha256:{}", Encoder::linear_digest(&model.encoder)),
        per_path: sha(&envelope(&paths)?),
    })
}

pub(super) struct Seeded {
    pub model: Model,
    pub initial: Digests,
    pub layout: Layout,
    hashes: Hashes,
}

impl Seeded {
    pub fn new(d: &Device) -> Result<Self> {
        d.seed(SEED);
        let model = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d);
        // Force every lazy parameter in ModuleVisitor order before source creation.
        let _ = checkpoint::weight_hash(&model);
        let (layout, hashes) = inspect_model(encode_model(&model)?, None)?;
        let initial = digests(&model, &layout, &hashes)?;
        Ok(Self {
            model,
            initial,
            layout,
            hashes,
        })
    }
}

pub(super) struct Moments {
    pub count: usize,
    pub digest: String,
    pub projection_nonzero: [bool; 2],
}

fn inspect_adam(bytes: Bytes, layout: &Layout, time: u64) -> Result<Moments> {
    if !matches!(time, 1 | 2) {
        return Err("invalid AdamW clock".into());
    }
    let reader = raw_reader(bytes)?;
    let paths = reader.metadata().clone();
    let scalars = reader.scalars().clone();
    let mut tensors: BTreeMap<_, _> = reader
        .into_tensors()
        .map_err(err)?
        .into_iter()
        .map(|t| (t.name.clone(), t))
        .collect();
    let mut moments = BTreeMap::new();
    let mut projection_nonzero = [false; 2];
    for (path, p) in layout.iter().filter(|(_, p)| p.adam) {
        let id = p.id;
        if paths.get(&id.to_string()) != Some(path) {
            return Err(format!("AdamW ID/path mismatch at {path}"));
        }
        for (key, expect) in [("__rank", p.shape.len() as u64), ("momentum.time", time)] {
            if scalars.get(&format!("{id}.{key}")) != Some(&Scalar::UInt(expect)) {
                return Err(format!("AdamW {key} mismatch at {path}"));
            }
        }
        let mut pair = [String::new(), String::new()];
        for (i, hash) in pair.iter_mut().enumerate() {
            let tensor = tensors
                .remove(&format!("{id}.momentum.moment_{}", i + 1))
                .ok_or("missing AdamW moment")?;
            if tensor.param_id != Some(id) {
                return Err("AdamW moment ID mismatch".into());
            }
            let (digest, nonzero) = values(tensor, &p.shape, i == 1)?;
            if path == "encoder.weight" {
                projection_nonzero[i] = nonzero;
            }
            *hash = digest;
        }
        moments.insert(path, (&p.shape, time, pair));
    }
    if moments.len() != 24 || paths.len() != 24 || scalars.len() != 48 || !tensors.is_empty() {
        return Err("unexpected AdamW path, moment or metadata".into());
    }
    if time == 1 && projection_nonzero != [true, true] {
        return Err("missing projection gradient".into());
    }
    Ok(Moments {
        count: moments.len(),
        digest: sha(&envelope(&moments)?),
        projection_nonzero,
    })
}

pub(super) struct Loaded {
    pub model: Model,
    pub opt: ModuleOptimizer,
    pub current: Digests,
    pub moments: Moments,
}

// The caller has already authenticated these exact byte buffers. No file is
// reopened for either record. A sorted re-export also rejects extra metadata,
// padding, duplicate map keys and trailing bytes ignored by a permissive parser.
pub(super) fn load(
    seed: &Seeded,
    expected: &Layout,
    time: u64,
    model_bytes: Vec<u8>,
    adam_bytes: Vec<u8>,
) -> Result<Loaded> {
    let model_bytes = Bytes::from_bytes_vec(model_bytes).shared();
    let adam_bytes = Bytes::from_bytes_vec(adam_bytes).shared();
    let (layout, hashes) = inspect_model(model_bytes.clone(), Some(seed))?;
    if &layout != expected {
        return Err("model layout or ID mismatch".into());
    }
    let moments = inspect_adam(adam_bytes.clone(), &layout, time)?;
    let record = ModuleRecord::from_bytes(model_bytes.clone()).map_err(err)?;
    let model = seed.model.clone().try_load_record(record).map_err(err)?;
    let adam = OptimizerRecord::from_bytes(adam_bytes.clone()).map_err(err)?;
    let opt = AdamWConfig::new().init().load_record(adam);
    if encode_model(&model)?[..] != model_bytes[..] || encode_adam(&opt)?[..] != adam_bytes[..] {
        return Err("noncanonical or changed BurnPack after load".into());
    }
    let current = digests(&model, &layout, &hashes)?;
    Ok(Loaded {
        model,
        opt,
        current,
        moments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_slot_names_are_strict_before_record_loading() {
        let layout = BTreeMap::from([(
            "encoder.weight".into(),
            Parameter {
                id: 7,
                shape: vec![32, 128],
                adam: true,
            },
        )]);
        let bytes = Writer::new(vec![])
            .with_metadata("7", "encoder.weight")
            .with_scalar("7.__rank", Scalar::UInt(2))
            .with_scalar("7.momentum.time", Scalar::UInt(1))
            .into_bytes()
            .unwrap()
            .shared();
        for (time, reason) in [
            (0, "clock"),
            (1, "missing AdamW moment"),
            (2, "momentum.time"),
            (3, "clock"),
        ] {
            let e = inspect_adam(bytes.clone(), &layout, time).err().unwrap();
            assert!(e.contains(reason), "{e}");
        }
        assert!(active("encoder.weight") && active("cells.0.new_gate.hidden_transform.bias"));
        assert!(!active("pools.0.bias") && !active("cells.1.new_gate.hidden_transform.bias"));
    }
}
