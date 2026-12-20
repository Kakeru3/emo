//! A single pinned plan per invocation, before any generator (with lookahead)
//! or optimizer can open. The actual source tree is checked in each process.
use super::{
    Result, err, prefix,
    records::Plan,
    sha,
    storage::{decode, encode},
};
use crate::{
    checkpoint,
    resident::parent_training::{Registration, Series},
};
use emo_training_data::{Kind, Spec, Split};
use std::{collections::BTreeMap, fs, path::Path};

const PROFILE: &str = include_str!("../../../profiles/parent-delta-v1.json");
const PIN: &str = "sha256:0d0f0d22ae7902da45122c4ef1101bf5a394e39511602ae97805f75ae7cc8c31";
const FORMAT: &str = "emo.c040.parent-delta.v1";
pub(super) const TEACHER: &str = "issued.observe/t+1-request/t+2..10-policy";
pub(super) const HEAD_FORMAT: &str = "emo.c040.parent-delta-head.v1";
pub(super) const ORIGINS: [u64; 2] = [1, 20];
pub(super) const UPDATE: u64 = 30;
pub(super) const LAST: u64 = 31;

fn sources(parent: &Registration) -> Result<BTreeMap<String, String>> {
    let mut all = parent.sources.clone();
    macro_rules! embedded {
        ($($file:literal),* $(,)?) => {
            $(all.insert($file.to_owned(), sha(include_bytes!(concat!("../../../../../", $file))));)*
        };
    }
    embedded!(
        "crates/training-data/src/action_fork.rs",
        "crates/training-model/src/resident/body_delta.rs",
        "crates/training-model/src/resident/body_delta/fit.rs",
        "crates/training-model/src/resident/body_delta/life.rs",
        "crates/training-model/src/resident/body_delta/parent.rs",
        "crates/training-model/src/resident/body_delta/save.rs",
        "crates/training-model/src/resident/body_delta/tests.rs",
        "crates/training-model/src/resident/body_delta/tests/fit_checks.rs",
        "crates/training-model/src/resident/body_delta/tests/forecast.rs",
        "crates/training-model/src/resident/body_delta/tests/integration.rs",
        "crates/training-model/src/resident/body_delta/tests/storage.rs",
        "crates/training-model/profiles/body-delta-v1.md",
        "crates/training-model/src/resident/parent_delta.rs",
        "crates/training-model/src/resident/parent_delta/archive.rs",
        "crates/training-model/src/resident/parent_delta/compare.rs",
        "crates/training-model/src/resident/parent_delta/contract.rs",
        "crates/training-model/src/resident/parent_delta/independent.rs",
        "crates/training-model/src/resident/parent_delta/negative.rs",
        "crates/training-model/src/resident/parent_delta/records.rs",
        "crates/training-model/src/resident/parent_delta/run.rs",
        "crates/training-model/src/resident/parent_delta/storage.rs",
        "crates/training-model/src/resident/parent_delta/tests.rs",
        "crates/training-model/profiles/parent-delta-v1.json",
        "crates/training-model/profiles/parent-delta-v1.md",
        "crates/training-model/examples/verify-parent-delta/main.rs",
    );
    if parent.sources.len() != 29 || all.len() != 54 {
        return Err("source count".into());
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, expected) in &all {
        let path = workspace.join(name);
        if !fs::symlink_metadata(&path).map_err(err)?.is_file()
            || prefix(&checkpoint::file_hash(&path)?)? != *expected
        {
            return Err(format!("source differs from executable {name}"));
        }
    }
    Ok(all)
}

fn standard(history: u32) -> Spec {
    Spec::standard(Kind::Short, history, 713)
}

fn approved(s: Spec, family: u32, split: Split, history: u32) -> bool {
    s == standard(history)
        && s.ticks == 1200
        && s.history < 1000
        && family == history % 40
        && s.family() == family
        && split == Split::Train
        && s.split() == split
}

impl Plan {
    pub(super) fn prospective(supervisor: u32, started_ns: u64) -> Result<Self> {
        let parent = Registration::prospective(Series::A, &format!("A-{supervisor}-{started_ns}"))?;
        let profile: serde_json::Value = decode(PROFILE.as_bytes())?;
        if sha(PROFILE.as_bytes()) != PIN
            || profile["id"] != FORMAT
            || profile["environment"] != parent.binding.environment
            || profile["parent"]["profile"] != parent.binding.profile
            || profile["parent"]["history"] != parent.spec.history
            || profile["input"]["generator"] != emo_training_data::FORMAT
            || profile["input"]["cycle_profile"] != sha(cycle_encoder::PROFILE)
            || profile["input"]["step_ms"] != emo_training_data::STEP_MS
            || profile["input"]["history"] != 61
            || profile["input"]["period_ticks"] != serde_json::json!(crate::RATES)
            || profile["storage"]["format"] != HEAD_FORMAT
            || profile["head"]["teacher"] != TEACHER
            || profile["head"]["origins"] != serde_json::json!(ORIGINS)
            || profile["head"]["update_tick"] != UPDATE
            || profile["head"]["final_tick"] != LAST
        {
            return Err("profile pin or effective settings".into());
        }
        let sources = sources(&parent)?;
        let plan = Self {
            parent,
            format: FORMAT.into(),
            profile_text: PROFILE.into(),
            profile_sha256: PIN.into(),
            sources_sha256: sha(&encode(&sources)?),
            sources,
            spec: standard(61),
            family: 21,
            split: Split::Train,
            origins: ORIGINS,
            update_tick: UPDATE,
            final_tick: LAST,
            supervisor,
            started_ns,
        };
        plan.admit(&plan, |_| Ok(()))?;
        Ok(plan)
    }

    // expected is freshly computed from this executable. No stored source
    // cursor, split or history is used as a generator argument.
    pub(super) fn admit<T>(
        &self,
        expected: &Plan,
        open: impl FnOnce(Spec) -> Result<T>,
    ) -> Result<T> {
        let p = &self.parent;
        if !approved(p.spec, p.family, p.split, 81)
            || !approved(self.spec, self.family, self.split, 61)
        {
            return Err("wrong input or role".into());
        }
        if p.series != Series::A {
            return Err("designated A required".into());
        }
        if p.run_id != expected.parent.run_id {
            return Err("run ID".into());
        }
        if self.supervisor == 0
            || self.started_ns == 0
            || self.origins != ORIGINS
            || self.update_tick != UPDATE
            || self.final_tick != LAST
            || self != expected
        {
            return Err("plan differs from operator".into());
        }
        open(standard(61))
    }

    pub(super) fn digest(&self) -> Result<String> {
        Ok(sha(&encode(self)?))
    }
}
