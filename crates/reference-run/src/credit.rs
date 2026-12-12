//! C18 synthetic REFERENCE_ONLY resident. Only the scoped PostgreSQL adapter
//! can install a sample in the transition. A candidate never replaces the
//! active model. Provider frames and ordinary reference snapshots are foreign.
mod plan;
mod store;
pub use crate::model::{Intent, Observation, Receipt};
use crate::{Result, projection::Encoding};
use emo_online_head::{self as head, Event, Role};
pub use plan::{Profile, Reading, Step};
use plan::{method, target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub use store::{Claim, Prepared, Resident};
use value_formation::{choice::ContextSignals, ledger::*, meaning::*};

const FORMAT: &str = "emo.reference-credit-head-cycle.v1";

/// Check the wire identity of a physical receipt against a previously issued
/// action. This check grants no learning credit. The coordinator additionally
/// requires independent immutable world, claim and dispatch records.
pub fn check_receipt(issued: &Intent, bytes: &[u8]) -> Result<Receipt> {
    crate::id(&issued.agent)?;
    crate::id(&issued.branch)?;
    crate::id(&issued.request)?;
    ensure(
        issued.message_id == format!("action.{}", issued.request)
            && issued.revision >= 2
            && issued.observation.sequence >= 0
            && (0..=1000).contains(&issued.observation.energy)
            && bytes == serde_json::to_vec(&Receipt::expected(issued)?)?,
        "receipt differs from the issued action",
    )?;
    Ok(serde_json::from_slice(bytes)?)
}
fn ensure(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}
fn action(s: &str) -> Result<head::Action> {
    match s {
        "avoid-loss" => Ok(head::Action::AvoidLoss),
        "recover" => Ok(head::Action::Recover),
        _ => Err("unsupported reference action".into()),
    }
}
fn selection(i: &Intent, revision: u64, frame: String) -> Result<head::Selection> {
    Ok(head::Selection {
        scope: head::Scope {
            agent: i.agent.clone(),
            branch: i.branch.clone(),
        },
        revision,
        sim_ms: i.sim_ms,
        frame,
        message: i.message_id.clone(),
        request: i.request.clone(),
        action: action(&i.selected)?,
        before: i.observation.energy,
        sequence: i.observation.sequence.try_into()?,
    })
}
fn observed(s: &head::Selection, r: &Receipt, frame: String) -> Result<head::Observed> {
    Ok(head::Observed {
        scope: s.scope.clone(),
        revision: s.revision + 1,
        sim_ms: s.sim_ms,
        frame,
        parent: s.frame.clone(),
        message: s.message.clone(),
        request: s.request.clone(),
        input_id: format!("result.{}", s.request),
        input_sha256: head::hash(r)?,
        sequence: r.after.sequence.try_into()?,
        after: r.after.energy,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Evidence {
    Scene(Observation),
    World(Receipt),
    Unlinked {
        before: Observation,
        after: Observation,
    },
    Gap(head::Mask),
    Statement {
        provenance: Provenance,
        text: String,
    },
    Clock,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sample {
    pub id: String,
    pub time: u64,
    pub step: Step,
    pub evidence: Evidence,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issue {
    pub intent: Intent,
    pub policy_parent: String,
    pub contract: String,
    pub scene_id: String,
    pub selected_id: String,
    pub candidates: Value,
    pub targets: [TargetContext; 2],
    pub read_head: String,
    pub read_revision: u64,
    pub features: [f64; 2],
    pub forecast: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format: String,
    pub mode: String,
    pub revision: i64,
    pub origin: String,
    pub parent: Option<String>,
    pub input_id: String,
    pub input_sha256: String,
    pub latest: Option<Issue>,
    pub open: bool,
    pub core_postcard_hex: String,
    pub trace: Value,
    pub head: head::State,
    pub events: Vec<Event>,
    pub reason: Option<String>,
}
impl Snapshot {
    pub fn core(&self) -> Result<ReferenceCore> {
        let bytes = hex::decode(&self.core_postcard_hex)?;
        let core: ReferenceCore = postcard::from_bytes(&bytes)?;
        let scope = core.ledger().scope();
        ensure(
            self.format == FORMAT
                && self.mode == "REFERENCE_ONLY"
                && self.revision >= 1
                && core.revision() == (self.revision - 1) as u64
                && self.head.setup.fresh.agent == scope.instance
                && self.head.setup.fresh.branch == scope.branch
                && self.head.now_ms == core.ledger().state().last_commit_sim_ms
                && bytes == postcard::to_allocvec(&core)?,
            "foreign or invalid credit snapshot",
        )?;
        Ok(core)
    }
    fn init(profile: &Profile, archive: Vec<Event>) -> Result<(Self, Vec<u8>)> {
        let (methods, rules) = profile.contracts()?;
        let scope = &profile.setup.fresh;
        let ledger = CreditLedger::new(
            Scope {
                instance: scope.agent.clone(),
                branch: scope.branch.clone(),
            },
            0,
            methods.clone(),
        )?;
        let core = ReferenceCore::new(ledger, rules.clone())?;
        let mut head = head::State::new(profile.setup.clone(), 0)?;
        for event in &archive {
            head = head
                .transition(0, event)?
                .ok_or("duplicate archive evidence")?;
        }
        let mut contract = json!({"format":FORMAT,"profile":profile,"rules":rules,"methods":methods,
            "choices":profile.candidates(profile.initial_energy),"exposed_risk":[0.0,0.16],
            "body":"paired nutrition / 1000, fatigue missing", "agency":"one acceptance and completed effect",
            "head":"verified physical delta only", "confidence":{"Low":0.25,"Regular":1.0,"NoConfidence":0.0},
            "reconsiderations_per_redelivery":2,
            "archive":archive,"prior":head.active,"features":head.features});
        contract.sort_all_objects();
        let bytes = serde_json::to_vec(&contract)?;
        let origin = crate::model::hash(&bytes);
        Ok((
            Self {
                format: FORMAT.into(),
                mode: "REFERENCE_ONLY".into(),
                revision: 1,
                origin: origin.clone(),
                parent: None,
                input_id: "credit.enrollment".into(),
                input_sha256: origin,
                latest: None,
                open: false,
                core_postcard_hex: hex::encode(postcard::to_allocvec(&core)?),
                trace: Value::Null,
                head,
                events: archive,
                reason: None,
            },
            bytes,
        ))
    }
    fn apply(&mut self, time: u64, event: Event) -> Result<()> {
        self.head = self
            .head
            .transition(time, &event)?
            .ok_or("unexpected head retry")?;
        self.events.push(event);
        Ok(())
    }
    fn cycle(&self, profile: &Profile, parent: String, input: &Sample) -> Result<Self> {
        let mut next = self.clone();
        next.events.clear();
        next.reason = None;
        next.revision += 1;
        next.parent = Some(parent.clone());
        next.input_sha256 = head::hash(input)?;
        next.input_id = input.id.clone();
        let mut core = self.core()?;
        let time = input.time;
        let (mut outcomes, bindings) = next.interpret(input, &core)?;
        if input.step == Step::Reconsider {
            // Re-read the same immutable delivery in a second evidence pass.
            // Publish only one cycle, never two physical observations.
            let (again, references) = next.interpret(input, &core)?;
            ensure(
                again == outcomes && references.is_empty() && next.events.is_empty(),
                "reconsideration changed the observation",
            )?;
            outcomes.extend(again);
        }
        let mut signals = ContextSignals::default();
        let mut choices = Vec::new();
        let exposed = if let (Step::Select { exposed }, Evidence::Scene(scene)) =
            (input.step, &input.evidence)
        {
            ensure(!self.open, "unresolved intent")?;
            signals.nutrition_fraction = Some(f64::from(scene.energy) / 1000.);
            signals.predicted_health_loss = Some(if exposed { 0.16 } else { 0.0 });
            choices.extend(profile.candidates(scene.energy));
            exposed
        } else {
            false
        };
        let targets = profile.destinations(exposed);
        let trace = core.commit(
            time,
            &outcomes,
            &bindings,
            Scene {
                context: &targets[0].context,
                relevant_targets: &profile.places,
                signals: &signals,
                candidates: &choices,
                incumbent: None,
            },
        )?;
        next.trace = Encoding::Stable.trace(&trace)?;
        next.core_postcard_hex = hex::encode(postcard::to_allocvec(&core)?);
        if let Evidence::Scene(scene) = &input.evidence {
            let selected_id = trace.choice.selected.ok_or("no feasible choice")?;
            let selected = if selected_id == profile.names[0] {
                "recover"
            } else {
                "avoid-loss"
            };
            let request = format!("{}.{}", profile.prefix, next.revision);
            let intent = Intent {
                agent: profile.setup.fresh.agent.clone(),
                branch: profile.setup.fresh.branch.clone(),
                message_id: format!("action.{request}"),
                request,
                revision: next.revision,
                sim_ms: time,
                observation: scene.clone(),
                selected: selected.into(),
            };
            let (features, forecast) = self
                .head
                .predict_action(&self.head.active, action(selected)?)?;
            let mut candidates = serde_json::to_value(choices)?;
            candidates.sort_all_objects();
            let issue = Issue {
                intent,
                policy_parent: parent,
                contract: self.origin.clone(),
                scene_id: input.id.clone(),
                selected_id,
                candidates,
                targets,
                read_head: self.head.active.clone(),
                read_revision: self.head.revision,
                features,
                forecast,
            };
            // Paired document numbers, independent of PG and head revisions.
            let selected = selection(&issue.intent, 2 * next.revision as u64, head::hash(&issue)?)?;
            next.apply(
                time,
                Event::Issue {
                    role: Role::Fresh,
                    selected,
                },
            )?;
            next.latest = Some(issue);
            next.open = true;
        }
        if next.events.is_empty() {
            next.apply(time, Event::Tick)?;
        }
        if let Some(candidate) = &self.head.candidate {
            next.apply(
                time,
                Event::Decide {
                    candidate: candidate.clone(),
                    base: self.head.active.clone(),
                    allow_research: false,
                },
            )?;
        } else if next.head.ready() {
            next.apply(time, Event::Train)?;
        }
        Ok(next)
    }
    fn interpret(
        &mut self,
        input: &Sample,
        core: &ReferenceCore,
    ) -> Result<(Vec<Outcome>, Vec<Binding>)> {
        let mut bindings = vec![];
        let step = input.step;
        if matches!(step, Step::Select { .. } | Step::Advance) {
            return Ok((vec![], bindings));
        }
        let issue = self.latest.clone().ok_or("no preceding issued activity")?;
        let i = &issue.intent;
        let frame = head::hash(&issue)?;
        let selected = self
            .head
            .forecasts
            .get(&frame)
            .ok_or("missing issued prediction")?
            .selection
            .clone();
        let id = format!("result.{}", i.request);
        let mut outcome = Outcome {
            scope: Scope {
                instance: i.agent.clone(),
                branch: i.branch.clone(),
            },
            record_id: input.id.clone(),
            outcome_id: format!("outcome.{}", i.request),
            milestone_id: Some(i.message_id.clone()),
            measured_at_sim_ms: i.sim_ms,
            status: Status::Unknown,
            provenance: Provenance::Observed,
            evidence_provenance: None,
            event_ids: BTreeSet::new(),
            attribution: Attribution::Excluded {
                reason: String::new(),
            },
            new_evidence_credit: false,
            measurements: Default::default(),
            eligible: [false; 8],
            revision: Revision::Original,
        };
        let mut exclusion = None;
        match &input.evidence {
            Evidence::Gap(mask) => {
                ensure(self.open, "gap for a completed operation")?;
                if *mask == head::Mask::Censored {
                    self.open = false;
                    outcome.status = Status::Censored;
                    exclusion = Some("measurement absent");
                } else {
                    exclusion = Some("awaiting world receipt");
                }
                self.apply(
                    input.time,
                    Event::Gap {
                        selection: frame,
                        mask: *mask,
                    },
                )?;
            }
            Evidence::Unlinked { .. } => {
                ensure(self.open, "change without an open window")?;
                exclusion = Some("observed change without a causal event");
                self.open = false;
                // A delayed change can close the observation window while the
                // forecast stays unknown. Leave the clock to cycle's Tick in
                // that case: an identical Gap would be an idempotent retry.
                let forecast = &self.head.forecasts[&frame];
                if forecast.mask != Some(head::Mask::Unknown) || forecast.result.is_some() {
                    self.apply(
                        input.time,
                        Event::Gap {
                            selection: frame,
                            mask: head::Mask::Unknown,
                        },
                    )?;
                }
            }
            Evidence::Statement { provenance, .. } => {
                outcome.provenance = *provenance;
                outcome.measured_at_sim_ms = input.time;
                outcome.outcome_id = format!("claim.{}", input.id);
                outcome.milestone_id = None;
                outcome.event_ids.insert(input.id.clone());
                exclusion = Some(if *provenance == Provenance::Observed {
                    "utterance heard, achievement unverified"
                } else {
                    "no personal observation of achievement"
                });
            }
            Evidence::World(r) => {
                let agency = step == Step::Activity;
                let axis = if agency { 6 } else { 0 };
                let repeat = matches!(step, Step::Reconsider | Step::Alias);
                let confidence = match step {
                    Step::Receive(Reading::NoConfidence) => 0.,
                    Step::Receive(Reading::Low) => 0.25,
                    Step::Receive(Reading::Regular) | Step::Activity => 1.,
                    Step::Reconsider | Step::Alias => {
                        let prior = core
                            .ledger()
                            .record_journal()
                            .iter()
                            .find(|x| x.record.record_id == id)
                            .ok_or("missing prior measurement")?;
                        prior.record.measurements[0]
                            .as_ref()
                            .ok_or("no body measurement")?
                            .confidence
                    }
                    _ => return Err("unexpected physical reading".into()),
                };
                ensure(
                    self.open == matches!(step, Step::Receive(_)),
                    "result in wrong phase",
                )?;
                let mut events = BTreeSet::from([id.clone()]);
                if agency {
                    ensure(
                        self.head.forecasts[&frame].result.is_some(),
                        "activity lacks physical evidence",
                    )?;
                    let alias = format!("alias.{}", i.request);
                    ensure(
                        core.ledger().record_journal().iter().any(|e| {
                            e.record.outcome_id == alias
                                && e.canonical == Some(outcome.outcome_id.clone())
                                && e.decisions[0] == AxisDecision::AlreadyCredited
                        }),
                        "unverified alias",
                    )?;
                    // Both checks come from the storage adapter. An intent or a
                    // dispatch claim alone cannot attest the activity.
                    ensure(
                        input.id == format!("accept.{}", i.request),
                        "acceptance event mismatch",
                    )?;
                    events.insert(input.id.clone());
                }
                if matches!(step, Step::Alias | Step::Activity) {
                    outcome.outcome_id = format!("alias.{}", i.request);
                } else {
                    outcome.record_id = id.clone();
                }
                outcome.event_ids = events.clone();
                outcome.status = Status::Confirmed;
                outcome.evidence_provenance = Some(Provenance::Observed);
                outcome.attribution = Attribution::Grounded {
                    basis: if agency {
                        AttributionBasis::ActionConsequence
                    } else {
                        AttributionBasis::BodyChange
                    },
                    target_ref: target(axis).into(),
                    contract_ref: method(axis).id,
                    causal_events: events.clone(),
                };
                outcome.eligible[axis] = true;
                outcome.new_evidence_credit = true;
                outcome.measurements[axis] = Some(AxisMeasurement {
                    method: method(axis),
                    source_events: events.clone(),
                    confidence,
                    evidence_ref: if agency { input.id.clone() } else { id.clone() },
                    value: if agency {
                        1.
                    } else {
                        crate::research::measure(
                            f64::from(i.observation.energy),
                            f64::from(r.after.energy),
                        )?
                    },
                });
                if !repeat && confidence > 0. {
                    for destination in &issue.targets {
                        bindings.push(Binding {
                            record_id: outcome.record_id.clone(),
                            axis,
                            destination: destination.clone(),
                            episode_ref: format!("episode.{}", i.request),
                            episode_events: events.clone(),
                        });
                    }
                }
                if matches!(step, Step::Receive(_)) {
                    self.open = false;
                    if confidence > 0. {
                        let mut result = observed(&selected, r, head::hash(&(input, &frame))?)?;
                        result.input_sha256 = self.input_sha256.clone();
                        self.apply(
                            input.time,
                            Event::Observe {
                                role: Role::Fresh,
                                result,
                            },
                        )?;
                    } else {
                        self.reason = Some("zero confidence, no reliable physical label".into());
                        self.apply(
                            input.time,
                            Event::Gap {
                                selection: frame,
                                mask: head::Mask::Censored,
                            },
                        )?;
                    }
                } else if repeat {
                    self.reason = Some("already considered physical evidence".into());
                }
            }
            _ => return Err("unsupported outcome input".into()),
        }
        if let Some(reason) = exclusion {
            self.reason = Some(reason.into());
            outcome.attribution = Attribution::Excluded {
                reason: reason.into(),
            };
        }
        Ok((vec![outcome], bindings))
    }
}

#[test]
fn unknown_then_unlinked_closes_without_a_second_gap_and_allows_the_next_selection() -> Result<()> {
    let mut profile = Profile::experiment(false, false);
    profile.schedule.truncate(2);
    profile.schedule.extend([
        (300, Step::Receive(Reading::NoCause)),
        (400, Step::Select { exposed: false }),
    ]);
    profile.validate()?;
    let (mut state, _) = Snapshot::init(&profile, vec![])?;
    let mut scene = Observation {
        sequence: 0,
        energy: profile.initial_energy,
    };
    let mut first = String::new();
    for &(time, step) in &profile.schedule {
        let (id, evidence) = match step {
            Step::Select { .. } => (
                format!("sample.x.{}", state.revision + 1),
                Evidence::Scene(scene.clone()),
            ),
            Step::Unknown => ("sample.x.3".into(), Evidence::Gap(head::Mask::Unknown)),
            Step::Receive(Reading::NoCause) => {
                let intent = &state.latest.as_ref().unwrap().intent;
                let before = scene;
                scene = before.after_action(&intent.selected)?;
                (
                    format!("result.{}", intent.request),
                    Evidence::Unlinked {
                        before,
                        after: scene.clone(),
                    },
                )
            }
            _ => unreachable!(),
        };
        let input = Sample {
            id,
            time,
            step,
            evidence,
        };
        let next = state.cycle(&profile, head::hash(&state)?, &input)?;
        // Exercise the saved JSON and postcard boundary before each new input.
        state = serde_json::from_slice(&serde_json::to_vec(&next)?)?;
        let core = state.core()?;
        assert_eq!(state.head.now_ms, time);
        assert_eq!(state.head.revision, core.revision());
        assert_eq!(core.ledger().state().total_unique_credited_outcomes, 0);
        assert!(state.head.fresh.is_empty());
        match time {
            100 => first = head::hash(state.latest.as_ref().unwrap())?,
            200 => {
                assert!(state.open);
                assert_eq!(
                    state.events,
                    [Event::Gap {
                        selection: first.clone(),
                        mask: head::Mask::Unknown
                    }]
                );
            }
            300 => {
                assert!(!state.open);
                assert_eq!(state.events, [Event::Tick]);
                assert_eq!(state.input_sha256, head::hash(&input)?);
                let journal = core.ledger().record_journal();
                assert_eq!(journal.len(), 2);
                assert_eq!(journal[1].record.record_id, input.id);
                assert_eq!(journal[1].received_sim_ms, time);
                assert_eq!(
                    journal[1].record.attribution,
                    Attribution::Excluded {
                        reason: state.reason.clone().unwrap()
                    }
                );
                assert_eq!(journal[1].record.status, Status::Unknown);
                assert!(!journal[1].record.new_evidence_credit);
                assert!(journal[1].record.measurements.iter().all(Option::is_none));
            }
            400 => {
                assert!(state.open);
                assert_eq!(state.head.forecasts.len(), 2);
                assert_eq!(state.latest.as_ref().unwrap().intent.observation, scene);
            }
            _ => unreachable!(),
        }
        if time >= 200 {
            let pending = &state.head.forecasts[&first];
            assert_eq!(pending.mask, Some(head::Mask::Unknown));
            assert!(pending.result.is_none());
        }
    }
    Ok(())
}
