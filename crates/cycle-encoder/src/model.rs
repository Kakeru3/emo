use crate::*;
use burn::{
    module::{Module, ModuleVisitor, Param},
    nn::{Gru, GruConfig, Linear, LinearConfig},
    tensor::{Device, Tensor, TensorData, activation::sigmoid},
};
#[derive(Module, Debug)]
pub struct Encoder {
    pub(crate) projection: Linear,
    fast: Gru,
    nutrition: Linear,
}
pub fn tensor(x: Vec<f32>, rows: usize, cols: usize, d: &Device) -> Tensor<2> {
    Tensor::from_data(TensorData::new(x, [rows, cols]), d)
}
fn values<const N: usize>(x: Tensor<N>) -> Vec<f32> {
    x.into_data().try_to_vec().expect("Flex f32")
}
fn bits_digest(v: &[f32]) -> String {
    let mut h = Sha256::new();
    for n in v {
        h.update(n.to_le_bytes())
    }
    format!("{:x}", h.finalize())
}
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Full,
    WithoutEvents,
    WithoutRecall,
    MaskCurrentReceipt,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Read {
    pub slot_id: u8,
    pub pass: u8,
    pub source_ref: String,
    pub role: &'static str,
    pub authorized_input: String,
    pub content_sha256: String,
}
fn read(s: &Slot, role: &str) -> Read {
    Read {
        slot_id: s.id,
        pass: s.pass,
        source_ref: s.source_ref.clone(),
        role: BLOCKS[s.content.block()].0,
        authorized_input: if role == "attention" {
            s.attention_use.clone()
        } else {
            s.prediction_use.clone()
        }
        .expect("checked consumer"),
        content_sha256: digest(&s.content),
    }
}
pub struct Encoded {
    pub blocks: [Tensor<2>; 5],
    pub reads: Vec<Read>,
}
impl Encoded {
    pub fn vector(&self) -> Tensor<2> {
        Tensor::cat(self.blocks.to_vec(), 1)
    }
}
impl Encoder {
    pub fn new(d: &Device) -> Self {
        let m = Self {
            projection: LinearConfig::new(32, 128).init(d),
            fast: GruConfig::new(512, 512, true).init(d),
            nutrition: LinearConfig::new(512, 1).init(d),
        };
        if d.is_autodiff() {
            m.train()
        } else {
            m.valid()
        }
    }
    pub fn weights_digest(&self) -> String {
        struct Weights(Sha256);
        impl ModuleVisitor for Weights {
            fn visit_float<const N: usize>(&mut self, p: &Param<Tensor<N>>) {
                let weight = p.val();
                self.0.update((N as u64).to_le_bytes());
                for dim in weight.dims() {
                    self.0.update((dim as u64).to_le_bytes());
                }
                for value in values(weight) {
                    self.0.update(value.to_le_bytes());
                }
            }
        }
        let mut weights = Weights(Sha256::new());
        self.visit(&mut weights);
        format!("{:x}", weights.0.finalize())
    }
    pub fn into_projection(self) -> Linear {
        self.projection
    }
    pub fn projection_digest(&self) -> String {
        Self::linear_digest(&self.projection)
    }
    pub fn linear_digest(projection: &Linear) -> String {
        digest(&(
            "linear32x128+tanh",
            bits_digest(&values(projection.weight.val())),
            bits_digest(&values(projection.bias.as_ref().expect("bias").val())),
        ))
    }
    /// The frozen projection serves both verified synthetic snapshots and the
    /// separately validated own-player receipt adapter.
    pub fn project_events(
        projection: &Linear,
        events: &[Event],
        now: u64,
        mode: Mode,
        d: &Device,
    ) -> Result<Option<Tensor<2>>> {
        let mut input = Vec::with_capacity(events.len() * 32);
        for event in events {
            if mode == Mode::MaskCurrentReceipt
                && event.kind == "task_receipt"
                && event.time_ms == now
            {
                continue;
            }
            input.extend(event.token(now)?);
        }
        let count = input.len() / 32;
        if count == 0 {
            return Ok(None);
        }
        let tokens = projection.forward(tensor(input, count, 32, d)).tanh();
        Ok(Some(Tensor::cat(
            vec![tokens.clone().mean_dim(0), tokens.max_dim(0)],
            1,
        )))
    }
    pub fn encode(&self, s: &Verified, mode: Mode, d: &Device) -> Result<Encoded> {
        Self::encode_with(&self.projection, s, mode, d)
    }
    pub fn encode_with(
        projection: &Linear,
        s: &Verified,
        mode: Mode,
        d: &Device,
    ) -> Result<Encoded> {
        let mut blocks = std::array::from_fn(|i| Tensor::zeros([1, BLOCKS[i].2], d));
        let mut reads = Vec::new();
        for slot in &s.0.slots {
            let i = slot.content.block();
            if slot.prediction_use.is_none()
                || matches!(
                    (mode, i),
                    (Mode::WithoutEvents, 0) | (Mode::WithoutRecall, 3)
                )
            {
                continue;
            }
            blocks[i] = match &slot.content {
                Content::Events(events) => {
                    let Some(block) =
                        Self::project_events(projection, events, s.0.sim_ms, mode, d)?
                    else {
                        continue;
                    };
                    block
                }
                Content::Recall(memories) if memories.is_empty() => continue,
                Content::Action(values) if mode == Mode::MaskCurrentReceipt => {
                    let mut masked = *values;
                    masked[14] = None;
                    tensor(Content::Action(masked).local(s.0.sim_ms)?, 1, 32, d)
                }
                other => tensor(other.local(s.0.sim_ms)?, 1, BLOCKS[i].2, d),
            };
            reads.push(read(slot, "prediction"));
        }
        Ok(Encoded { blocks, reads })
    }
    /// A single C-030 fast update from a declared zero history for these isolated probes.
    pub fn forecast(&self, x: Tensor<2>) -> Tensor<2> {
        let h = self
            .fast
            .forward(x.unsqueeze_dim::<3>(1), None)
            .squeeze_dim::<2>(1);
        let alpha = 1. - (-0.1_f64 / 2.).exp();
        sigmoid(self.nutrition.forward(h.tanh() * alpha))
    }
    pub fn inspect(&self, s: &Verified, mode: Mode, d: &Device) -> Result<Prediction> {
        let encoded = self.encode(s, mode, d)?;
        let nutrition = values(self.forecast(encoded.vector()))[0];
        let block_digests =
            std::array::from_fn(|i| bits_digest(&values(encoded.blocks[i].clone())));
        let output_digest = digest(&("nutrition_fraction_at_plus_1s", nutrition));
        Ok(Prediction {
            mode,
            reads: encoded.reads,
            block_digests,
            nutrition,
            output_digest,
        })
    }
}
#[derive(Serialize)]
pub struct Prediction {
    pub mode: Mode,
    pub reads: Vec<Read>,
    pub block_digests: [String; 5],
    pub nutrition: f32,
    pub output_digest: String,
}
#[derive(Serialize)]
pub struct Attention {
    pub reads: Vec<Read>,
    pub body_deficit: Option<f32>,
    pub urgent_events: usize,
    pub selected: &'static str,
    pub output_digest: String,
}
pub fn attention(s: &Verified) -> Attention {
    let mut reads = vec![];
    let mut body_deficit = None;
    let mut urgent_events = 0;
    for slot in &s.0.slots {
        if slot.attention_use.is_none() {
            continue;
        }
        match &slot.content {
            Content::Body(v) => body_deficit = v[0].or(v[4]).map(|n| 1. - n.clamp(0., 1.)),
            Content::Events(e) if !e.is_empty() => {
                urgent_events = e.iter().filter(|e| e.urgent).count()
            }
            _ => continue,
        }
        reads.push(read(slot, "attention"));
    }
    let selected = if urgent_events > 0 {
        "urgent_event"
    } else if body_deficit.is_some_and(|d| d > 0.25) {
        "inspect_body"
    } else {
        "monitor"
    };
    Attention {
        reads,
        body_deficit,
        urgent_events,
        selected,
        output_digest: digest(&(body_deficit, urgent_events, selected)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_pool_halves_match_individual_learnable_token_embeddings() {
        let d = Device::flex();
        let m = Encoder::new(&d);
        let s = source::at(71, 21).unwrap();
        let Content::Events(events) = &s.0.slots[0].content else {
            panic!("event slot")
        };
        assert!(events.len() > 1);
        let rows: Vec<_> = events
            .iter()
            .map(|e| {
                values(
                    m.projection
                        .forward(tensor(e.token(s.0.sim_ms).unwrap().to_vec(), 1, 32, &d))
                        .tanh(),
                )
            })
            .collect();
        let pooled = values(m.encode(&s, Mode::Full, &d).unwrap().blocks[0].clone());
        for j in 0..128 {
            let expected_mean = rows.iter().map(|r| r[j]).sum::<f32>() / rows.len() as f32;
            let expected_max = rows.iter().map(|r| r[j]).fold(f32::NEG_INFINITY, f32::max);
            assert!((pooled[j] - expected_mean).abs() < 2e-6);
            assert!((pooled[128 + j] - expected_max).abs() < 2e-6);
        }
    }
}
