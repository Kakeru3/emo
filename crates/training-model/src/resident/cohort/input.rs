//! Causal feature history for this one generation. The simulator trace and
//! future labels are never part of History or of its observation digest.
use super::{Facts, GENERATION, Result, Sample, audit::Input, hash, world::Record};
use burn::{
    nn::Linear,
    tensor::{Device, Tensor},
};
use cycle_encoder::{
    BLOCKS, Content, Event, EventQueue, Memory, Origin, Slot, Target, digest,
    model::{Encoded, Encoder, Mode, Read, tensor},
};
use emo_training_data::{Action, Notice, Observation, Promise};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Default, Clone, Copy, Serialize)]
struct Estimate {
    count: u64,
    sum_f64_bits: u64,
}
impl Estimate {
    fn add(&mut self, delta: i32) {
        self.count += 1;
        self.sum_f64_bits =
            (f64::from_bits(self.sum_f64_bits) + f64::from(delta) / 1000.).to_bits();
    }
    fn mean(self) -> Option<f32> {
        (self.count > 0).then(|| (f64::from_bits(self.sum_f64_bits) / self.count as f64) as f32)
    }
}

#[derive(Clone, Serialize)]
struct Prior {
    tick: u64,
    source: String,
    nutrition: Option<u16>,
    fatigue: Option<u16>,
    progress: Option<u16>,
    delta: Option<i32>,
}
fn norm(n: Option<u16>) -> Option<f32> {
    n.map(|x| f32::from(x) / 1000.)
}
impl Prior {
    fn recall(&self) -> Memory {
        Memory {
            source: self.source.clone(),
            time_ms: Some(self.tick * 100),
            original_origin: Origin::Simulated,
            nutrition: norm(self.nutrition),
            fatigue: norm(self.fatigue),
            progress: norm(self.progress),
            signed_delta: self.delta.map(|d| d as f32 / 1000.),
        }
    }
}

#[derive(Clone, Default, Serialize)]
pub(super) struct History {
    tick: u64,
    chain: String,
    previous_nutrition: Option<u16>,
    running: Option<(Action, u64)>,
    last_reply: Option<Prior>,
    replies_yes: u64,
    prior: VecDeque<Prior>,
    joints: VecDeque<(u64, u64, bool, String)>,
    joint_count: u64,
    joint_success: u64,
    pending: VecDeque<(u64, Action, u16)>,
    estimates: [Estimate; 6],
}

impl History {
    pub(super) fn new(chain: String) -> Self {
        Self {
            chain,
            ..Self::default()
        }
    }
    pub(super) fn fork(&self, tick: u64, action: Action) -> Result<Self> {
        if tick != self.tick {
            return Err("branch clock".into());
        }
        let mut fork = self.clone();
        fork.chain = hash(&(GENERATION, &self.chain, tick, action))?;
        Ok(fork)
    }
    pub(super) fn chain(&self) -> &str {
        &self.chain
    }
    fn extend(&self, tick: u64, obs: &Observation, facts: &Facts) -> Result<String> {
        if tick != self.tick + 1
            || [obs.nutrition, obs.fatigue, obs.project_progress]
                .into_iter()
                .flatten()
                .any(|n| n > 1000)
        {
            return Err("invalid time or measurement".into());
        }
        hash(&(GENERATION, &self.chain, tick, obs, facts))
    }
    pub(super) fn sample(&self, tick: u64, record: Record) -> Result<Sample> {
        let Record { obs, facts, audit } = record;
        let chain = self.extend(tick, &obs, &facts)?;
        Ok(Sample {
            tick,
            obs,
            facts,
            audit,
            chain,
        })
    }
    fn delta(&self, obs: &Observation) -> Option<i32> {
        Some(i32::from(obs.nutrition?) - i32::from(self.previous_nutrition?))
    }
    fn start(&self, a: Action) -> u64 {
        self.running
            .filter(|(prev, _)| *prev == a)
            .map_or(self.tick + 1, |(_, t)| t)
    }
    pub(super) fn observe(&mut self, s: &Sample) {
        let o = &s.obs;
        let t = s.tick;
        if let Some(yes) = o.partner_response {
            self.replies_yes += u64::from(yes);
            self.last_reply = Some(Prior {
                tick: t,
                source: s.chain.clone(),
                nutrition: None,
                fatigue: None,
                progress: None,
                delta: Some(i32::from(yes) * 1000),
            });
        }
        if o.nutrition.or(o.fatigue).or(o.project_progress).is_some() {
            self.prior.push_front(Prior {
                tick: t,
                source: s.chain.clone(),
                nutrition: o.nutrition,
                fatigue: o.fatigue,
                progress: o.project_progress,
                delta: self.delta(o),
            });
            self.prior.truncate(8);
        }
        if let Some((r, success)) = s.facts.joint {
            self.joint_count += 1;
            self.joint_success += u64::from(success);
            self.joints.push_front((t, r, success, s.chain.clone()));
            self.joints.truncate(8);
        }
        if let Some((r, a, prior)) = self.pending.front().copied()
            && r + 9 == t
        {
            self.pending.pop_front();
            if let Some(n) = o.nutrition {
                self.estimates[crate::action_index(a)].add(i32::from(n) - i32::from(prior));
            }
        }
        if o.receipt == Some(true)
            && let Some(n) = self.previous_nutrition
        {
            self.pending.push_back((t, o.action, n));
        }
        self.running = Some((o.action, self.start(o.action)));
        self.previous_nutrition = o.nutrition;
        self.tick = t;
        self.chain.clone_from(&s.chain);
    }
    fn recalls(&self) -> Vec<Memory> {
        let mut rows = self
            .last_reply
            .iter()
            .chain(self.prior.iter())
            .take(8)
            .collect::<Vec<_>>();
        // Stable sort, so a reply comes first on a tie.
        rows.sort_by_key(|row| std::cmp::Reverse(row.tick));
        rows.into_iter().map(Prior::recall).collect()
    }
    pub(super) fn ratio(&self) -> [usize; 2] {
        [
            self.joints
                .iter()
                .filter(|(_, _, success, _)| *success)
                .count(),
            self.joints.len(),
        ]
    }
    fn events(&self, s: &Sample) -> Result<Vec<Event>> {
        let t = s.tick;
        let o = &s.obs;
        let mut incoming = Vec::with_capacity(6);
        let mut push = |ordinal: u8, kind: &str, target, resource_delta| {
            incoming.push(Event {
                id: format!("{t:06}/{ordinal:02}/{}", s.chain),
                source: s.chain.clone(),
                kind: kind.into(),
                target,
                resource_delta,
                confidence: None,
                time_ms: t * 100,
                origin: Origin::Simulated,
                relevance: None,
                urgent: kind == "body_emergency",
            })
        };
        if let Some(n) = o.nutrition {
            push(
                0,
                if n < 150 {
                    "body_emergency"
                } else {
                    "body_observed"
                },
                Some(Target::SelfBody),
                self.delta(o).map(|d| d as f32 / 1000.),
            )
        }
        if o.project_progress.is_some() {
            push(1, "work_progress", Some(Target::Project), None)
        }
        if let Some(p) = o.observed_promise_event {
            push(
                2,
                match p {
                    Promise::Awaiting => "promise_awaiting",
                    Promise::Kept => "promise_kept",
                    Promise::Missed => "promise_missed",
                },
                Some(Target::Person),
                None,
            )
        }
        if o.partner_response.is_some() {
            push(3, "partner_reply", Some(Target::Person), None)
        }
        if o.receipt.is_some() {
            push(4, "task_receipt", None, None)
        }
        if let Some(n) = o.notice {
            let (k, target) = match n {
                Notice::HeardRiver => ("heard_notice", Target::River),
                Notice::SawHouse => ("saw_notice", Target::House),
                _ => return Err("notice from other generation".into()),
            };
            push(5, k, Some(target), None)
        }
        let count = incoming.len();
        let mut queue = EventQueue::default();
        let out = queue.advance(incoming, t * 100)?;
        if out.len() != count || count > 32 || !queue.pending().is_empty() {
            return Err("event overflow or reuse".into());
        }
        Ok(out)
    }
    pub(super) fn slots(&self, s: &Sample) -> Result<Vec<Slot>> {
        let o = &s.obs;
        if self.extend(s.tick, o, &s.facts)? != s.chain {
            return Err("different observation source".into());
        }
        let mut body = [None; 16];
        body[0] = norm(o.nutrition);
        body[7] = norm(o.fatigue);
        if body[0].or(body[7]).is_some() {
            body[15] = Some(0.)
        }
        let mut goals = [[None; 4]; 8];
        goals[7][1] = norm(o.project_progress);
        if let Some(p) = o.known_promise {
            goals[5][0] = Some(f32::from(p == Promise::Awaiting));
            goals[5][1] = (p != Promise::Awaiting).then_some(f32::from(p == Promise::Kept));
        }
        let [n, d] = self.ratio();
        if d > 0 {
            goals[4][1] = Some(n as f32 / d as f32)
        }
        let mut action = [None; 16];
        let index = crate::action_index(o.action);
        action[..9].fill(Some(0.));
        action[index] = Some(1.);
        action[9] = Some(((s.tick - self.start(o.action)) * 100) as f32);
        action[11] = self.estimates[index].mean();
        Ok([
            Content::Events(self.events(s)?),
            Content::Body(body),
            Content::Goals(goals),
            Content::Recall(self.recalls()),
            Content::Action(action),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, content)| {
            let source_ref = digest(&(&s.chain, index, &content));
            Slot {
                id: index as u8,
                pass: 1,
                original_ms: s.tick * 100,
                origin: if index == 3 {
                    Origin::Recalled
                } else {
                    Origin::Simulated
                },
                prediction_use: Some(digest(&("prediction", &source_ref))),
                source_ref,
                attention_use: None,
                content,
            }
        })
        .collect())
    }
    pub(super) fn project(
        &self,
        s: &Sample,
        slots: Vec<Slot>,
        projection: &Linear,
        d: &Device,
    ) -> Result<(Input, Tensor<2>)> {
        let expected = self.slots(s)?;
        if slots.len() > 16 || slots != expected || digest(&slots) != digest(&expected) {
            return Err("unauthorized slot or content".into());
        }
        let now = s.tick * 100;
        let mut blocks = std::array::from_fn(|i| Tensor::zeros([1, BLOCKS[i].2], d));
        let mut reads = Vec::new();
        let mut tokens = Vec::new();
        for slot in &slots {
            let i = slot.content.block();
            let authorized_input = slot.prediction_use.clone().ok_or("unauthorized read")?;
            blocks[i] = match &slot.content {
                Content::Events(events) => {
                    let Some(block) = Encoder::project_events(
                        projection,
                        events,
                        now,
                        Mode::MaskCurrentReceipt,
                        d,
                    )?
                    else {
                        continue;
                    };
                    for event in events.iter().filter(|event| event.kind != "task_receipt") {
                        tokens.push(event.token(now)?.map(f32::to_bits))
                    }
                    block
                }
                Content::Recall(memories) if memories.is_empty() => continue,
                content => tensor(content.local(now)?, 1, BLOCKS[i].2, d),
            };
            reads.push(Read {
                slot_id: slot.id,
                pass: slot.pass,
                source_ref: slot.source_ref.clone(),
                role: BLOCKS[i].0,
                authorized_input,
                content_sha256: digest(&slot.content),
            });
        }
        let encoded = Encoded { blocks, reads };
        let x = encoded.vector();
        let vector = bits(x.clone().without_autodiff(), 512)?;
        super::stream::count(|u| u.projected += 1);
        Ok((
            Input {
                sample: s.clone(),
                slots,
                reads: encoded.reads,
                tokens,
                vector,
            },
            x,
        ))
    }
}

pub(super) fn bits(x: Tensor<2>, width: usize) -> Result<Vec<u32>> {
    if x.dims() != [1, width] {
        return Err("tensor layout".into());
    }
    crate::values(x)
        .into_iter()
        .map(|n| {
            n.is_finite()
                .then(|| n.to_bits())
                .ok_or_else(|| "nonfinite tensor".into())
        })
        .collect()
}
