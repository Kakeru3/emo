//! Linear direct procedure and observation-only replay from a sealed parent.
//! Numeric records borrowed by the oracles carry no stream or update authority.
use super::{Journal, oracle, pack};
use crate::resident::cohort::{
    GENERATION, Registry, Result, Sample,
    audit::{Input, Outcome, Pair},
    contract::Purpose,
    decode, encode,
    evidence::{self, Archive},
    forecast::{self, ORDER, Walk},
    hash, independent, learn, sha,
    stream::{Cursor, count, usage},
};
use crate::{Forward, Model, Profile, RecurrentPass};
use burn::tensor::Device;
use emo_training_data::{Kind, Observation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod head;
mod observe;
mod permit;
#[cfg(test)]
mod tests;

const WIDTH: usize = 2064;
const START: u64 = 1191;
const LAST: u64 = 1202;
const END: u64 = LAST + 10;
const SUPPORT: [u64; 4] = [12, 11, 12, 11];
type Body = [Option<u16>; 2];

fn body(obs: &Observation) -> Body {
    [obs.nutrition, obs.fatigue]
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Line {
    pub(super) w: Vec<u32>,
    pub(super) m: Vec<u32>,
    pub(super) v: Vec<u32>,
    pub(super) k: u64,
}

#[derive(Serialize, PartialEq, Eq, Debug)]
pub(super) struct Head {
    pub(super) rows: [Line; 4],
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq, Debug)]
pub(super) struct Change {
    pub(super) delta: u64,
    pub(super) raw: u64,
    pub(super) position: &'static str,
    pub(super) clipped: u64,
}

#[derive(Serialize, PartialEq, Eq, Debug)]
pub(super) struct Reading {
    pub(super) tick: u64,
    pub(super) age: Option<u8>,
    pub(super) phi: [Vec<u32>; 2],
    pub(super) changes: [[Option<Change>; 2]; 2],
    pub(super) values: [Vec<u32>; 2],
}

#[derive(Serialize)]
pub(super) struct Stats {
    pub(super) valid: [u64; 4],
    pub(super) missing_x: [u64; 4],
    pub(super) missing_y: [u64; 4],
    pub(super) n: u64,
    pub(super) mean: Option<u64>,
    pub(super) q: [Vec<u64>; 4],
}

// There are exactly two callers of bind. The direct path borrows valid()
// from fit. The other path borrows the verified BPK reconstruction.
struct Parent<'a> {
    registry: &'a Registry,
    model: &'a Model,
    summary: &'a Value,
    identity: Value,
}

impl<'a> Parent<'a> {
    fn bind(
        registry: &'a Registry,
        model: &'a Model,
        summary: &'a Value,
        journal: &Journal,
    ) -> Result<Self> {
        let identity = Self::identity(registry, summary, journal)?;
        let this = Self {
            registry,
            model,
            summary,
            identity,
        };
        this.check(journal)?;
        Ok(this)
    }

    fn identity(registry: &Registry, summary: &Value, journal: &Journal) -> Result<Value> {
        Ok(json!({
            "procedure":"emo.c040.cohort.action.v1", "generation":GENERATION,
            "run":journal.run(), "registration":journal.registration(),
            "registry":registry.digest(), "input":registry.input_schema_digest(),
            "fit":{"origin":registry.entry(Kind::Long,0)?,"window":[1,200],"updates":1},
            "parent":journal.receipt("parent")?, "identity":journal.receipt("parent-id")?,
            "model":summary["model"], "projection":summary["projection"],
            "pack":summary["sha256"], "summary":hash(summary)?,
            "read":registry.entry(Kind::Long,5)?, "normal":[1,END],
            "origins":[START,LAST], "order":ORDER, "request_ticks":[1,1],
            "ordinary_ticks":[2,10], "endpoint":10
        }))
    }

    fn check(&self, journal: &Journal) -> Result<()> {
        journal.guard()?;
        if self.identity != Self::identity(self.registry, self.summary, journal)?
            || journal.get("parent-id")? != encode(self.summary)?
            || self.model.encoder.weight.val().is_autodiff()
        {
            return Err("altered frozen parent or origin".into());
        }
        pack::check(self.model, self.summary)
    }
}

// In restore these are opaque, externally pinned receipt identifiers only.
// No forecast, branch result or teacher is loaded to build the comparison.
fn lineage(journal: &Journal) -> Result<Value> {
    let mut order = Vec::new();
    for tick in START..=LAST {
        order.push(json!([
            tick,
            journal.receipt(&format!("issue-{tick}"))?,
            journal.receipt(&format!("result-{tick}"))?
        ]));
    }
    Ok(json!({
        "initial":journal.receipt("h0")?, "permit":journal.receipt("permit")?,
        "records":order, "consumed_1197":journal.receipt("anchor")?,
        "verified":journal.receipt("checked")?, "update":journal.receipt("update")?,
        "permit_uses":1, "batch":1, "valid":SUPPORT, "n":46
    }))
}

impl Head {
    fn snapshot(&self, identity: &Value, trained: Option<&Value>) -> Result<Vec<u8>> {
        let generation = u64::from(trained.is_some());
        self.check(generation)?;
        encode(&json!({
            "schema":"emo.c040.cohort.action.head.v1","source":identity,
            "generation":generation,"update":trained, "can_resume":false,
            "order":["EN","EF","RN","RF"],"shape":[4,WIDTH],
            "storage":"w,m,v f32 bits; k u64", "accumulation":"f64",
            "features":"bias, N, mask N, F, mask F, age[0..9,unknown], T/2048",
            "read":"known x: clamp(x+w.phi,0,1); else parent",
            "loss":"mean Huber(w.phi-(y-x),1) over all complete axes",
            "adamw":{"lr":0.001_f64.to_bits(),"beta1":0.9_f64.to_bits(),
                "beta2":0.999_f64.to_bits(),"epsilon":1e-8_f64.to_bits(),
                "decay":0.01_f64.to_bits(),"clock":"per supported row"},
            "rows":self.rows,"state":hash(self)?
        }))
    }

    fn load(raw: &[u8], identity: &Value, trained: Option<&Value>) -> Result<Self> {
        let wire: Value = decode(raw)?;
        let rows =
            serde_json::from_value(wire["rows"].clone()).map_err(crate::resident::cohort::err)?;
        let head = Self { rows };
        if head.snapshot(identity, trained)? != raw {
            return Err("head metadata, origin, lineage or state".into());
        }
        Ok(head)
    }
}

fn teachers(
    registry: &Registry,
    rows: &[emo_training_data::Row],
    summary: &Value,
    labels: &[[Option<u32>; 30]],
    journal: &Journal,
) -> Result<Value> {
    let mut observation = registry.observations(registry.entry(Kind::Long, 0)?)?;
    let mut samples = Vec::with_capacity(36_200);
    for tick in 1_u64..=36_200 {
        if tick.is_multiple_of(1000) {
            journal.guard()?;
        }
        let sample = observation
            .read()?
            .ok_or("teacher verification ended early")?;
        if sample.tick != tick {
            return Err("teacher observer clock".into());
        }
        samples.push(sample);
    }
    oracle::teachers(&samples, rows, &summary["denominators"], labels)
}

// For zero initialization the exact first AdamW coefficient magnitude
// is bounded by the learning rate. Record the resulting real-arithmetic
// envelope separately from the measurement with stored f32 coefficients.
fn first_step(before: &Reading, after: &Reading) -> Value {
    let norm = before.phi.each_ref().map(|row| {
        row.iter()
            .map(|&v| f64::from(f32::from_bits(v)).abs())
            .sum::<f64>()
    });
    json!({"tick":before.tick,"feature_l1_f64_bits":norm.map(f64::to_bits),
        "ideal_abs_delta_limit_f64_bits":norm.map(|s| (s * 0.001).to_bits()),
        "measured_delta_f64_bits":after.changes.map(|axes| axes.map(|c| c.map(|v| v.delta)))})
}

pub(super) fn direct(
    registry: &Registry,
    archive: &mut Archive,
    journal: &mut Journal,
) -> Result<Value> {
    if !journal.is_direct() {
        return Err("fit requires direct role".into());
    }
    journal.check()?;
    let (frozen, rows) = learn::fit(registry, archive)?;
    journal.phase("fit")?;
    frozen.check(registry)?;
    let (raw, summary, labels) = pack::seal(&frozen, archive, &rows)?;
    let verified = teachers(registry, &rows, &summary, &labels, journal)?;
    drop((rows, labels));
    journal.phase("teacher")?;
    archive.record("teachers", verified)?;
    archive.check()?;
    journal.put("parent", &raw)?;
    drop(raw);
    journal.put("parent-id", &encode(&summary)?)?;
    let parent = Parent::bind(registry, frozen.model(), &summary, journal)?;
    let h0 = Head::zero();
    journal.put("h0", &h0.snapshot(&parent.identity, None)?)?;
    let mut grant = permit::Grant::new(&parent, &h0, journal)?;
    let recorded = observe::direct(&parent, &h0, &mut grant, archive, journal)?;
    journal.phase("observed")?;

    let walk = &recorded.walk;
    let reversed = forecast::replay(
        registry,
        registry.entry(Kind::Long, 5)?,
        &frozen,
        walk,
        archive,
    )?;
    journal.phase("replay")?;
    let ordinary = independent::observed(
        &walk.inputs,
        &walk.pairs,
        &walk.outcomes,
        &reversed,
        parent.model,
        &walk.original,
    )?;
    let additional = oracle::issued(
        &walk.inputs,
        &walk.pairs,
        &walk.outcomes,
        &h0,
        &recorded.before,
    )?;
    let verification = json!({"ordinary":ordinary,"head":additional});
    let checked = archive
        .record("forecast-checked", verification.clone())?
        .binding();
    let verification = encode(&json!({"archive":checked,"observed":verification}))?;
    let receipt = journal.put("checked", &verification)?;
    let (stats, h1, uses) = grant.learn(&recorded, archive, journal, &verification, &receipt)?;
    journal.phase("update")?;
    let after = recorded.read_again(&h1)?;
    let tested = oracle::updated(
        &walk.inputs,
        &walk.pairs,
        &walk.outcomes,
        &stats,
        &h1,
        &after,
    )?;
    let comparison = recorded.comparison(&h0, &h1, &after)?;
    // Record the complete post-fit readings separately from their immutable
    // pre-outcome originals. The features stay in those original issues.
    let post = after
        .iter()
        .map(|r| -> Result<Value> {
            Ok(json!({"tick":r.tick,"age":r.age,"features":hash(&r.phi)?,
            "changes":r.changes,"values":r.values}))
        })
        .collect::<Result<Vec<_>>>()?;
    let update = json!({
        "checked":receipt,"permit":journal.receipt("permit")?,
        "permit_count":1,"uses":uses,
        "statistics":stats,"oracle":tested,"clocks":h1.clocks(),"state":hash(&h1)?,
        "before":hash(&h0)?,"usage":usage(),"post":post,
        "first_origin":first_step(&recorded.before[0],&after[0])
    });
    journal.put("update", &encode(&update)?)?;
    let saved = h1.snapshot(&parent.identity, Some(&lineage(journal)?))?;
    let last = journal.put("h1", &saved)?;
    archive.record(
        "learned",
        json!({"update":journal.receipt("update")?,
        "head":last,"counts":comparison["counts"],"comparison":hash(&comparison)?}),
    )?;
    if journal.get("h1")? != saved || journal.get("h0")? != h0.snapshot(&parent.identity, None)? {
        return Err("loss of head original".into());
    }
    parent.check(journal)?;
    frozen.check(registry)?;
    archive.check()?;
    journal.check()?;
    Ok(comparison)
}

pub(super) fn restore(registry: &Registry, journal: &mut Journal) -> Result<Value> {
    if journal.is_direct() {
        return Err("reconstruction requires restore role".into());
    }
    journal.check()?;
    let summary = decode(&journal.get("parent-id")?)?;
    let model = pack::restore(&journal.get("parent")?, &summary)?;
    let parent = Parent::bind(registry, &model, &summary, journal)?;
    let h0 = Head::load(&journal.get("h0")?, &parent.identity, None)?;
    let h1 = Head::load(
        &journal.get("h1")?,
        &parent.identity,
        Some(&lineage(journal)?),
    )?;
    let comparison = observe::restore(&parent, &h0, &h1, journal)?;
    parent.check(journal)?;
    journal.check()?;
    Ok(comparison)
}
