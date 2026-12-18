// Train and evaluate the registered implementation. The two HUD adapters operate
// on sparse physical measurements in their own study protocols.
include!("../registered/bounded.rs");
pub mod continuous;
pub mod observed_hud;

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

#[cfg(test)]
mod adapter_tests {
    use super::*;
    #[test]
    fn sparse_adapter_preserves_every_registered_channel_bit_across_masks() {
        let device = Device::flex();
        let mut body = emo_training_data::Stream::new(Spec::standard(Kind::Short, 0, 713))
            .unwrap()
            .next()
            .unwrap()
            .input;
        let logits: [f32; 30] = std::array::from_fn(|i| i as f32 * 0.63 - 7.25);
        let raw = tensor(&logits, &device);
        for mask in 0..8 {
            for value in [0, 371, 1000] {
                let observed = std::array::from_fn(|i| ((mask >> i) & 1 == 1).then_some(value));
                [body.nutrition, body.fatigue, body.project_progress] = observed;
                let registered = values(readout(raw.clone(), &body, &device));
                let sparse = values(readout_with_current(raw.clone(), observed, &device));
                assert_eq!(
                    registered.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                    sparse.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
                );
            }
        }
    }
}
