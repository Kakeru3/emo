//! GR-D01/D03/D04 reference-only study. No world, learning-credit, or consent writer.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use value_formation::choice::{Candidate, Pressure, choose_with_loss_allowance};

pub mod goal_clock;

pub const FORMAT: &str = "urn:emotion-ai:research:interest:1";
pub const PROFILE: &str = "episode-cue-trial-v1";
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub format: String,
    pub profile: String,
    pub agent: String,
    pub branch: String,
    pub config: Config,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub lifetime_ms: u64,
    pub max_trials_per_interest: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub revision: u64,
    pub sim_ms: u64,
    pub input: Input,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Episode(Episode),
    PlanBudget {
        ongoing: Activity,
        free_ms: u64,
        max_score_loss: f64,
    },
    Withdraw {
        topic: String,
        evidence: String,
    },
    Review(Box<Review>),
    Result {
        review: String,
        candidate: Activity,
        observed_delay_ms: Option<u64>,
    },
    Tick,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Observed,
    Asserted,
    Simulated,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Episode {
    pub topic: String,
    pub cue: String,
    pub skill: String,
    pub origin: Origin,
    pub self_chosen: bool,
    pub duration_ms: u64,
}
// Candidate identity is the pair. Arbitrary topic/skill names cannot collide by concatenation.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub topic: String,
    pub skill: String,
}
impl Activity {
    fn id(&self) -> String {
        serde_json::to_string(self).expect("two strings serialize")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OptionForecast {
    pub activity: Activity,
    pub q: [f64; 8],
    pub uncertainty: f64,
    pub interruption_cost: f64,
    pub feasible: bool,
    pub permitted: bool,
    pub emergency_allowed: bool,
    pub success_predicate: String,
    pub measurement_method: String,
}
/// Read-only view of terms available when forecasting a detour. Time is world_sim here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PromiseRead {
    pub commitment_id: String,
    pub terms_revision: u64,
    pub known_at_revision: u64,
    pub terms_evidence: String,
    pub due_world_ms: u64,
    pub predicted_delivery_without_trial_world_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub cue: String,
    pub ongoing: Activity,
    pub ordinary: Vec<Activity>,
    pub fixed_candidates: Vec<Activity>,
    /// Cached predictions keyed by the action/target. Entries alone generate no candidates.
    pub forecasts: Vec<OptionForecast>,
    pub previous_weights: [f32; 8],
    pub context_pressure: [f64; 8],
    pub self_allocated_time_ms: u64,
    pub max_reference_score_loss: f64,
    pub decision_budget_evidence: String,
    pub promise: Option<PromiseRead>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Active,
    Expired,
    Withdrawn,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Interest {
    pub status: Status,
    pub formed_at_revision: u64,
    pub changed_at_revision: u64,
    pub last_observed_ms: u64,
    pub evidence: Vec<String>,
    pub trials_used: u32,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Trace {
    pub revision: u64,
    pub sim_ms: u64,
    pub decision_inputs: Review,
    pub ordinary_recall: Vec<String>,
    pub attention_topics: Vec<String>,
    pub remaining_interest_ms: BTreeMap<String, u64>,
    pub retrieved_episodes: Vec<String>,
    pub generated_with_interest: Vec<Activity>,
    pub generated_without_interest: Vec<Activity>,
    pub generated_choice: Selection,
    pub fixed_with_interest: Selection,
    pub fixed_without_interest: Selection,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Ranked {
    pub activity: Activity,
    pub score: f64,
    pub admissible: bool,
    pub predicted_self_delay_ms: Option<u64>,
    pub cost_episode_refs: Vec<String>,
    pub predicted_lateness_ms: Option<u64>,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Selection {
    pub weights: [f64; 8],
    pub ranking: Vec<Ranked>,
    pub baseline: Option<Activity>,
    pub selected: Option<Activity>,
    pub trial_interest_revision: Option<u64>,
    pub reason_episode: Option<String>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RecordedResult {
    pub received_revision: u64,
    pub review: String,
    pub selected: Activity,
    pub observed_delay_ms: Option<u64>,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Frame {
    pub revision: u64,
    pub event: String,
    pub interests: BTreeMap<String, Interest>,
    pub review: Option<Trace>,
    pub outcome: Option<RecordedResult>,
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Report {
    pub format: String,
    pub profile: String,
    pub agent: String,
    pub branch: String,
    pub config: Config,
    pub empirical_status: &'static str,
    pub frames: Vec<Frame>,
}
#[derive(Clone, Default)]
struct State {
    budgets: BTreeMap<String, (Activity, u64, f64)>,
    interests: BTreeMap<String, Interest>,
    episodes: Vec<(String, Episode)>,
    decisions: BTreeMap<String, Option<Activity>>,
}

// Both callers use the same generation and comparison. A selected policy
// need not have a confirmed start (and thus need not have a trial budget).
struct Evaluation<'a> {
    ongoing: Option<&'a Activity>,
    budget: Option<(u64, f64)>,
    forecasts: &'a [OptionForecast],
    previous_weights: [f32; 8],
    context_pressure: [f64; 8],
    promise: Option<&'a PromiseRead>,
    max_world_ms: u64,
    config: &'a Config,
}

struct Generated {
    ordinary_recall: Vec<String>,
    attention_topics: Vec<String>,
    remaining_interest_ms: BTreeMap<String, u64>,
    recalled: Vec<(String, Activity)>,
    pool: Vec<Activity>,
}

struct Comparison {
    selection: Selection,
    within_allowance: BTreeSet<String>,
}

fn validate_forecasts<'a>(forecasts: impl IntoIterator<Item = &'a OptionForecast>) -> Result<()> {
    let mut f_ids = BTreeSet::new();
    for f in forecasts {
        nonempty(&[
            &f.activity.topic,
            &f.activity.skill,
            &f.success_predicate,
            &f.measurement_method,
        ])?;
        if !f_ids.insert(&f.activity) {
            return Err("duplicate forecast for activity".into());
        }
        if !f.q.iter().all(|q| (-1.0..=1.0).contains(q))
            || !(0.0..=1.0).contains(&f.uncertainty)
            || !(0.0..=1.0).contains(&f.interruption_cost)
        {
            return Err("invalid forecast".into());
        }
    }
    Ok(())
}

fn validate_loss(limit: f64) -> Result<()> {
    if !(0.0..=2.18).contains(&limit) {
        return Err("invalid plan budget".into());
    }
    Ok(())
}

fn nonempty(values: &[&str]) -> Result<()> {
    if values.iter().any(|s| s.trim().is_empty()) {
        Err("empty identifier/reference".into())
    } else {
        Ok(())
    }
}
impl State {
    fn observe(&mut self, id: &str, revision: u64, sim_ms: u64, ep: &Episode) -> Result<()> {
        nonempty(&[&ep.topic, &ep.cue, &ep.skill])?;
        self.episodes.push((id.to_owned(), ep.clone()));
        if ep.origin != Origin::Observed || !ep.self_chosen {
            return Ok(());
        }
        let interest = self
            .interests
            .entry(ep.topic.clone())
            .or_insert_with(|| Interest {
                status: Status::Active,
                formed_at_revision: revision,
                changed_at_revision: revision,
                last_observed_ms: sim_ms,
                evidence: Vec::new(),
                trials_used: 0,
            });
        if interest.status != Status::Active {
            interest.formed_at_revision = revision;
            interest.trials_used = 0;
            interest.evidence.clear();
        }
        interest.status = Status::Active;
        interest.last_observed_ms = sim_ms;
        interest.changed_at_revision = revision;
        interest.evidence.push(id.to_owned());
        Ok(())
    }
    fn expire(&mut self, config: &Config, revision: u64, sim_ms: u64) {
        for i in self.interests.values_mut() {
            if i.status == Status::Active && sim_ms - i.last_observed_ms >= config.lifetime_ms {
                i.status = Status::Expired;
                i.changed_at_revision = revision;
            }
        }
    }
    fn withdraw(&mut self, topic: &str, source: &str, revision: u64) -> Result<()> {
        let Some((_, ep)) = self.episodes.iter().find(|(id, _)| id == source) else {
            return Err("withdrawal evidence unavailable".into());
        };
        if ep.origin != Origin::Observed || ep.topic != topic {
            return Err("withdrawal evidence is unrelated or unobserved".into());
        }
        let i = self.interests.get_mut(topic).ok_or("no prior interest")?;
        if i.status != Status::Active {
            return Err("withdrawal requires active interest".into());
        }
        i.status = Status::Withdrawn;
        i.changed_at_revision = revision;
        if !i.evidence.iter().any(|item| item == source) {
            i.evidence.push(source.to_owned());
        }
        Ok(())
    }
    fn selection(
        &self,
        r: &Evaluation<'_>,
        pool: &[Activity],
        recalled: &[(String, Activity)],
        use_interest: bool,
    ) -> Result<Comparison> {
        let mut cs = Vec::new();
        let mut lookup = BTreeMap::new();
        for a in pool {
            let f = r
                .forecasts
                .iter()
                .find(|f| &f.activity == a)
                .ok_or("requested candidate lacks cached forecast")?;
            let id = a.id();
            lookup.insert(id.clone(), a);
            cs.push(Candidate {
                id,
                q: f.q,
                predicted_uncertainty: f.uncertainty,
                interruption_cost: f.interruption_cost,
                feasible: f.feasible,
                permitted: f.permitted,
                emergency_allowed: f.emergency_allowed,
            });
        }
        let (c, within_allowance) = choose_with_loss_allowance(
            r.previous_weights,
            Pressure {
                values: r.context_pressure,
                missing_terms: Default::default(),
            },
            &cs,
            r.ongoing.map(Activity::id).as_deref(),
            r.budget.map_or(0., |(_, loss)| loss),
        )?;
        let baseline = c.selected.as_ref().map(|id| lookup[id].clone());
        let mut ranking = Vec::new();
        for score in c.ranking {
            let a = lookup[&score.id];
            let evidence = self
                .episodes
                .iter()
                .filter(|(_, ep)| {
                    ep.origin == Origin::Observed && ep.skill == a.skill && ep.topic == a.topic
                })
                .collect::<Vec<_>>();
            let estimated = if Some(a) == r.ongoing {
                Some(0)
            } else if evidence.is_empty() {
                None
            } else {
                let total: u128 = evidence
                    .iter()
                    .map(|(_, e)| u128::from(e.duration_ms))
                    .sum();
                Some(total.div_ceil(evidence.len() as u128) as u64)
            };
            let lateness = match (&r.promise, estimated) {
                (Some(p), Some(delay)) => Some(
                    p.predicted_delivery_without_trial_world_ms
                        .checked_add(delay)
                        .filter(|time| *time <= r.max_world_ms)
                        .ok_or("world forecast overflow")?
                        .saturating_sub(p.due_world_ms),
                ),
                _ => None,
            };
            ranking.push(Ranked {
                activity: a.clone(),
                score: score.score,
                admissible: score.admissible,
                predicted_self_delay_ms: estimated,
                cost_episode_refs: if Some(a) == r.ongoing {
                    Vec::new()
                } else {
                    evidence.into_iter().map(|(id, _)| id.clone()).collect()
                },
                predicted_lateness_ms: lateness,
            });
        }
        let mut s = Selection {
            weights: c.current_weights,
            ranking,
            selected: baseline.clone(),
            baseline,
            trial_interest_revision: None,
            reason_episode: None,
        };
        if use_interest && let Some((free_ms, _)) = r.budget {
            for (id, a) in recalled.iter().rev() {
                let i = &self.interests[&a.topic];
                if Some(a) == r.ongoing || i.trials_used >= r.config.max_trials_per_interest {
                    continue;
                }
                if s.ranking.iter().any(|x| {
                    &x.activity == a
                        && x.admissible
                        && within_allowance.contains(&a.id())
                        && x.predicted_self_delay_ms.is_some_and(|t| t <= free_ms)
                }) {
                    if s.baseline.as_ref() == Some(a) {
                        break;
                    }
                    s.selected = Some(a.clone());
                    s.reason_episode = Some(id.clone());
                    s.trial_interest_revision = Some(i.changed_at_revision);
                    break;
                }
            }
        }
        Ok(Comparison {
            selection: s,
            within_allowance,
        })
    }
    fn consume_trial(&mut self, selection: &Selection) -> Result<()> {
        if selection.reason_episode.is_some() {
            let a = selection.selected.as_ref().ok_or("trial missing choice")?;
            self.interests
                .get_mut(&a.topic)
                .ok_or("trial missing interest")?
                .trials_used += 1;
        }
        Ok(())
    }
    fn review(&self, e: &Event, r: &Review, config: &Config) -> Result<Trace> {
        nonempty(&[
            &r.cue,
            &r.ongoing.topic,
            &r.ongoing.skill,
            &r.decision_budget_evidence,
        ])?;
        if self.budgets.get(&r.decision_budget_evidence)
            != Some(&(
                r.ongoing.clone(),
                r.self_allocated_time_ms,
                r.max_reference_score_loss,
            ))
        {
            return Err(
                "decision budget differs from recorded plan for the ongoing activity".into(),
            );
        }
        if !(0.0..=2.18).contains(&r.max_reference_score_loss) {
            return Err("invalid reference score allowance".into());
        }
        if let Some(p) = &r.promise {
            nonempty(&[&p.commitment_id, &p.terms_evidence])?;
            if p.known_at_revision > e.revision {
                return Err("promise view is from the future".into());
            }
        }
        validate_forecasts(&r.forecasts)?;
        for list in [&r.ordinary, &r.fixed_candidates] {
            if list.len() > 12 || list.iter().collect::<BTreeSet<_>>().len() != list.len() {
                return Err("candidate list repeated or over budget".into());
            }
        }
        let eval = Evaluation {
            ongoing: Some(&r.ongoing),
            budget: Some((r.self_allocated_time_ms, r.max_reference_score_loss)),
            forecasts: &r.forecasts,
            previous_weights: r.previous_weights,
            context_pressure: r.context_pressure,
            promise: r.promise.as_ref(),
            max_world_ms: u64::MAX,
            config,
        };
        let generated = self.generate(&r.cue, &r.ordinary, e.sim_ms, &eval);
        let common = |pool: &[Activity], on| {
            self.selection(&eval, pool, &generated.recalled, on)
                .map(|c| c.selection)
        };
        Ok(Trace {
            revision: e.revision,
            sim_ms: e.sim_ms,
            decision_inputs: r.clone(),
            ordinary_recall: generated.ordinary_recall,
            remaining_interest_ms: generated.remaining_interest_ms,
            attention_topics: generated.attention_topics,
            retrieved_episodes: generated
                .recalled
                .iter()
                .map(|(id, _)| id.clone())
                .collect(),
            generated_without_interest: r.ordinary.clone(),
            generated_choice: common(&generated.pool, true)?,
            generated_with_interest: generated.pool,
            fixed_with_interest: common(&r.fixed_candidates, true)?,
            fixed_without_interest: common(&r.fixed_candidates, false)?,
        })
    }
    fn generate(
        &self,
        cue: &str,
        ordinary: &[Activity],
        sim_ms: u64,
        r: &Evaluation<'_>,
    ) -> Generated {
        let ordinary_recall = self
            .episodes
            .iter()
            .filter(|(_, ep)| ep.cue == cue)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        // Cue first attracts attention to a topic. Topic search can now retrieve a
        // different self-chosen episode of the same activity context.
        let attention: BTreeSet<_> = self
            .episodes
            .iter()
            .filter(|(_, ep)| ep.origin == Origin::Observed && ep.cue == cue)
            .filter(|(_, ep)| {
                self.interests
                    .get(&ep.topic)
                    .is_some_and(|i| i.status == Status::Active)
            })
            .map(|(_, ep)| ep.topic.clone())
            .collect();
        let recalled = self
            .episodes
            .iter()
            .filter(|(id, ep)| {
                attention.contains(&ep.topic) && self.interests[&ep.topic].evidence.contains(id)
            })
            .map(|(id, ep)| {
                (
                    id.clone(),
                    Activity {
                        topic: ep.topic.clone(),
                        skill: ep.skill.clone(),
                    },
                )
            })
            .collect::<Vec<_>>();
        let mut generated = ordinary.to_vec();
        for (_, a) in recalled.iter().rev() {
            if generated.len() >= 12 {
                break;
            }
            if !generated.contains(a) && r.forecasts.iter().any(|f| &f.activity == a) {
                generated.push(a.clone());
            }
        }
        Generated {
            ordinary_recall,
            remaining_interest_ms: attention
                .iter()
                .map(|topic| {
                    (
                        topic.clone(),
                        r.config.lifetime_ms - (sim_ms - self.interests[topic].last_observed_ms),
                    )
                })
                .collect(),
            attention_topics: attention.into_iter().collect(),
            recalled,
            pool: generated,
        }
    }
}
pub fn replay(s: &Scenario) -> Result<Report> {
    if s.format != FORMAT || s.profile != PROFILE || s.config.lifetime_ms == 0 {
        return Err("unsupported format, profile, or lifetime".into());
    }
    nonempty(&[&s.agent, &s.branch])?;
    let mut seen = BTreeMap::<&str, &Event>::new();
    let mut last: Option<(u64, u64)> = None;
    let mut st = State::default();
    let mut frames = Vec::new();
    for e in &s.events {
        nonempty(&[&e.id])?;
        if let Some(old) = seen.insert(e.id.as_str(), e) {
            if old == e {
                continue;
            } else {
                return Err("event ID collision".into());
            }
        }
        if last.is_some_and(|(rev, t)| e.revision <= rev || e.sim_ms < t) {
            return Err("revision or logical clock regression".into());
        }
        last = Some((e.revision, e.sim_ms));
        st.expire(&s.config, e.revision, e.sim_ms);
        let mut trace = None;
        let mut result = None;
        match &e.input {
            Input::Episode(ep) => st.observe(&e.id, e.revision, e.sim_ms, ep)?,
            Input::PlanBudget {
                ongoing,
                free_ms,
                max_score_loss,
            } => {
                nonempty(&[&ongoing.topic, &ongoing.skill])?;
                validate_loss(*max_score_loss)?;
                st.budgets
                    .insert(e.id.clone(), (ongoing.clone(), *free_ms, *max_score_loss));
            }
            Input::Withdraw { topic, evidence } => st.withdraw(topic, evidence, e.revision)?,
            Input::Tick => {}
            Input::Review(r) => {
                let t = st.review(e, r, &s.config)?;
                st.consume_trial(&t.generated_choice)?;
                st.decisions
                    .insert(e.id.clone(), t.generated_choice.selected.clone());
                trace = Some(t);
            }
            Input::Result {
                review,
                candidate,
                observed_delay_ms,
            } => {
                if st.decisions.get(review).and_then(Option::as_ref) != Some(candidate) {
                    return Err("result differs from known selected activity".into());
                }
                result = Some(RecordedResult {
                    received_revision: e.revision,
                    review: review.clone(),
                    selected: candidate.clone(),
                    observed_delay_ms: *observed_delay_ms,
                });
            }
        }
        frames.push(Frame {
            revision: e.revision,
            event: e.id.clone(),
            interests: st.interests.clone(),
            review: trace,
            outcome: result,
        });
    }
    Ok(Report {
        format: FORMAT.into(),
        profile: PROFILE.into(),
        agent: s.agent.clone(),
        branch: s.branch.clone(),
        config: s.config.clone(),
        empirical_status: "reference_only_synthetic",
        frames,
    })
}
