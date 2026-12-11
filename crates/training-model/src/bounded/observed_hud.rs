//! One fresh recurrent step from a sparse, externally witnessed physical body.
//! No synthetic C040 observation or historical workspace is constructed.
use super::*;
use cycle_encoder::Content;
use serde_json::Value;

pub const REGISTRATION: &[u8] = include_bytes!("../../profiles/own-hud-transfer-v1.md");
pub const MANIFEST: &str = "31c4301443135ea884348587605ba439a69e1790c2b81ab28c339af195cf6013";
pub const FIT: &str = "b1006c489ca71f4b9a1be8f34944d242af3f3a607fbda0b8f033dc32fd98fb28";
pub struct Candidate {
    model: Model,
    device: Device,
    pub identity: Value,
}

fn input(nutrition: Option<u16>) -> Result<Vec<f32>> {
    let mut body = [None; 16];
    body[0] = nutrition.map(|n| f32::from(n) / 1000.);
    let mut action = [None; 16];
    action[..9].fill(Some(0.));
    action[4] = Some(1.); // Preregistered, conditional Eat. Acceptance is unknown.
    let mut vector = vec![0.; 512];
    vector[256..288].copy_from_slice(&Content::Body(body).local(0)?);
    vector[480..512].copy_from_slice(&Content::Action(action).local(0)?);
    Ok(vector)
}

impl Candidate {
    pub fn load(path: &Path) -> Result<Self> {
        if file_hash(&path.join("manifest.json"))? != MANIFEST {
            return Err("wrong frozen T09r manifest".into());
        }
        let m = Manifest::verified(path)?;
        let d = Device::flex();
        let model = m.model(path, &d)?.valid();
        let architecture = cycle_encoder::sha(include_bytes!("../../profiles/resident512-v1.json"));
        let input_profile =
            cycle_encoder::sha(include_bytes!("../../profiles/resident-input-v1.json"));
        let block_profile = cycle_encoder::sha(cycle_encoder::PROFILE);
        if architecture != "dc80c49eb18a20db81fc7db224d995804824d928afd6b869f634b4dd8f3f90ab"
            || input_profile != "8b5efac25c4796489131adf1a3a50267eae671899603e0f56b705642bf3024a8"
            || block_profile != "ee6348d265e8c57a457a68f2521ad0a1fe5db0443b0a4a5d68e38e5b72a05740"
        {
            return Err("wrong architecture or feature profile".into());
        }
        Ok(Self {
            model,
            device: d,
            identity: json!({"architecture":ARCH,"architecture_profile_sha256":architecture,
            "input_profile_sha256":input_profile,"block_profile_sha256":block_profile,"weights_sha256":m.weights_sha256,
            "model_file_sha256":m.files[0],"manifest_sha256":MANIFEST,"projection_sha256":PROJECTION,
            "bounded_study_sha256":PLAN,"registration_sha256":cycle_encoder::sha(REGISTRATION),"fit_sha256":FIT}),
        })
    }

    pub fn forward(&self, points: Option<u16>) -> Result<Value> {
        if points.is_some_and(|n| n > 20) {
            return Err("food outside 0..20".into());
        }
        let current = points.map(|n| n * 50);
        let x = input(current)?;
        let d = &self.device;
        let mut state = Forward::new(Profile::Full, d);
        state.step_encoded(&RecurrentPass::inference(&self.model, d), tensor(&x, d));
        let h = state.joint();
        let z = self
            .model
            .predictions(h.clone(), self.model.transition(h, Action::Eat, d));
        let logits = values(z.clone());
        let out = values(readout_with_current(z, [current, None, None], d));
        if logits.len() != 30
            || out.len() != 30
            || logits.iter().chain(&out).any(|v| !v.is_finite())
        {
            return Err("invalid resident prediction".into());
        }
        let bits = |a: &[f32]| a.iter().map(|n| n.to_bits()).collect::<Vec<_>>();
        Ok(
            json!({"input_sha256":cycle_encoder::sha(&x.iter().flat_map(|v|v.to_le_bytes()).collect::<Vec<_>>()),
            "input_bits":bits(&x),"input_nonzero":x.iter().enumerate().filter(|(_,v)|**v!=0.).collect::<Vec<_>>(),
            "logit_bits":bits(&logits),"readout_bits":bits(&out),"nutrition_30s":out[12]}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observed_empty_meter_is_distinct_from_missing_and_other_blocks_stay_masked() {
        let present = input(Some(0)).unwrap();
        let missing = input(None).unwrap();
        assert_eq!(present[257], 1.);
        assert_eq!(missing[257], 0.);
        assert_eq!(input(Some(300)).unwrap()[256], 0.3);
        assert!(
            present[..256]
                .iter()
                .chain(&present[258..480])
                .all(|x| *x == 0.)
        );
        assert_eq!(present[488], 1.);
        assert_eq!(&present[498..], &[0.; 14]);
    }
}
