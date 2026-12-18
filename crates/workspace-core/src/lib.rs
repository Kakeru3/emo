pub mod appraisal;
mod report;
pub mod repository;
pub mod source;
pub mod target_appraisal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use source::{Calibration, Intent, Receipt, Source};
use std::collections::BTreeMap;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const FORMAT: &str = "emo.workspace-reference.v1";
pub fn hash<T: Serialize>(v: &T) -> Result<String> {
    Ok(hex::encode(persistence::digest(&serde_json::to_vec(
        &serde_json::to_value(v)?,
    )?)))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Profile {
    OnePass,
    TwoPass,
    BlockRecall,
}
impl Profile {
    fn passes(self) -> u8 {
        if self == Self::OnePass { 1 } else { 2 }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Episode {
    pub action: String,
    pub delta: i32,
    pub accepted_result_event: String,
    pub receipt_frame: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forecast {
    pub horizon_ms: u64,
    pub predicted_energy: Option<i32>,
    pub model_ref: Option<String>,
    pub status: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issued {
    pub body_ref: String,
    pub embodiment_epoch: u64,
    pub intent: Intent,
    pub source_frame: String,
    pub forecasts: Vec<Forecast>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pending {
    pub issued: Issued,
    pub receipt: Option<Receipt>,
    pub receipt_frame: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Slot {
    pub id: u8,
    pub content_ref: String,
    pub kind: String,
    pub provenance: String,
    pub source_revision: u64,
    pub source_time_ms: u64,
    pub salience: u8,
    pub confidence_milli: Option<u16>,
    pub available_to: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Use {
    pub consumer: String,
    pub input_slots: Vec<u8>,
    pub local_refs: Vec<String>,
    pub input_digest: String,
    pub output_ref: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pass {
    pub index: u8,
    pub sim_ms: u64,
    pub slots: Vec<Slot>,
    pub uses: Vec<Use>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Frame {
    pub body_ref: String,
    pub embodiment_epoch: u64,
    pub format: String,
    pub profile: Profile,
    pub source: Source,
    pub parent: Option<String>,
    pub calibration: Option<Calibration>,
    pub dt_ms: u64,
    pub source_input_count: u64,
    pub new_source_credits: u64,
    pub episodes: Vec<Episode>,
    pub pending: Option<Pending>,
    pub passes: Vec<Pass>,
    pub blobs: BTreeMap<String, Value>,
    pub feedback: Vec<Value>,
    pub recommendation: String,
}
#[derive(Clone)]
struct Content {
    kind: &'static str,
    origin: &'static str,
    rev: u64,
    sim_ms: u64,
    priority: u8,
    consumers: &'static [&'static str],
    value: Value,
}
fn blob(b: &mut BTreeMap<String, Value>, v: Value) -> Result<String> {
    let id = hash(&v)?;
    b.insert(id.clone(), v);
    Ok(id)
}
fn select(b: &mut BTreeMap<String, Value>, contents: Vec<Content>) -> Result<Vec<Slot>> {
    let mut contents = contents
        .into_iter()
        .map(|c| {
            let content_ref = blob(b, c.value.clone())?;
            Ok((c, content_ref))
        })
        .collect::<Result<Vec<_>>>()?;
    contents.sort_by(|(a, ak), (b, bk)| {
        b.priority
            .cmp(&a.priority)
            .then(a.rev.cmp(&b.rev))
            .then(ak.cmp(bk))
    });
    contents
        .into_iter()
        .take(16)
        .enumerate()
        .map(|(i, (c, content_ref))| {
            Ok(Slot {
                id: i as u8,
                content_ref,
                kind: c.kind.into(),
                provenance: c.origin.into(),
                source_revision: c.rev,
                source_time_ms: c.sim_ms,
                salience: c.priority,
                confidence_milli: if c.origin == "observed" {
                    Some(1000)
                } else {
                    None
                },
                available_to: c.consumers.iter().map(|s| s.to_string()).collect(),
            })
        })
        .collect()
}
fn consume(
    b: &mut BTreeMap<String, Value>,
    pass: &mut Pass,
    consumer: &str,
    local: Vec<String>,
    f: impl FnOnce(&[Value], &[Value]) -> Result<Value>,
) -> Result<Value> {
    let allowed = pass
        .slots
        .iter()
        .filter(|s| s.available_to.iter().any(|c| c == consumer))
        .collect::<Vec<_>>();
    let values = allowed
        .iter()
        .map(|s| b[&s.content_ref].clone())
        .collect::<Vec<_>>();
    let known = local
        .iter()
        .map(|id| b.get(id).cloned().ok_or("missing local input"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let output = f(&values, &known)?;
    let input_digest = blob(
        b,
        json!({"implementation":FORMAT,"pass":pass.index,"consumer":consumer,
        "slots":allowed.iter().map(|s|(s.id,&s.content_ref)).collect::<Vec<_>>(),"local_refs":local}),
    )?;
    let output_ref = blob(b, output.clone())?;
    pass.uses.push(Use {
        consumer: consumer.into(),
        input_slots: allowed.iter().map(|s| s.id).collect(),
        local_refs: local,
        input_digest,
        output_ref,
    });
    Ok(output)
}
fn predictions(i: &Intent, cal: Option<&Calibration>) -> Result<Vec<Forecast>> {
    [1000, 5000, 30000]
        .into_iter()
        .map(|h| {
            let checked = cal.filter(|c| {
                c.fit.action == i.selected
                    && c.fit.start_energy == i.observation.energy
                    && c.fit.elapsed_ms == h
                    && c.fit.delta == c.heldout.delta
            });
            Ok(Forecast {
                horizon_ms: h,
                predicted_energy: checked.map(|c| i.observation.energy + c.fit.delta),
                model_ref: checked.map(Calibration::reference).transpose()?,
                status: if checked.is_some() {
                    "heldout_fixture_match"
                } else {
                    "unavailable"
                }
                .into(),
            })
        })
        .collect()
}
pub fn advance(
    prev: Option<&Frame>,
    source: Source,
    profile: Profile,
    cal: Option<Calibration>,
) -> Result<Frame> {
    if let Some(c) = &cal {
        c.validate()?;
        if [&c.fit, &c.heldout]
            .iter()
            .any(|s| s.agent == source.agent && s.branch == source.branch)
        {
            return Err("calibration overlaps inspected life".into());
        }
    }
    if let Some(old) = prev {
        if old.format != FORMAT
            || old.source.agent != source.agent
            || old.source.branch != source.branch
            || old.profile != profile
            || old.calibration != cal
            || source.revision != old.source.revision + 1
            || source.previous_frame_sha256.as_ref() != Some(&old.source.frame_sha256)
        {
            return Err("source or experiment lineage mismatch".into());
        }
    } else if source.phase != "initial"
        || source.revision != 1
        || source.previous_frame_sha256.is_some()
    {
        return Err("need initial source".into());
    }
    let body_ref = hash(&(
        "reference-run.v1.synthetic-energy",
        &source.agent,
        &source.branch,
    ))?;
    let now = source.sim_ms;
    let rev = source.revision;
    let dt = now
        .checked_sub(prev.map_or(0, |f| f.source.sim_ms))
        .ok_or("source time regressed")?;
    let credits = source
        .credits
        .checked_sub(prev.map_or(0, |f| f.source.credits))
        .ok_or("source ledger regressed")?;
    let mut episodes = prev.map_or_else(Vec::new, |f| f.episodes.clone());
    let mut pending = prev.and_then(|f| f.pending.clone());
    let mut feedback = Vec::new();
    if let Some(intent) = &source.open {
        if intent.agent != source.agent
            || intent.branch != source.branch
            || intent.revision != rev
            || intent.sim_ms != now
            || intent.observation != source.body
        {
            return Err("intent binding mismatch".into());
        }
        if let Some(prior) = pending.take() {
            let age = now
                .checked_sub(prior.issued.intent.sim_ms)
                .ok_or("future pending action")?;
            let confirmed = prior.receipt.as_ref().ok_or("new intent before receipt")?;
            for forecast in &prior.issued.forecasts {
                let matched = age == forecast.horizon_ms && source.body == confirmed.after;
                let measured = matched.then_some(source.body.energy);
                feedback.push(json!({"action_id":prior.issued.intent.message_id,"forecast_revision":prior.issued.intent.revision,
                    "forecast_source":prior.issued.source_frame,"horizon_ms":forecast.horizon_ms,"elapsed_ms":age,"observation_energy":measured,
                    "observation_frame":matched.then_some(&source.frame_sha256),"receipt_frame":prior.receipt_frame,
                    "error":forecast.predicted_energy.zip(measured).map(|(p,o)|o-p),"status":if matched{"observed"}else{"no_observation_at_horizon"}}));
            }
        }
    }
    if let Some(receipt) = &source.receipt {
        let prior = pending
            .as_mut()
            .ok_or("receipt without previous selection")?;
        if prior.receipt.is_some()
            || receipt.intent != prior.issued.intent
            || receipt.after != source.body
            || source.inputs.len() != 1
        {
            return Err("receipt differs from earlier pre-action selection".into());
        }
        prior.receipt = Some(receipt.clone());
        prior.receipt_frame = Some(source.frame_sha256.clone());
        episodes.push(Episode {
            action: receipt.intent.selected.clone(),
            delta: source.body.energy - receipt.intent.observation.energy,
            accepted_result_event: source.inputs[0].clone(),
            receipt_frame: source.frame_sha256.clone(),
        });
    }
    let mut blobs = BTreeMap::new();
    let mut passes = Vec::new();
    let mut recalled = None;
    let mut recommendation = "no_intent".to_owned();
    let memory_ref = blob(&mut blobs, serde_json::to_value(&episodes)?)?;
    let cal_ref = cal
        .as_ref()
        .map(|c| blob(&mut blobs, serde_json::to_value(c)?))
        .transpose()?;
    let mut issued_forecasts = None;
    for index in 1..=profile.passes() {
        let mut content = vec![Content {
            kind: "body",
            origin: if source.phase == "initial" {
                "reference_initialization"
            } else {
                "observed"
            },
            rev,
            sim_ms: now,
            priority: 100,
            consumers: &["perception", "prediction", "self_model"],
            value: json!({"body":source.body,"source":source.frame_sha256}),
        }];
        if let Some(i) = &source.open {
            content.push(Content {
                kind: "intent",
                origin: "inferred",
                rev,
                sim_ms: now,
                priority: 90,
                consumers: &["memory", "action", "self_model"],
                value: json!({"intent":i,"source":source.frame_sha256}),
            });
        }
        if let Some(receipt) = &source.receipt {
            content.push(Content {
                kind: "receipt",
                origin: "observed",
                rev,
                sim_ms: now,
                priority: 90,
                consumers: &["self_model"],
                value: json!({"receipt":receipt,"source":source.frame_sha256}),
            });
        }
        if index == 2
            && profile != Profile::BlockRecall
            && let Some(v) = recalled.clone()
        {
            content.push(Content {
                kind: "recall",
                origin: "recalled",
                rev,
                sim_ms: now,
                priority: 85,
                consumers: &["prediction", "action"],
                value: v,
            });
        }
        let mut pass = Pass {
            index,
            sim_ms: now,
            slots: select(&mut blobs, content)?,
            uses: vec![],
        };
        consume(&mut blobs, &mut pass, "perception", vec![], |slots, _| {
            Ok(
                json!({"attention":if slots[0]["body"]["energy"].as_i64().ok_or("missing energy")?<900 {"energy_gap"}else{"current_scene"}}),
            )
        })?;
        if source.open.is_some() {
            let result = consume(
                &mut blobs,
                &mut pass,
                "memory",
                vec![memory_ref.clone()],
                |slots, local| {
                    let action = &slots[0]["intent"]["selected"];
                    let memory = local[0].as_array().ok_or("missing episode archive")?;
                    Ok(
                        json!({"episode":memory.iter().rev().find(|e|&e["action"]==action),"cue":action}),
                    )
                },
            )?;
            if !result["episode"].is_null() {
                recalled = Some(result);
            }
        }
        consume(&mut blobs, &mut pass, "prediction", vec![], |slots, _| {
            let energy = slots[0]["body"]["energy"]
                .as_i64()
                .ok_or("missing body slot")?;
            let predicted = slots
                .iter()
                .find_map(|v| v["episode"]["delta"].as_i64())
                .map(|delta| energy + delta);
            Ok(
                json!({"next_energy_if_recalled_effect_repeats":predicted,"provenance":"inferred","calibrated":false}),
            )
        })?;
        if let Some(i) = &source.open {
            let choice = consume(&mut blobs, &mut pass, "action", vec![], |slots, _| {
                let proposed = slots[0]["intent"]["selected"]
                    .as_str()
                    .ok_or("missing intended candidate")?;
                let adverse = slots
                    .iter()
                    .any(|v| v["episode"]["delta"].as_i64().is_some_and(|d| d < 0));
                Ok(
                    json!({"recommendation":if adverse {"reconsider"}else{"retain"},"candidate":proposed,"world_dispatched":false}),
                )
            })?;
            recommendation = choice["recommendation"].as_str().unwrap().to_owned();
            let out = consume(
                &mut blobs,
                &mut pass,
                "self_model",
                cal_ref.iter().cloned().collect(),
                |slots, local| {
                    let i: Intent = serde_json::from_value(slots[1]["intent"].clone())?;
                    if serde_json::to_value(&i.observation)? != slots[0]["body"] {
                        return Err("body does not match planned action".into());
                    }
                    let c = local
                        .first()
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?;
                    Ok(serde_json::to_value(predictions(&i, c.as_ref())?)?)
                },
            )?;
            issued_forecasts = Some(Issued {
                body_ref: body_ref.clone(),
                embodiment_epoch: 0,
                intent: i.clone(),
                source_frame: source.frame_sha256.clone(),
                forecasts: serde_json::from_value(out)?,
            });
        }
        if source.receipt.is_some() {
            let issued = &pending
                .as_ref()
                .ok_or("receipt missing pending prediction")?
                .issued;
            let issued_ref = blob(&mut blobs, serde_json::to_value(issued)?)?;
            consume(
                &mut blobs,
                &mut pass,
                "self_model",
                vec![issued_ref],
                |slots, local| {
                    let receipt: Receipt = serde_json::from_value(slots[1]["receipt"].clone())?;
                    let prediction: Issued = serde_json::from_value(local[0].clone())?;
                    if prediction.intent != receipt.intent
                        || slots[0]["body"] != serde_json::to_value(&receipt.after)?
                    {
                        return Err("receipt and pre-action self model disagree".into());
                    }
                    Ok(
                        json!({"accepted_action":receipt.intent.message_id,"observed_sequence":receipt.after.sequence,
                    "observed_energy_change":receipt.after.energy-prediction.intent.observation.energy,
                    "selection_frame":prediction.source_frame,"receipt_frame":slots[1]["source"],
                    "extra_evidence_credit":false}),
                    )
                },
            )?;
        }
        passes.push(pass);
    }
    if let Some(issued) = issued_forecasts {
        pending = Some(Pending {
            issued,
            receipt: None,
            receipt_frame: None,
        });
    }
    let count = source.inputs.len() as u64;
    Ok(Frame {
        body_ref,
        embodiment_epoch: 0,
        format: FORMAT.into(),
        profile,
        source,
        parent: prev.map(hash).transpose()?,
        calibration: cal,
        dt_ms: dt,
        source_input_count: count,
        new_source_credits: credits,
        episodes,
        pending,
        passes,
        blobs,
        feedback,
        recommendation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacity_preserves_original_contents_and_uses_stable_ties() {
        let offers = (0..20)
            .map(|n| Content {
                kind: "fixture",
                origin: "observed",
                rev: 3,
                sim_ms: 100,
                priority: if n == 16 { 99 } else { 10 },
                consumers: &["memory"],
                value: json!(n),
            })
            .collect::<Vec<_>>();
        let mut blobs = BTreeMap::new();
        let slots = select(&mut blobs, offers.clone()).unwrap();
        assert_eq!(slots.len(), 16);
        assert_eq!(blobs.len(), 20);
        assert_eq!(blobs[&slots[0].content_ref], 16);
        let reversed = select(&mut blobs, offers.into_iter().rev().collect()).unwrap();
        assert_eq!(hash(&slots).unwrap(), hash(&reversed).unwrap());
        assert_eq!(slots.last().unwrap().id, 15);
    }
}
