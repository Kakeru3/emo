use super::{Forecast, HORIZON, Head, Parent, REQUESTS, Recent, Result, body, fraction, parent};
use crate::{Forward, Profile, RecurrentPass};
use burn::tensor::Device;
use cycle_encoder::{
    Content, SourceKey, Verified, digest,
    model::{Encoder, Mode},
    source::{CycleStream, SEED},
};
use emo_training_data::{Action, Kind, Observation, ObservedWorld, Row, STEP_MS, Spec, Split};

/// 生成器を開かずに系列の分割・範囲・期間を検査する。
pub fn check_spec(spec: Spec) -> Result<()> {
    let limit = match spec.kind {
        Kind::Short => 1000,
        Kind::Long => 40,
    };
    if spec.history >= limit
        || spec != Spec::standard(spec.kind, spec.history, SEED)
        || spec.split() != Split::Train
    {
        return Err("標準 Train 系列が必要".into());
    }
    Ok(())
}

pub(super) fn check_origin(spec: Spec, tick: u64, sim_ms: u64) -> Result<()> {
    check_spec(spec)?;
    if tick == 0 || tick > spec.ticks - HORIZON as u64 || sim_ms != tick * STEP_MS {
        return Err("起点の時刻が不正または終点が期間外".into());
    }
    Ok(())
}

// 先読みのある Row を受け取る唯一の境界。以降の処理に future を渡さない。
pub(super) struct Present {
    pub(super) tick: u64,
    pub(super) sim_ms: u64,
    pub(super) input: Observation,
    pub(super) verified: Verified,
}

impl From<(Row, Verified)> for Present {
    fn from((row, verified): (Row, Verified)) -> Self {
        Self {
            tick: row.tick,
            sim_ms: row.sim_ms,
            input: row.input,
            verified,
        }
    }
}

impl Present {
    pub(super) fn check(&self, spec: Spec, tick: u64) -> Result<()> {
        let history = spec.history;
        let key = match spec.kind {
            Kind::Short => SourceKey::C040 { history, tick },
            Kind::Long => SourceKey::C040Long { history, tick },
        };
        let s = self.verified.snapshot();
        if s.source != key
            || s.sim_ms != self.sim_ms
            || self.tick != tick
            || self.sim_ms != tick * STEP_MS
        {
            return Err("出所または観測時刻が不一致".into());
        }
        let (slot, values) = s
            .slots
            .iter()
            .find_map(|slot| match &slot.content {
                Content::Body(values) => Some((slot, values)),
                _ => None,
            })
            .ok_or("身体スロットがない")?;
        if slot.prediction_use.is_none()
            || slot.pass != 1
            || slot.original_ms != self.sim_ms
            || values[0] != self.input.nutrition.map(fraction).transpose()?
            || values[7] != self.input.fatigue.map(fraction).transpose()?
        {
            return Err("予測に使える当期の身体観測が不一致".into());
        }
        Ok(())
    }
}

struct Current {
    tick: u64,
    input: Observation,
    source_sha256: String,
    forward_sha256: String,
}

fn forward_digest(forward: &Forward) -> Result<String> {
    let state = forward.save();
    let buffers = state
        .pools
        .iter()
        .flat_map(|p| [&p.sum, &p.max, &p.last].into_iter().chain(&p.quarter));
    if state
        .h
        .iter()
        .chain(buffers)
        .flatten()
        .any(|v| !v.is_finite())
    {
        return Err("再帰状態に非有限値".into());
    }
    Ok(digest(&state))
}

/// 通常系列の唯一の進行位置。新しい生活では3群、集約窓、直近変化をリセットする。
pub struct Life<'p> {
    parent: &'p Parent,
    stream: CycleStream,
    world: ObservedWorld,
    forward: Forward,
    recent: Recent,
    current: Option<Current>,
}

impl<'p> Life<'p> {
    pub(in crate::resident) fn state(&self) -> (crate::SavedForward, u64, u64) {
        (
            self.forward.save(),
            self.stream.consumed(),
            self.world.tick(),
        )
    }

    pub(in crate::resident) fn present(&self) -> Result<(&Observation, &str)> {
        let current = self.current.as_ref().ok_or("未観測の起点")?;
        Ok((&current.input, &current.source_sha256))
    }

    pub fn new(parent: &'p Parent, spec: Spec) -> Result<Self> {
        check_spec(spec)?;
        Ok(Self {
            parent,
            stream: CycleStream::new(spec)?,
            world: ObservedWorld::new(spec)?,
            forward: Forward::new(Profile::Full, &Device::flex()),
            recent: Recent::default(),
            current: None,
        })
    }

    /// 100 ms だけ進める。途中で異常があった系列からは発行しない。
    pub fn advance(&mut self) -> Result<u64> {
        let previous = self.current.take().map_or(0, |c| c.tick);
        if self.stream.consumed() != previous || self.world.tick() != previous {
            return Err("通常系列が同期していない".into());
        }
        let mut present = Present::from(self.stream.next().ok_or("通常系列の終端")??);
        present.check(self.stream.spec(), previous + 1)?;
        if self.world.advance(None).as_ref() != Some(&present.input)
            || self.world.tick() != present.tick
        {
            return Err("通常系列の観測が不一致".into());
        }
        let model = &self.parent.model;
        let d = Device::flex();
        let encoded = Encoder::encode_with(
            &model.encoder,
            &present.verified,
            Mode::MaskCurrentReceipt,
            &d,
        )?
        .vector();
        parent::check_encoding(&encoded)?;
        self.forward
            .step_encoded(&RecurrentPass::inference(model, &d), encoded);
        present.input.receipt = None;
        self.recent.observe(body(&present.input));
        self.current = Some(Current {
            tick: present.tick,
            input: present.input,
            source_sha256: present.verified.snapshot().source_digest.clone(),
            forward_sha256: forward_digest(&self.forward)?,
        });
        Ok(present.tick)
    }

    /// 発行後に観測せず、凍結した予測だけを取り出してもよい。
    pub fn issue<'a>(&'a self, head: &'a Head) -> Result<Issued<'a>> {
        self.issue_in_order(head, false)
    }

    pub(super) fn issue_in_order<'a>(
        &'a self,
        head: &'a Head,
        reverse: bool,
    ) -> Result<Issued<'a>> {
        let current = self.current.as_ref().ok_or("未観測の起点")?;
        let spec = self.stream.spec();
        let tick = current.tick;
        let sim_ms = tick * STEP_MS;
        check_origin(spec, tick, sim_ms)?;
        if self.world.tick() != tick
            || self.stream.consumed() != tick
            || self.parent.weights_sha256() != head.parent_sha256
        {
            return Err("親または起点が不一致".into());
        }
        let head_sha256 = head.save()?.sha256;
        let predict = |i| {
            self.parent
                .predict(&self.forward, &current.input, self.recent, head, i)
        };
        let predictions = if reverse {
            let rest = predict(1)?;
            [predict(0)?, rest]
        } else {
            [predict(0)?, predict(1)?]
        };
        let forecast = Forecast {
            spec,
            tick,
            sim_ms,
            source_sha256: current.source_sha256.clone(),
            forward_sha256: current.forward_sha256.clone(),
            parent_sha256: head.parent_sha256.clone(),
            head_sha256,
            observed_action: current.input.action,
            current: self.recent.current,
            change_age: self.recent.age,
            predictions,
        };
        Ok(Issued {
            forecast,
            origin: &self.world,
        })
    }
}

/// 通常系列を借りたまま両予測を固定する。観測に別の起点を渡す入口はない。
pub struct Issued<'a> {
    forecast: Forecast,
    origin: &'a ObservedWorld,
}

impl Issued<'_> {
    pub fn forecast(&self) -> &Forecast {
        &self.forecast
    }

    /// 発行時点だけで終了し、その後も予測の数値列を参照できるようにする。
    pub fn into_forecast(self) -> Forecast {
        self.forecast
    }

    pub fn observe(self) -> Result<Example> {
        let traces = [
            Trace::run(self.origin.clone(), REQUESTS[0])?,
            Trace::run(self.origin.clone(), REQUESTS[1])?,
        ];
        Ok(Example {
            forecast: self.forecast,
            traces,
        })
    }
}

/// 添字 0 は t+1、9 は t+10。各観測の action と receipt を区別する。
#[derive(Debug)]
pub struct Trace {
    pub request: Action,
    pub observations: [Observation; HORIZON],
}

impl Trace {
    fn run(mut world: ObservedWorld, request: Action) -> Result<Self> {
        let mut observations = Vec::with_capacity(HORIZON);
        for i in 0..HORIZON {
            let action = (i == 0).then_some(request);
            let observed = world.advance(action).ok_or("分岐が途中で終了")?;
            if action.is_some_and(|a| a != observed.action) {
                return Err("最初の要求が不一致".into());
            }
            observations.push(observed);
        }
        Ok(Self {
            request,
            observations: observations.try_into().map_err(|_| "分岐の長さが不一致")?,
        })
    }
}

/// 同じ起点の発行と観測だけを結合する。任意の教師の差し替えを許さない。
pub struct Example {
    pub(super) forecast: Forecast,
    pub(super) traces: [Trace; 2],
}

impl Example {
    pub fn forecast(&self) -> &Forecast {
        &self.forecast
    }

    pub fn traces(&self) -> &[Trace; 2] {
        &self.traces
    }
}

#[cfg(test)]
impl Life<'_> {
    pub(super) fn inspect(&self) -> (String, u64, u64) {
        (
            digest(&self.forward.save()),
            self.stream.consumed(),
            self.world.tick(),
        )
    }
}
