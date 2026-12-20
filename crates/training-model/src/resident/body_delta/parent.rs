use super::{HIDDEN, Head, Prediction, REQUESTS, Recent, Result};
use crate::{Forward, Model, Profile, bounded, checkpoint};
use burn::module::Param;
use burn::nn::{Linear, LinearConfig, activation::Activation};
use burn::tensor::{Device, Tensor};
use emo_training_data::Observation;

fn finite<const N: usize>(t: Tensor<N>, dims: [usize; N]) -> Result<Vec<f32>> {
    if t.device() != Device::flex() || t.is_autodiff() || t.dims() != dims {
        return Err("CPU Flex の凍結テンソルまたは形状が不一致".into());
    }
    let data = t.try_into_data().map_err(|_| "テンソルを読めない")?;
    let values = data.try_into_vec::<f32>().map_err(|_| "f32 が必要")?;
    if values.iter().any(|v| !v.is_finite()) {
        return Err("親テンソルに非有限値".into());
    }
    Ok(values)
}

fn parameter<const N: usize>(p: &Param<Tensor<N>>, dims: [usize; N]) -> Result<()> {
    if p.lazy_device() != Device::flex() {
        return Err("CPU Flex が必要".into());
    }
    finite(p.val(), dims)?;
    Ok(())
}

fn linear(layer: &Linear, input: usize, output: usize) -> Result<()> {
    parameter(&layer.weight, [input, output])?;
    parameter(layer.bias.as_ref().ok_or("バイアスがない")?, [output])
}

fn validate(model: &Model) -> Result<()> {
    linear(&model.encoder, 32, 128)?;
    for pool in &model.pools {
        linear(pool, 7 * 512, 512)?;
    }
    for (i, size) in Profile::Full.dims().into_iter().enumerate() {
        linear(&model.cross[i], HIDDEN - size, 512)?;
        let cell = &model.cells[i];
        if cell.d_hidden != size
            || !cell.reset_after
            || cell.clip.is_some()
            || !matches!(cell.gate_activation, Activation::Sigmoid(_))
            || !matches!(cell.hidden_activation, Activation::Tanh(_))
        {
            return Err("親の GRU 設定が不一致".into());
        }
        for gate in [&cell.update_gate, &cell.reset_gate, &cell.new_gate] {
            linear(&gate.input_transform, 512, size)?;
            linear(&gate.hidden_transform, size, size)?;
        }
    }
    linear(&model.transition, HIDDEN + 6, HIDDEN)?;
    linear(&model.short, HIDDEN, 18)?;
    linear(&model.long, HIDDEN, 12)?;
    linear(&model.receipt, HIDDEN, 1)
}

/// 常に推論専用。実重みと形状を検査する。由来・資格の審査は含まない。
pub struct Parent {
    pub(super) model: Model,
    weights_sha256: String,
}

impl Parent {
    pub fn new(model: Model) -> Result<Self> {
        validate(&model)?;
        Ok(Self {
            weights_sha256: checkpoint::weight_hash(&model),
            model,
        })
    }

    /// ファイルを読まず、結合試験用の未学習モデルを初期化する。
    pub fn untrained() -> Result<Self> {
        let d = Device::flex();
        let projection = LinearConfig::new(32, 128).init(&d);
        Self::new(Model::with_encoder(Profile::Full, projection, &d))
    }

    pub fn weights_sha256(&self) -> &str {
        &self.weights_sha256
    }

    pub(super) fn predict(
        &self,
        forward: &Forward,
        input: &Observation,
        recent: Recent,
        head: &Head,
        index: usize,
    ) -> Result<Prediction> {
        let d = Device::flex();
        let h = forward.joint();
        let t = self.model.transition(h.clone(), REQUESTS[index], &d);
        let transition = finite(t.clone(), [1, HIDDEN])?;
        let raw = self.model.predictions(h, t);
        finite(raw.clone(), [1, 30])?;
        let bounded = bounded::readout(raw, input, &d);
        let values = finite(bounded, [1, 30])?
            .try_into()
            .map_err(|_| "親出力の長さ")?;
        head.predict(
            index,
            recent,
            transition.as_slice().try_into().map_err(|_| "遷移の長さ")?,
            values,
        )
    }
}

pub(super) fn check_encoding(t: &Tensor<2>) -> Result<()> {
    finite(t.clone(), [1, 512])?;
    Ok(())
}
