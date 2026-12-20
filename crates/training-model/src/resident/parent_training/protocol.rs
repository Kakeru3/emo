use super::*;

const PROFILE: &str = include_str!("../../../profiles/parent-training-v1.json");
const PIN: &str = "sha256:5ce6117357236eb7824acdbec81ad5e681e157a7f176dab2a833906ffe64d902";
pub(super) const SEED: u64 = 20261220;
pub(super) const ROWS: usize = 200;
pub(super) const WINDOWS: usize = 2;
pub(super) const SCOPE: &str = "software_verification";
pub(super) const REGISTRATION: &str = "emo.c040.parent-registration.v1";

pub(super) fn spec() -> Spec {
    Spec::standard(Kind::Short, 81, 713)
}

fn sources() -> BTreeMap<String, String> {
    // Include even this table as bytes. Its digest is fixed *outside* by the operator.
    macro_rules! embedded {
        ($($file:literal),+ $(,)?) => {
            BTreeMap::from([$((String::from($file),sha(include_bytes!(concat!("../../../../../",$file))))),+])
        };
    }
    embedded!(
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/training-data/Cargo.toml",
        "crates/training-data/src/lib.rs",
        "crates/training-data/src/registered_v1.rs",
        "crates/cycle-encoder/Cargo.toml",
        "crates/cycle-encoder/src/lib.rs",
        "crates/cycle-encoder/src/source.rs",
        "crates/cycle-encoder/src/model.rs",
        "crates/cycle-encoder/profiles/cycle512-v1.json",
        "crates/training-model/Cargo.toml",
        "crates/training-model/src/lib.rs",
        "crates/training-model/src/resident.rs",
        "crates/training-model/src/training.rs",
        "crates/training-model/src/checkpoint.rs",
        "crates/training-model/src/bounded.rs",
        "crates/training-model/registered/bounded.rs",
        "crates/training-model/src/resident/parent_training.rs",
        "crates/training-model/src/resident/parent_training/archive.rs",
        "crates/training-model/src/resident/parent_training/learning.rs",
        "crates/training-model/src/resident/parent_training/packs.rs",
        "crates/training-model/src/resident/parent_training/protocol.rs",
        "crates/training-model/src/resident/parent_training/tests.rs",
        "crates/training-model/profiles/parent-training-v1.json",
        "crates/training-model/profiles/parent-training-v1.md",
        "crates/training-model/examples/verify-parent-training/main.rs",
        "crates/training-model/examples/verify-parent-training/independent.rs",
        "crates/training-model/examples/verify-parent-training/negative.rs",
    )
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Series {
    /// Designated before training. One continuous call.
    A,
    /// Comparison only. One update in each of two processes.
    B,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub executable: String,
    pub source_table: String,
    pub procedure: String,
    pub input: String,
    pub output: String,
    pub effective: String,
    pub profile: String,
    pub environment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub format: String,
    pub purpose: String,
    pub series: Series,
    pub run_id: String,
    pub spec: Spec,
    pub family: u32,
    pub split: Split,
    pub start_tick: u64,
    pub window_rows: usize,
    pub windows: usize,
    pub qualification: String,
    pub live: bool,
    pub research: bool,
    pub evaluation: bool,
    pub experience_credit: u64,
    pub binding: Binding,
    pub sources: BTreeMap<String, String>,
    pub profile_text: String,
}

impl Registration {
    /// Compute once, before either run. Later processes must receive the caller's
    /// original pin and compare against their own implementation.
    pub fn prospective(series: Series, run_id: &str) -> Result<Self> {
        if !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_endian = "little"
        )) || std::env::var("RAYON_NUM_THREADS").as_deref() != Ok("1")
        {
            return Err("requires Linux x86_64 CPU and RAYON_NUM_THREADS=1".into());
        }
        Self::current(series, run_id)
    }

    pub(super) fn current(series: Series, run_id: &str) -> Result<Self> {
        if !(1..=64).contains(&run_id.len())
            || !run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            return Err("invalid run ID".into());
        }
        let profile: serde_json::Value = serde_json::from_str(PROFILE).map_err(err)?;
        if sha(PROFILE.as_bytes()) != PIN
            || profile["input"]["cycle_profile"] != sha(cycle_encoder::PROFILE)
            || profile["input"]["event_vocabulary"] != serde_json::json!(cycle_encoder::VOCAB)
            || profile["input"]["blocks"] != serde_json::json!(cycle_encoder::BLOCKS)
            || profile["output"]["horizons_ticks"] != serde_json::json!(emo_training_data::HORIZONS)
            || profile["training"]["loss_order"] != serde_json::json!(training::LOSS_NAMES)
            || profile["model"]["model_seed"] != SEED
            || Profile::Full.dims() != [512, 1024, 512]
            || Profile::Full.windows()[0] != ROWS
            || crate::RATES != [1, 10, 600]
            || crate::TAU_SECONDS != [2., 60., 3600.]
            || training::LR != 0.001
            || training::LOSS_WEIGHTS != [1., 1., 0.5, 0.5, 0.5, 0.25]
            || emo_training_data::STEP_MS != 100
            || spec().ticks != 1200
        {
            return Err("parent profile mismatch".into());
        }
        let sources = sources();
        let environment =
            "linux-x86_64-le/rust-1.100.1/burn-0.22.1-flex-cpu-f32/rayon-1".to_owned();
        let binding = Binding {
            executable: format!(
                "sha256:{}",
                checkpoint::file_hash(Path::new("/proc/self/exe"))?
            ),
            source_table: sha(&envelope(&sources)?),
            procedure: sources["crates/training-model/profiles/parent-training-v1.md"].clone(),
            input: sha(&envelope(&profile["input"])?),
            output: sha(&envelope(&profile["output"])?),
            effective: sha(&envelope(&(
                PIN,
                &environment,
                SEED,
                spec(),
                ROWS,
                WINDOWS,
                Profile::Full.dims(),
                crate::RATES,
                crate::TAU_SECONDS,
                training::LR,
                training::LOSS_WEIGHTS,
            ))?),
            profile: PIN.into(),
            environment,
        };
        Ok(Self {
            format: REGISTRATION.into(),
            purpose: SCOPE.into(),
            series,
            run_id: run_id.into(),
            spec: spec(),
            family: 1,
            split: Split::Train,
            start_tick: 0,
            window_rows: ROWS,
            windows: WINDOWS,
            qualification: "NOT_QUALIFIED".into(),
            live: false,
            research: false,
            evaluation: false,
            experience_credit: 0,
            binding,
            sources,
            profile_text: PROFILE.into(),
        })
    }

    pub(super) fn verify(&self) -> Result<()> {
        self.admit(|_| Ok(()))?;
        let here = Self::prospective(self.series, &self.run_id)?;
        if self.binding.executable != here.binding.executable {
            return Err("executable pin mismatch".into());
        }
        if self.sources != here.sources || self.binding.source_table != here.binding.source_table {
            return Err("implementation pin mismatch".into());
        }
        if self != &here {
            return Err("registration configuration mismatch".into());
        }
        Ok(())
    }

    // CycleStream::new prepares future readers immediately. Never accept a
    // caller- or cursor-selected generator, even if consumed() would be zero.
    pub(super) fn admit<T>(&self, open: impl FnOnce(Spec) -> Result<T>) -> Result<T> {
        let s = self.spec;
        let limit = match s.kind {
            Kind::Short => 1000,
            Kind::Long => 40,
        };
        if self.format != REGISTRATION
            || self.purpose != SCOPE
            || self.live
            || self.research
            || self.evaluation
            || self.experience_credit != 0
            || self.qualification != "NOT_QUALIFIED"
            || s.history >= limit
            || s != Spec::standard(s.kind, s.history, 713)
            || s.family() != self.family
            || s.split() != Split::Train
            || s.split() != self.split
            || s != spec()
            || self.start_tick != 0
            || self.windows != WINDOWS
            || self.window_rows != ROWS
        {
            return Err("unapproved authority, training history or schedule".into());
        }
        open(spec())
    }
}

/// External issuance values, never reconstructed by looking inside a run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Receipts {
    pub registration: String,
    pub windows: Vec<String>,
    pub seal: Option<String>,
}

impl Receipts {
    pub(super) fn validate(&self) -> Result<()> {
        for hash in std::iter::once(&self.registration)
            .chain(&self.windows)
            .chain(&self.seal)
        {
            if !hash.strip_prefix("sha256:").is_some_and(|h| {
                h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) {
                return Err("invalid external SHA-256".into());
            }
        }
        if self.windows.len() > WINDOWS || self.seal.is_some() && self.windows.len() != WINDOWS {
            return Err("invalid external boundary count".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Digests {
    pub weights: String,
    pub projection: String,
    pub per_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WindowEvidence {
    pub current: Digests,
    pub rows: usize,
    pub end_tick: u64,
    pub counts: [usize; 6],
    pub loss_bits: u32,
    pub optimizer_step: bool,
    pub groups: [u64; 3],
    pub model_paths: usize,
    pub moment_paths: usize,
    pub moment_time: u64,
    pub moments: String,
    pub projection_nonzero: [bool; 2],
    pub forward: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub tick: u64,
    pub output_bits: [u32; 30],
    pub forward: String,
}

/// Only semantic comparisons. Epoch-local Burn IDs and publication hashes
/// are verified within each series and deliberately excluded here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub initial: Digests,
    pub windows: Vec<WindowEvidence>,
    pub probe: Option<Probe>,
}
