//! CPU-only software verification of a new, jointly trained single-pass parent.
//! Pin [Registration] and keep each [Receipts] update outside its run directory.
//! The designated sealed series alone can yield a [Frozen] model.
mod archive;
mod learning;
mod packs;
mod protocol;
#[cfg(test)]
mod tests;

use crate::{Forward, Model, Profile, bounded, checkpoint, training};
use burn::{
    module::Module,
    nn::LinearConfig,
    optim::{AdamWConfig, ModuleOptimizer},
    tensor::Device,
};
use cycle_encoder::{
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{Kind, Spec, Split};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

pub use protocol::{
    Binding, Digests, Evidence, Probe, Receipts, Registration, Series, WindowEvidence,
};

type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", cycle_encoder::sha(bytes))
}

fn json<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(err)
}

// New envelope documents have a single compact, sorted-key representation.
// The pre-existing source and forward records keep their original encodings.
fn envelope<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    json(&serde_json::to_value(value).map_err(err)?)
}

fn decode<T: serde::de::DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T> {
    let value = serde_json::from_slice(bytes).map_err(err)?;
    if envelope(&value)? != bytes {
        return Err("noncanonical envelope".into());
    }
    Ok(value)
}

/// A verified, inference-only model. No training state or recurrent history is exposed.
pub struct Frozen {
    model: Model,
    registration: Registration,
    receipts: Receipts,
    evidence: Evidence,
}

impl Frozen {
    pub fn model(&self) -> &Model {
        &self.model
    }
    pub fn registration(&self) -> &Registration {
        &self.registration
    }
    pub fn receipts(&self) -> &Receipts {
        &self.receipts
    }
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }
}
