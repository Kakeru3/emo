use crate::{Result, issuer::Publication, verbal};
use emo_contracts::Contracts;
use language_worker::Job;
use postgres::GenericClient;
use serde_json::Value;

/// A publication selected from the caller's own committed episode records.
pub struct Authorized {
    material: Value,
    job: Job,
}
impl Authorized {
    pub fn load(db: &mut impl GenericClient, rev: i64, c: &Contracts) -> Result<Self> {
        let source = Publication::load(db, rev)?;
        let material = source.material(c)?;
        let job = source.authorize(c, &material)?;
        Ok(Self { material, job })
    }
    pub fn material(&self) -> &Value {
        &self.material
    }
    pub fn job(&self) -> &Job {
        &self.job
    }
    pub fn archive(&self, c: &Contracts, outcome: &Value) -> Result<(Value, Option<String>)> {
        verbal::archive(c, &self.job, &self.material, outcome)
    }
    pub fn verify_saved(
        &self,
        c: &Contracts,
        bytes: Vec<u8>,
        sentence: Option<String>,
    ) -> Result<Value> {
        verbal::reuse_or_issue(
            c,
            &self.job,
            &self.material,
            Some((bytes, sentence)),
            || Err("expected saved publication".into()),
        )
    }
}
