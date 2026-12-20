//! Fixed, single-operation processes for Long 0. Keep the issued digest
//! separately and pass it to the next process. See cohort-stages-v1.md.
//! Every operation checks the same implementation and execution profile.
mod cli;
mod engine;
mod independent;
mod infer;
mod packs;
mod protocol;
mod storage;
mod stream;
mod supervisor;

use super::{Registry, Result, decode, encode, err, hash, sha};
use protocol::{Context, Identity, Operation, Reply};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

type Files = BTreeMap<String, Vec<u8>>;
const STEPS: [Step; 4] = [Step::Fast1, Step::Fast, Step::Mid, Step::Slow];
const CANDIDATES: [Step; 3] = [Step::Fast, Step::Mid, Step::Slow];
const END: u64 = 216_000;
const SHORT: u64 = 1201;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Fast1,
    Fast,
    Mid,
    Slow,
}
impl Step {
    fn key(self) -> &'static str {
        match self {
            Self::Fast1 => "fast1",
            Self::Fast => "fast",
            Self::Mid => "mid",
            Self::Slow => "slow",
        }
    }
    fn first(self) -> u64 {
        if self == Self::Fast { 201 } else { 1 }
    }
    fn end(self) -> u64 {
        match self {
            Self::Fast1 => 200,
            Self::Fast => 400,
            Self::Mid => 6000,
            Self::Slow => END,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Check,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Series {
    A,
    B,
}

// Minted only after confirming authority, registration and the parent chain.
// Identifies the particular update across its publication and subsequent reads.
struct Grant {
    run: String,
    step: Step,
    binding: String,
}

/// A read-only response. Persist the header and *all* selected records.
/// No operation accepts this object as authority to continue a run.
pub struct Output {
    header: Vec<u8>,
    expected: String,
    samples: Files,
}
impl Output {
    fn new(reply: &Reply, samples: Files) -> Result<Self> {
        Ok(Self {
            header: encode(reply)?,
            expected: reply.expected.clone(),
            samples,
        })
    }
    /// Canonical response, including plan on plan(), and usage on all calls.
    pub fn header(&self) -> &[u8] {
        &self.header
    }
    /// Plan SHA for plan(), latest cumulative receipt SHA otherwise.
    pub fn expected(&self) -> &str {
        &self.expected
    }
    /// Selected frozen observation records in header order (lexical by name).
    pub fn samples(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.samples.iter().map(|(k, v)| (k.as_str(), v.as_slice()))
    }
}

/// Obtain the canonical plan before registering. Does not initialize a world.
pub fn plan(mode: Mode, series: Series, run: &str) -> Result<Output> {
    let context = Context::new()?;
    let plan = context.plan(Identity::new(mode, series, run)?)?;
    let mut response = Reply::new(&plan, Operation::Plan, hash(&plan)?)?;
    response.plan = Some(plan);
    Output::new(&response, Files::new())
}

/// Register two dedicated empty directories after checking the external plan.
pub fn start(
    root: &Path,
    outside: &Path,
    mode: Mode,
    series: Series,
    run: &str,
    plan_sha: &str,
) -> Result<Output> {
    let context = Context::new()?;
    let plan = context.plan(Identity::new(mode, series, run)?)?;
    storage::register(root, outside, plan, plan_sha)
}

/// Train up to exactly the next allowed stop. Use a fresh process per call.
pub fn advance(root: &Path, outside: &Path, expect: &str, target: Step) -> Result<Output> {
    storage::operate(
        Context::new()?,
        root,
        outside,
        expect,
        Operation::Advance(target),
    )
}

/// Check the entire prefix and observe an eligible last candidate from zero.
pub fn inspect(root: &Path, outside: &Path, expect: &str) -> Result<Output> {
    storage::operate(Context::new()?, root, outside, expect, Operation::Inspect)
}

/// One complete observation pass. Requires a finished full A, ordered
/// exclusive candidate reservation and separate authorization by the operator.
pub fn replay(root: &Path, outside: &Path, expect: &str, candidate: Step) -> Result<Output> {
    storage::operate(
        Context::new()?,
        root,
        outside,
        expect,
        Operation::Replay(candidate),
    )
}

/// Entrypoint for the fixed executable. No model, row or fitting callback.
pub fn cli() -> Result<()> {
    cli::main()
}
