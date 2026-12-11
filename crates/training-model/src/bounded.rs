use super::*;
use burn::{
    optim::{AdamWConfig, ModuleOptimizer},
    tensor::activation::sigmoid,
};
use checkpoint::{file_hash, publish, weight_hash};
use cycle_encoder::{
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{Kind, Spec, Split};
use resident::ResidentManifest;
use serde_json::json;
use std::{fs, path::Path};
pub mod continuous;
pub mod evaluation;
pub mod observed_hud;
const STUDY: &[u8] = include_bytes!("../profiles/bounded-resident-study.md");
const PLAN: &str = "73e8e74fc1afafe729623a4694163ec2d5d74168b7010df86b48f19fc5beee79";
const ORIGINAL: &str = "40db46f14fb84fb481ce4007dbd7875011042bdb9682fd42bbe2457916fccc3b";
const PROJECTION: &str = "037915773db379d44852dd7050fff3d2e952f4aec28ea8ff30df66f1a30e3e8d";
const ARCH: &str = "emo.resident512.bounded-anchor-v1";
const FILES: [&str; 5] = [
    "model.bpk",
    "adam.bpk",
    "forward.json",
    "source.json",
    "study.md",
];
const SEED: u64 = 420771;
type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn readout(raw: Tensor<2>, o: &Observation, d: &Device) -> Tensor<2> {
    readout_with_current(raw, [o.nutrition, o.fatigue, o.project_progress], d)
}
fn readout_with_current(raw: Tensor<2>, now: [Option<u16>; 3], d: &Device) -> Tensor<2> {
    let mut passthrough = [0.; 30];
    let mut anchor = [0.; 30];
    let mut gain = [0.; 30];
    for (h, ticks) in emo_training_data::HORIZONS.iter().enumerate() {
        let weight = 1. - (-(*ticks as f64 * 0.1) / 60.).exp();
        for c in 0..6 {
            let i = h * 6 + c;
            if let Some(value) = now.get(c) {
                gain[i] = if value.is_some() { weight as f32 } else { 1. };
                anchor[i] = value.map_or(0., |x| (1. - gain[i]) * f32::from(x) / 1000.);
            } else {
                passthrough[i] = 1.;
            }
        }
    }
    raw.clone() * tensor(&passthrough, d) + sigmoid(raw) * tensor(&gain, d) + tensor(&anchor, d)
}

fn schedule() -> [(usize, Kind, u32); 11] {
    use Kind::{Long, Short};
    [
        (0, Short, 11),
        (0, Short, 11),
        (0, Short, 12),
        (0, Short, 12),
        (0, Short, 23),
        (0, Short, 23),
        (0, Long, 3),
        (0, Long, 3),
        (1, Long, 3),
        (1, Long, 16),
        (2, Long, 16),
    ]
}
fn spec(kind: Kind, history: u32) -> Spec {
    Spec::standard(kind, history, SEED)
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    architecture: String,
    plan_sha256: String,
    original_manifest: String,
    projection_sha256: String,
    pub weights_sha256: String,
    files: Vec<String>,
    pub completed: usize,
    pub updates: Vec<training::Update>,
    pub source: Spec,
    pub tick: u64,
    pub stage: usize,
    status: String,
}
impl Manifest {
    fn verified(p: &Path) -> Result<Self> {
        let v: Self = serde_json::from_slice(&fs::read(p.join("manifest.json")).map_err(err)?)
            .map_err(err)?;
        if v.architecture != ARCH
            || v.plan_sha256 != PLAN
            || cycle_encoder::sha(STUDY) != PLAN
            || v.original_manifest != ORIGINAL
            || v.projection_sha256 != PROJECTION
            || v.status != "unqualified_research_candidate"
            || v.completed == 0
            || v.completed > schedule().len()
            || v.updates.len() != v.completed
            || hashes(p)? != v.files
            || v.files[4] != PLAN
        {
            return Err("wrong candidate artifact or digest".into());
        }
        let seq = schedule();
        let mut tick = 0;
        for i in 0..v.completed {
            if i == 0 || seq[i] != seq[i - 1] {
                tick = 0;
            }
            let (g, _, _) = seq[i];
            let n = RATES[g] * Profile::Full.windows()[g];
            tick += n as u64;
            let u = &v.updates[i];
            if u.rows != n
                || u.end_tick != tick
                || !u.optimizer_step
                || !u.loss.is_some_and(f32::is_finite)
            {
                return Err("invalid training window".into());
            }
        }
        let (g, k, h) = seq[v.completed - 1];
        if v.stage != g || v.source != spec(k, h) || v.tick != tick {
            return Err("schedule/cursor mismatch".into());
        }
        Ok(v)
    }
    fn model(&self, p: &Path, d: &Device) -> Result<Model> {
        let m = Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(d), d)
            .try_load_file(p.join(FILES[0]))
            .map_err(err)?;
        if weight_hash(&m) != self.weights_sha256
            || Encoder::linear_digest(&m.encoder) != PROJECTION
        {
            return Err("invalid recurrent model or encoder".into());
        }
        Ok(m)
    }
}
fn hashes(p: &Path) -> Result<Vec<String>> {
    FILES.iter().map(|f| file_hash(&p.join(f))).collect()
}
struct Run {
    model: Model,
    opt: ModuleOptimizer,
    forward: Forward,
    source: CycleStream,
    updates: Vec<training::Update>,
}
impl Run {
    fn new(old: &Path, d: &Device) -> Result<Self> {
        if file_hash(&old.join("manifest.json"))? != ORIGINAL {
            return Err("wrong original projection source".into());
        }
        let projection = ResidentManifest::verified(old)?.model(old, d)?.encoder;
        d.seed(SEED);
        Ok(Self {
            model: Model::with_encoder(Profile::Full, projection, d),
            opt: AdamWConfig::new().init(),
            forward: Forward::new(Profile::Full, d),
            source: CycleStream::bounded_study(spec(Kind::Short, 11))?,
            updates: vec![],
        })
    }
    fn advance(&mut self, d: &Device) -> Result<()> {
        let n = self.updates.len();
        let seq = schedule();
        let (g, k, h) = *seq.get(n).ok_or("budget complete")?;
        if n > 0 && seq[n] != seq[n - 1] {
            self.source = CycleStream::bounded_study(spec(k, h))?;
            self.forward = Forward::new(Profile::Full, d);
            if g != seq[n - 1].0 {
                self.opt = AdamWConfig::new().init();
            }
        }
        let window = RATES[g] * Profile::Full.windows()[g];
        let projection = self.model.encoder.valid();
        let plain = d.clone().without_autodiff();
        let rows = self.source.by_ref().take(window).map(|item| {
            let (row, v) = item?;
            let enc = Encoder::encode_with(&projection, &v, Mode::MaskCurrentReceipt, &plain)?;
            Ok((row, Some(enc.vector())))
        });
        let (m, u) = training::train_with_readout(
            self.model.clone(),
            &mut self.opt,
            &mut self.forward,
            rows,
            g,
            d,
            readout,
        )?;
        eprintln!(
            "window {} stage {} history {} tick {} counts {:?}",
            n + 1,
            g,
            h,
            u.end_tick,
            u.counts
        );
        self.model = m;
        self.updates.push(u);
        Ok(())
    }
    fn save(self, p: &Path) -> Result<Manifest> {
        publish(p, |dir| {
            self.model
                .clone()
                .save_file(dir.join(FILES[0]))
                .map_err(err)?;
            self.opt.save(dir.join(FILES[1])).map_err(err)?;
            fs::write(
                dir.join(FILES[2]),
                serde_json::to_vec(&self.forward.save()).map_err(err)?,
            )
            .map_err(err)?;
            fs::write(dir.join(FILES[3]), self.source.snapshot()?).map_err(err)?;
            fs::write(dir.join(FILES[4]), STUDY).map_err(err)?;
            let completed = self.updates.len();
            let m = Manifest {
                architecture: ARCH.into(),
                plan_sha256: PLAN.into(),
                original_manifest: ORIGINAL.into(),
                projection_sha256: Encoder::linear_digest(&self.model.encoder),
                weights_sha256: weight_hash(&self.model),
                files: hashes(dir)?,
                stage: schedule()[completed - 1].0,
                completed,
                updates: self.updates,
                source: self.source.spec(),
                tick: self.source.consumed(),
                status: "unqualified_research_candidate".into(),
            };
            fs::write(
                dir.join("manifest.json"),
                serde_json::to_vec_pretty(&m).map_err(err)?,
            )
            .map_err(err)?;
            Ok(m)
        })
    }
    fn load(path: &Path, d: &Device) -> Result<Self> {
        let m = Manifest::verified(path)?;
        let model = m.model(path, d)?;
        let s = CycleStream::restore_bounded(&fs::read(path.join(FILES[3])).map_err(err)?)?;
        if s.spec() != m.source || s.consumed() != m.tick {
            return Err("wrong source restore".into());
        }
        let f =
            serde_json::from_slice(&fs::read(path.join(FILES[2])).map_err(err)?).map_err(err)?;
        Ok(Self {
            model,
            opt: AdamWConfig::new()
                .init()
                .load(path.join(FILES[1]))
                .map_err(err)?,
            forward: Forward::restore(f, Profile::Full, m.tick, d)?,
            source: s,
            updates: m.updates,
        })
    }
}
pub fn train(resume: bool, input: &Path, out: &Path, until: usize) -> Result<Manifest> {
    if !(1..=11).contains(&until) || cycle_encoder::sha(STUDY) != PLAN {
        return Err("outside registered budget/plan".into());
    }
    let d = Device::flex().autodiff();
    let mut r = if resume {
        Run::load(input, &d)?
    } else {
        Run::new(input, &d)?
    };
    if r.updates.len() >= until {
        return Err("requested window already complete".into());
    }
    while r.updates.len() < until {
        r.advance(&d)?;
    }
    r.save(out)
}
pub fn check(path: &Path) -> Result<serde_json::Value> {
    let d = Device::flex().autodiff();
    let r = Run::load(path, &d)?;
    Ok(
        json!({"weights_sha256":weight_hash(&r.model),"forward_sha256":cycle_encoder::digest(&r.forward.save()),"source_sha256":cycle_encoder::sha(&r.source.snapshot()?),"tick":r.source.consumed(),"completed":r.updates.len(),"optimizer_loaded":true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_regression_uses_present_anchor_missing_prior_and_preserves_binary_logits() {
        let d = Device::flex();
        let mut o = emo_training_data::Stream::new(spec(Kind::Short, 11))
            .unwrap()
            .next()
            .unwrap()
            .input;
        o.nutrition = Some(0);
        o.fatigue = Some(1000);
        o.project_progress = None;
        for value in [-100., 0., 100.] {
            let pred = values(readout(tensor(&[value; 30], &d), &o, &d));
            let future = 1. / (1. + (-f64::from(value)).exp());
            for (i, h) in emo_training_data::HORIZONS.iter().enumerate() {
                let g = 1. - (-(*h as f64 * 0.1) / 60.).exp();
                let p = &pred[i * 6..i * 6 + 6];
                assert!(p[..3].iter().all(|v| (0. ..=1.).contains(v)));
                assert!((f64::from(p[0]) - g * future).abs() < 1e-6);
                assert!((f64::from(p[1]) - (1. - g + g * future)).abs() < 1e-6);
                assert!((f64::from(p[2]) - future).abs() < 1e-6);
                assert_eq!(&p[3..], &[value; 3]);
            }
        }
        assert_eq!(o.project_progress, None);
    }
    #[test]
    fn physical_loss_has_gradient_through_bounded_readout() {
        let d = Device::flex().autodiff();
        let mut o = emo_training_data::Stream::new(spec(Kind::Short, 11))
            .unwrap()
            .next()
            .unwrap()
            .input;
        o.fatigue = None;
        let raw = tensor(&[0.; 30], &d).require_grad();
        let result = readout(raw.clone(), &o, &d);
        let grads = result.sum().backward();
        let derivatives = values(raw.grad(&grads).unwrap());
        assert!(derivatives[0] > 0. && derivatives[0] <= 0.25);
        assert_eq!(derivatives[1], 0.25);
        assert_eq!(derivatives[4], 1.);
    }
    #[test]
    fn seeded_cursor_rebuilds_observations_and_cannot_alias_an_older_seed() {
        let mut s = CycleStream::bounded_study(spec(Kind::Short, 11)).unwrap();
        for _ in 0..5 {
            s.next().unwrap().unwrap();
        }
        let saved = s.snapshot().unwrap();
        let mut t = CycleStream::restore_bounded(&saved).unwrap();
        let (row, v) = s.next().unwrap().unwrap();
        let (again, w) = t.next().unwrap().unwrap();
        assert_eq!(row, again);
        assert_eq!(v.snapshot(), w.snapshot());
        assert!(cycle_encoder::verify(v.snapshot()).is_ok());
        assert!(CycleStream::restore(&saved).is_err());
        assert!(CycleStream::new(spec(Kind::Short, 11)).is_err());
        assert!(CycleStream::bounded_study(spec(Kind::Long, 19)).is_err());
        assert!(CycleStream::bounded_study(Spec::standard(Kind::Short, 11, 713)).is_err());
    }
}
