//! CPU operator for the prospectively registered multi-history C-040 curriculum.
use super::*;
mod binding;
mod denominators;
pub mod provenance;
mod update;
use binding::{Clock, Layout, Moments};
use burn::{
    optim::{AdamWConfig, ModuleOptimizer, OptimizerRecord},
    store::ModuleRecord,
    tensor::Bytes,
};
use checkpoint::{file_hash, publish, weight_hash};
use cycle_encoder::{
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{Kind, Spec, Split};
use provenance::{Invocation, Lineage, Publication};
use resident::ResidentManifest;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

type Result<T> = std::result::Result<T, String>;
pub const PLAN: &[u8] = include_bytes!("../profiles/campaign-32-v1.json");
pub const PLAN_HASH: &str = "8963418800863aa951da0044e90ef6bcde6ec95e37df3d828c21a1fe43eb32b7";
const FILES: [&str; 5] = [
    "model.bpk",
    "adam.bpk",
    "forward.json",
    "source.json",
    "registration.json",
];
const MANIFEST: &str = "manifest.json";
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Deserialize)]
pub struct Plan {
    id: String,
    model_seed: u64,
    training_seed: u64,
    fast_short: Vec<u32>,
    fast_consecutive_windows_per_family: usize,
    mid_long: Vec<u32>,
    slow_long: Vec<u32>,
    pub chunk_ends: Vec<usize>,
    original_manifest: String,
    projection_sha256: String,
    pub validation_seed: u64,
    pub validation_long: u32,
    pub validation_origins: u64,
    generator_sha256: String,
    trainer_sha256: String,
    readout_source_sha256: String,
    cycle_profile_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Window {
    pub group: usize,
    pub source: Spec,
    pub start: u64,
    pub end: u64,
}
impl Window {
    fn restore_source(self, bytes: &[u8]) -> Result<CycleStream> {
        let source = CycleStream::restore(bytes)?;
        if source.spec() != self.source || source.consumed() != self.end {
            return Err("source cursor mismatch".into());
        }
        Ok(source)
    }
}
impl Plan {
    pub fn registered() -> Result<Self> {
        let v: Self = serde_json::from_slice(PLAN).map_err(err)?;
        if cycle_encoder::sha(PLAN) != PLAN_HASH
            || cycle_encoder::sha(include_bytes!("../../training-data/src/registered_v1.rs"))
                != v.generator_sha256
            || cycle_encoder::sha(include_bytes!("training.rs")) != v.trainer_sha256
            || cycle_encoder::sha(include_bytes!("../registered/bounded.rs"))
                != v.readout_source_sha256
            || cycle_encoder::sha(cycle_encoder::PROFILE) != v.cycle_profile_sha256
        {
            return Err("registration or versioned training sources differ".into());
        }
        Ok(v)
    }
    pub fn windows(&self) -> Result<Vec<Window>> {
        let mut windows = Vec::new();
        for (group, ids, kind, reps) in [
            (
                0,
                &self.fast_short,
                Kind::Short,
                self.fast_consecutive_windows_per_family,
            ),
            (1, &self.mid_long, Kind::Long, 1),
            (2, &self.slow_long, Kind::Long, 1),
        ] {
            for &id in ids {
                let spec = Spec::standard(kind, id, self.training_seed);
                let length = (RATES[group] * Profile::Full.windows()[group]) as u64;
                if spec.split() != Split::Train || reps == 0 || reps as u64 * length > spec.ticks {
                    return Err("training curriculum contains ineligible source".into());
                }
                for rep in 0..reps as u64 {
                    windows.push(Window {
                        group,
                        source: spec,
                        start: rep * length,
                        end: (rep + 1) * length,
                    });
                }
            }
        }
        if self.chunk_ends.last() != Some(&windows.len())
            || self.chunk_ends.first() == Some(&0)
            || self.chunk_ends.windows(2).any(|v| v[0] >= v[1])
        {
            return Err("invalid commit boundaries".into());
        }
        Ok(windows)
    }
}

/// New chunks record the executing binary at the same atomic boundary as the model,
/// optimizer and source cursor. Older v1 manifests have no such field.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engine {
    pub executing_binary_sha256: String,
    pub registered_generator_sha256: String,
    pub registered_readout_sha256: String,
    pub trainer_sha256: String,
}

impl Engine {
    pub fn current() -> Result<Self> {
        #[cfg(target_os = "linux")]
        let exe = PathBuf::from("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let exe = std::env::current_exe().map_err(err)?;
        Ok(Self {
            executing_binary_sha256: file_hash(&exe)?,
            registered_generator_sha256: cycle_encoder::sha(include_bytes!(
                "../../training-data/src/registered_v1.rs"
            )),
            registered_readout_sha256: cycle_encoder::sha(include_bytes!(
                "../registered/bounded.rs"
            )),
            trainer_sha256: cycle_encoder::sha(include_bytes!("training.rs")),
        })
    }
    fn registered(&self, plan: &Plan) -> bool {
        self.registered_generator_sha256 == plan.generator_sha256
            && self.registered_readout_sha256 == plan.readout_source_sha256
            && self.trainer_sha256 == plan.trainer_sha256
            && self.executing_binary_sha256.len() == 64
            && self
                .executing_binary_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    format: String,
    #[serde(default)]
    execution: Option<Engine>,
    #[serde(default)]
    training: Option<Publication>,
    registration_sha256: String,
    parent_manifest_sha256: String,
    backend: String,
    status: String,
    completed: usize,
    stage: usize,
    source: Spec,
    tick: u64,
    weights_sha256: String,
    payload_sha256: Vec<String>,
    #[serde(deserialize_with = "update::read")]
    updates: Vec<training::Update>,
}
struct State {
    model: Model,
    opt: ModuleOptimizer,
    forward: Forward,
    source: CycleStream,
}
struct Run {
    state: State,
    updates: Vec<training::Update>,
    published_layout: Option<Layout>,
}
struct Restored {
    state: State,
    layout: Layout,
    moments: Moments,
}

/// Keep the exact manifest authenticated by the chain, including for an earlier
/// comparison position when the same archive has a later, valid tail.
struct Boundary {
    path: PathBuf,
    chunk: Chunk,
    manifest_sha256: String,
    window: Window,
}
struct Chain {
    end: usize,
    hash: String,
    lineage: Lineage,
    selected: Option<Boundary>,
    layouts: Vec<Layout>,
}

enum Selection {
    Progress,
    Latest,
    Position(usize),
}

fn dir(root: &Path, end: usize) -> PathBuf {
    root.join(format!("chunk-{end:03}"))
}
fn hashes(path: &Path, model: Option<&[u8]>) -> Result<Vec<String>> {
    FILES
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if i == 0
                && let Some(bytes) = model
            {
                return Ok(cycle_encoder::sha(bytes));
            }
            file_hash(&path.join(f))
        })
        .collect()
}
impl Boundary {
    fn read(path: PathBuf, window: Window) -> Result<Self> {
        let bytes = fs::read(path.join(MANIFEST)).map_err(err)?;
        Ok(Self {
            path,
            chunk: serde_json::from_slice(&bytes).map_err(err)?,
            manifest_sha256: cycle_encoder::sha(&bytes),
            window,
        })
    }

    fn at_window(&self) -> bool {
        self.chunk.source == self.window.source
            && self.chunk.tick == self.window.end
            && self.chunk.stage == self.window.group
            && self.window.source.split() == Split::Train
    }

    // Burn's file loaders can defer reads. Decode the authenticated bytes
    // themselves so a file substituted after the scan cannot be consumed.
    fn payload(&self, i: usize) -> Result<Vec<u8>> {
        let bytes = fs::read(self.path.join(FILES[i])).map_err(err)?;
        if self.chunk.payload_sha256[i] != cycle_encoder::sha(&bytes) {
            return Err(format!("campaign payload changed: {}", FILES[i]));
        }
        Ok(bytes)
    }

    fn clock(&self, plan: &Plan) -> Result<Clock> {
        let windows = plan.windows()?;
        let end = self.chunk.completed;
        if self.chunk.updates.len() != end
            || !plan.chunk_ends.contains(&end)
            || windows[end - 1] != self.window
        {
            return Err("unregistered AdamW update position".into());
        }
        Clock::registered(
            windows
                .iter()
                .zip(&self.chunk.updates)
                .map(|(w, u)| (w.group, u.counts, u.optimizer_step)),
        )
    }

    fn restore(&self, plan: &Plan, d: &Device, history: &[Layout]) -> Result<Restored> {
        let c = &self.chunk;
        if !self.at_window() || c.payload_sha256.len() != FILES.len() || self.payload(4)? != PLAN {
            return Err("registered campaign boundary mismatch".into());
        }
        let model_bytes = Bytes::from_bytes_vec(self.payload(0)?).shared();
        let layout = binding::layout(model_bytes.clone())?;
        let record = ModuleRecord::from_bytes(model_bytes).map_err(err)?;
        let model = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d)
            .try_load_record(record)
            .map_err(err)?;
        if weight_hash(&model) != c.weights_sha256
            || Encoder::linear_digest(&model.encoder) != plan.projection_sha256
        {
            return Err("candidate/projection mismatch".into());
        }
        if binding::model_layout(&model)? != layout || history.iter().any(|prior| prior != &layout)
        {
            return Err("model parameter IDs or paths changed within campaign".into());
        }
        // Validate the original IDs and rank before Burn can infer missing
        // metadata, skip a state, or panic when a tensor has no parameter ID.
        let clock = self.clock(plan)?;
        let bytes = Bytes::from_bytes_vec(self.payload(1)?).shared();
        let moments = binding::verify(&layout, &clock, bytes.clone())?;
        let adam = OptimizerRecord::from_bytes(bytes).map_err(err)?;
        let opt = AdamWConfig::new().init().load_record(adam);
        if binding::verify(&layout, &clock, opt.into_bytes().map_err(err)?)? != moments {
            return Err("AdamW state changed during restore".into());
        }
        let source = self.window.restore_source(&self.payload(3)?)?;
        let saved = serde_json::from_slice(&self.payload(2)?).map_err(err)?;
        Ok(Restored {
            state: State {
                model,
                opt,
                forward: Forward::restore(saved, Profile::Full, c.tick, d)?,
                source,
            },
            layout,
            moments,
        })
    }
}

fn chain(root: &Path, p: &Plan, windows: &[Window], requested: Selection) -> Result<Chain> {
    let mut masks = denominators::Replay::default();
    let mut lineage = Lineage::default();
    let mut last = 0;
    let mut parent = p.original_manifest.clone();
    let mut prefix = Vec::new();
    let mut gap = false;
    let mut selected = None;
    let mut layouts = Vec::new();
    for &end in &p.chunk_ends {
        let path = dir(root, end);
        if !path.try_exists().map_err(err)? {
            gap = true;
            continue;
        }
        if gap {
            return Err("campaign chunk chain has a gap".into());
        }
        let boundary = Boundary::read(path, windows[end - 1])?;
        let c = &boundary.chunk;
        // Preserve the full history scan, but track model IDs only through the
        // selected position. Independent archives have their own parameter IDs.
        let model = match requested {
            Selection::Progress => None,
            Selection::Position(target) if end > target => None,
            _ => Some(fs::read(boundary.path.join(FILES[0])).map_err(err)?),
        };
        let version_ok = match (&*c.format, &c.execution, &c.training) {
            ("emo.c040.campaign-chunk.v1", None, None) => true,
            ("emo.c040.campaign-chunk.v2", Some(engine), None)
            | ("emo.c040.campaign-chunk.v3", Some(engine), Some(_)) => engine.registered(p),
            _ => false,
        };
        if !version_ok
            || c.registration_sha256 != PLAN_HASH
            || c.parent_manifest_sha256 != parent
            || c.status != "unqualified_research_candidate"
            || c.backend != "burn-0.22.1-flex-f32"
            || c.completed != end
            || !boundary.at_window()
            || c.updates.len() != end
            || c.payload_sha256 != hashes(&boundary.path, model.as_deref())?
            || c.payload_sha256[4] != PLAN_HASH
            || (last > 0 && serde_json::to_vec(&c.updates[..last]).map_err(err)? != prefix)
        {
            return Err(format!("invalid campaign chunk {end}"));
        }
        // The earlier updates are byte-equivalent to the prefix already verified.
        for (u, w) in c.updates[last..].iter().zip(&windows[last..end]) {
            update::verify(*w, u, &mut masks)?;
        }
        lineage.append(
            c.training.as_ref(),
            c.execution
                .as_ref()
                .map(|e| e.executing_binary_sha256.as_str()),
            last,
            &parent,
            end,
        )?;
        prefix = serde_json::to_vec(&c.updates).map_err(err)?;
        parent = boundary.manifest_sha256.clone();
        last = end;
        if let Some(bytes) = model {
            layouts.push(binding::layout(Bytes::from_bytes_vec(bytes))?);
            if !matches!(requested, Selection::Position(target) if target != end) {
                selected = Some(boundary);
            }
        }
    }
    Ok(Chain {
        end: last,
        hash: parent,
        lineage,
        selected,
        layouts,
    })
}
impl Run {
    fn new(original: &Path, plan: &Plan, first: Window, d: &Device) -> Result<Self> {
        if file_hash(&original.join(MANIFEST))? != plan.original_manifest {
            return Err("wrong original projection source".into());
        }
        let projection = ResidentManifest::verified(original)?
            .model(original, d)?
            .encoder;
        if Encoder::linear_digest(&projection) != plan.projection_sha256 {
            return Err("wrong event projection".into());
        }
        d.seed(plan.model_seed);
        Ok(Self {
            state: State {
                model: Model::with_encoder(Profile::Full, projection, d),
                opt: AdamWConfig::new().init(),
                forward: Forward::new(Profile::Full, d),
                source: CycleStream::new(first.source)?,
            },
            updates: vec![],
            published_layout: None,
        })
    }
    fn advance(
        &mut self,
        w: Window,
        previous: Option<Window>,
        d: &Device,
        masks: &mut denominators::Replay,
    ) -> Result<()> {
        let state = &mut self.state;
        if w.start == 0 {
            state.source = CycleStream::new(w.source)?;
            state.forward = Forward::new(Profile::Full, d);
            if previous.is_some_and(|old| old.group != w.group) {
                state.opt = AdamWConfig::new().init();
            }
        }
        if state.source.spec() != w.source
            || state.source.consumed() != w.start
            || w.source.split() != Split::Train
        {
            return Err("source range differs from prospective window".into());
        }
        let projection = state.model.encoder.valid();
        let plain = d.clone().without_autodiff();
        let rows = state
            .source
            .by_ref()
            .take((w.end - w.start) as usize)
            .map(|item| {
                let (row, src) = item?;
                let enc =
                    Encoder::encode_with(&projection, &src, Mode::MaskCurrentReceipt, &plain)?;
                Ok((row, Some(enc.vector())))
            });
        let (m, u) = training::train_with_readout(
            state.model.clone(),
            &mut state.opt,
            &mut state.forward,
            rows,
            w.group,
            d,
            bounded::readout,
        )?;
        update::verify(w, &u, masks)?;
        eprintln!(
            "window {} stage {} family {} end {} masks {:?}",
            self.updates.len() + 1,
            w.group,
            w.source.family(),
            u.end_tick,
            u.counts
        );
        state.model = m;
        self.updates.push(u);
        Ok(())
    }
    fn save(
        &mut self,
        at: &Path,
        plan: &Plan,
        parent: &str,
        w: Window,
        publication: &Publication,
    ) -> Result<String> {
        let state = &self.state;
        let (hash, layout) = publish(at, |p| {
            state
                .model
                .clone()
                .save_file(p.join(FILES[0]))
                .map_err(err)?;
            state.opt.save(p.join(FILES[1])).map_err(err)?;
            fs::write(
                p.join(FILES[2]),
                serde_json::to_vec(&state.forward.save()).map_err(err)?,
            )
            .map_err(err)?;
            fs::write(p.join(FILES[3]), state.source.snapshot()?).map_err(err)?;
            fs::write(p.join(FILES[4]), PLAN).map_err(err)?;
            let c = json!({"format":"emo.c040.campaign-chunk.v3","execution":Engine::current()?,"training":publication,"registration_sha256":PLAN_HASH,
            "parent_manifest_sha256":parent,"backend":"burn-0.22.1-flex-f32","status":"unqualified_research_candidate",
            "completed":self.updates.len(),"stage":w.group,"source":state.source.spec(),"tick":state.source.consumed(),
            "weights_sha256":weight_hash(&state.model),"payload_sha256":hashes(p, None)?,"updates":self.updates});
            let bytes = serde_json::to_vec_pretty(&c).map_err(err)?;
            fs::write(p.join(MANIFEST), &bytes).map_err(err)?;
            let boundary = Boundary::read(p.to_owned(), w)?;
            if boundary.manifest_sha256 != cycle_encoder::sha(&bytes) {
                return Err("campaign manifest changed before publication".into());
            }
            let restored =
                boundary.restore(plan, &Device::flex(), self.published_layout.as_slice())?;
            if restored.layout != binding::model_layout(&state.model)?
                || restored.moments
                    != binding::verify(
                        &restored.layout,
                        &boundary.clock(plan)?,
                        state.opt.into_bytes().map_err(err)?,
                    )?
            {
                return Err("model IDs or AdamW state changed before publication".into());
            }
            Ok((boundary.manifest_sha256, restored.layout))
        })?;
        self.published_layout = Some(layout);
        Ok(hash)
    }
}
pub fn train(original: &Path, root: &Path, until: usize) -> Result<Value> {
    let p = Plan::registered()?;
    let windows = p.windows()?;
    if !p.chunk_ends.contains(&until) {
        return Err("requested end is not a registered chunk".into());
    }
    // Parent must already be a durable campaign directory, created by the operator.
    if !root.is_dir() {
        return Err("create a new campaign directory or specify an existing run".into());
    }
    if file_hash(&original.join(MANIFEST))? != p.original_manifest {
        return Err("wrong original projection source".into());
    }
    let Chain {
        end: start,
        hash: mut parent,
        selected,
        layouts,
        ..
    } = chain(root, &p, &windows, Selection::Latest)?;
    if until < start {
        return Err("campaign already past requested position".into());
    }
    let d = Device::flex().autodiff();
    let mut r = match selected {
        Some(boundary) => {
            let restored = boundary.restore(&p, &d, &layouts)?;
            Run {
                state: restored.state,
                updates: boundary.chunk.updates,
                published_layout: Some(restored.layout),
            }
        }
        None => Run::new(original, &p, windows[0], &d)?,
    };
    // Reading an already published boundary performs no training.
    if until == start {
        return Ok(
            json!({"id":p.id,"start":start,"completed":until,"last_manifest_sha256":parent,
                   "elapsed_s":0.0,"rows_processed_this_call":0,"optimizer_steps_this_call":0,"training_invocation_id":null}),
        );
    }
    let invocation = Invocation::begin(root, start, &parent)?;
    let mut previously_published = start;
    let began = Instant::now();
    let mut masks = denominators::Replay::default();
    for i in start..until {
        r.advance(
            windows[i],
            i.checked_sub(1).map(|k| windows[k]),
            &d,
            &mut masks,
        )?;
        if p.chunk_ends.contains(&(i + 1)) {
            let publication = Publication {
                invocation: invocation.clone(),
                first_update: previously_published + 1,
                last_update: i + 1,
            };
            parent = r.save(&dir(root, i + 1), &p, &parent, windows[i], &publication)?;
            previously_published = i + 1;
            eprintln!(
                "committed {} elapsed_s {:.3} manifest {}",
                i + 1,
                began.elapsed().as_secs_f64(),
                parent
            );
        }
    }
    Ok(
        json!({"id":p.id,"start":start,"completed":until,"last_manifest_sha256":parent,"elapsed_s":began.elapsed().as_secs_f64(),
    "training_invocation_id":invocation.id(),"optimizer_steps_this_call":until-start,"rows_processed_this_call":windows[start..until].iter().map(|w|w.end-w.start).sum::<u64>()}),
    )
}
pub fn check(root: &Path) -> Result<Value> {
    let p = Plan::registered()?;
    let chain = chain(root, &p, &p.windows()?, Selection::Latest)?;
    let boundary = chain.selected.ok_or("empty campaign")?;
    let r = boundary
        .restore(&p, &Device::flex().autodiff(), &chain.layouts)?
        .state;
    let mut counts = [0usize; 6];
    for u in &boundary.chunk.updates {
        for (total, n) in counts.iter_mut().zip(u.counts) {
            *total += n;
        }
    }
    Ok(
        json!({"completed":boundary.chunk.completed,"manifest_sha256":boundary.manifest_sha256,"weights_sha256":weight_hash(&r.model),"optimizer_loaded":true,
        "hidden_sha256":cycle_encoder::digest(&r.forward.save()),"source_sha256":cycle_encoder::sha(&r.source.snapshot()?),
        "source":r.source.spec(),"tick":r.source.consumed(),"objective_names":training::LOSS_NAMES,"counts":counts}),
    )
}
pub fn frozen(root: &Path) -> Result<(Plan, Value)> {
    let (p, freeze, _) = frozen_lineage(root)?;
    Ok((p, freeze))
}

pub fn frozen_lineage(root: &Path) -> Result<(Plan, Value, Lineage)> {
    let (plan, freeze, lineage, _) = frozen_model(root, &Device::flex())?;
    Ok((plan, freeze, lineage))
}
fn frozen_model(root: &Path, device: &Device) -> Result<(Plan, Value, Lineage, Model)> {
    let p = Plan::registered()?;
    let w = p.windows()?;
    let chain = chain(root, &p, &w, Selection::Position(w.len()))?;
    let boundary = chain
        .selected
        .ok_or("only completed registered campaign may enter validation")?;
    let candidate = boundary.restore(&p, device, &chain.layouts)?.state.model;
    Ok((
        p,
        json!({"registration_sha256":PLAN_HASH,"completed":boundary.chunk.completed,"final_manifest_sha256":boundary.manifest_sha256,
        "weights_sha256":boundary.chunk.weights_sha256,"status":"NOT_QUALIFIED"}),
        chain.lineage,
        candidate,
    ))
}
pub fn heldout(
    root: &Path,
    freeze: &Value,
    observe: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
) -> Result<usize> {
    heldout_extent(root, freeze, Extent::RegisteredPrefix, observe)
}
enum Extent {
    RegisteredPrefix,
    CompleteLife,
}
pub fn heldout_six_hour(
    root: &Path,
    freeze: &Value,
    observe: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
) -> Result<usize> {
    if freeze["weights_sha256"]
        != "7ee0191cef38e849cbe319214d9ce15e072d44e98e5b005e45ab23ec2be0ec29"
    {
        return Err("coverage requires the frozen 74-window semantic weights".into());
    }
    heldout_extent(root, freeze, Extent::CompleteLife, observe)
}
fn heldout_extent(
    root: &Path,
    freeze: &Value,
    extent: Extent,
    observe: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
) -> Result<usize> {
    let d = Device::flex();
    let (p, v, _, candidate) = frozen_model(root, &d)?;
    if &v != freeze {
        return Err("campaign changed after freeze".into());
    }
    let m = candidate.valid();
    let spec = Spec::standard(Kind::Long, p.validation_long, p.validation_seed);
    let source = CycleStream::campaign_validation_v1(spec)?.map(|item| {
        let (row, src) = item?;
        if row.tick == 1 {
            cycle_encoder::verify(src.snapshot())?;
        }
        Ok((row, src))
    });
    let origins = match extent {
        Extent::RegisteredPrefix => p.validation_origins,
        Extent::CompleteLife => spec.ticks,
    };
    bounded::evaluation::paired(&m, &d, source, origins, observe)
}
/// Inspect an existing run without touching held-out data or training state.
pub fn progress(root: &Path) -> Result<Value> {
    let p = Plan::registered()?;
    let windows = p.windows()?;
    if !root.is_dir() {
        return Err("campaign root does not exist".into());
    }
    let Chain {
        end: completed,
        hash: parent,
        lineage,
        ..
    } = chain(root, &p, &windows, Selection::Progress)?;
    let next_chunk = p.chunk_ends.iter().find(|&&end| end > completed);
    Ok(
        json!({"registration_sha256":PLAN_HASH,"last_manifest_sha256":parent,
        "training_lineage":lineage,"completed":completed,"total":windows.len(),"next_chunk":next_chunk,
        "next_window":windows.get(completed),"train_rows_done":windows[..completed].iter().map(|w|w.end-w.start).sum::<u64>()}),
    )
}

/// Check numerical continuation after restoring the optimizer, source and hidden state.
/// Archive bytes can differ across independent processes because Burn parameter IDs differ.
pub fn compare_prefix(left: &Path, right: &Path, end: usize) -> Result<Value> {
    let p = Plan::registered()?;
    let w = p.windows()?;
    if !p.chunk_ends.contains(&end) {
        return Err("unregistered comparison boundary".into());
    }
    let device = Device::flex();
    let boundary = |root: &Path| -> Result<(Chunk, Moments)> {
        let chain = chain(root, &p, &w, Selection::Position(end))?;
        let selected = chain.selected.ok_or("comparison prefix incomplete")?;
        let restored = selected.restore(&p, &device, &chain.layouts)?;
        Ok((selected.chunk, restored.moments))
    };
    let (left, left_moments) = boundary(left)?;
    let (right, right_moments) = boundary(right)?;
    if left.weights_sha256 != right.weights_sha256
        || left.payload_sha256[2..4] != right.payload_sha256[2..4]
        || serde_json::to_vec(&left.updates).map_err(err)?
            != serde_json::to_vec(&right.updates).map_err(err)?
    {
        return Err("restored continuation differs from continuous reference".into());
    }
    if left_moments != right_moments {
        return Err("AdamW moments differ from continuous reference".into());
    }
    Ok(
        json!({"end":end,"matched_weights_sha256":left.weights_sha256,"matched_forward_sha256":left.payload_sha256[2],
        "matched_source_sha256":left.payload_sha256[3],"matched_updates":left.updates}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_sources_are_bound_to_the_registered_position() {
        let windows = Plan::registered().unwrap().windows().unwrap();
        let first = windows[0];
        for window in [first, windows[1], windows[2]] {
            let mut source = CycleStream::new(window.source).unwrap();
            source.nth(window.end as usize - 1).unwrap().unwrap();
            let bytes = source.snapshot().unwrap();
            window.restore_source(&bytes).unwrap();
            if window != first {
                assert_eq!(
                    first.restore_source(&bytes).err().as_deref(),
                    Some("source cursor mismatch")
                );
            }
        }
    }

    #[test]
    fn train_families_and_ranges() {
        let mut p = Plan::registered().unwrap();
        let w = p.windows().unwrap();
        assert_eq!(w.len(), 74);
        assert_eq!(w.iter().map(|w| w.end - w.start).sum::<u64>(), 492800);
        assert_eq!(
            w.iter()
                .map(|w| w.source.family())
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            32
        );
        assert_eq!(w[1].start, 200);
        assert_eq!(w[2].start, 0);
        p.fast_short[0] = 8;
        assert!(p.windows().is_err());
        p.fast_short[0] = 9;
        assert!(p.windows().is_err());
    }
}
