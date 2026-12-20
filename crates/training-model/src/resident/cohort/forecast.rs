//! Both request-conditioned forecasts are sealed against the same origin
//! before a branch is even created. Reverse-order evaluation has no grant.
pub mod action;

use super::{
    Entry, Registry, Result, Sample,
    audit::{Input, Outcome, Pair, Prediction},
    contract::{Purpose, Ticket},
    encode,
    evidence::{self, Archive, Reference},
    independent,
    input::bits,
    learn::{Frozen, forward},
    sha,
    stream::{Cursor, count, usage},
};
use crate::{Forward, Model, Profile, RecurrentPass, bounded};
use burn::tensor::Device;
use emo_training_data::{Action, Kind};
use serde_json::{Value, json};

const ORDER: [Action; 2] = [Action::Eat, Action::Rest];
const REVERSED: [Action; 2] = [Action::Rest, Action::Eat];

fn predict(
    m: &Model,
    f: &Forward,
    current: &Sample,
    request: Action,
    d: &Device,
) -> Result<Prediction> {
    let h = f.joint();
    let transition = m.transition(h.clone(), request, d);
    let raw = m.predictions(h, transition.clone());
    let values = bounded::readout(raw.clone(), &current.obs, d);
    Ok(Prediction {
        request,
        transition: bits(transition, 2048)?,
        raw: bits(raw, 30)?,
        values: bits(values, 30)?,
    })
}
fn predict_both(
    frozen: &Frozen,
    f: &Forward,
    current: &Sample,
    order: [Action; 2],
    d: &Device,
) -> Result<Pair> {
    let pair = Pair {
        tick: current.tick,
        predictions: [
            predict(frozen.model(), f, current, order[0], d)?,
            predict(frozen.model(), f, current, order[1], d)?,
        ],
    };
    validate(&pair, order)?;
    Ok(pair)
}
fn validate(pair: &Pair, order: [Action; 2]) -> Result<()> {
    for (p, request) in pair.predictions.iter().zip(order) {
        if p.request != request
            || p.transition.len() != 2048
            || p.raw.len() != 30
            || p.values.len() != 30
            || p.raw
                .iter()
                .chain(&p.values)
                .chain(&p.transition)
                .any(|&x| !f32::from_bits(x).is_finite())
        {
            return Err("forecast shape, value or order".into());
        }
    }
    let [a, b] = &pair.predictions;
    if a.transition == b.transition
        || a.raw[18..] != b.raw[18..]
        || a.values[18..] != b.values[18..]
    {
        return Err("request transition or common long horizon".into());
    }
    Ok(())
}

pub(super) struct Issued<'a> {
    reference: &'a Reference,
    origin: Value,
    pair: Pair,
}
impl<'a> Issued<'a> {
    fn fixed(archive: &'a mut Archive, origin: Value, pair: Pair) -> Result<Self> {
        validate(&pair, ORDER)?;
        if !(1191..=1202).contains(&pair.tick) || origin["tick"] != pair.tick {
            return Err("issuance tick".into());
        }
        archive.require_latest(&origin["record"])?;
        let payload = json!({"origin":origin,"forecasts":pair});
        let reference = archive.record("issued", payload.clone())?;
        reference.verify(&payload)?;
        count(|u| u.issued += 1);
        Ok(Self {
            reference,
            origin,
            pair,
        })
    }
    pub(super) fn consume(
        self,
        ticket: &Ticket,
        tick: u64,
        state: &str,
        chain: &str,
    ) -> Result<([Action; 2], String)> {
        validate(&self.pair, ORDER)?;
        if ticket.purpose() != Purpose::Forecast
            || self.pair.tick != tick
            || self.origin["tick"] != tick
            || self.origin["registry"] != ticket.pin()
            || self.origin["entry"] != json!(ticket.id())
            || self.origin["normal"] != state
            || self.origin["role"] != json!(Purpose::Forecast)
            || self.origin["chain"] != chain
        {
            return Err("different issued origin".into());
        }
        self.reference
            .verify(&json!({"origin":self.origin,"forecasts":self.pair}))?;
        Ok((
            self.pair.predictions.map(|p| p.request),
            self.reference.digest().to_string(),
        ))
    }
}

struct Point {
    input: Input,
    normal: String,
    trace: Value,
}
fn step(cursor: &mut Cursor, f: &mut Forward, frozen: &Frozen, d: &Device) -> Result<Point> {
    let (_, future, (input, x, values)) = cursor
        .advance(|past, current| {
            let (input, x) =
                past.project(current, past.slots(current)?, &frozen.model().encoder, d)?;
            let evidence = evidence::input(&input, past)?;
            Ok((input, x, evidence))
        })?
        .ok_or("short forecast")?;
    if future.is_some() {
        return Err("teacher during inference".into());
    }
    f.step_encoded(&RecurrentPass::inference(frozen.model(), d), x);
    let normal = cursor.state()?;
    let state = forward(f, cursor.tick())?;
    let trace = json!({"normal":normal,"input":values,"forward":state});
    Ok(Point {
        input,
        normal,
        trace,
    })
}

struct Anchor {
    bytes: Vec<u8>,
    pin: String,
    issued: String,
}

fn contrast(outcome: &Outcome, current: &Sample) -> bool {
    let [a, b] = &outcome.branches;
    let end = |series: &[Sample]| {
        series
            .last()
            .and_then(|s| s.obs.nutrition.zip(s.obs.fatigue))
    };
    current.obs.nutrition.zip(current.obs.fatigue).is_some()
        && end(a).zip(end(b)).is_some_and(|(x, y)| x != y)
}

struct Walk {
    inputs: Vec<Input>,
    pairs: Vec<Pair>,
    outcomes: Vec<Outcome>,
    original: Vec<Vec<u8>>,
    anchor: Anchor,
}

fn observe(
    registry: &Registry,
    entry: &Entry,
    frozen: &Frozen,
    archive: &mut Archive,
) -> Result<Walk> {
    let d = &Device::flex();
    let ticket = registry.issue(entry, Purpose::Forecast)?;
    let mut f = Forward::new(Profile::Full, d);
    archive.record(
        "forecast-open",
        json!({"ticket":ticket,"empty":forward(&f,0)?,"weights":frozen.digest()}),
    )?;
    let mut cursor = Cursor::open(ticket)?;
    let mut pairs = Vec::new();
    let mut outcomes = Vec::new();
    let mut original = Vec::new();
    let mut inputs = Vec::new();
    let mut anchor = None;
    let mut distinct = 0;
    let mut different_outputs = 0;
    for tick in 1..=1212 {
        let p = step(&mut cursor, &mut f, frozen, d)?;
        let current = &p.input.sample;
        if current.tick != tick {
            return Err("forecast clock".into());
        }
        original.push(encode(&p.trace)?);
        let before = archive.record("normal", p.trace)?.binding();
        if (1191..=1202).contains(&tick) {
            cursor.eligible()?;
            let pair = predict_both(frozen, &f, current, ORDER, d)?;
            let [a, b] = &pair.predictions;
            different_outputs += usize::from(a.values[..18] != b.values[..18]);
            let origin = json!({
                "tick":tick,"registry":registry.digest(),"entry":entry,"role":Purpose::Forecast,
                "normal":p.normal,"weights":frozen.digest(),"chain":current.chain,"record":before,
                "training_action":"t observed, ordinary continuation","request":"t+1 only, then nine ordinary steps",
                "forecast_at":tick,"end":tick+10
            });
            let issued = Issued::fixed(archive, origin, pair)?;
            let pin = issued.reference.digest().to_string();
            let binding = issued.reference.binding();
            pairs.push(issued.pair.clone());
            let outcome = cursor.consume(issued)?;
            if cursor.eligible().is_ok() || p.normal != cursor.state()? || outcome.tick != tick {
                return Err("branch writeback".into());
            }
            let actual = contrast(&outcome, current);
            distinct += usize::from(actual);
            archive.record(
                "outcome",
                json!({"issued":binding,"normal":p.normal,"pair":outcome,
                "both_axes_and_distinct":actual,"experience_credit":0,
                "interpretation":"includes subsequent policy, unobserved factors and clamps"}),
            )?;
            outcomes.push(outcome);
            if tick == 1197 {
                let (bytes, digest) = cursor.save_forecast()?;
                let raw: Value = super::decode(&bytes)?;
                let payload =
                    json!({"issued":binding,"cursor":raw,"sha256":digest,"reissue_refused":true});
                archive
                    .record("anchor", payload.clone())?
                    .verify(&payload)?;
                anchor = Some(Anchor {
                    bytes,
                    pin: digest,
                    issued: pin,
                });
            }
        }
        inputs.push(p.input);
    }
    archive.record(
        "observed",
        json!({"pairs":pairs.len(),"observed_contrasts":distinct,
        "short_differences":different_outputs,"normal":cursor.state()?,"end":forward(&f,1212)?}),
    )?;
    if distinct == 0 || different_outputs == 0 || pairs.len() != 12 || outcomes.len() != 12 {
        return Err("insufficient contrasts or forecasts".into());
    }
    frozen.check(registry)?;
    Ok(Walk {
        inputs,
        pairs,
        outcomes,
        original,
        anchor: anchor.ok_or("forecast checkpoint")?,
    })
}

fn replay(
    registry: &Registry,
    entry: &Entry,
    frozen: &Frozen,
    walk: &Walk,
    archive: &mut Archive,
) -> Result<Vec<Pair>> {
    let d = &Device::flex();
    let mut f = Forward::new(Profile::Full, d);
    let before = usage();
    let a = &walk.anchor;
    archive.record(
        "replay-open",
        json!({"entry":entry,"role":Purpose::Replay,"empty":forward(&f,0)?,
        "from":a.pin,"consumed_issue":a.issued,"weights":frozen.digest(),"grants":0}),
    )?;
    archive.check()?;
    let (mut cursor, anchor) = Cursor::replay(registry, entry, &a.bytes, &a.pin, &a.issued)?;
    let mut reversed = Vec::new();
    let mut compared = Vec::new();
    for tick in 1..=1212 {
        let point = step(&mut cursor, &mut f, frozen, d)?;
        let raw = encode(&point.trace)?;
        if raw != walk.original[tick as usize - 1] || (tick == 1197 && point.normal != anchor) {
            return Err(format!("replay difference at {tick}"));
        }
        let digest = sha(&raw);
        compared.push((tick, raw.len(), digest.clone()));
        if cursor.eligible().is_ok() {
            return Err("replay request grant".into());
        }
        if (1198..=1202).contains(&tick) {
            let pair = predict_both(frozen, &f, &point.input.sample, REVERSED, d)?;
            let original = &walk.pairs[(tick - 1191) as usize];
            let [a, b] = &pair.predictions;
            if pair.tick != original.tick
                || *b != original.predictions[0]
                || *a != original.predictions[1]
                || cursor.state()? != point.normal
            {
                return Err("reversed forecast changed".into());
            }
            archive.record(
                "reversed",
                json!({"entry":entry.id,"tick":tick,"weights":frozen.digest(),
                "normal":point.normal,"trace":digest,"forecasts":pair,"role":Purpose::Replay}),
            )?;
            count(|u| u.reversed += 1);
            reversed.push(pair);
        }
    }
    let after = usage();
    frozen.check(registry)?;
    if after.branches != before.branches
        || after.branch_reads != before.branch_reads
        || after.issued != before.issued
        || after.lookahead != before.lookahead
        || after.gradient_steps != before.gradient_steps
        || reversed.len() != 5
    {
        return Err("replay exercised forecast authority".into());
    }
    archive.record(
        "compared",
        json!({"normal":cursor.state()?,"anchor_normal":anchor,"compared":compared,
        "before":before,"after":after,"end":forward(&f,1212)?,"weights":frozen.digest()}),
    )?;
    Ok(reversed)
}

pub(super) fn verify(registry: &Registry, frozen: Frozen, archive: &mut Archive) -> Result<()> {
    let entry = registry.entry(Kind::Long, 5)?;
    let walk = observe(registry, entry, &frozen, archive)?;
    let reversed = replay(registry, entry, &frozen, &walk, archive)?;
    let checked = independent::observed(
        &walk.inputs,
        &walk.pairs,
        &walk.outcomes,
        &reversed,
        frozen.model(),
        &walk.original,
    )?;
    archive.record("forecast-checked", checked)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{decode, tests::registry};
    use super::*;
    use std::fs;

    // Deliberately invalid archives from hand-made numbers. They never
    // create branch requests, alter training, or count as forecast evidence.
    fn fixture() -> Pair {
        Pair {
            tick: 1191,
            predictions: ORDER.map(|a| Prediction {
                request: a,
                transition: vec![f32::from(a == Action::Eat).to_bits(); 2048],
                raw: vec![0; 30],
                values: vec![0; 30],
            }),
        }
    }

    #[test]
    fn wrong_order_partial_and_transposed_issues_cannot_be_fixed() {
        let root = tempfile::tempdir().unwrap();
        let mut archive = Archive::new(root.path()).unwrap();
        let pair = fixture();
        let origin = json!({"tick":1191});
        assert!(Issued::fixed(&mut archive, origin.clone(), pair.clone()).is_err());
        let record = archive
            .record("origin", json!({"test":"control"}))
            .unwrap()
            .binding();
        let origin = json!({"tick":1191,"record":record});
        for i in 0..8 {
            let mut bad = pair.clone();
            match i {
                0 => bad.predictions.reverse(),
                1 => bad.predictions[1].request = Action::Eat,
                2 => bad.predictions[0].values.clear(),
                3 => bad.predictions[1].raw.truncate(29),
                4 => bad.predictions[1].transition.clear(),
                5 => bad.predictions[1].raw[1] = f32::NAN.to_bits(),
                6 => bad.predictions[0].values[18] = 1f32.to_bits(),
                _ => bad.tick = 1192,
            }
            assert!(Issued::fixed(&mut archive, origin.clone(), bad).is_err());
        }
    }

    #[test]
    fn rehashed_or_incomplete_files_and_foreign_grants_cannot_deliver_actions() {
        let registry = registry();
        let ticket = registry
            .issue(registry.entry(Kind::Long, 5).unwrap(), Purpose::Forecast)
            .unwrap();
        let before = usage();
        for mutation in 0..9 {
            let root = tempfile::tempdir().unwrap();
            let mut archive = Archive::new(root.path()).unwrap();
            let body = archive.root().join("records/000001-issued.json");
            let receipt = archive.root().join("receipts/000001-issued.json");
            let binding = archive
                .record("origin", json!({"test":"control"}))
                .unwrap()
                .binding();
            let mut origin = json!({"record":binding,"tick":1191,"registry":registry.digest(),
                "entry":ticket.id(),"normal":"control","role":Purpose::Forecast,"chain":"original"});
            match mutation {
                0 => origin["entry"] = json!(registry.entry(Kind::Long, 0).unwrap()),
                1 => origin["registry"] = json!("old plan"),
                2 => origin["role"] = json!(Purpose::Replay),
                3 => origin["chain"] = json!("other life"),
                _ => {}
            }
            let issued = Issued::fixed(&mut archive, origin, fixture()).unwrap();
            match mutation {
                6 => fs::remove_file(receipt).unwrap(),
                7 => fs::write(body, b"partial").unwrap(),
                8 => {
                    let mut saved: Value = decode(&fs::read(&body).unwrap()).unwrap();
                    saved["record"]["forecasts"]["predictions"]
                        .as_array_mut()
                        .unwrap()
                        .pop();
                    let replacement = encode(&saved).unwrap();
                    let mut external: Value = decode(&fs::read(&receipt).unwrap()).unwrap();
                    external["sha256"] = json!(sha(&replacement));
                    external["length"] = json!(replacement.len());
                    fs::write(body, replacement).unwrap();
                    fs::write(receipt, encode(&external).unwrap()).unwrap();
                }
                _ => {}
            }
            let t = if mutation == 4 { 1192 } else { 1191 };
            let state = if mutation == 5 {
                "other state"
            } else {
                "control"
            };
            assert!(issued.consume(&ticket, t, state, "original").is_err());
        }
        assert_eq!(usage().branch_reads, before.branch_reads);
        assert_eq!(usage().initialized, before.initialized);
    }
}
