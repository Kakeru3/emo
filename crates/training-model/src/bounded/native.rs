use super::super::*;
use cycle_encoder::native_family::{Family, ORIGINS, ValidationRows};
pub const REGISTER: &[u8] = include_bytes!("../../profiles/bounded-native-families-v1.md");
pub const PLAN_SHA: &str = "aea01c836b7ed0646c4aa0a7e47501c712fb824a766a5044ec0e5317e9a16d5c";
pub const FIT_SHA: &str = "b1006c489ca71f4b9a1be8f34944d242af3f3a607fbda0b8f033dc32fd98fb28";
pub const MODEL_MANIFEST: &str = "31c4301443135ea884348587605ba439a69e1790c2b81ab28c339af195cf6013";
pub const WEIGHTS: &str = "926efbd702046f957c1b55ca2f1baba7ac0934a9046db451d5f53ebf78b3bd48";
pub struct Frozen {
    model: Model,
    device: Device,
}
impl Frozen {
    pub fn load(path: &Path) -> Result<Self> {
        if cycle_encoder::sha(REGISTER) != PLAN_SHA
            || file_hash(&path.join("manifest.json"))? != MODEL_MANIFEST
        {
            return Err("wrong registered plan or frozen T09r artifact".into());
        }
        let manifest = Manifest::verified(path)?;
        if manifest.completed != schedule().len() || manifest.weights_sha256 != WEIGHTS {
            return Err("incomplete or different T09r weights".into());
        }
        let device = Device::flex();
        let model = manifest.model(path, &device)?.valid();
        Ok(Self { model, device })
    }
    pub(super) fn parts(&self) -> (&Model, &Device) {
        (&self.model, &self.device)
    }
    pub fn assess(
        &self,
        family: Family,
        mut record: impl FnMut(&Row, &[f32; 30], &[f32; 30]) -> Result<()>,
    ) -> Result<usize> {
        let d = &self.device;
        let model = &self.model;
        let pass = RecurrentPass::inference(model, d);
        let mut source = ValidationRows::new(family);
        let mut states = [
            Forward::new(Profile::Full, d),
            Forward::new(Profile::Full, d),
        ];
        let mut changed = 0;
        for tick in 1..=ORIGINS {
            let (row, src) = source.next().ok_or("early end")??;
            if row.tick != tick {
                return Err("nonconsecutive validation".into());
            }
            if tick == 1 || tick == ORIGINS {
                cycle_encoder::verify(src.snapshot())?;
            }
            let enc = Encoder::encode_with(&model.encoder, &src, Mode::MaskCurrentReceipt, d)?;
            let mut erased = enc.blocks.clone();
            changed += usize::from(values(erased[3].clone()).into_iter().any(|v| v != 0.));
            erased[3] = Tensor::zeros([1, 128], d);
            let mut outs = [[0.; 30]; 2];
            for ((state, input), out) in states
                .iter_mut()
                .zip([enc.vector(), Tensor::cat(erased.to_vec(), 1)])
                .zip(&mut outs)
            {
                state.step_encoded(&pass, input);
                let h = state.joint();
                let raw = model.predictions(h.clone(), model.transition(h, row.input.action, d));
                out.copy_from_slice(&values(readout(raw, &row.input, d)));
            }
            record(&row, &outs[0], &outs[1])?;
        }
        Ok(changed)
    }
}
