//! D-T09v-01 §5. Keep only the bounded strict past needed to construct
//! each expectation. There is no access to projected history or future rows.
use super::super::hash;
use super::{
    Action, GENERATION, Input, Kind, LAST, Layer, Observation, Promise, RULE, Result, Sample,
    action_index, bounded, measurements, need, unit,
};
use cycle_encoder::{Content, Event, Memory, Origin, Slot, Target, model::Read};
use emo_training_data::Notice;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

// Slot and read references use the ordered typed encoding. The observation
// chain, separately checked below, uses canonical JSON and a sha256: prefix.
fn digest(v: impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

struct Requests {
    recent: VecDeque<(Option<u16>, Option<Action>)>,
    estimates: [(f64, u64); 6],
    run: Option<(Action, u64)>,
}

impl Requests {
    fn duration(&self, action: Action) -> u64 {
        self.run.filter(|&(a, _)| a == action).map_or(0, |(_, n)| n)
    }

    fn append(&mut self, o: &Observation) {
        // Once we observe t, a prior request r=t-9 becomes eligible at
        // t+1. Position zero in this queue was observed at r-1.
        if self.recent.len() == 10 {
            if let (Some(start), Some(action), Some(end)) =
                (self.recent[0].0, self.recent[1].1, o.nutrition)
            {
                let (sum, n) = &mut self.estimates[action_index(action)];
                *sum += (f64::from(end) - f64::from(start)) / 1000.;
                *n += 1;
            }
            self.recent.pop_front();
        }
        self.recent
            .push_back((o.nutrition, (o.receipt == Some(true)).then_some(o.action)));
        self.run = Some((o.action, self.duration(o.action) + 1));
    }

    fn fields(&self, action: Action) -> [Option<f32>; 16] {
        let i = action_index(action);
        let mut fields = [None; 16];
        for (j, v) in fields[..9].iter_mut().enumerate() {
            *v = Some(f32::from(i == j));
        }
        fields[9] = Some((100 * self.duration(action)) as f32);
        let (sum, n) = self.estimates[i];
        if n > 0 {
            fields[11] = Some((sum / n as f64) as f32);
        }
        fields
    }
}

pub(super) struct Prefix {
    tick: u64,
    chain: String,
    requests: Requests,
    reply: Option<Memory>,
    memories: VecDeque<Memory>,
    joint: VecDeque<bool>,
}

impl Prefix {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            tick: 0,
            chain: hash(&(GENERATION, Kind::Long, 0, 481027, hash(&RULE)?))?,
            requests: Requests {
                recent: VecDeque::new(),
                estimates: [(0., 0); 6],
                run: None,
            },
            reply: None,
            memories: VecDeque::new(),
            joint: VecDeque::new(),
        })
    }

    fn change(&self, o: &Observation) -> Option<f32> {
        let before = self.requests.recent.back()?.0?;
        Some((f32::from(o.nutrition?) - f32::from(before)) / 1000.)
    }

    pub(super) fn remember(&mut self, s: &Sample) -> Result<()> {
        let o = &s.obs;
        need(
            s.tick == self.tick + 1 && s.tick <= LAST,
            "observation order",
        )?;
        bounded(o)?;
        let chain = hash(&(GENERATION, &self.chain, s.tick, o, &s.facts))?;
        need(s.chain == chain, "observation chain")?;
        let memory = |[nutrition, fatigue, progress]: [Option<f32>; 3], signed_delta| Memory {
            source: s.chain.clone(),
            time_ms: Some(100 * s.tick),
            original_origin: Origin::Simulated,
            nutrition,
            fatigue,
            progress,
            signed_delta,
        };
        if let Some(yes) = o.partner_response {
            self.reply = Some(memory([None; 3], Some(f32::from(yes))));
        }
        let body = measurements(o);
        if body.iter().any(Option::is_some) {
            self.memories
                .push_front(memory(body.map(unit), self.change(o)));
            self.memories.truncate(8);
        }
        if let Some((_, success)) = s.facts.joint {
            self.joint.push_front(success);
            self.joint.truncate(8);
        }
        self.requests.append(o);
        self.tick = s.tick;
        self.chain = chain;
        Ok(())
    }

    fn contents(&self, s: &Sample) -> Result<[Content; 5]> {
        let o = &s.obs;
        let mut body = [None; 16];
        body[0] = unit(o.nutrition);
        body[7] = unit(o.fatigue);
        if body[0].is_some() || body[7].is_some() {
            body[15] = Some(0.);
        }
        let mut goals = [[None; 4]; 8];
        goals[7][1] = unit(o.project_progress);
        if let Some(p) = o.known_promise {
            goals[5][0] = Some(f32::from(p == Promise::Awaiting));
            goals[5][1] = (p != Promise::Awaiting).then_some(f32::from(p == Promise::Kept));
        }
        if !self.joint.is_empty() {
            let successes = self.joint.iter().filter(|&&x| x).count();
            goals[4][1] = Some(successes as f32 / self.joint.len() as f32);
        }

        // The last explicit reply reserves one slot even if all the
        // retained body measurements are newer. Reply wins a time tie.
        let mut recall: Vec<_> = self
            .reply
            .iter()
            .chain(&self.memories)
            .take(8)
            .cloned()
            .collect();
        recall.sort_by_key(|m| std::cmp::Reverse(m.time_ms));
        Ok([
            Content::Events(events(s, self.change(o))?),
            Content::Body(body),
            Content::Goals(goals),
            Content::Recall(recall),
            Content::Action(self.requests.fields(o.action)),
        ])
    }

    pub(super) fn check(&mut self, input: &Input, projection: &Layer) -> Result<()> {
        let s = &input.sample;
        need(s.tick == self.tick + 1 && s.tick <= LAST, "input clock")?;
        need(
            input.vector.len() == 512 && input.slots.len() == 5,
            "cycle shape",
        )?;
        let expected = self.contents(s)?;
        need(
            input.vector[256..] == local(&expected, s.tick * 100)?,
            "local features or mask",
        )?;

        let mut reads = input.reads.iter();
        for (i, content) in expected.into_iter().enumerate() {
            let role = ["events", "body", "goals", "recall", "action"][i];
            let authorized = match &content {
                Content::Events(list) => {
                    let tokens = tokens(list)?;
                    need(tokens == input.tokens, "event tokens or receipt leak")?;
                    projection.projection(&tokens, &input.vector[..256])?;
                    !tokens.is_empty()
                }
                Content::Recall(rows) => !rows.is_empty(),
                _ => true,
            };
            let source_ref = digest((&s.chain, i, &content))?;
            let permit = digest(("prediction", &source_ref))?;
            if authorized {
                let read = Read {
                    slot_id: i as u8,
                    pass: 1,
                    role,
                    source_ref: source_ref.clone(),
                    authorized_input: permit.clone(),
                    content_sha256: digest(&content)?,
                };
                need(
                    reads.next() == Some(&read),
                    "read order, content or permission",
                )?;
            }
            let slot = Slot {
                id: i as u8,
                pass: 1,
                original_ms: s.tick * 100,
                origin: if i == 3 {
                    Origin::Recalled
                } else {
                    Origin::Simulated
                },
                source_ref,
                content,
                prediction_use: Some(permit),
                attention_use: None,
            };
            need(
                input.slots[i] == slot && digest(&input.slots[i])? == digest(slot)?,
                "slot or provenance",
            )?;
        }
        need(reads.next().is_none(), "extra read")?;
        self.remember(s)
    }
}

// Same-tick IDs are ordered by their fixed ordinal. The only urgent event
// (nutrition below 150) is already first. Receipt is evidence only.
fn events(s: &Sample, change: Option<f32>) -> Result<Vec<Event>> {
    let o = &s.obs;
    let mut items = Vec::with_capacity(6);
    let mut emit = |i, kind: &str, target| {
        items.push(Event {
            id: format!("{:06}/{i:02}/{}", s.tick, s.chain),
            source: s.chain.clone(),
            kind: kind.to_owned(),
            target,
            resource_delta: if i == 0 { change } else { None },
            confidence: None,
            time_ms: s.tick * 100,
            origin: Origin::Simulated,
            relevance: None,
            urgent: kind == "body_emergency",
        })
    };
    if let Some(n) = o.nutrition {
        let kind = if n < 150 {
            "body_emergency"
        } else {
            "body_observed"
        };
        emit(0, kind, Some(Target::SelfBody));
    }
    if o.project_progress.is_some() {
        emit(1, "work_progress", Some(Target::Project));
    }
    if let Some(event) = o.observed_promise_event {
        let kind = match event {
            Promise::Awaiting => "promise_awaiting",
            Promise::Kept => "promise_kept",
            Promise::Missed => "promise_missed",
        };
        emit(2, kind, Some(Target::Person));
    }
    if o.partner_response.is_some() {
        emit(3, "partner_reply", Some(Target::Person));
    }
    if o.receipt.is_some() {
        emit(4, "task_receipt", None);
    }
    match o.notice {
        Some(Notice::HeardRiver) => emit(5, "heard_notice", Some(Target::River)),
        Some(Notice::SawHouse) => emit(5, "saw_notice", Some(Target::House)),
        None => {}
        _ => return Err("T09w independent: wrong notice generation".into()),
    }
    Ok(items)
}

fn tokens(items: &[Event]) -> Result<Vec<[u32; 32]>> {
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let (kind, target) = match item.kind.as_str() {
            "body_emergency" => (10, 12),
            "body_observed" => (1, 12),
            "work_progress" => (2, 16),
            "promise_awaiting" => (3, 13),
            "promise_kept" => (4, 13),
            "promise_missed" => (5, 13),
            "partner_reply" => (6, 13),
            "task_receipt" => continue,
            "heard_notice" => (8, 14),
            "saw_notice" => (9, 15),
            _ => return Err("T09w independent: event vocabulary".into()),
        };
        let mut token = [0; 32];
        for i in [kind, target, 17, 23, 29] {
            token[i] = 1_f32.to_bits();
        }
        if let Some(v) = item.resource_delta {
            token[18] = v.to_bits();
            token[19] = 1_f32.to_bits();
        }
        result.push(token);
    }
    Ok(result)
}

fn local(blocks: &[Content; 5], now: u64) -> Result<[u32; 256]> {
    let [
        _,
        Content::Body(body),
        Content::Goals(goals),
        Content::Recall(recall),
        Content::Action(action),
    ] = blocks
    else {
        return Err("T09w independent: incorrect local layout".into());
    };
    let mut result = [0; 256];
    let mut set = |offset: usize, value: Option<f32>| {
        if let Some(v) = value {
            result[offset - 256] = v.to_bits();
            result[offset - 255] = 1_f32.to_bits();
        }
    };
    for (offset, v) in [
        (256, body[0]),
        (270, body[7]),
        (286, body[15]),
        (322, goals[4][1]),
        (328, goals[5][0]),
        (330, goals[5][1]),
        (346, goals[7][1]),
        (498, action[9].map(|v| (v / 30_000.).min(1.))),
        (502, action[11]),
    ] {
        set(offset, v);
    }
    for (i, &v) in action[..9].iter().enumerate() {
        set(480 + i * 2, v);
    }
    for (i, m) in recall.iter().enumerate() {
        let time = m.time_ms.ok_or("T09w independent: missing recall time")?;
        need(time < now, "recall must be in strict past")?;
        let age = ((now - time) as f32 / 3_600_000.).min(1.);
        let row = [
            Some(age),
            m.nutrition,
            m.fatigue,
            m.progress,
            m.signed_delta,
        ];
        for (j, v) in row.into_iter().enumerate() {
            set(352 + i * 16 + j * 2, v);
        }
    }
    for i in 0..recall.len() {
        result[352 + i * 16 + 15 - 256] = 1_f32.to_bits();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty;
    use super::*;
    use crate::resident::cohort::input::History;

    fn sample(prefix: &Prefix, obs: Observation, joint: Option<bool>) -> Sample {
        let mut s = Sample {
            tick: prefix.tick + 1,
            obs,
            facts: Default::default(),
            audit: Default::default(),
            chain: String::new(),
        };
        s.facts.joint = joint.map(|v| (s.tick.saturating_sub(1), v));
        s.chain = hash(&(GENERATION, &prefix.chain, s.tick, &s.obs, &s.facts)).unwrap();
        s
    }

    #[test]
    fn estimate_needs_both_endpoints_and_a_completed_strict_past() {
        for accepted in [None, Some(false), Some(true)] {
            for first in [None, Some(300)] {
                let mut prefix = Prefix::new().unwrap();
                for t in 1..=11 {
                    let mut o = empty();
                    if t == 1 {
                        o.nutrition = first;
                    } else if t == 2 {
                        o.receipt = accepted;
                    } else if t == 11 {
                        o.nutrition = Some(299);
                    }
                    assert_eq!(prefix.requests.fields(Action::Work)[11], None);
                    prefix.remember(&sample(&prefix, o, None)).unwrap();
                }
                let fields = prefix.requests.fields(Action::Work);
                assert_eq!(fields[9], Some(1100.));
                assert_eq!(
                    fields[11],
                    (first.is_some() && accepted == Some(true)).then_some(-0.001)
                );
                assert_eq!(prefix.requests.fields(Action::Ask)[11], None);
            }
        }
    }

    #[test]
    fn reply_wins_ties_and_joint_ratio_uses_eight_prior_results_only() {
        let mut prefix = Prefix::new().unwrap();
        for t in 1..=9 {
            let mut o = empty();
            o.nutrition = Some(0);
            if t == 9 {
                o.partner_response = Some(false);
            }
            let sample = sample(&prefix, o, Some(t <= 3));
            prefix.remember(&sample).unwrap();
        }
        let mut o = empty();
        o.nutrition = Some(10);
        let now = sample(&prefix, o.clone(), Some(true));
        let blocks = prefix.contents(&now).unwrap();
        let expected = local(&blocks, 1000).unwrap();
        let one = 1_f32.to_bits();
        assert_eq!(&expected[66..68], &[0.25_f32.to_bits(), one]);
        assert_eq!(&expected[104..106], &[0, one]); // explicit no
        assert_eq!(&expected[114..116], &[0, one]); // observed nutrition zero
        let event_tokens = tokens(&events(&now, prefix.change(&o)).unwrap()).unwrap();
        assert_eq!(event_tokens.len(), 1);
        assert_eq!(event_tokens[0][10], one);
        assert_eq!(event_tokens[0][18], 0.01_f32.to_bits());
        for receipt in [Some(false), Some(true)] {
            o.receipt = receipt;
            let s = sample(&prefix, o.clone(), Some(true));
            let list = events(&s, prefix.change(&o)).unwrap();
            assert_eq!(list.len(), 2);
            assert_eq!(tokens(&list).unwrap(), event_tokens);
            assert_eq!(
                local(&prefix.contents(&s).unwrap(), 1000).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn slot_rights_missing_or_excess_reads_masked_receipt_and_chain_are_checked() {
        let prefix = Prefix::new().unwrap();
        let mut o = empty();
        o.known_promise = None;
        o.receipt = Some(false);
        let s = sample(&prefix, o, None);
        let slots = History::new(prefix.chain.clone()).slots(&s).unwrap();
        let reads = [(1_usize, "body"), (2, "goals"), (4, "action")].map(|(i, role)| Read {
            slot_id: i as u8,
            pass: 1,
            role,
            source_ref: slots[i].source_ref.clone(),
            authorized_input: slots[i].prediction_use.clone().unwrap(),
            content_sha256: cycle_encoder::digest(&slots[i].content),
        });
        let mut vector = vec![0; 512];
        for j in 0..10 {
            vector[481 + 2 * j] = 1_f32.to_bits();
        }
        vector[480] = 1_f32.to_bits();
        let input = Input {
            sample: s,
            slots,
            reads: reads.to_vec(),
            tokens: vec![],
            vector,
        };
        let layer = Layer::blank_projection();
        let check = |x: &Input| Prefix::new().unwrap().check(x, &layer);
        check(&input).unwrap();
        for (i, reason) in [
            "slot",
            "read order",
            "extra read",
            "tokens",
            "mask",
            "chain",
            "input clock",
        ]
        .into_iter()
        .enumerate()
        {
            let mut bad = input.clone();
            match i {
                0 => bad.slots[2].pass = 2,
                1 => {
                    bad.reads.remove(1);
                }
                2 => bad.reads.push(input.reads[0].clone()),
                3 => bad.tokens.push([0; 32]),
                4 => bad.vector[509] = 1_f32.to_bits(),
                5 => bad.sample.obs.receipt = Some(true),
                _ => bad.sample.tick = 2,
            }
            let error = check(&bad).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
