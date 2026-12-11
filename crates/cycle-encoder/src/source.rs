use crate::*;
use emo_training_data::{Action, Kind, Notice, Observation, Promise, Spec, Stream};
use serde_json::Value;
use std::collections::VecDeque;

pub const SEED: u64 = 713;
pub const ARCHIVE: &[u8] = include_bytes!("../fixtures/workspace-r4.json");
pub const RECEIPT: &[u8] = include_bytes!("../fixtures/receipt-r3.json");
pub const RECEIPT_SHA: &str = "47c22457e04f7eb03b22b27dc09ffdb85d5bc9cc7bb87c4eb798f2b1f45ccac7";
pub const ARCHIVE_SHA: &str = "d9d5164f33bbff48320849d430fc0082b4f1392b2ffee6750bb46fa3ac564f93";
pub(crate) struct History {
    history: u32,
    tick: u64,
    previous: String,
    queue: EventQueue,
    recall: VecDeque<Memory>,
    action: Option<Action>,
    since: u64,
    previous_body: Option<f32>,
    action_effects: [(f64, u32); 6],
}
impl History {
    pub fn new(history: u32) -> Self {
        Self {
            history,
            tick: 0,
            previous: digest(&(emo_training_data::FORMAT, history, SEED, "short")),
            queue: EventQueue::default(),
            recall: VecDeque::new(),
            action: None,
            since: 0,
            previous_body: None,
            action_effects: [(0., 0); 6],
        }
    }
    pub fn observe(&mut self, tick: u64, now: u64, o: &Observation) -> Result<Verified> {
        if tick != self.tick + 1 || now != tick * 100 {
            return Err("nonconsecutive observation".into());
        }
        let source = digest(&(&self.previous, tick, now, o));
        let fraction = |v: Option<u16>| v.map(|n| f32::from(n) / 1000.);
        let nutrition = fraction(o.nutrition);
        let fatigue = fraction(o.fatigue);
        let progress = fraction(o.project_progress);
        let delta = nutrition.zip(self.previous_body).map(|(n, p)| n - p);
        let mut events = Vec::new();
        let mut add = |kind: &str, target: Option<Target>, change: Option<f32>, urgent| {
            events.push(Event {
                id: format!("{source}/{}", events.len()),
                source: source.clone(),
                kind: kind.into(),
                target,
                resource_delta: change,
                confidence: None,
                time_ms: now,
                origin: Origin::Simulated,
                relevance: None,
                urgent,
            });
        };
        if let Some(n) = nutrition {
            add(
                if n < 0.15 {
                    "body_emergency"
                } else {
                    "body_observed"
                },
                Some(Target::SelfBody),
                delta,
                n < 0.15,
            );
        }
        if progress.is_some() {
            add("work_progress", Some(Target::Project), None, false);
        }
        if let Some(p) = o.observed_promise_event {
            add(
                match p {
                    Promise::Awaiting => "promise_awaiting",
                    Promise::Kept => "promise_kept",
                    Promise::Missed => "promise_missed",
                },
                Some(Target::Person),
                None,
                false,
            );
        }
        if o.partner_response.is_some() {
            add("partner_reply", Some(Target::Person), None, false);
        }
        if o.receipt.is_some() {
            // The source establishes receipt and action, not an external target identity.
            add("task_receipt", None, None, false);
        }
        if let Some(n) = o.notice {
            let (kind, target) = match n {
                Notice::HeardRiver => ("heard_notice", Target::River),
                Notice::HeardHouse => ("heard_notice", Target::House),
                Notice::SawRiver => ("saw_notice", Target::River),
                Notice::SawHouse => ("saw_notice", Target::House),
            };
            add(kind, Some(target), None, false);
        }
        let selected = self.queue.advance(events, now)?;
        let mut body = [None; 16];
        body[0] = nutrition;
        body[7] = fatigue;
        if nutrition.is_some() || fatigue.is_some() {
            body[15] = Some(0.);
        }
        let mut goals = [[None; 4]; 8];
        goals[7][1] = progress;
        goals[5][1] = match o.known_promise {
            Some(Promise::Kept) => Some(1.),
            Some(Promise::Missed) => Some(0.),
            _ => None,
        };
        if self.action != Some(o.action) {
            self.action = Some(o.action);
            self.since = now;
        }
        let mut action = [None; 16];
        action[..9].fill(Some(0.));
        let action_index = match o.action {
            Action::Work => 0,
            Action::Cooperate => 1,
            Action::Ask => 2,
            Action::Explore => 3,
            Action::Eat => 4,
            Action::Rest => 5,
        };
        action[action_index] = Some(1.);
        action[9] = Some((now - self.since) as f32);
        action[14] = o.receipt.map(f32::from);
        let (sum, count) = self.action_effects[action_index];
        if count > 0 {
            action[11] = Some((sum / f64::from(count)) as f32);
        }
        if o.receipt == Some(true)
            && let Some(change) = delta
        {
            self.action_effects[action_index] = (sum + f64::from(change), count + 1);
        }
        goals[5][0] = o.known_promise.map(|p| f32::from(p == Promise::Awaiting));
        let contents = [
            Content::Events(selected),
            Content::Body(body),
            Content::Goals(goals),
            Content::Recall(self.recall.iter().cloned().collect()),
            Content::Action(action),
        ];
        let slots = contents
            .into_iter()
            .map(|content| {
                let role = content.block();
                let source_ref = digest(&(&source, role, &content));
                let origin = if role == 3 {
                    Origin::Recalled
                } else {
                    Origin::Simulated
                };
                Slot {
                    id: role as u8,
                    pass: 1,
                    prediction_use: Some(digest(&("prediction", &source_ref))),
                    attention_use: (role <= 1).then(|| digest(&("attention", &source_ref))),
                    original_ms: now,
                    source_ref,
                    origin,
                    content,
                }
            })
            .collect();
        if [nutrition, fatigue, progress].iter().any(Option::is_some) {
            self.recall.push_front(Memory {
                source: source.clone(),
                time_ms: Some(now),
                original_origin: Origin::Simulated,
                nutrition,
                fatigue,
                progress,
                signed_delta: delta,
            });
            self.recall.truncate(8);
        }
        self.previous_body = nutrition;
        self.previous = source.clone();
        self.tick = tick;
        Ok(Verified(Snapshot {
            profile_sha256: sha(PROFILE),
            source: SourceKey::C040 {
                history: self.history,
                tick,
            },
            source_digest: source,
            sim_ms: now,
            slots,
            pending: self.queue.pending().to_vec(),
        }))
    }
}
pub fn at(history: u32, tick: u64) -> Result<Verified> {
    let spec = Spec::standard(Kind::Short, history, SEED);
    if tick == 0 || tick > spec.ticks {
        return Err("tick outside short history".into());
    }
    let mut state = History::new(history);
    for row in Stream::new(spec)?.take(tick as usize) {
        let s = state.observe(row.tick, row.sim_ms, &row.input)?;
        if row.tick == tick {
            return Ok(s);
        }
    }
    Err("missing tick".into())
}
fn string(v: &Value) -> Result<String> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| "missing source reference".into())
}
fn blob<'a>(frame: &'a Value, key: &Value) -> Result<&'a Value> {
    let k = string(key)?;
    let v = frame["blobs"].get(&k).ok_or("missing source blob")?;
    if digest(v) != k {
        return Err("invalid source blob hash".into());
    }
    Ok(v)
}
pub fn workspace() -> Result<Verified> {
    if sha(ARCHIVE) != ARCHIVE_SHA || sha(RECEIPT) != RECEIPT_SHA {
        return Err("workspace source digest mismatch".into());
    }
    let root: Value = serde_json::from_slice(ARCHIVE).map_err(|e| e.to_string())?;
    let f = &root["frame"];
    let pass = &f["passes"][1];
    let now = f["source"]["sim_ms"].as_u64().ok_or("source clock")?;
    let upstream = |consumer: &str, slot: &Value| -> Result<String> {
        let u = pass["uses"]
            .as_array()
            .and_then(|us| us.iter().find(|u| u["consumer"] == consumer))
            .ok_or("missing consumer")?;
        if !slot["available_to"]
            .as_array()
            .is_some_and(|a| a.iter().any(|r| r == consumer))
            || !u["input_slots"]
                .as_array()
                .is_some_and(|a| a.contains(&slot["id"]))
        {
            return Err("unauthorized workspace input".into());
        }
        let input = blob(f, &u["input_digest"])?;
        blob(f, &u["output_ref"])?;
        if !input["slots"]
            .as_array()
            .is_some_and(|a| a.contains(&serde_json::json!([slot["id"], slot["content_ref"]])))
        {
            return Err("input evidence excludes slot".into());
        }
        string(&u["input_digest"])
    };
    let body = &pass["slots"][0];
    let b = blob(f, &body["content_ref"])?;
    let mut values = [None; 16];
    values[4] = Some(b["body"]["energy"].as_u64().ok_or("body energy")? as f32 / 1000.);
    values[14] = Some(body["confidence_milli"].as_u64().ok_or("confidence")? as f32 / 1000.);
    values[15] = Some((now - body["source_time_ms"].as_u64().ok_or("source clock")?) as f32);
    let rec = &pass["slots"][2];
    let r = &blob(f, &rec["content_ref"])?["episode"];
    let receipt: Value = serde_json::from_slice(RECEIPT).map_err(|e| e.to_string())?;
    let accepted = &receipt["inputs"][0];
    if receipt["frame_sha256"] != r["receipt_frame"]
        || receipt["snapshot"]["phase"] != "settled"
        || receipt["snapshot"]["mode"] != "REFERENCE_ONLY"
        || accepted["id"] != r["accepted_result_event"]
        || accepted["value"]["intent"]["selected"] != r["action"]
        || accepted["value"]["after"]["energy"]
            .as_i64()
            .zip(accepted["value"]["intent"]["observation"]["energy"].as_i64())
            .map(|(n, p)| n - p)
            != r["delta"].as_i64()
    {
        return Err("recalled event does not match the accepted source receipt".into());
    }
    let original_ms = receipt["snapshot"]["sim_ms"]
        .as_u64()
        .filter(|t| *t < now)
        .ok_or("invalid receipt time")?;
    let m = Memory {
        source: string(&r["receipt_frame"])?,
        time_ms: Some(original_ms),
        original_origin: Origin::Observed,
        nutrition: None,
        fatigue: None,
        progress: None,
        signed_delta: Some(r["delta"].as_i64().ok_or("episode delta")? as f32 / 1000.),
    };
    let slots = vec![
        Slot {
            id: 0,
            pass: 2,
            source_ref: string(&body["content_ref"])?,
            original_ms: now,
            origin: Origin::Observed,
            content: Content::Body(values),
            prediction_use: Some(upstream("prediction", body)?),
            attention_use: Some(upstream("perception", body)?),
        },
        Slot {
            id: 2,
            pass: 2,
            source_ref: string(&rec["content_ref"])?,
            original_ms: now,
            origin: Origin::Recalled,
            content: Content::Recall(vec![m]),
            prediction_use: Some(upstream("prediction", rec)?),
            attention_use: None,
        },
    ];
    Ok(Verified(Snapshot {
        profile_sha256: sha(PROFILE),
        source: SourceKey::WorkspaceReferenceR4,
        source_digest: ARCHIVE_SHA.into(),
        sim_ms: now,
        slots,
        pending: vec![],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negative_and_missing_receipts_and_replies_stay_distinct() {
        let mut h = History::new(71);
        let mut rejected = false;
        let mut declined = false;
        for row in Stream::new(Spec::standard(Kind::Short, 71, SEED)).unwrap() {
            let frame = h.observe(row.tick, row.sim_ms, &row.input).unwrap();
            let Content::Events(events) = &frame.0.slots[0].content else {
                panic!("events")
            };
            let receipt = events.iter().find(|e| e.kind == "task_receipt");
            assert_eq!(receipt.is_some(), row.input.receipt.is_some());
            assert!(receipt.is_none_or(|e| e.target.is_none()));
            assert_eq!(
                events.iter().any(|e| e.kind == "partner_reply"),
                row.input.partner_response.is_some()
            );
            let Content::Action(a) = &frame.0.slots[4].content else {
                panic!("action")
            };
            assert_eq!(a[14], row.input.receipt.map(f32::from));
            rejected |= row.input.receipt == Some(false);
            declined |= row.input.partner_response == Some(false);
            if declined && rejected {
                break;
            }
        }
        assert!(rejected && declined);
    }
}
