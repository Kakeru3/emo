//! One actual fast TBPTT window. Labels and the encoded tensor come from the
//! same checked step. An audit copy of a tensor never becomes a model input.
use super::{
    Registry, Result, WEIGHT_SEED,
    contract::Purpose,
    err,
    evidence::{self, Archive},
    hash, independent, sha,
    stream::{Cursor, count},
};
use crate::{Forward, Model, Profile, RATES, TAU_SECONDS, bounded, checkpoint, training};
use burn::{
    module::Module,
    nn::LinearConfig,
    optim::{AdamWConfig, ModuleOptimizer},
    tensor::Device,
};
use burn_pack::{DType, Reader, Scalar};
use cycle_encoder::model::Encoder;
use emo_training_data::{HORIZONS, Kind, Row};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Serialize, PartialEq, Eq)]
struct Weights {
    model: String,
    projection: String,
    fast: String,
    table: BTreeMap<String, (Vec<usize>, String)>,
}
fn tensor_info(t: burn_pack::Tensor, second: bool) -> Result<(String, bool)> {
    if t.dtype != DType::F32 || t.byte_len() != t.shape.to_vec().iter().product::<usize>() * 4 {
        return Err("weight tensor layout".into());
    }
    let bytes = t.into_bytes().map_err(err)?;
    let mut nonzero = false;
    for &bits in bytes.as_chunks::<4>().0 {
        let v = f32::from_le_bytes(bits);
        if !v.is_finite() || (second && v < 0.) {
            return Err("nonfinite weight or invalid moment".into());
        }
        nonzero |= v != 0.;
    }
    Ok((sha(&bytes), nonzero))
}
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
impl Weights {
    fn read(m: &Model) -> Result<Self> {
        // Realize lazy parameters in the same visitor order for all runs.
        let model = format!("sha256:{}", checkpoint::weight_hash(m));
        let projection = format!("sha256:{}", Encoder::linear_digest(&m.encoder));
        let reader =
            Reader::from_bytes(m.clone().into_record().into_bytes().map_err(err)?).map_err(err)?;
        let mut table = BTreeMap::new();
        for t in reader.into_tensors().map_err(err)? {
            let shape = t.shape.to_vec();
            if table
                .insert(t.name.clone(), (shape, tensor_info(t, false)?.0))
                .is_some()
            {
                return Err("duplicate parameter".into());
            }
        }
        let cells: Vec<_> = table
            .iter()
            .filter(|(path, _)| path.starts_with("cells.0."))
            .collect();
        if cells.len() != 12
            || table.len() != 56
            || table.keys().filter(|p| active(p)).count() != 24
        {
            return Err("Full model paths".into());
        }
        Ok(Self {
            model,
            projection,
            fast: hash(&cells)?,
            table,
        })
    }
    fn updated(&self, after: &Self) -> Result<()> {
        for (path, (shape, digest)) in &self.table {
            let (s, d) = after.table.get(path).ok_or("weight disappeared")?;
            if shape != s || (!active(path) && digest != d) {
                return Err(format!("inactive or reshaped parameter {path}"));
            }
        }
        if self.model == after.model
            || self.projection == after.projection
            || self.fast == after.fast
        {
            return Err("no real projection or fast update".into());
        }
        Ok(())
    }
    fn moments(&self, opt: &ModuleOptimizer) -> Result<Value> {
        // An actual nonzero first and second Adam moment excludes a change
        // solely from weight decay in the learned projection.
        let reader = Reader::from_bytes(opt.into_bytes().map_err(err)?).map_err(err)?;
        let paths = reader.metadata().clone();
        let scalars = reader.scalars().clone();
        let mut table = BTreeMap::new();
        for tensor in reader.into_tensors().map_err(err)? {
            let id = tensor.param_id.ok_or("moment id")?.to_string();
            let name = paths.get(&id).ok_or("moment without path")?;
            let (shape, _) = self.table.get(name).ok_or("unknown moment")?;
            let moment = if tensor.name == format!("{id}.momentum.moment_1") {
                1
            } else if tensor.name == format!("{id}.momentum.moment_2") {
                2
            } else {
                return Err("moment name".into());
            };
            if !active(name)
                || tensor.shape.to_vec() != *shape
                || scalars.get(&format!("{id}.momentum.time")) != Some(&Scalar::UInt(1))
            {
                return Err("unexpected optimizer state".into());
            }
            let (digest, nonzero) = tensor_info(tensor, moment == 2)?;
            if table
                .insert(format!("{name}/{moment}"), (digest, nonzero))
                .is_some()
            {
                return Err("duplicate moment".into());
            }
        }
        if table.len() != 48 || paths.len() != 24 || scalars.len() != 48 {
            return Err("missing moment".into());
        }
        Ok(json!({"steps":1,"moments":table}))
    }
}

pub(super) fn forward(f: &Forward, tick: u64) -> Result<Value> {
    let s = f.save();
    for (h, n) in s.h.iter().zip(Profile::Full.dims()) {
        if h.len() != n || h.iter().any(|x| !x.is_finite()) {
            return Err("hidden shape or value".into());
        }
    }
    let mut remaining = [0; 2];
    for (i, p) in s.pools.iter().enumerate() {
        if p.width != 512
            || p.period != RATES[i + 1]
            || p.count != tick as usize % p.period
            || p.counts.iter().sum::<usize>() != p.count
        {
            return Err("pool clock".into());
        }
        for row in [&p.sum, &p.max, &p.last]
            .into_iter()
            .chain(p.quarter.iter())
        {
            if row.len() != p.width || row.iter().any(|v| !v.is_finite()) {
                return Err("pool value".into());
            }
        }
        remaining[i] = p.count;
    }
    if tick < 600 && s.h[2].iter().any(|x| x.to_bits() != 0) {
        return Err("early slow update".into());
    }
    Ok(
        json!({"tick":tick,"remaining":remaining,"due":RATES.map(|n|tick/n as u64),"state":evidence::bits(&s)?}),
    )
}

pub(super) struct Frozen {
    model: Model,
    weights: Weights,
    registry: String,
}
impl Frozen {
    pub(super) fn model(&self) -> &Model {
        &self.model
    }
    pub(super) fn digest(&self) -> &str {
        &self.weights.model
    }
    pub(super) fn check(&self, r: &Registry) -> Result<()> {
        if self.registry != r.digest()
            || self.model.encoder.weight.val().is_autodiff()
            || Weights::read(&self.model)? != self.weights
        {
            return Err("frozen parent differs from update".into());
        }
        Ok(())
    }
}

pub(super) fn fit(registry: &Registry, archive: &mut Archive) -> Result<(Frozen, Vec<Row>)> {
    let id = registry.entry(Kind::Long, 0)?;
    let ticket = registry.issue(id, Purpose::Fit)?;
    let d = &Device::flex().autodiff();
    d.seed(WEIGHT_SEED);
    let m = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d);
    let mut f = Forward::new(Profile::Full, d);
    let before = Weights::read(&m)?;
    let mut opt = AdamWConfig::new().init();
    let mut rows = Vec::with_capacity(200);
    let mut inputs = Vec::with_capacity(200);
    let mut groups = [0_u64; 3];
    archive.record("fit-open",json!({"ticket":ticket,"initial":before,"empty":forward(&f,0)?,
        "losses":training::LOSS_NAMES,"weights":training::LOSS_WEIGHTS.map(f32::to_bits),
        "lr_f64_bits":training::LR.to_bits(),"tau_seconds":TAU_SECONDS.map(|s|s as u64),"rates":RATES,
        "targets":"observed action(t), ordinary observations(t+h). No training on requested action(t+1)"
    }))?;
    let mut stream = Cursor::open(ticket)?;
    let iter=(1..=200).map(|tick|{
        let (sample,row,(input,x,evidence))=stream.advance(|history,s|{
            let (input,x)=history.project(s,history.slots(s)?,&m.encoder,d)?;
            let evidence=evidence::input(&input,history)?;
            Ok((input,x,evidence))
        })?.ok_or("short window")?;
        let row=row.ok_or("missing window label")?;
        if row.tick!=tick || row.sim_ms!=100*tick || row.input!=sample.obs ||
            row.future.iter().zip(HORIZONS).any(|(target,h)|target.offset_ticks!=h || target.observed.is_none()){
            return Err("misaligned training label".into())
        }
        for (n,due) in groups.iter_mut().zip([true,row.mid_update,row.slow_update]){*n+=u64::from(due)}
        let labels=training::targets(&row).map(|v|v.map(f32::to_bits));
        archive.record("fit-input",json!({"parent":id.id,"row":row,"labels":labels,"input":evidence,"state":stream.state()?}))?;
        rows.push(row.clone());
        inputs.push(input);
        Ok((row,Some(x)))
    });
    let (after, u) =
        training::train_with_readout(m.clone(), &mut opt, &mut f, iter, 0, d, bounded::readout)?;
    count(|c| c.gradient_steps += u64::from(u.optimizer_step));
    if groups != [200, 20, 0]
        || u.end_tick != 200
        || u.rows != 200
        || !u.optimizer_step
        || u.counts.contains(&0)
        || !u.loss.is_some_and(|loss| loss.is_finite() && loss >= 0.)
    {
        return Err("incomplete one-window update".into());
    }
    let updated = Weights::read(&after)?;
    before.updated(&updated)?;
    let optimizer = updated.moments(&opt)?;
    let independent = independent::trained(&rows, &inputs, &u, &m.encoder)?;
    let state = forward(&f, 200)?;
    archive.record("fit-step",json!({"parent":id.id,"due":groups,"optimizer":optimizer,"weights":updated,
        "forward":state,"loss_bits":u.loss.map(f32::to_bits),"denominators":u.counts,"independent":independent}))?;
    let frozen = Frozen {
        model: after.valid(),
        weights: updated,
        registry: registry.digest().into(),
    };
    frozen.check(registry)?;
    archive.record(
        "frozen",
        json!({"weights":frozen.digest(),"additional_steps":0}),
    )?;
    Ok((frozen, rows))
}
