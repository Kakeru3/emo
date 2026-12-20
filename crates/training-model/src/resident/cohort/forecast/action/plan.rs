//! Reconstruct the complete registration independently in each process,
//! before opening a cursor or seeding the model.
use super::*;
use cohort::{DATA_SEED, Entry, GENERATION, SOFTWARE, WEIGHT_SEED, independent};
use emo_training_data::{Kind, Split};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
};

const DIRECTORY: &str = "crates/training-model/src/resident/cohort/forecast";
const PROFILE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/profiles/cohort-action-v1.json"
));
const PROFILE_SHA: &str = "sha256:e756305085caf00b6cb7796ca399e917913f88542667a394b4dbbab0881b4542";
const ROSTER: &str = "sha256:8a2e60af870d8a60db32b409d9cad9bb380907e4e23e67218d67a4a2e65fc794";
const INPUT: &str = "sha256:414221a90a6273fab7a35d0f1f80da4fd4aacb5615e2c122ddd084faccff1de8";
pub(super) const EXE_LIMIT: u64 = 192 * MIB;

fn embedded() -> BTreeMap<String, String> {
    let mut table = BTreeMap::new();
    macro_rules! files {
        ($($file:literal),+ $(,)?) => {$(
            table.insert($file.to_owned(),sha(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"),"/../../",$file))));
        )+};
    }
    files!(
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "crates/training-data/Cargo.toml",
        "crates/training-data/src/lib.rs",
        "crates/training-data/src/registered_v1.rs",
        "crates/cycle-encoder/Cargo.toml",
        "crates/cycle-encoder/profiles/cycle512-v1.json",
        "crates/cycle-encoder/src/lib.rs",
        "crates/cycle-encoder/src/model.rs",
        "crates/cycle-encoder/src/source.rs",
        "crates/training-model/Cargo.toml",
        "crates/training-model/src/lib.rs",
        "crates/training-model/src/training.rs",
        "crates/training-model/src/checkpoint.rs",
        "crates/training-model/src/bounded.rs",
        "crates/training-model/registered/bounded.rs",
        "crates/training-model/src/resident.rs",
        "crates/training-model/examples/verify-cohort/main.rs",
        "crates/training-model/profiles/cohort-train-v1.json",
        "crates/training-model/profiles/cohort-train-v1.md",
        "crates/training-model/src/resident/cohort.rs",
        "crates/training-model/src/resident/cohort/audit.rs",
        "crates/training-model/src/resident/cohort/contract.rs",
        "crates/training-model/src/resident/cohort/evidence.rs",
        "crates/training-model/src/resident/cohort/forecast.rs",
        "crates/training-model/src/resident/cohort/input.rs",
        "crates/training-model/src/resident/cohort/learn.rs",
        "crates/training-model/src/resident/cohort/run.rs",
        "crates/training-model/src/resident/cohort/stream.rs",
        "crates/training-model/src/resident/cohort/tests.rs",
        "crates/training-model/src/resident/cohort/world.rs",
        "crates/training-model/src/resident/cohort/world/tests.rs",
        "crates/training-model/src/resident/cohort/independent.rs",
        "crates/training-model/src/resident/cohort/independent/input.rs",
        "crates/training-model/src/resident/cohort/independent/series.rs",
        "crates/training-model/src/resident/cohort/independent/requests.rs",
        "crates/training-model/src/resident/cohort/independent/tests.rs",
        "crates/training-model/profiles/cohort-action-v1.json",
        "crates/training-model/profiles/cohort-action-v1.md",
        "crates/training-model/src/bin/cohort-action.rs",
        "crates/training-model/src/resident/cohort/forecast/action.rs",
        "crates/training-model/src/resident/cohort/forecast/action/journal.rs",
        "crates/training-model/src/resident/cohort/forecast/action/plan.rs",
        "crates/training-model/src/resident/cohort/forecast/action/process.rs",
        "crates/training-model/src/resident/cohort/forecast/action/process/worker.rs",
        "crates/training-model/src/resident/cohort/forecast/action/storage.rs",
        "crates/training-model/src/resident/cohort/forecast/action/tests.rs",
        "crates/training-model/src/resident/cohort/forecast/action/verify.rs",
        "crates/training-model/src/resident/cohort/forecast/action/pack.rs",
        "crates/training-model/src/resident/cohort/forecast/action/model.rs",
        "crates/training-model/src/resident/cohort/forecast/action/model/head.rs",
        "crates/training-model/src/resident/cohort/forecast/action/model/observe.rs",
        "crates/training-model/src/resident/cohort/forecast/action/model/permit.rs",
        "crates/training-model/src/resident/cohort/forecast/action/model/tests.rs",
        "crates/training-model/src/resident/cohort/forecast/action/oracle.rs",
        "crates/training-model/src/resident/cohort/forecast/action/oracle/teachers.rs",
        "crates/training-model/src/resident/cohort/forecast/action/oracle/numeric.rs",
        "crates/training-model/src/resident/cohort/forecast/action/oracle/tests.rs",
    );
    table
}

pub(super) fn check_table(table: &BTreeMap<String, String>) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(err)?;
    let mut directories = BTreeSet::new();
    for (key, expected) in table {
        let path = root.join(key);
        if !path.symlink_metadata().map_err(err)?.is_file()
            || path.canonicalize().map_err(err)? != path
        {
            return Err(format!("implementation path {key}"));
        }
        let mut raw = Vec::new();
        fs::File::open(&path)
            .map_err(err)?
            .take(MIB + 1)
            .read_to_end(&mut raw)
            .map_err(err)?;
        if raw.len() as u64 > MIB || sha(&raw) != *expected {
            return Err(format!("implementation bytes {key}"));
        }
        for dir in path
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(root.join(DIRECTORY)))
        {
            directories.insert(dir.to_owned());
        }
    }
    for dir in &directories {
        let mut paths = directories
            .iter()
            .cloned()
            .chain(table.keys().map(|p| root.join(p)))
            .filter(|p| p.parent() == Some(dir.as_path()))
            .collect::<BTreeSet<_>>();
        for entry in fs::read_dir(dir).map_err(err)? {
            if !paths.remove(&entry.map_err(err)?.path()) {
                return Err("unregistered action file or directory".into());
            }
        }
        if !paths.is_empty() {
            return Err("incomplete action source tree".into());
        }
    }
    Ok(())
}

pub(super) fn sources() -> Result<BTreeMap<String, String>> {
    let table = embedded();
    check_table(&table)?;
    Ok(table)
}

fn environment() -> Result<Value> {
    if cfg!(any(feature = "wgpu", debug_assertions))
        || !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_endian = "little"
        ))
        || storage::uid()? == 0
        || env::var("RAYON_NUM_THREADS").as_deref() != Ok("1")
    {
        return Err("requires registered Linux x86_64 LE release CPU environment".into());
    }
    for name in [
        "DATABASE_URL",
        "EMO_DATABASE_URL",
        "EMO_TEST_DATABASE_URL",
        "EMO_TEST_ANCHORED_DATABASE_URL",
        "EMO_BODY_DATABASE_URL",
        "EMO_VERBAL_MODEL",
        "EMO_LLAMA_COMPLETION",
        "EMO_BOUNDARY_ROOT",
        "EMO_BOUNDARY_FIXTURES",
        "EMO_BOUNDARY_OPERATOR",
        "EMO_ADAM_RUN",
        "EMO_ADAM_REFERENCE",
        "EMO_ADAM_OPERATOR",
        "EMO_ADAM_ROOT",
        "EMO_SINGLE_REQUEST_ARCHIVE",
        "EMO_SINGLE_REQUEST_H8_PREFIX",
        "EMO_SINGLE_REQUEST_RUN",
        "EMO_SINGLE_REQUEST_EVALUATOR",
    ] {
        if env::var_os(name).is_some() {
            return Err(format!("unexpected setting {name}"));
        }
    }
    if !fs::read_to_string("/proc/self/status")
        .map_err(err)?
        .lines()
        .any(|s| s.split_whitespace().eq(["Umask:", "0077"]))
    {
        return Err("requires umask 077".into());
    }
    let limits = fs::read_to_string("/proc/self/limits").map_err(err)?;
    for (key, limit) in [
        ("Max cpu time", "1800"),
        ("Max address space", "12884901888"),
    ] {
        if !limits
            .lines()
            .filter_map(|s| s.strip_prefix(key))
            .any(|x| x.split_whitespace().take(2).eq([limit, limit]))
        {
            return Err(format!("process limit {key}"));
        }
    }
    let cpu = fs::read_to_string("/proc/cpuinfo").map_err(err)?;
    let details: Vec<_> = cpu
        .lines()
        .filter(|s| {
            ["model name", "vendor_id", "flags", "microcode"]
                .iter()
                .any(|p| s.starts_with(p))
        })
        .collect();
    Ok(
        json!({"cpu_sha":hash(&details)?,"cpu":details.iter().find(|x|x.starts_with("model name")).ok_or("CPU model")?,
        "boot":sha(&fs::read("/proc/sys/kernel/random/boot_id").map_err(err)?),"uid":storage::uid()?,
        "platform":"linux-x86_64-le","rust_toolchain":"1.100.1","backend":"Burn-0.22.1/Flex/CPU/f32",
        "jobs":env::var("CARGO_BUILD_JOBS").ok(),"incremental":env::var("CARGO_INCREMENTAL").ok(),"offline":env::var("CARGO_NET_OFFLINE").ok(),"release":true,"wgpu":false,
        "rayon_num_threads":1,"cpu_seconds":1800,"address_space_bytes":12884901888u64}),
    )
}

pub(super) fn executable() -> Result<(PathBuf, Vec<u8>)> {
    let path = env::current_exe().map_err(err)?;
    if !path.is_absolute()
        || path.file_name().and_then(|n| n.to_str()) != Some("cohort-action")
        || path.canonicalize().map_err(err)? != path
    {
        return Err("dedicated release binary".into());
    }
    let mut raw = Vec::new();
    fs::File::open("/proc/self/exe")
        .map_err(err)?
        .take(EXE_LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(err)?;
    if raw.is_empty()
        || raw.len() as u64 > EXE_LIMIT
        || path.metadata().map_err(err)?.len() != raw.len() as u64
        || format!("sha256:{}", crate::checkpoint::file_hash(&path)?) != sha(&raw)
    {
        return Err("changed executable or executable size limit".into());
    }
    Ok((path, raw))
}

pub(super) fn branch(registry: &Registry, id: &Entry) -> Result<()> {
    if registry.digest() != ROSTER
        || registry.input_schema_digest() != INPUT
        || id != registry.entry(Kind::Long, 5)?
        || id.split != Split::Train
        || id.generation != GENERATION
        || id.seed != DATA_SEED
        || id.family != 5
        || id.rule.is_none()
    {
        return Err("branch teacher requires designated Train Long 5".into());
    }
    Ok(())
}

pub(super) fn roster() -> Result<(Registry, Value)> {
    let (raw, pin) = Registry::manifest()?;
    let registry = Registry::open(&raw, ROSTER)?;
    let plan = independent::plan(registry.entries())?;
    let previous = registry.check_reservations()?;
    let mut denied = 0;
    for id in registry.entries() {
        if branch(&registry, id).is_ok() != (id == registry.entry(Kind::Long, 5)?) {
            return Err("unexpected teacher authority".into());
        }
        denied += usize::from(id.split != Split::Train);
    }
    if pin != ROSTER || registry.input_schema_digest() != INPUT || denied != 208 || previous != 1040
    {
        return Err("registry or reservation denials".into());
    }
    let data = json!({"generation":GENERATION,"roster":decode::<Value>(&raw)?,"roster_sha":pin,
        "schema":INPUT,"independent":plan,"existing_denials":previous,"teacher_denials":denied,
        "data_seed":DATA_SEED,"weight_seed":WEIGHT_SEED,"fit":registry.entry(Kind::Long,0)?,
        "observation":registry.entry(Kind::Long,5)?});
    Ok((registry, data))
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub root: PathBuf,
    pub run: String,
    pub supervisor: u32,
    pub began: Clock,
    pub executable: Pin,
}

pub(super) fn profile() -> Result<Value> {
    let profile: Value = decode(PROFILE)?;
    if sha(PROFILE) != PROFILE_SHA
        || profile["id"] != FORMAT
        || profile["purpose"] != SOFTWARE
        || profile["generation"] != GENERATION
        || profile["input_schema_digest"] != INPUT
        || profile["roster_sha256"] != ROSTER
    {
        return Err("action profile".into());
    }
    Ok(profile)
}

impl Session {
    pub fn deadline(&self) -> Result<u64> {
        self.began
            .monotonic_ns
            .checked_add(1_620_000_000_000)
            .ok_or_else(|| "deadline overflow".into())
    }

    pub fn registration(&self) -> Result<(Registry, Value)> {
        storage::private(&self.root)?;
        if !storage::hex(&self.run, 32)
            || self.root != tmp()?.join(format!("cohort-action-{}", self.run))
            || self.supervisor == 0
            || usage() != Usage::default()
        {
            return Err("fresh action session required".into());
        }
        let environment = environment()?;
        let (path, raw) = executable()?;
        if Pin::of(&raw) != self.executable {
            return Err("session executable changed".into());
        }
        self.executable
            .load(&self.root.join("supervisor/cohort-action.bin"), EXE_LIMIT)?;
        let table = sources()?;
        let (registry, data) = roster()?;
        let profile = profile()?;
        let plan = json!({"id":FORMAT,"purpose":SOFTWARE,"session":self,"executable":path,
            "entry":["cohort-action","verify-v1"],"environment":environment,"manifest_dir":env!("CARGO_MANIFEST_DIR"),
            "sources":table,"sources_digest":hash(&table)?,"profile_sha":sha(PROFILE),
            "profile":profile,"data":data,"deadline_monotonic_ns":self.deadline()?,
            "direct":journal::schedule(Role::Direct),"restore":journal::schedule(Role::Restore),
            "prior_uses":"exposed Train including previous uses, derivatives and incomplete trials"});
        encode(&plan)?;
        Ok((registry, plan))
    }
}

pub(super) fn tmp() -> Result<PathBuf> {
    let path = PathBuf::from(env::var_os("TMPDIR").ok_or("dedicated TMPDIR required")?);
    storage::private(&path)?;
    Ok(path)
}
