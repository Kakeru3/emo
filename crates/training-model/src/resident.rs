//! Single-pass research architecture using the frozen full C-030 feature vector.
pub mod body_delta;
pub mod cohort;
#[cfg(feature = "wgpu")]
pub mod gpu;
pub mod parent_delta;
pub mod parent_training;
use super::*;
use burn::optim::{AdamWConfig, ModuleOptimizer};
use checkpoint::{file_hash, publish, weight_hash};
use cycle_encoder::{
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{Kind, Spec, Split};
use serde_json::{Value, json};
use std::{fs, path::Path};
pub const CONFIG: &[u8] = include_bytes!("../profiles/resident512-v1.json");
const INPUT_SCHEMA: &[u8] = include_bytes!("../profiles/resident-input-v1.json");
pub const ARCH: &str = "emo.c030-resident.512.single-pass.v1";
const ARTIFACT: &str = "bae067a0c0872d84980894bb80fc4bbc11ce70702d2a9944b0fce26c6b0634f4";
const PROJECTION: &str = "037915773db379d44852dd7050fff3d2e952f4aec28ea8ff30df66f1a30e3e8d";
pub const FILES: [&str; 6] = [
    "model.bpk",
    "adam.bpk",
    "forward.json",
    "source.json",
    "profile.json",
    "input_schema.json",
];
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn hashes(path: &Path) -> Result<Vec<String>, String> {
    FILES.iter().map(|f| file_hash(&path.join(f))).collect()
}
fn config_digest(stage: usize) -> String {
    cycle_encoder::digest(&(
        ARCH,
        cycle_encoder::sha(CONFIG),
        cycle_encoder::sha(INPUT_SCHEMA),
        cycle_encoder::sha(cycle_encoder::PROFILE),
        stage,
        Profile::Full.dims(),
        Profile::Full.windows(),
        RATES,
        TAU_SECONDS,
        training::LOSS_WEIGHTS,
        training::LR,
        emo_training_data::HORIZONS,
    ))
}
fn standard(history: u32) -> Spec {
    Spec::standard(Kind::Long, history, 713)
}
fn rows<'a>(
    source: &'a mut CycleStream,
    projection: Linear,
    d: Device,
    ticks: usize,
) -> impl Iterator<Item = training::InputCycle> + 'a {
    source.take(ticks).map(move |item| {
        let (row, snapshot) = item?;
        let encoded = Encoder::encode_with(&projection, &snapshot, Mode::MaskCurrentReceipt, &d)?;
        Ok((row, Some(encoded.vector())))
    })
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct ResidentManifest {
    pub architecture: String,
    pub status: String,
    pub config_sha256: String,
    pub input_schema_sha256: String,
    pub source_weights_sha256: String,
    pub projection_sha256: String,
    pub stage: usize,
    pub tick: u64,
    pub spec: Spec,
    pub weights_sha256: String,
    pub files: Vec<String>,
}
struct ResidentRun {
    model: Model,
    opt: ModuleOptimizer,
    forward: Forward,
    source: CycleStream,
    stage: usize,
}
impl ResidentRun {
    pub fn new(bundle: &Path, d: &Device) -> Result<Self, String> {
        let (manifest, source) = cycle_encoder::experiment::load_frozen(bundle)?;
        if manifest.weights_sha256 != ARTIFACT || manifest.projection_sha256 != PROJECTION {
            return Err("wrong source encoder generation".into());
        }
        d.seed(713);
        let model = Model::with_encoder(Profile::Full, source.into_projection(), d);
        Ok(Self {
            model,
            opt: AdamWConfig::new().init(),
            forward: Forward::new(Profile::Full, d),
            source: CycleStream::new(standard(7))?,
            stage: 0,
        })
    }
    pub fn next_stage(&mut self, d: &Device) -> Result<(), String> {
        if self.stage >= 2 || self.source.consumed() == 0 {
            return Err("next stage needs a previous trained stage".into());
        }
        self.stage += 1;
        self.forward = Forward::new(Profile::Full, d);
        self.source = CycleStream::new(self.source.spec())?;
        self.opt = AdamWConfig::new().init();
        Ok(())
    }
    pub fn advance(&mut self, d: &Device) -> Result<training::Update, String> {
        let n = Profile::Full.windows()[self.stage] * RATES[self.stage];
        if self.source.spec().ticks - self.source.consumed() < n as u64 {
            return Err("insufficient history for full window".into());
        }
        let projected = rows(
            &mut self.source,
            self.model.encoder.valid(),
            d.clone().without_autodiff(),
            n,
        );
        let (m, update) = training::train_prepared(
            self.model.clone(),
            &mut self.opt,
            &mut self.forward,
            projected,
            self.stage,
            d,
        )?;
        self.model = m;
        Ok(update)
    }
    fn save_parts(&self, p: &Path, profile: &[u8]) -> Result<(), String> {
        self.model
            .clone()
            .save_file(p.join(FILES[0]))
            .map_err(err)?;
        self.opt.save(p.join(FILES[1])).map_err(err)?;
        fs::write(
            p.join(FILES[2]),
            serde_json::to_vec(&self.forward.save()).map_err(err)?,
        )
        .map_err(err)?;
        fs::write(p.join(FILES[3]), self.source.snapshot()?).map_err(err)?;
        fs::write(p.join(FILES[4]), profile).map_err(err)?;
        fs::write(p.join(FILES[5]), INPUT_SCHEMA).map_err(err)?;
        Ok(())
    }
    pub fn save(&self, path: &Path) -> Result<ResidentManifest, String> {
        if Encoder::linear_digest(&self.model.encoder) != PROJECTION {
            return Err("frozen event projection changed".into());
        }
        publish(path, |p| {
            self.save_parts(p, CONFIG)?;
            let m = ResidentManifest {
                architecture: ARCH.into(),
                status: "unqualified_research_candidate".into(),
                config_sha256: config_digest(self.stage),
                input_schema_sha256: cycle_encoder::sha(INPUT_SCHEMA),
                source_weights_sha256: ARTIFACT.into(),
                projection_sha256: PROJECTION.into(),
                stage: self.stage,
                tick: self.source.consumed(),
                spec: self.source.spec(),
                weights_sha256: weight_hash(&self.model),
                files: hashes(p)?,
            };
            fs::write(
                p.join("manifest.json"),
                serde_json::to_vec_pretty(&m).map_err(err)?,
            )
            .map_err(err)?;
            Ok(m)
        })
    }
    pub fn load(p: &Path, d: &Device) -> Result<Self, String> {
        let m = ResidentManifest::verified(p)?;
        Self::restore(p, d, &m)
    }
    fn restore(p: &Path, d: &Device, m: &ResidentManifest) -> Result<Self, String> {
        let model = m.model(p, d)?;
        Self::restore_parts(p, d, model, m.tick, m.spec, m.stage)
    }
    fn restore_parts(
        p: &Path,
        d: &Device,
        model: Model,
        tick: u64,
        spec: Spec,
        stage: usize,
    ) -> Result<Self, String> {
        let source = CycleStream::restore(&fs::read(p.join(FILES[3])).map_err(err)?)?;
        if source.spec() != spec || source.consumed() != tick {
            return Err("resident source cursor mismatch".into());
        }
        let saved: SavedForward =
            serde_json::from_slice(&fs::read(p.join(FILES[2])).map_err(err)?).map_err(err)?;
        let forward = Forward::restore(saved, Profile::Full, tick, d)?;
        let opt = AdamWConfig::new()
            .init()
            .load(p.join(FILES[1]))
            .map_err(err)?;
        Ok(Self {
            model,
            opt,
            forward,
            source,
            stage,
        })
    }
}
impl ResidentManifest {
    /// Verify and restore a complete saved training boundary in private storage.
    /// Observation consumes no new source row and performs no optimizer step.
    pub fn for_observation(p: &Path) -> Result<Self, String> {
        let m = Self::verified(p)?;
        ResidentRun::restore(p, &Device::flex().autodiff(), &m)?;
        Ok(m)
    }
    pub fn verified(p: &Path) -> Result<Self, String> {
        let m: Self = serde_json::from_slice(&fs::read(p.join("manifest.json")).map_err(err)?)
            .map_err(err)?;
        if m.architecture != ARCH
            || m.status != "unqualified_research_candidate"
            || m.stage >= 3
            || m.spec != standard(7)
            || m.tick == 0
            || m.tick > m.spec.ticks
            || !m
                .tick
                .is_multiple_of((Profile::Full.windows()[m.stage] * RATES[m.stage]) as u64)
            || m.config_sha256 != config_digest(m.stage)
            || m.input_schema_sha256 != cycle_encoder::sha(INPUT_SCHEMA)
            || m.projection_sha256 != PROJECTION
            || m.source_weights_sha256 != ARTIFACT
            || m.files != hashes(p)?
            || m.files[4] != cycle_encoder::sha(CONFIG)
            || m.files[5] != cycle_encoder::sha(INPUT_SCHEMA)
        {
            return Err("resident profile, cursor or file digest mismatch".into());
        }
        Ok(m)
    }
    pub(crate) fn model(&self, p: &Path, d: &Device) -> Result<Model, String> {
        load_weights(p, d, &self.weights_sha256)
    }
}
fn load_weights(p: &Path, d: &Device, expected: &str) -> Result<Model, String> {
    let projection = LinearConfig::new(32, 128).init(d);
    let model = Model::with_encoder(Profile::Full, projection, d)
        .try_load_file(p.join(FILES[0]))
        .map_err(err)?;
    if weight_hash(&model) != expected || Encoder::linear_digest(&model.encoder) != PROJECTION {
        return Err("resident parameter mismatch".into());
    }
    Ok(model)
}
pub fn evaluate(p: &Path, history: u32, ticks: usize) -> Result<Value, String> {
    let spec = standard(history);
    if spec.split() != Split::Validation || ticks == 0 || ticks as u64 > spec.ticks {
        return Err("use a positive held-out validation interval".into());
    }
    let manifest = ResidentManifest::verified(p)?;
    let d = Device::flex();
    let m = manifest.model(p, &d)?;
    let mut stream = CycleStream::new(spec)?;
    let e = training::evaluate_prepared(
        &m,
        Profile::Full,
        rows(&mut stream, m.encoder.clone(), d.clone(), ticks),
        &d,
    )?;
    Ok(
        json!({"validation":e,"history":history,"weights_sha256":manifest.weights_sha256,"projection_sha256":PROJECTION,"status":manifest.status,"architecture":ARCH,"group_updates":[ticks,ticks/10,ticks/600]}),
    )
}
/// Offline single-pass timing includes the causal source adapter, encoder,
/// recurrent update, transition, readouts and synchronous numeric readback.
fn budget(p: &Path, history: u32, ticks: usize) -> Result<Value, String> {
    let spec = standard(history);
    if spec.split() != Split::Validation || ticks == 0 || ticks as u64 > spec.ticks {
        return Err("unsupported timing interval".into());
    }
    let manifest = ResidentManifest::verified(p)?;
    let d = Device::flex();
    let model = manifest.model(p, &d)?;
    let mut forward = Forward::new(Profile::Full, &d);
    let pass = RecurrentPass::inference(&model, &d);
    let mut source = CycleStream::new(spec)?;
    let mut last_cycle = Value::Null;
    let mut times = Vec::with_capacity(ticks);
    let mut slow_times = Vec::new();
    for _ in 0..ticks {
        let start = std::time::Instant::now();
        let (row, snapshot) = source.next().ok_or("early end of stream")??;
        let encoded =
            Encoder::encode_with(&model.encoder, &snapshot, Mode::MaskCurrentReceipt, &d)?;
        forward.step_encoded(&pass, encoded.vector());
        let h = forward.joint();
        let result =
            values(model.predictions(h.clone(), model.transition(h, row.input.action, &d)));
        if !result.iter().all(|v| v.is_finite()) {
            return Err("nonfinite prediction".into());
        }
        let us = start.elapsed().as_micros() as u64;
        times.push(us);
        if row.tick == ticks as u64 {
            let block_digests = encoded
                .blocks
                .map(|block| cycle_encoder::digest(&values(block)));
            last_cycle = json!({"source":snapshot.snapshot().source,"observations_sha256":snapshot.snapshot().source_digest,"sim_ms":row.sim_ms,"read_slots":encoded.reads,"blocks_sha256":block_digests,"hidden_widths":forward.h.each_ref().map(|h|h.dims()[1]),"forecast":result,"current_receipt_masked":true});
        }
        if row.slow_update {
            slow_times.push(us);
        }
    }
    times.sort_unstable();
    let percentile = |p: usize| times[(p * ticks).div_ceil(100) - 1];
    Ok(
        json!({"clock":"wall_microseconds","rows":ticks,"history":history,"p50_us":percentile(50),"p95_us":percentile(95),"p99_us":percentile(99),"max_us":times[ticks-1],"over_80000_us":times.iter().filter(|&&t|t>80_000).count(),"over_100000_us":times.iter().filter(|&&t|t>100_000).count(),"slow_boundary_us":slow_times,"offline_single_pass":true,"last_cycle":last_cycle,"includes_durable_commit":false,"weights_sha256":manifest.weights_sha256}),
    )
}
pub fn cli(args: &[String]) -> Result<(), String> {
    const HELP: &str = "resident train ENCODER_BUNDLE WINDOWS NEW_DIR | resident resume|next-stage CHECKPOINT WINDOWS NEW_DIR | resident evaluate|budget CHECKPOINT VALIDATION_HISTORY TICKS";
    let [cmd, path, n, out] = args else {
        return Err(HELP.into());
    };
    if cmd == "budget" {
        println!(
            "{}",
            budget(
                Path::new(path),
                n.parse().map_err(err)?,
                out.parse().map_err(err)?
            )?
        );
        return Ok(());
    }
    if cmd == "evaluate" {
        println!(
            "{}",
            evaluate(
                Path::new(path),
                n.parse().map_err(err)?,
                out.parse().map_err(err)?
            )?
        );
        return Ok(());
    }
    let windows: usize = n.parse().map_err(err)?;
    if windows == 0 || Path::new(out).exists() {
        return Err("positive windows and fresh output required".into());
    }
    let d = Device::flex().autodiff();
    let mut run = match cmd.as_str() {
        "train" => ResidentRun::new(Path::new(path), &d)?,
        "resume" | "next-stage" => ResidentRun::load(Path::new(path), &d)?,
        _ => return Err(HELP.into()),
    };
    if cmd == "next-stage" {
        run.next_stage(&d)?;
    }
    for _ in 0..windows {
        println!("{}", serde_json::to_string(&run.advance(&d)?).map_err(err)?);
    }
    println!(
        "{}",
        serde_json::to_string(&run.save(Path::new(out))?).map_err(err)?
    );
    Ok(())
}

/// Read-only observation tap for the registered T09q held-out interval.
/// The forward pass receives only the same masked encoding and current action
/// used by the original resident evaluator; future targets stay in the visitor.
pub fn audit_history38(
    artifact: &Path,
    mut visit: impl FnMut(&Row, &[f32; 30]) -> Result<(), String>,
) -> Result<ResidentManifest, String> {
    if file_hash(&artifact.join("manifest.json"))?
        != "40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b"
    {
        return Err("registered checkpoint manifest digest mismatch".into());
    }
    let manifest = ResidentManifest::verified(artifact)?;
    if manifest.stage != 2
        || manifest.tick != 216000
        || manifest.weights_sha256
            != "2853b7b6daa7398303c48e8f18f0f98ae19eab1d644bae0f447c7cd04d9ade8c"
        || manifest.config_sha256
            != "b1cd8141db6b3832a9dfd5ae4d990b60ea76e6b4cb450ebe87ca30d8d72ae9c9"
        || manifest.files[0] != "7cf649f00d358557c577f10467881c02cb35d0a9e7564274ee3becd768f526a6"
    {
        return Err("audit requires the registered full joined slow checkpoint".into());
    }
    let d = Device::flex().without_autodiff();
    let model = manifest.model(artifact, &d)?.valid();
    let mut state = Forward::new(Profile::Full, &d);
    let pass = RecurrentPass::inference(&model, &d);
    let mut stream = CycleStream::new(standard(38))?;
    for tick in 1..=12000 {
        let (row, source) = stream.next().ok_or("early end")??;
        if row.tick != tick {
            return Err("validation cursor discontinuity".into());
        }
        let enc = Encoder::encode_with(&model.encoder, &source, Mode::MaskCurrentReceipt, &d)?;
        state.step_encoded(&pass, enc.vector());
        let h = state.joint();
        let output =
            values(model.predictions(h.clone(), model.transition(h, row.input.action, &d)));
        visit(
            &row,
            output
                .as_slice()
                .try_into()
                .map_err(|_| "wrong forecast shape")?,
        )?;
    }
    Ok(manifest)
}
