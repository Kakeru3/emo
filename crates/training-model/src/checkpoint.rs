use super::*;
use burn::{
    module::{ModuleVisitor, Param},
    optim::{AdamWConfig, ModuleOptimizer},
};
use emo_training_data::{Kind, Spec, Stream};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
pub const ARCH: &str = "emo-c040-rtp-v1";
const FILES: [&str; 4] = ["model.bpk", "adam.bpk", "forward.json", "stream.json"];
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub input_schema_sha256: String,
    pub effective_config_sha256: String,
    pub backend: String,
    pub architecture: String,
    pub input_profile: String,
    pub qualification_status: String,
    pub profile: Profile,
    pub stage: usize,
    pub seed: u64,
    pub tick: u64,
    pub weights_sha256: String,
    pub file_sha256: [String; 4],
}
pub struct Run {
    backend: String,
    pub model: Model,
    pub opt: ModuleOptimizer,
    pub forward: Forward,
    pub stream: Stream,
    pub profile: Profile,
    pub stage: usize,
    pub seed: u64,
}
pub(crate) fn file_hash(p: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = fs::File::open(p).map_err(|e| e.to_string())?;
    let mut buf = [0; 16384];
    let mut h = Sha256::new();
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
#[derive(Default)]
struct Hash(Sha256);
impl ModuleVisitor for Hash {
    fn visit_float<const N: usize>(&mut self, p: &Param<Tensor<N>>) {
        for d in p.val().dims() {
            self.0.update((d as u64).to_le_bytes());
        }
        for value in p.val().into_data().try_to_vec::<f32>().unwrap() {
            self.0.update(value.to_le_bytes());
        }
    }
}
pub fn weight_hash(m: &Model) -> String {
    let mut h = Hash::default();
    m.visit(&mut h);
    format!("{:x}", h.0.finalize())
}
fn input_sha() -> String {
    format!(
        "{:x}",
        Sha256::digest(include_bytes!("../profiles/input24-v1.json"))
    )
}
fn config_sha(profile: Profile, stage: usize, backend: &str) -> String {
    let effective = serde_json::json!({"arch":ARCH,"backend":backend,"stage":stage,"groups":profile.dims(),"encoded_width":profile.width(),"period_ticks":RATES,"tau_s":TAU_SECONDS,"windows":profile.windows(),"lr":training::LR,"loss_weights":training::LOSS_WEIGHTS,"step_ms":emo_training_data::STEP_MS,"input_schema":input_sha()});
    format!("{:x}", Sha256::digest(effective.to_string()))
}
fn backend_name(d: &Device) -> String {
    if d == &Device::flex() {
        "burn-0.22.1-flex-f32".into()
    } else {
        "burn-0.22.1-wgpu-discrete0-f32".into()
    }
}
impl Run {
    pub fn new(p: Profile, seed: u64, d: &Device) -> Result<Self, String> {
        d.seed(seed);
        Ok(Self {
            backend: backend_name(d),
            model: Model::new(p, d),
            opt: AdamWConfig::new().init(),
            forward: Forward::new(p, d),
            stream: Stream::new(Spec::standard(Kind::Long, 7, seed))?,
            profile: p,
            stage: 0,
            seed,
        })
    }
    pub fn switch_history(&mut self, spec: Spec, d: &Device) -> Result<(), String> {
        if spec.dataset_seed != self.seed
            || spec.split() != emo_training_data::Split::Train
            || spec != Spec::standard(spec.kind, spec.history, spec.dataset_seed)
        {
            return Err("expected standard training history of the same dataset".into());
        }
        self.stream = Stream::new(spec)?;
        self.forward = Forward::new(self.profile, d);
        Ok(())
    }
    pub fn advance(&mut self, d: &Device) -> Result<training::Update, String> {
        let (m, report) = training::window(
            self.model.clone(),
            &mut self.opt,
            &mut self.forward,
            &mut self.stream,
            self.profile,
            self.stage,
            d,
        )?;
        self.model = m;
        Ok(report)
    }
    pub fn next_stage(&mut self, d: &Device) -> Result<(), String> {
        if self.stage >= 2 {
            return Err("slow is final stage".into());
        }
        self.stage += 1;
        self.forward = Forward::new(self.profile, d);
        self.stream = Stream::new(self.stream.spec())?;
        self.opt = AdamWConfig::new().init();
        Ok(())
    }
    pub fn save(&self, path: &Path) -> Result<Manifest, String> {
        publish(path, |path| {
            self.model
                .clone()
                .save_file(path.join(FILES[0]))
                .map_err(|e| format!("{e:?}"))?;
            self.opt
                .save(path.join(FILES[1]))
                .map_err(|e| format!("{e:?}"))?;
            fs::write(
                path.join(FILES[2]),
                serde_json::to_vec(&self.forward.save()).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            fs::write(path.join(FILES[3]), self.stream.checkpoint()?).map_err(|e| e.to_string())?;
            let digests = FILES
                .map(|f| file_hash(&path.join(f)))
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?;
            let m = Manifest {
                input_schema_sha256: input_sha(),
                effective_config_sha256: config_sha(self.profile, self.stage, &self.backend),
                backend: self.backend.clone(),
                architecture: ARCH.into(),
                input_profile: INPUT_PROFILE.into(),
                qualification_status: "candidate".into(),
                profile: self.profile,
                stage: self.stage,
                seed: self.seed,
                tick: self.stream.consumed(),
                weights_sha256: weight_hash(&self.model),
                file_sha256: digests.try_into().unwrap(),
            };
            fs::write(
                path.join("manifest.json"),
                serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            Ok(m)
        })
    }
    pub fn load(path: &Path, d: &Device) -> Result<Self, String> {
        let m = Manifest::verified(path, d)?;
        let (stream, forward) = m.restore_cursor(path, d)?;
        let p = m.profile;
        d.seed(m.seed);
        let model = m.load_weights(path, d)?;
        let opt = AdamWConfig::new()
            .init()
            .load(path.join(FILES[1]))
            .map_err(|e| format!("{e:?}"))?;
        Ok(Self {
            backend: m.backend,
            model,
            opt,
            forward,
            stream,
            profile: p,
            stage: m.stage,
            seed: m.seed,
        })
    }
}

impl Manifest {
    fn verified(path: &Path, d: &Device) -> Result<Self, String> {
        let bytes = |f: &str| fs::read(path.join(f)).map_err(|e| e.to_string());
        let m: Manifest =
            serde_json::from_slice(&bytes("manifest.json")?).map_err(|e| e.to_string())?;
        if m.architecture != ARCH
            || m.input_schema_sha256 != input_sha()
            || m.effective_config_sha256 != config_sha(m.profile, m.stage, &m.backend)
            || m.backend != backend_name(d)
            || m.input_profile != INPUT_PROFILE
            || m.qualification_status != "candidate"
            || m.stage > 2
        {
            return Err("unsupported checkpoint profile/status/stage".into());
        }
        for (name, hash) in FILES.iter().zip(&m.file_sha256) {
            if file_hash(&path.join(name))? != *hash {
                return Err(format!("checkpoint digest mismatch: {name}"));
            }
        }
        Ok(m)
    }
    fn restore_cursor(&self, path: &Path, d: &Device) -> Result<(Stream, Forward), String> {
        let m = self;
        let bytes = |f: &str| fs::read(path.join(f)).map_err(|e| e.to_string());
        let stream = Stream::restore(&bytes(FILES[3])?)?;
        let p = m.profile;
        if stream.consumed() != m.tick
            || stream.spec() != Spec::standard(stream.spec().kind, stream.spec().history, m.seed)
            || stream.spec().split() != emo_training_data::Split::Train
            || !m
                .tick
                .is_multiple_of((RATES[m.stage] * p.windows()[m.stage]) as u64)
        {
            return Err("training cursor/phase mismatch".into());
        }
        let f = serde_json::from_slice(&bytes(FILES[2])?).map_err(|e| e.to_string())?;
        let forward = Forward::restore(f, p, m.tick, d)?;
        Ok((stream, forward))
    }
    fn load_weights(&self, path: &Path, d: &Device) -> Result<Model, String> {
        let model = Model::new(self.profile, d)
            .try_load_file(path.join(FILES[0]))
            .map_err(|e| format!("{e:?}"))?;
        if weight_hash(&model) != self.weights_sha256 {
            return Err("checkpoint model digest mismatch".into());
        }
        Ok(model)
    }
    /// Verify the immutable checkpoint and load prediction weights on the bare
    /// device. Validation starts a fresh stream and zero hidden state.
    pub fn inference(path: &Path, device: &Device) -> Result<(Self, Model), String> {
        let d = device.clone().without_autodiff();
        let m = Self::verified(path, &d)?;
        m.restore_cursor(path, &d)?;
        let weights = m.load_weights(path, &d)?;
        Ok((m, weights))
    }
}

pub(crate) fn publish<T>(
    path: &Path,
    build: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let name = path
        .file_name()
        .ok_or("checkpoint requires a new directory name")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_dir = fs::File::open(parent).map_err(|e| e.to_string())?;
    let staging = tempfile::Builder::new()
        .prefix(".emo-checkpoint-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let path = staging.path();
    let result = build(path)?;
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        fs::File::open(entry.map_err(|e| e.to_string())?.path())
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
    }
    fs::File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    // Publish only complete checkpoints. Even competing saves to an empty
    // existing directory cannot replace the winning writer's location.
    rustix::fs::renameat_with(
        &parent_dir,
        path.file_name().unwrap(),
        &parent_dir,
        name,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(|e| e.to_string())?;
    let _published = staging.keep();
    parent_dir.sync_all().map_err(|e| e.to_string())?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_publication_does_not_overwrite_an_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("window");
        fs::create_dir(&dest).unwrap();
        let run = Run::new(Profile::Smoke, 713, &Device::flex().autodiff()).unwrap();
        assert!(run.save(&dest).is_err());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        fs::remove_dir(&dest).unwrap();
        run.save(&dest).unwrap();
        assert!(Manifest::inference(&dest, &Device::flex()).is_ok());
    }
}
