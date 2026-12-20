//! A prospective observer-bound training cohort. [Registry] authorizes
//! reading Train. [verify_v1] owns the original one-window and two-request
//! experiment. [stages] has its own staged training and observation procedure.
//! Callers cannot supply a teacher, predictor or partial world.
mod audit;
mod contract;
mod evidence;
mod forecast;
mod independent;
mod input;
mod learn;
mod run;
pub mod stages;
mod stream;
#[cfg(test)]
mod tests;
mod world;

pub use audit::{Entry, Facts, Rule, Sample, Trace};
pub use contract::Registry;
pub use forecast::action;
pub use run::verify_v1;
pub use stream::{Observations, Rows};

use serde::{Serialize, de::DeserializeOwned};

const GENERATION: &str = "emo.c040.cohort.train.v1";
const DATA_SEED: u64 = 481027;
const WEIGHT_SEED: u64 = 481028;
const SOFTWARE: &str = "software_verification";
const CONFIG: &[u8] = include_bytes!("../../profiles/cohort-train-v1.json");
const CAP: usize = 1 << 20;
type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", cycle_encoder::sha(bytes))
}
fn bounded(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > CAP {
        return Err("invalid record length".into());
    }
    Ok(())
}
fn encode<T: Serialize>(record: &T) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(record).map_err(err)?;
    value.sort_all_objects();
    let raw = serde_json::to_vec(&value).map_err(err)?;
    bounded(&raw)?;
    Ok(raw)
}
fn decode<T: Serialize + DeserializeOwned>(raw: &[u8]) -> Result<T> {
    bounded(raw)?;
    let result = serde_json::from_slice(raw).map_err(err)?;
    if encode(&result)? != raw {
        return Err("noncanonical record".into());
    }
    Ok(result)
}
fn hash<T: Serialize>(value: &T) -> Result<String> {
    Ok(sha(&encode(value)?))
}
