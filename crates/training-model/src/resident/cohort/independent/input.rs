//! Reconstruct features from the chronological prefix only. The simulator's
//! private trace, model's feature cache and generated targets cannot supply
//! numbers to the expected tokens, recall, local features or projection.
use super::super::audit::{Input, Sample};
use super::{Check, require, series::History};
use burn::nn::Linear;
use cycle_encoder::{Content, Event, Memory, Origin, Slot, Target, model::Read};
use emo_training_data::{Action, Notice, Observation, Promise};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Projection {
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Projection {
    fn copy(model: &Linear) -> Check<Self> {
        let w = model.weight.val();
        let b = model
            .bias
            .as_ref()
            .ok_or("T09v oracle: projection bias missing")?
            .val();
        require(
            w.dims() == [32, 128] && b.dims() == [128],
            "projection shape",
        )?;
        let w = w
            .into_data()
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09v oracle: weights {e:?}"))?;
        let b = b
            .into_data()
            .try_to_vec::<f32>()
            .map_err(|e| format!("T09v oracle: bias {e:?}"))?;
        require(
            w.len() == 4096 && b.len() == 128 && w.iter().chain(&b).all(|x| x.is_finite()),
            "projection weights",
        )?;
        Ok(Self { w, b })
    }

    // Check the actual event projection, including the order of the two
    // summaries. Only the independent f64 reference may differ by rounding.
    fn compare(&self, tokens: &[[u32; 32]], actual: &[u32]) -> Check<f64> {
        require(
            actual.len() == 256 && tokens.len() <= 6,
            "projection dimensions",
        )?;
        if tokens.is_empty() {
            require(actual.iter().all(|&v| v == 0), "empty event projection")?;
            return Ok(0.);
        }
        let mut error = 0_f64;
        for (j, bias) in self.b.iter().copied().enumerate() {
            let mut high = f64::NEG_INFINITY;
            let mut sum = 0.;
            for event in tokens {
                let mut dot = f64::from(bias);
                for (i, &bits) in event.iter().enumerate() {
                    dot += f64::from(f32::from_bits(bits)) * f64::from(self.w[i * 128 + j]);
                }
                let term = dot.tanh();
                high = high.max(term);
                sum += term;
            }
            for (pos, reference) in [(j, sum / tokens.len() as f64), (128 + j, high)] {
                let difference = (f64::from(f32::from_bits(actual[pos])) - reference).abs();
                require(difference <= 2e-6, "tanh projection or pooling")?;
                error = error.max(difference);
            }
        }
        Ok(error)
    }
}

fn unit(v: Option<u16>) -> Option<f32> {
    v.map(|x| f32::from(x) / 1000.)
}

fn change(now: &Observation, history: &[Input]) -> Option<f32> {
    let before = history.last()?.sample.obs.nutrition?;
    Some((f32::from(now.nutrition?) - f32::from(before)) / 1000.)
}

fn events(s: &Sample, history: &[Input]) -> Vec<Event> {
    use Target::*;
    let o = &s.obs;
    let mut list = Vec::with_capacity(6);
    let mut add = |ordinal, kind: &str, target, resource_delta, urgent| {
        list.push(Event {
            id: format!("{:06}/{ordinal:02}/{}", s.tick, s.chain),
            source: s.chain.clone(),
            kind: kind.into(),
            target,
            resource_delta,
            confidence: None,
            time_ms: 100 * s.tick,
            origin: Origin::Simulated,
            relevance: None,
            urgent,
        })
    };
    if let Some(n) = o.nutrition {
        let name = if n < 150 {
            "body_emergency"
        } else {
            "body_observed"
        };
        add(0, name, Some(SelfBody), change(o, history), n < 150);
    }
    if o.project_progress.is_some() {
        add(1, "work_progress", Some(Project), None, false);
    }
    if let Some(status) = o.observed_promise_event {
        let name = match status {
            Promise::Awaiting => "promise_awaiting",
            Promise::Kept => "promise_kept",
            Promise::Missed => "promise_missed",
        };
        add(2, name, Some(Person), None, false);
    }
    if o.partner_response.is_some() {
        add(3, "partner_reply", Some(Person), None, false);
    }
    if o.receipt.is_some() {
        add(4, "task_receipt", None, None, false);
    }
    if let Some(notice) = o.notice {
        let (what, where_) = match notice {
            Notice::HeardRiver => ("heard_notice", River),
            Notice::HeardHouse => ("heard_notice", House),
            Notice::SawRiver => ("saw_notice", River),
            Notice::SawHouse => ("saw_notice", House),
        };
        add(5, what, Some(where_), None, false);
    }
    list
}

fn tokens(list: &[Event]) -> Check<Vec<[u32; 32]>> {
    let mut rows = Vec::new();
    for event in list {
        let index = match event.kind.as_str() {
            "body_observed" => 1,
            "work_progress" => 2,
            "promise_awaiting" => 3,
            "promise_kept" => 4,
            "promise_missed" => 5,
            "partner_reply" => 6,
            "task_receipt" => continue, // no current receipt, even when observed
            "heard_notice" => 8,
            "saw_notice" => 9,
            "body_emergency" => 10,
            _ => return Err("T09v oracle: unsupported event".into()),
        };
        let target = match event.target {
            Some(Target::SelfBody) => 12,
            Some(Target::Person) => 13,
            Some(Target::River) => 14,
            Some(Target::House) => 15,
            Some(Target::Project) => 16,
            None => return Err("T09v oracle: event without target".into()),
        };
        let mut row = [0_f32; 32];
        for col in [index, target, 17, 23, 29] {
            row[col] = 1.;
        }
        if let Some(delta) = event.resource_delta {
            row[18] = delta;
            row[19] = 1.;
        }
        rows.push(row.map(f32::to_bits));
    }
    Ok(rows)
}

fn memories(history: &[Input]) -> Vec<Memory> {
    let mut recall = Vec::new();
    if let Some((s, answer)) = history.iter().rev().find_map(|input| {
        input
            .sample
            .obs
            .partner_response
            .map(|yes| (&input.sample, yes))
    }) {
        recall.push(Memory {
            source: s.chain.clone(),
            time_ms: Some(s.tick * 100),
            original_origin: Origin::Simulated,
            nutrition: None,
            fatigue: None,
            progress: None,
            signed_delta: Some(f32::from(answer)),
        });
    }
    for (index, input) in history.iter().enumerate().rev() {
        let s = &input.sample;
        let o = &s.obs;
        if [o.nutrition, o.fatigue, o.project_progress]
            .iter()
            .all(Option::is_none)
        {
            continue;
        }
        recall.push(Memory {
            source: s.chain.clone(),
            time_ms: Some(s.tick * 100),
            original_origin: Origin::Simulated,
            nutrition: unit(o.nutrition),
            fatigue: unit(o.fatigue),
            progress: unit(o.project_progress),
            signed_delta: change(o, &history[..index]),
        });
        if recall.len() == 8 {
            break;
        }
    }
    // Stable ordering keeps the explicit reply before body at equal time.
    recall.sort_by_key(|m| std::cmp::Reverse(m.time_ms));
    recall
}

fn action_features(kind: Action, history: &[Input]) -> [Option<f32>; 16] {
    let mut action = [None; 16];
    action[..9].fill(Some(0.));
    let index = match kind {
        Action::Work => 0,
        Action::Cooperate => 1,
        Action::Ask => 2,
        Action::Explore => 3,
        Action::Eat => 4,
        Action::Rest => 5,
    };
    action[index] = Some(1.);
    let run = history
        .iter()
        .rev()
        .take_while(|x| x.sample.obs.action == kind)
        .count();
    action[9] = Some((run * 100) as f32);
    // Each complete eleven-point window spans r-1 ... r+9. The last
    // point must already have been observed in the strict past.
    let mut n = 0_u32;
    let mut sum = 0_f64;
    for group in history.windows(11) {
        let request = &group[1].sample.obs;
        if request.action == kind
            && request.receipt == Some(true)
            && let Some((a, b)) = group[0]
                .sample
                .obs
                .nutrition
                .zip(group[10].sample.obs.nutrition)
        {
            n += 1;
            sum += (f64::from(b) - f64::from(a)) / 1000.;
        }
    }
    if n > 0 {
        action[11] = Some((sum / f64::from(n)) as f32);
    }
    action
}

fn fields(s: &Sample, history: &[Input]) -> [Content; 5] {
    let o = &s.obs;
    let mut body = [None; 16];
    body[0] = unit(o.nutrition);
    body[7] = unit(o.fatigue);
    if body[0].is_some() || body[7].is_some() {
        body[15] = Some(0.);
    }
    let mut goals = [[None; 4]; 8];
    goals[7][1] = unit(o.project_progress);
    if let Some(known) = o.known_promise {
        goals[5][0] = Some(f32::from(known == Promise::Awaiting));
        if known != Promise::Awaiting {
            goals[5][1] = Some(f32::from(known == Promise::Kept));
        }
    }
    let mut count = 0_u16;
    let mut succeeded = 0_u16;
    for (_, ok) in history
        .iter()
        .rev()
        .filter_map(|r| r.sample.facts.joint)
        .take(8)
    {
        count += 1;
        succeeded += u16::from(ok);
    }
    if count > 0 {
        goals[4][1] = Some(f32::from(succeeded) / f32::from(count));
    }
    [
        Content::Events(events(s, history)),
        Content::Body(body),
        Content::Goals(goals),
        Content::Recall(memories(history)),
        Content::Action(action_features(o.action, history)),
    ]
}

fn insert(expected: &mut [f32; 256], pos: usize, value: Option<f32>) {
    if let Some(v) = value {
        expected[pos - 256] = v;
        expected[pos - 255] = 1.;
    }
}

fn local(blocks: &[Content; 5], now: u64) -> Check<[u32; 256]> {
    let [
        _,
        Content::Body(body),
        Content::Goals(goals),
        Content::Recall(recall),
        Content::Action(action),
    ] = blocks
    else {
        return Err("T09v oracle: local layout".into());
    };
    let mut x = [0.; 256];
    insert(&mut x, 256, body[0]);
    insert(&mut x, 270, body[7]);
    insert(&mut x, 286, body[15]);
    insert(&mut x, 322, goals[4][1]);
    insert(&mut x, 328, goals[5][0]);
    insert(&mut x, 330, goals[5][1]);
    insert(&mut x, 346, goals[7][1]);
    for (i, m) in recall.iter().enumerate() {
        let base = 352 + i * 16;
        let time = m.time_ms.ok_or("T09v oracle: recall source time")?;
        require(time < now, "non-past recall")?;
        let age = ((now - time) as f32 / 3_600_000.).min(1.);
        for (j, v) in [
            Some(age),
            m.nutrition,
            m.fatigue,
            m.progress,
            m.signed_delta,
        ]
        .iter()
        .enumerate()
        {
            insert(&mut x, base + 2 * j, *v);
        }
        x[base + 15 - 256] = 1.;
    }
    for (j, &v) in action[..9].iter().enumerate() {
        insert(&mut x, 480 + 2 * j, v);
    }
    insert(&mut x, 498, action[9].map(|ms| (ms / 30_000.).min(1.)));
    insert(&mut x, 502, action[11]);
    Ok(x.map(f32::to_bits))
}

// Slot digests are the legacy ordered typed encoding; the Sample chain
// checked separately is canonical JSON with an explicit sha256 prefix.
fn fingerprint(v: impl Serialize) -> Check<String> {
    let bytes = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn claims(input: &Input, blocks: [Content; 5]) -> Check<[usize; 5]> {
    let s = &input.sample;
    let mut reads = Vec::new();
    let mut used = [0; 5];
    require(input.slots.len() == 5, "slot count")?;
    for (i, content) in blocks.into_iter().enumerate() {
        let role = ["events", "body", "goals", "recall", "action"][i];
        let source = fingerprint((&s.chain, i, &content))?;
        let authorized = fingerprint(("prediction", &source))?;
        let active = match &content {
            Content::Events(list) => {
                let expected = tokens(list)?;
                require(
                    input.tokens == expected,
                    "event vocabulary, receipt, ordering or mask",
                )?;
                !expected.is_empty()
            }
            Content::Recall(rows) => !rows.is_empty(),
            _ => true,
        };
        if active {
            reads.push(Read {
                slot_id: i as u8,
                pass: 1,
                role,
                source_ref: source.clone(),
                authorized_input: authorized.clone(),
                content_sha256: fingerprint(&content)?,
            });
            used[i] = 1;
        }
        let slot = Slot {
            id: i as u8,
            pass: 1,
            source_ref: source,
            original_ms: 100 * s.tick,
            origin: if i == 3 {
                Origin::Recalled
            } else {
                Origin::Simulated
            },
            content,
            prediction_use: Some(authorized),
            attention_use: None,
        };
        require(
            input.slots[i] == slot && fingerprint(&input.slots[i])? == fingerprint(slot)?,
            "slot payload, provenance, order or permission",
        )?;
    }
    require(reads == input.reads, "unapproved or missing read")?;
    Ok(used)
}

pub(super) fn inspect(inputs: &[Input], projection: &Linear) -> Check<Value> {
    let weights = Projection::copy(projection)?;
    let mut history = History::known(match inputs.len() {
        200 => 0,
        1212 => 5,
        _ => return Err("T09v oracle: unknown measurement run".into()),
    })?;
    let mut counts = [0_usize; 5];
    let mut events = 0_usize;
    let mut worst = 0_f64;
    for (i, input) in inputs.iter().enumerate() {
        let s = &input.sample;
        history
            .read(s, None)
            .map_err(|e| format!("{e} at {}", i + 1))?;
        require(
            input.vector.len() == 512
                && input.vector.iter().all(|&v| f32::from_bits(v).is_finite()),
            "vector shape or finite values",
        )?;
        let blocks = fields(s, &inputs[..i]);
        let tail = local(&blocks, 100 * s.tick)?;
        let at = |e: String| format!("{e} at tick {}", s.tick);
        require(
            input.vector[256..] == tail,
            "local feature, provenance or mask",
        )
        .map_err(at)?;
        for (n, used) in counts.iter_mut().zip(claims(input, blocks).map_err(at)?) {
            *n += used;
        }
        events += input.tokens.len();
        worst = worst.max(
            weights
                .compare(&input.tokens, &input.vector[..256])
                .map_err(at)?,
        );
    }
    Ok(
        json!({"cycles":inputs.len(), "verified_read_counts":counts, "tokens":events,
         "max_projection_error_f64_bits":worst.to_bits()}),
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty;
    use super::*;

    fn input(t: u64) -> Input {
        Input {
            sample: Sample {
                tick: t,
                obs: empty(t).input,
                facts: Default::default(),
                audit: Default::default(),
                chain: format!("fictional-{t}"),
            },
            slots: Vec::new(),
            reads: Vec::new(),
            tokens: Vec::new(),
            vector: Vec::new(),
        }
    }

    #[test]
    fn current_receipt_is_excluded_but_prior_explicit_zero_remains() {
        let mut last = input(1);
        last.sample.obs.nutrition = Some(0);
        last.sample.obs.partner_response = Some(false);
        let previous = [last];
        let mut now = input(2).sample;
        now.obs.nutrition = Some(10);
        let expected = local(&fields(&now, &previous), 200).unwrap();
        // time tie: explicit decline first, then measured nutrition zero.
        assert_eq!(&expected[104..106], &[0, 1_f32.to_bits()]);
        assert_eq!(&expected[114..116], &[0, 1_f32.to_bits()]);
        assert_eq!(&expected[120..122], &[0, 0]); // no prior delta
        let event = tokens(&events(&now, &previous)).unwrap();
        assert_eq!(event.len(), 1);
        assert_eq!(event[0][10], 1_f32.to_bits());
        assert_eq!(event[0][18], 0.01_f32.to_bits());
        for receipt in [true, false] {
            now.obs.receipt = Some(receipt);
            let list = events(&now, &previous);
            assert_eq!(list.len(), 2);
            assert_eq!(tokens(&list).unwrap(), event);
            assert_eq!(local(&fields(&now, &previous), 200).unwrap(), expected);
        }
    }

    #[test]
    fn action_change_requires_both_endpoints_and_strictly_prior_tail() {
        let mut rows: Vec<_> = (1..=11).map(input).collect();
        rows[0].sample.obs.nutrition = Some(500);
        rows[1].sample.obs.receipt = Some(true);
        rows[10].sample.obs.nutrition = Some(489);
        assert_eq!(action_features(Action::Work, &rows[..10])[11], None);
        let values = action_features(Action::Work, &rows);
        assert_eq!(values[9], Some(1100.));
        assert_eq!(values[11], Some(-0.011));
        assert_eq!(action_features(Action::Explore, &rows)[11], None);
        rows[0].sample.obs.nutrition = None;
        assert_eq!(action_features(Action::Work, &rows)[11], None);
    }

    #[test]
    fn projection_checks_empty_mask_tanh_pool_order_and_finiteness() {
        let mut projection = Projection {
            w: vec![0.; 4096],
            b: vec![0.; 128],
        };
        projection.w[0] = 1.;
        let mut actual = [0_u32; 256];
        projection.compare(&[], &actual).unwrap();
        let mut one = [0; 32];
        one[0] = 1_f32.to_bits();
        let input = [one, [0; 32]];
        actual[0] = 0.3807971_f32.to_bits();
        actual[128] = 0.7615942_f32.to_bits();
        projection.compare(&input, &actual).unwrap();
        assert!(projection.compare(&[], &actual).is_err());
        actual.swap(0, 128);
        assert!(projection.compare(&input, &actual).is_err());
        actual.swap(0, 128);
        actual[1] = f32::NAN.to_bits();
        assert!(projection.compare(&input, &actual).is_err());
    }
}
