//! Fixed, train-only import of the registered resident on a discrete Vulkan device.
use super::*;
use std::time::Instant;
mod card;
mod pack;
mod update;
use card::Card;
use pack::{Drift, Pack};

const PROFILE: &[u8] = include_bytes!("../../profiles/resident512-gpu-v1.json");
const PARENT: &str = "f8b1b9917215b8aa504965446e43c66c05482987dc78d16a29314738303c1ee3";
const INITIAL_WEIGHTS: &str = "4390b32b1339888c049968f7e81e52df266def4a36e2d6a2887dd7af4f9c094f";
const SOURCE_400: &str = "06d2b3071e20e7a8363dbd4f0e145ada9c8bbb1adc1227cf608212f3333413e9";
const COUNTS: [[usize; 6]; 2] = [
    [1877, 43, 461, 6, 98, 387072],
    [1846, 36, 402, 6, 99, 382976],
];

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct State {
    tick: u64,
    weights: String,
    projection: String,
    forward: String,
    hidden: [String; 3],
    source: String,
    pool_counts: [usize; 2],
    slow_quarters: [usize; 4],
    clocks: [u64; 3],
    optimizer: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Boundary {
    format: String,
    status: String,
    profile_sha256: String,
    architecture: String,
    cpu_manifest: String,
    immediate_parent: String,
    training_source: Spec,
    stage: usize,
    tick: u64,
    device: Card,
    continuation: String,
    invocation: String,
    pid: u32,
    files: Vec<String>,
    before: State,
    after: State,
    #[serde(deserialize_with = "update::decode")]
    update: training::Update,
    elapsed_ms: u128,
}

fn hash(path: &Path) -> Result<String, String> {
    file_hash(&path.join("manifest.json"))
}
fn get<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    serde_json::from_slice(&fs::read(path).map_err(err)?).map_err(err)
}
fn summarize(run: &ResidentRun, d: &Device, optimizer: &Path) -> Result<State, String> {
    let tick = run.source.consumed();
    if ![200, 400, 600].contains(&tick) || run.source.spec() != standard(7) || run.stage != 0 {
        return Err("unexpected resident study position".into());
    }
    let card = d.identity().ok_or("GPU identity unavailable")?;
    let devices = run.model.devices();
    if devices.is_empty()
        || devices
            .iter()
            .chain(
                run.forward
                    .h
                    .iter()
                    .map(|t| t.device())
                    .collect::<Vec<_>>()
                    .iter(),
            )
            .any(|device| device.identity().as_ref() != Some(&card))
    {
        return Err("model or hidden tensor is on another device".into());
    }
    let f = run.forward.save();
    let pools = &f.pools;
    let projection = Encoder::linear_digest(&run.model.encoder);
    if projection != PROJECTION {
        return Err("resident projection changed".into());
    }
    let counts = [pools[0].count, pools[1].count];
    let quarters = pools[1].counts;
    let target = match tick {
        200 => [150, 50, 0, 0],
        400 => [150, 150, 100, 0],
        _ => [0; 4],
    };
    if counts != [0, tick as usize % 600] || quarters != target {
        return Err("incorrect forward pool cadence".into());
    }
    let source = cycle_encoder::sha(&run.source.snapshot()?);
    if tick == 400 && source != SOURCE_400 {
        return Err("wrong tick-400 training source".into());
    }
    Ok(State {
        tick,
        weights: weight_hash(&run.model),
        projection,
        forward: cycle_encoder::digest(&f),
        hidden: f.h.each_ref().map(cycle_encoder::digest),
        source,
        pool_counts: counts,
        slow_quarters: quarters,
        clocks: [tick, tick / 10, tick / 600],
        optimizer: Pack::read(optimizer, true)?.moment_summary(tick / 200)?,
    })
}
fn restored(run: &ResidentRun, d: &Device, p: &Path) -> Result<State, String> {
    // Serialize the in-memory Adam after import. No step or state initialization is allowed.
    let tmp = tempfile::tempdir().map_err(err)?;
    let opt = tmp.path().join("restored.bpk");
    run.opt.save(&opt).map_err(err)?;
    let live = summarize(run, d, &opt)?;
    let saved = Pack::read(&p.join(FILES[1]), true)?;
    saved.match_model(&Pack::read(&p.join(FILES[0]), false)?)?;
    let f: SavedForward = get(&p.join(FILES[2]))?;
    if live.optimizer != saved.moment_summary(live.tick / 200)?
        || live.forward != cycle_encoder::digest(&f)
        || live.source != file_hash(&p.join(FILES[3]))?
    {
        return Err("import changed AdamW, hidden, pool or source".into());
    }
    Ok(live)
}
// The named moment digest was independently extracted from the pinned CPU Adam burnpack.
const INITIAL_MOMENTS: &str = "92af5c307b0e809887054cd7551def0e04fe5ef141b4b6ef0fc5a833361c4227";
fn original_state(s: &State) -> bool {
    s.tick == 200
        && s.weights == INITIAL_WEIGHTS
        && s.projection == PROJECTION
        && s.source == "309c66bd830f3d3818b29e5aafa8717b5a1929b073fbc4b042ea82ad5614a147"
        && s.forward == "60f446fd44fb39f7fe0e1f0699561ce7807a86c509eeaf7fe0d4a978dd9d806a"
        && s.hidden
            == [
                "aa05b5302fcc6c6db3b7596765f2dbfdea9ed0f5fe59751de7379dd7ec10ccac",
                "c4326d0cfcbfd8edbff7446d7eb264ee3de209ca508aa32fe144b8e21bf9ff8a",
                "8b34f2c34cd887e6b1f7e95a5c912a85e5e1aef4df1dda80f3de60491c2cd557",
            ]
        && s.pool_counts == [0, 200]
        && s.slow_quarters == [150, 50, 0, 0]
        && s.clocks == [200, 20, 0]
        && cycle_encoder::digest(&s.optimizer) == INITIAL_MOMENTS
}
fn changed_moments(a: &Value, b: &Value) -> bool {
    let (Some(x), Some(y)) = (a.as_object(), b.as_object()) else {
        return false;
    };
    x.keys().eq(y.keys())
        && ["moment_1", "moment_2"]
            .iter()
            .all(|f| x.iter().all(|(k, v)| v[*f] != y[k][*f]))
}
fn read(p: &Path, tick: u64) -> Result<Boundary, String> {
    let m: Boundary = get(&p.join("manifest.json"))?;
    if m.format != "emo.resident512.gpu.checkpoint.v1"
        || m.status != "NOT_QUALIFIED"
        || m.profile_sha256 != cycle_encoder::sha(PROFILE)
        || m.architecture != ARCH
        || m.cpu_manifest != PARENT
        || m.stage != 0
        || m.training_source != standard(7)
        || m.tick != tick
        || m.after.tick != tick
        || m.before.tick.checked_add(200) != Some(tick)
        || m.after.weights == m.before.weights
        || m.after.projection != PROJECTION
        || m.before.projection != PROJECTION
        || m.files != hashes(p)?
        || m.files[4] != cycle_encoder::sha(PROFILE)
        || m.files[5] != cycle_encoder::sha(INPUT_SCHEMA)
        || m.after.source != m.files[3]
        || !update::valid(&m.update, tick)
        || !changed_moments(&m.before.optimizer, &m.after.optimizer)
        || m.pid == 0
        || m.invocation.is_empty()
        || (tick == 400
            && (m.continuation != "start"
                || m.immediate_parent != PARENT
                || !original_state(&m.before)
                || m.after.source != SOURCE_400))
    {
        return Err("invalid GPU checkpoint, parent, update or payload".into());
    }
    let saved = Pack::read(&p.join(FILES[1]), true)?;
    saved.match_model(&Pack::read(&p.join(FILES[0]), false)?)?;
    if m.after.optimizer != saved.moment_summary(tick / 200)?
        || m.after.forward != cycle_encoder::digest(&get::<SavedForward>(&p.join(FILES[2]))?)
    {
        return Err("stored GPU state differs from receipt".into());
    }
    let fw: SavedForward = get(&p.join(FILES[2]))?;
    let a = &m.after;
    let slow = m.tick % 600;
    if a.hidden != fw.h.each_ref().map(cycle_encoder::digest)
        || a.pool_counts != [0, slow as usize]
        || a.pool_counts != fw.pools.each_ref().map(|p| p.count)
        || a.slow_quarters != fw.pools[1].counts
        || a.clocks != [m.tick, m.tick / 10, m.tick / 600]
    {
        return Err("GPU checkpoint clocks or hidden digests differ from physical payload".into());
    }
    let cpu = Device::flex();
    Forward::restore(fw, Profile::Full, m.tick, &cpu)?;
    load_weights(p, &cpu, &a.weights)?;
    let source = CycleStream::restore(&fs::read(p.join(FILES[3])).map_err(err)?)?;
    if source.spec() != standard(7) || source.consumed() != m.tick {
        return Err("GPU training stream has a different birth or cursor".into());
    }
    Ok(m)
}
struct Session {
    d: Device,
    card: Card,
    id: String,
    mode: &'static str,
}
impl Session {
    fn new(mode: &'static str) -> Result<Self, String> {
        let d = card::gpu()?;
        let card = Card::inspect(&d)?;
        let tag = tempfile::Builder::new()
            .prefix("resident-gpu-")
            .rand_bytes(28)
            .tempfile()
            .map_err(err)?;
        let id = cycle_encoder::sha(
            tag.path()
                .file_name()
                .ok_or("missing run id")?
                .as_encoded_bytes(),
        );
        Ok(Self { d, card, id, mode })
    }
    fn step(
        &self,
        run: &mut ResidentRun,
        before: State,
        parent: &str,
        p: &Path,
    ) -> Result<(State, String), String> {
        let tick = before.tick + 200;
        let started = Instant::now();
        self.d.sync().map_err(err)?;
        let update = run.advance(&self.d)?;
        self.d.sync().map_err(err)?;
        if !update::valid(&update, tick) {
            return Err(format!(
                "unexpected GPU update {}",
                serde_json::to_string(&update).map_err(err)?
            ));
        }
        let elapsed_ms = started.elapsed().as_millis();
        publish(p, |tmp| {
            run.save_parts(tmp, PROFILE)?;
            let after = summarize(run, &self.d, &tmp.join(FILES[1]))?;
            if before.weights == after.weights
                || !changed_moments(&before.optimizer, &after.optimizer)
                || (tick < 600) != (before.hidden[2] == after.hidden[2])
            {
                return Err("unexpected changes of recurrent state, weights or optimizer".into());
            }
            let m = Boundary {
                format: "emo.resident512.gpu.checkpoint.v1".into(),
                status: "NOT_QUALIFIED".into(),
                profile_sha256: cycle_encoder::sha(PROFILE),
                architecture: ARCH.into(),
                cpu_manifest: PARENT.into(),
                immediate_parent: parent.into(),
                training_source: run.source.spec(),
                stage: 0,
                tick,
                device: self.card.clone(),
                continuation: self.mode.into(),
                invocation: self.id.clone(),
                pid: std::process::id(),
                files: hashes(tmp)?,
                before,
                after,
                update,
                elapsed_ms,
            };
            fs::write(
                tmp.join("manifest.json"),
                serde_json::to_vec_pretty(&m).map_err(err)?,
            )
            .map_err(err)?;
            Ok((m.after, hash(tmp)?))
        })
    }
}
fn create_run_dir(out: &Path) -> Result<(), String> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir = fs::File::open(parent).map_err(err)?;
    fs::create_dir(out).map_err(err)?;
    dir.sync_all().map_err(err)
}
pub fn start(p: &Path, out: &Path) -> Result<Value, String> {
    if out.exists() || hash(p)? != PARENT {
        return Err("start requires the registered CPU parent and a fresh output".into());
    }
    let m = ResidentManifest::verified(p)?;
    if m.weights_sha256 != INITIAL_WEIGHTS || m.stage != 0 || m.tick != 200 {
        return Err("unexpected CPU parent".into());
    }
    let s = Session::new("start")?;
    let mut run = ResidentRun::restore(p, &s.d, &m)?;
    let base = restored(&run, &s.d, p)?;
    if !original_state(&base) {
        return Err("import differs from fixed original resident state".into());
    }
    create_run_dir(out)?;
    let (middle, h400) = s.step(&mut run, base, PARENT, &out.join("t400"))?;
    let (_, h600) = s.step(&mut run, middle, &h400, &out.join("t600"))?;
    Ok(
        json!({"operation":"start","pid":std::process::id(),"invocation":s.id,"t400":h400,"t600":h600,"status":"NOT_QUALIFIED"}),
    )
}
pub fn resume(p: &Path, out: &Path) -> Result<Value, String> {
    if out.exists() {
        return Err("resume requires a fresh output".into());
    }
    let m = read(p, 400)?;
    let s = Session::new("resume")?;
    if s.card != m.device {
        return Err("GPU checkpoint belongs to another physical device or driver".into());
    }
    let model = load_weights(p, &s.d, &m.after.weights)?;
    let mut run = ResidentRun::restore_parts(p, &s.d, model, 400, standard(7), 0)?;
    let base = restored(&run, &s.d, p)?;
    if base != m.after {
        return Err("in-memory GPU restore differs from published t400".into());
    }
    create_run_dir(out)?;
    let parent = hash(p)?;
    let (_, end) = s.step(&mut run, base, &parent, &out.join("t600"))?;
    Ok(
        json!({"operation":"resume","pid":std::process::id(),"invocation":s.id,"from":parent,"t600":end,"status":"NOT_QUALIFIED"}),
    )
}
mod compare;
pub use compare::compare;
