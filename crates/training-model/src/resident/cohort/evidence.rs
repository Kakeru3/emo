//! Append each complete record and an external receipt before exposing it to
//! a consumer. The expected bytes and receipt chain also stay in this process.
//! This detects disagreement, not forgery by a writer controlling all copies.
use super::{
    CONFIG, DATA_SEED, GENERATION, Registry, Result, SOFTWARE, WEIGHT_SEED, audit::Input, bounded,
    encode, err, hash, input::History, sha, stream::usage,
};
use crate::checkpoint;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn implementations() -> Result<BTreeMap<String, String>> {
    let mut sources = BTreeMap::new();
    macro_rules! embedded{
        ($($file:literal),+ $(,)?)=>{$(
            sources.insert($file.to_string(),sha(include_bytes!(concat!("../../../../../",$file))));
        )+};
    }
    embedded!(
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
    );
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (name, expected) in &sources {
        let path = workspace.join(name);
        if !fs::symlink_metadata(&path).map_err(err)?.is_file()
            || sha(&fs::read(&path).map_err(err)?) != *expected
        {
            return Err(format!("different implementation or profile {name}"));
        }
    }
    Ok(sources)
}

fn ns() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(err)?
        .as_nanos()
        .try_into()
        .map_err(err)
}
fn sync(dir: &Path) -> Result<()> {
    File::open(dir).and_then(|f| f.sync_all()).map_err(err)
}
fn retain(path: &Path, bytes: &[u8]) -> Result<()> {
    bounded(bytes)?;
    let mut file = File::create_new(path).map_err(err)?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(err)?;
    sync(path.parent().ok_or("directory")?)
}
fn compare(path: &Path, n: usize, expected: &str) -> Result<()> {
    let md = fs::symlink_metadata(path).map_err(err)?;
    if !md.is_file() || md.nlink() != 1 || md.len() != n as u64 {
        return Err("replaced record".into());
    }
    let mut buf = Vec::with_capacity(n);
    File::open(path)
        .map_err(err)?
        .take(n as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(err)?;
    if buf.len() != n || sha(&buf) != expected {
        return Err("changed evidence".into());
    }
    Ok(())
}

struct FilePin {
    file: PathBuf,
    n: usize,
    sha: String,
}
impl FilePin {
    fn write(file: PathBuf, raw: &[u8]) -> Result<Self> {
        retain(&file, raw)?;
        Ok(Self {
            file,
            n: raw.len(),
            sha: sha(raw),
        })
    }
    fn check(&self) -> Result<()> {
        compare(&self.file, self.n, &self.sha)
    }
}

/// Not a path supplied by the caller. Both files must still agree with the
/// bytes sealed at issue time.
pub(super) struct Reference {
    body: FilePin,
    receipt: FilePin,
    content: String,
}
impl Reference {
    pub(super) fn verify(&self, content: &Value) -> Result<()> {
        if self.content != hash(content)? {
            return Err("different issue contents".into());
        }
        self.body.check()?;
        self.receipt.check()
    }
    pub(super) fn digest(&self) -> &str {
        &self.body.sha
    }
    pub(super) fn binding(&self) -> Value {
        json!({"body":self.body.sha,"receipt":self.receipt.sha,"content":self.content})
    }
}

pub(super) struct Archive {
    root: PathBuf,
    id: String,
    started: Instant,
    files: Vec<Reference>,
    size: usize,
}

impl Archive {
    pub(super) fn new(tmp: &Path) -> Result<Self> {
        if !tmp.is_absolute() || !fs::symlink_metadata(tmp).map_err(err)?.is_dir() {
            return Err("use an absolute parent-supplied TMPDIR".into());
        }
        let root = tempfile::Builder::new()
            .prefix("verify-cohort-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(tmp)
            .map_err(err)?
            .keep();
        for name in ["records", "receipts"] {
            fs::create_dir(root.join(name)).map_err(err)?;
        }
        sync(tmp)?;
        sync(&root)?;
        let id = format!("verify-{}-{}", std::process::id(), ns()?);
        Ok(Self {
            root,
            id,
            started: Instant::now(),
            files: Vec::new(),
            size: 0,
        })
    }
    pub(super) fn root(&self) -> &Path {
        &self.root
    }
    pub(super) fn tail(&self) -> Option<&str> {
        self.files.last().map(|r| r.receipt.sha.as_str())
    }
    pub(super) fn record(&mut self, label: &str, payload: Value) -> Result<&Reference> {
        if label.is_empty()
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("record label".into());
        }
        let i = self.files.len();
        let basename = format!("{i:06}-{label}.json");
        let content = hash(&payload)?;
        let body = encode(&json!({
            "id":basename,"generation":GENERATION,"version":1,"purpose":SOFTWARE,"run":self.id,
            "usage":usage(),"utc_ns":ns()?,"elapsed_ns":self.started.elapsed().as_nanos() as u64,
            "record":payload
        }))?;
        let receipt = encode(&json!({
            "id":basename,"generation":GENERATION,"version":1,"purpose":"external_receipt","run":self.id,
            "order":i,"length":body.len(),"sha256":sha(&body),"content":content,"previous_receipt":self.tail()
        }))?;
        let increment = body.len().next_multiple_of(4096) + receipt.len().next_multiple_of(4096);
        if self.size + increment > 480 * 1024 * 1024 {
            return Err("evidence cap".into());
        }
        self.size += increment;
        let reference = Reference {
            body: FilePin::write(self.root.join("records").join(&basename), &body)?,
            receipt: FilePin::write(self.root.join("receipts").join(&basename), &receipt)?,
            content,
        };
        reference.body.check()?;
        reference.receipt.check()?;
        self.files.push(reference);
        self.files.last().ok_or_else(|| "receipt".into())
    }
    pub(super) fn require_latest(&self, binding: &Value) -> Result<()> {
        let last = self.files.last().ok_or("missing origin")?;
        if last.binding() != *binding {
            return Err("wrong issuance binding".into());
        }
        last.body.check()?;
        last.receipt.check()
    }
    pub(super) fn begin(&mut self) -> Result<Registry> {
        let sources = implementations()?;
        let executable = format!(
            "sha256:{}",
            checkpoint::file_hash(Path::new("/proc/self/exe"))?
        );
        let (roster, pin) = Registry::manifest()?;
        let registry = Registry::open(&roster, &pin)?;
        let roster: Value = super::decode(&roster)?;
        let payload = json!({
            "sources":sources,"sources_digest":hash(&sources)?,"executable":executable,
            "pid":std::process::id(),"device":"Burn-0.22.1/Flex/CPU/f32","rayon":1,
            "entry":"cargo run --locked --offline --release -p emo-training-model --example verify-cohort -- verify-v1",
            "command":env::args().collect::<Vec<_>>(),
            "data_seed":DATA_SEED,"weight_seed":WEIGHT_SEED,
            "roster":roster,"roster_sha256":pin,"input_schema_digest":registry.input_schema_digest(),
            "profile":std::str::from_utf8(CONFIG).map_err(err)?,
            "order":["long-0/fit:1..200/ordinary","long-5/forecast:1..1212/Eat,Rest@1191..1202",
                "long-5/reconstruct:1197","long-5/replay:1..1212/Rest,Eat@1198..1202",
                "survey+observe:train/short-0..799,long-0..31"],
            "exposure":"Known Train including probes, previous uses and all derivatives. External history required. No qualification.",
            "validation_or_test":"unassigned/refuse before initialization"
        });
        self.record("plan", payload.clone())?.verify(&payload)?;
        Ok(registry)
    }
    pub(super) fn check(&self) -> Result<()> {
        for r in &self.files {
            r.body.check()?;
            r.receipt.check()?;
        }
        for name in ["records", "receipts"] {
            if fs::read_dir(self.root.join(name)).map_err(err)?.count() != self.files.len() {
                return Err("unexpected evidence".into());
            }
        }
        Ok(())
    }
}

// Only Slot and SavedForward (sole float type f32) cross this boundary.
// Those structures contain no legitimate nulls other than absent Option.
// All measurements are checked before conversion. Reject a nonfinite
// component on the tensor path rather than accepting its JSON null.
fn to_bits(v: &mut Value) -> Result<()> {
    match v {
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().ok_or("not a float")? as f32;
            if !f.is_finite() {
                return Err("nonfinite component".into());
            }
            *v = Value::from(f.to_bits());
        }
        Value::Array(a) => {
            for e in a {
                to_bits(e)?;
            }
        }
        Value::Object(m) => {
            for e in m.values_mut() {
                to_bits(e)?;
            }
        }
        _ => {}
    }
    Ok(())
}
pub(super) fn bits<T: Serialize>(v: &T) -> Result<Value> {
    let mut json = serde_json::to_value(v).map_err(err)?;
    to_bits(&mut json)?;
    Ok(json)
}
pub(super) fn input(input: &Input, prior: &History) -> Result<Value> {
    let mut slots = bits(&input.slots)?;
    let mut reads = serde_json::to_value(&input.reads).map_err(err)?;
    for records in [&mut slots, &mut reads] {
        for item in records.as_array_mut().ok_or("expected inputs")? {
            for field in [
                "source_ref",
                "prediction_use",
                "authorized_input",
                "content_sha256",
            ] {
                if let Some(Value::String(text)) = item.get_mut(field) {
                    text.insert_str(0, "sha256:")
                }
            }
        }
    }
    let sample = &input.sample;
    Ok(json!({
        "tick":sample.tick,"sim_ms":sample.tick*100,"chain":sample.chain,"observation":sample.obs,
        "facts":sample.facts,"audit":sample.audit,"prior":prior,"joint_ratio":prior.ratio(),
        "slots":slots,"reads":reads,"tokens":input.tokens,"vector":input.vector
    }))
}
