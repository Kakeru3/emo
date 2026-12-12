use super::*;
use emo_online_head::{self as head, Mask};
use learning::{close, deficit};
use resolve::{Episode, Link, resolved, source_matches};
use std::collections::BTreeSet;
use value_formation::{
    ledger::*,
    meaning::{Context, Grounding, ReferenceCore, TargetContext},
};

pub fn targets(p: &Profile, exposed: bool) -> [TargetContext; 2] {
    p.places.clone().map(|target| TargetContext {
        target,
        context: Context {
            id: p.contexts[usize::from(exposed)].clone(),
            version: "1".into(),
        },
    })
}

pub fn choice(p: &Profile, issue: &Issue, trace: &Value, before: [f32; 8], exposed: bool) -> Value {
    let e = issue.intent.observation.energy;
    let pressure = [
        2. * deficit(e) - 0.2,
        if exposed { 0.12 } else { -0.2 },
        -0.25,
        0.,
        -0.25,
        -0.25,
        -0.25,
        -0.25,
    ];
    let raw: [f64; 8] = std::array::from_fn(|i| f64::from(before[i]) * pressure[i].exp());
    let current = raw.map(|x| x / raw.iter().sum::<f64>());
    for (i, x) in current.into_iter().enumerate() {
        close(
            trace["pressure"]["values"][i].as_f64().unwrap(),
            pressure[i],
        );
        close(trace["current_weights"][i].as_f64().unwrap(), x);
    }
    let scores = [0.98 * current[0], 0.97 * current[1]];
    let slot = usize::from(scores[1] > scores[0]);
    assert_eq!(issue.intent.selected, ["recover", "avoid-loss"][slot]);
    assert_eq!(issue.selected_id, p.names[slot]);
    assert_eq!(issue.targets, targets(p, exposed));
    assert_eq!(issue.candidates.as_array().unwrap().len(), 2);
    assert_eq!(trace["selected"], issue.selected_id);
    assert_eq!(trace["ranking"].as_array().unwrap().len(), 2);
    let mut mapped = trace.clone();
    mapped["selected"] = json!(slot);
    for (rank, i) in [slot, 1 - slot].into_iter().enumerate() {
        let mut q = [0.; 8];
        q[i] = [0.98, 0.97][i];
        let c = &issue.candidates[i];
        assert_eq!(c["id"], p.names[i]);
        assert_eq!(c["q"], json!(q));
        let row = &mut mapped["ranking"][rank];
        assert_eq!(row["id"], p.names[i]);
        assert_eq!(row["q"], c["q"]);
        assert_eq!(row["admissible"], true);
        close(row["score"].as_f64().unwrap(), scores[i]);
        row["id"] = json!(i);
    }
    mapped
}

pub struct Action {
    pub receipt: Receipt,
    pub exposed: bool,
    pub frame: String,
    pub id: String,
    pub result: Option<(Link, f64)>,
}
impl Action {
    pub fn evidence(&self, input: &Sample, state: &Snapshot, entry: Option<&RecordEntry>) {
        use Step::*;
        let i = &self.receipt.intent;
        let f = &state.head.forecasts[&self.id];
        let reason = match (input.step, &input.evidence) {
            (Select { .. }, Evidence::Scene(scene)) => {
                assert_eq!(scene, &i.observation);
                assert!(state.open && f.mask.is_none() && f.result.is_none());
                None
            }
            (Unknown, Evidence::Gap(Mask::Unknown)) => {
                assert!(state.open && f.result.is_none());
                assert_eq!(f.mask, Some(Mask::Unknown));
                Some("awaiting world receipt")
            }
            (Receive(Reading::NoCause), Evidence::Unlinked { before, after }) => {
                assert_eq!((before, after), (&i.observation, &self.receipt.after));
                assert!(f.result.is_none() && !state.open);
                assert_eq!(f.mask, Some(Mask::Unknown));
                Some("observed change without a causal event")
            }
            (Receive(Reading::Missing), Evidence::Gap(Mask::Censored)) => {
                assert!(f.result.is_none() && !state.open);
                assert_eq!(f.mask, Some(Mask::Censored));
                Some("measurement absent")
            }
            (Receive(_) | Reconsider | Alias | Activity, Evidence::World(receipt)) => {
                assert_eq!(receipt, &self.receipt);
                assert!(!state.open);
                match input.step {
                    Receive(Reading::NoConfidence) => {
                        assert!(f.result.is_none());
                        assert_eq!(f.mask, Some(Mask::Censored));
                        Some("zero confidence, no reliable physical label")
                    }
                    Reconsider | Alias => Some("already considered physical evidence"),
                    Receive(Reading::Regular | Reading::Low) | Activity => None,
                    _ => panic!("unexpected world reading"),
                }
            }
            (Advance, Evidence::Clock) => None,
            (step, Evidence::Statement { provenance, text }) => {
                assert!(!text.is_empty());
                assert_eq!(
                    *provenance,
                    match step {
                        Hear => Provenance::Observed,
                        SelfReport => Provenance::SelfReport,
                        Infer => Provenance::Inferred,
                        Recall => Provenance::Recalled,
                        Imagine => Provenance::Simulated,
                        _ => panic!("statement step"),
                    }
                );
                assert_eq!(entry.unwrap().record.provenance, *provenance);
                Some(if step == Hear {
                    "utterance heard, achievement unverified"
                } else {
                    "no personal observation of achievement"
                })
            }
            _ => panic!("wrong scheduled evidence"),
        };
        assert_eq!(state.reason.as_deref(), reason);
        let Some(e) = entry else { return };
        let r = &e.record;
        assert_eq!(e.received_sim_ms, input.time);
        assert_eq!((&r.scope.instance, &r.scope.branch), (&i.agent, &i.branch));
        assert_eq!(r.record_id, input.id);
        assert_eq!(r.revision, Revision::Original);
        if matches!(input.evidence, Evidence::World(_)) {
            return;
        }
        assert_eq!(
            r.status,
            if input.step == Receive(Reading::Missing) {
                Status::Censored
            } else {
                Status::Unknown
            }
        );
        assert_eq!(
            r.attribution,
            Attribution::Excluded {
                reason: reason.unwrap().into()
            }
        );
        assert!(r.measurements.iter().all(Option::is_none));
        assert!(!r.new_evidence_credit && !r.eligible.contains(&true) && !e.counted_outcome);
        assert!(e.canonical.is_none() && e.decisions.iter().all(|d| *d == AxisDecision::Missing));
        if !matches!(input.evidence, Evidence::Statement { .. }) {
            assert!(r.event_ids.is_empty());
            assert_eq!(r.milestone_id.as_ref(), Some(&i.message_id));
            assert_eq!(r.measured_at_sim_ms, i.sim_ms);
        }
    }

    pub fn physical(
        &mut self,
        input: &Sample,
        s: &Snapshot,
        e: &RecordEntry,
        core: &ReferenceCore,
        episodes: &mut Vec<Episode>,
        values: &mut learning::ValueCheck,
    ) -> Result<()> {
        let i = &self.receipt.intent;
        let a = usize::from(input.step == Step::Activity) * 6;
        let original = format!("result.{}", i.request);
        let canonical = format!("outcome.{}", i.request);
        let mut events = BTreeSet::from([original.clone()]);
        let link = Link {
            id: input.id.clone(),
            revision: s.revision,
            at: input.time,
            sha256: s.input_sha256.clone(),
        };
        let (value, c, method, target, basis, decision) = if a == 6 {
            events.insert(format!("accept.{}", i.request));
            (
                1.,
                1.,
                "accepted-and-completed-activity",
                "chosen-activity",
                AttributionBasis::ActionConsequence,
                AxisDecision::Applied,
            )
        } else {
            let (c, d) = match input.step {
                Step::Receive(Reading::Low) => (0.25, AxisDecision::Applied),
                Step::Receive(Reading::Regular) => (1., AxisDecision::Applied),
                Step::Receive(Reading::NoConfidence) => (0., AxisDecision::ZeroConfidence),
                Step::Alias => (
                    self.result.as_ref().unwrap().1,
                    AxisDecision::AlreadyCredited,
                ),
                _ => return Err("unexpected physical record".into()),
            };
            (
                deficit(i.observation.energy) - deficit(self.receipt.after.energy),
                c,
                "nutrition-deficit-energy-per-thousand",
                "energy",
                AttributionBasis::BodyChange,
                d,
            )
        };
        let r = &e.record;
        let measured = r.measurements[a].as_ref().unwrap();
        let method = Method {
            id: method.into(),
            version: "1".into(),
            normalization_version: "1".into(),
        };
        assert_eq!(r.status, Status::Confirmed);
        assert_eq!(r.measured_at_sim_ms, i.sim_ms);
        assert_eq!(r.provenance, Provenance::Observed);
        assert_eq!(r.evidence_provenance, Some(Provenance::Observed));
        assert_eq!(r.milestone_id.as_ref(), Some(&i.message_id));
        assert_eq!(r.event_ids, events);
        assert_eq!(
            r.attribution,
            Attribution::Grounded {
                basis,
                target_ref: target.into(),
                contract_ref: method.id.clone(),
                causal_events: events.clone()
            }
        );
        assert_eq!(
            r.outcome_id,
            if matches!(input.step, Step::Alias | Step::Activity) {
                format!("alias.{}", i.request)
            } else {
                canonical.clone()
            }
        );
        assert_eq!(e.canonical, (c > 0.).then_some(canonical.clone()));
        assert!(r.new_evidence_credit);
        assert_eq!(r.eligible, std::array::from_fn(|j| a == j));
        assert_eq!(r.measurements.each_ref().map(Option::is_some), r.eligible);
        assert_eq!(measured.method, method);
        assert_eq!(measured.source_events, events);
        assert_eq!(
            measured.evidence_ref,
            if a == 6 {
                format!("accept.{}", i.request)
            } else {
                original
            }
        );
        close(measured.value, value);
        assert_eq!(measured.confidence, c);
        assert_eq!(
            e.decisions,
            std::array::from_fn(|j| if a == j {
                decision.clone()
            } else {
                AxisDecision::Missing
            })
        );
        assert_eq!(
            e.counted_outcome,
            a == 0 && decision == AxisDecision::Applied
        );
        if decision != AxisDecision::Applied {
            return Ok(());
        }
        assert!(source_matches(
            &self.receipt,
            &link,
            &serde_json::to_vec(input)?,
            input.step
        ));
        let links = if a == 0 {
            assert!(self.result.replace((link.clone(), c)).is_none());
            vec![link]
        } else {
            let prior = &self.result.as_ref().unwrap().0;
            assert!(prior.revision < link.revision && prior.at < link.at);
            vec![prior.clone(), link]
        };
        values.credit(
            s.latest.as_ref().unwrap(),
            input.time,
            a,
            value,
            c,
            self.exposed,
        );
        for key in &s.latest.as_ref().unwrap().targets {
            let expected = Episode {
                intent: i.clone(),
                choice_frame: self.frame.clone(),
                issue_sha256: self.id.clone(),
                destination: key.clone(),
                method: method.clone(),
                receipt_sha256: head::hash(&self.receipt)?,
                events: links.clone(),
                grounding: Grounding {
                    canonical: canonical.clone(),
                    record_id: input.id.clone(),
                    axis: a,
                    source_events: events.clone(),
                    measurement_ref: input.id.clone(),
                    contract_ref: method.id.clone(),
                    episode_refs: BTreeSet::from([format!("episode.{}", i.request)]),
                    received_sim_ms: input.time,
                    value: measured.value,
                    confidence: c,
                },
            };
            let actual = Episode {
                grounding: core
                    .significance(key)
                    .unwrap()
                    .grounding
                    .last()
                    .unwrap()
                    .clone(),
                ..expected.clone()
            };
            assert!(resolved(&expected, Some(&actual)));
            episodes.push(actual);
        }
        Ok(())
    }
}

pub fn histories(p: &Profile, core: &ReferenceCore, index: &[Episode]) -> Value {
    json!([false, true].map(|x| targets(p, x).map(|key| {
        let m = core.significance(&key);
        let expected: Vec<_> = index
            .iter()
            .filter(|row| row.destination == key)
            .map(|r| &r.grounding)
            .collect();
        assert_eq!(m.is_none(), expected.is_empty());
        if let Some(m) = m {
            assert!(m.grounding.iter().eq(expected));
            assert!(m.future_predictions.is_empty());
        }
        m
    })))
}

// Reopen the exported index without a resident or writer. Walk each scoped
// reference back to the original issuance, receipt and exact consumed inputs.
pub fn read_index(dir: &Path, p: &Profile, expected: &[Episode]) -> Result<()> {
    let index: Vec<Episode> = serde_json::from_slice(&fs::read(dir.join("episodes.json"))?)?;
    let frames = fs::read_to_string(dir.join("frames.jsonl"))?;
    let inputs = fs::read_to_string(dir.join("inputs.jsonl"))?;
    let frames: Vec<_> = frames.lines().collect();
    let inputs: Vec<_> = inputs.lines().collect();
    let effects = fs::read_to_string(dir.join("world.jsonl"))?;
    let effects: Vec<_> = effects
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(index.len(), expected.len());
    for (row, source) in index.iter().zip(expected) {
        assert!(resolved(source, Some(row)));
        let i = &row.intent;
        let bytes = frames[i.revision as usize - 1].as_bytes();
        assert_eq!(sha(bytes), row.choice_frame);
        let snapshot: Snapshot = serde_json::from_slice(bytes)?;
        let issue = snapshot.latest.unwrap();
        assert_eq!(snapshot.head.setup, p.setup);
        assert_eq!(&issue.intent, i);
        assert_eq!(head::hash(&issue)?, row.issue_sha256);
        assert!(issue.targets.contains(&row.destination));
        let physical = &effects[i.observation.sequence as usize];
        let bytes = hex::decode(physical["world_and_confirmation_hex"].as_str().unwrap())?;
        let receipt: Receipt = serde_json::from_slice(&bytes)?;
        assert_eq!(&receipt.intent, i);
        assert_eq!(sha(&bytes), row.receipt_sha256);
        for link in &row.events {
            let rev = link.revision as usize;
            let (time, step) = p.schedule[rev - 2];
            assert_eq!(time, link.at);
            assert!(source_matches(
                &receipt,
                link,
                inputs[rev - 1].as_bytes(),
                step
            ));
        }
        let frame: Snapshot =
            serde_json::from_str(frames[row.events.last().unwrap().revision as usize - 1])?;
        let core = frame.core()?;
        let entry = core.ledger().record_journal().last().unwrap();
        let axis = row.grounding.axis;
        assert_eq!(entry.record.record_id, row.grounding.record_id);
        assert_eq!(entry.decisions[axis], AxisDecision::Applied);
        assert_eq!(
            entry.record.measurements[axis].as_ref().unwrap().method,
            row.method
        );
        assert_eq!(
            core.significance(&row.destination)
                .unwrap()
                .grounding
                .last(),
            Some(&row.grounding)
        );
    }
    Ok(())
}
