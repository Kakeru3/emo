//! Versioned, synthetic single-branch physiology and decision reference.
pub mod physiology;
pub mod storage;
use physiology::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use value_formation::choice::{Candidate, ContextSignals, choose, pressure};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn id(s: &str) -> Result<()> {
    if s.len() > 100
        || !s.bytes().next().is_some_and(|v| v.is_ascii_alphanumeric())
        || !s
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || b"_.:-".contains(&v))
    {
        return Err("invalid identifier".into());
    }
    Ok(())
}
fn unit(v: Option<f64>) -> Result<()> {
    if v.is_some_and(|x| !(0.0..=1.).contains(&x)) {
        return Err("measurement outside [0,1]".into());
    }
    Ok(())
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Partner {
    pub id: String,
    pub display_name: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meal {
    pub food_id: String,
    pub predicted_nutrition_gain: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub context: String,
    pub place: String,
    pub nutrition: Option<f64>,
    pub health: Option<f64>,
    pub predicted_health_loss: Option<f64>,
    pub emergency: bool,
    pub standing_rest_available: bool,
    pub safe_shelter_available: bool,
    pub work_feasible: bool,
    pub predicted_project_progress: Option<f64>,
    pub meal: Option<Meal>,
    pub partner: Option<Partner>,
}
impl Scene {
    fn validate(&self) -> Result<()> {
        id(&self.context)?;
        id(&self.place)?;
        for v in [
            self.nutrition,
            self.health,
            self.predicted_health_loss,
            self.predicted_project_progress,
        ] {
            unit(v)?;
        }
        if let Some(m) = &self.meal {
            id(&m.food_id)?;
            unit(m.predicted_nutrition_gain)?;
        }
        if let Some(p) = &self.partner {
            id(&p.id)?;
            if p.display_name.len() > 128 {
                return Err("name too long".into());
            }
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Meal,
    Rest,
    Shelter,
    ContinueWork,
    AskHelp,
}
impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Meal => "meal",
            Self::Rest => "rest",
            Self::Shelter => "shelter",
            Self::ContinueWork => "continue_work",
            Self::AskHelp => "ask_help",
        }
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Forecast {
    pub action: Action,
    pub axis: [Option<f64>; 8],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_components: Option<BodyChange>,
    pub uncertainty: f64,
    pub admissible: bool,
    pub score: f64,
    pub evidence: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Decision {
    pub action_id: Option<String>,
    pub selected: Option<Action>,
    pub weights: [f64; 8],
    pub ranking: Vec<Forecast>,
    pub tradeoff: Option<f64>,
    pub horizon_seconds: u64,
    pub prediction_deadline_ms: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Beta {
    pub a: f64,
    pub b: f64,
}
impl Default for Beta {
    fn default() -> Self {
        Self { a: 2., b: 2. }
    }
}
impl Beta {
    pub fn update(&mut self, observed: bool, confidence: f64) -> Result<()> {
        unit(Some(confidence))?;
        let a = (self.a - 2.).max(0.) + if observed { confidence } else { 0. };
        let b = (self.b - 2.).max(0.) + if observed { 0. } else { confidence };
        let scale = (96. / (a + b).max(1e-12)).min(1.);
        self.a = 2. + a * scale;
        self.b = 2. + b * scale;
        Ok(())
    }
    pub fn signed(&self) -> f64 {
        2. * self.a / (self.a + self.b) - 1.
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub person_id: String,
    pub context: String,
    pub helped: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub event_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub action_id: Option<String>,
    pub confirmed: bool,
    pub confidence: f64,
    pub activity: Activity,
    pub consumed_food_id: Option<String>,
    pub measured_project_progress: Option<f64>,
    pub direct_health_change: bool,
    pub reply: Option<Reply>,
    pub next: Scene,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Episode {
    pub event_id: String,
    pub action_id: Option<String>,
    pub action: Option<Action>,
    pub prior_revision: i64,
    pub context: String,
    pub place: String,
    pub person_id: Option<String>,
    pub food_id: Option<String>,
    pub nutrition_gain: Option<f64>,
    pub from_nutrition: Option<f64>,
    pub next_nutrition: Option<f64>,
    pub recent_prediction_error: Option<f64>,
    pub actual: [Option<f64>; 8],
    pub predicted: [Option<f64>; 8],
    pub nutrition_pair: bool,
    pub fatigue_pair: bool,
    /// Actual minus issued forecast for each attributable, comparable body component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_prediction_difference: Option<BodyChange>,
    pub confidence: f64,
    pub receipt_confirmed: bool,
    pub prediction_deadline_missed: bool,
    pub absolute_error: Option<f64>,
    pub mask: UpdateMask,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Life {
    pub format: u32,
    pub revision: i64,
    pub sim_ms: u64,
    pub body: Body,
    pub scene: Scene,
    pub decision: Decision,
    pub episodes: Vec<Episode>,
    pub people: BTreeMap<String, BTreeMap<String, Beta>>,
}
fn tradeoff(ranking: &[Forecast], w: &[f64; 8]) -> Option<f64> {
    let mut rows = ranking.iter().filter(|r| r.admissible);
    let a = rows.next()?;
    let b = rows.next()?;
    let deltas: Vec<_> = (0..8)
        .filter(|&i| w[i] >= 0.05)
        .filter_map(|i| a.axis[i].zip(b.axis[i]).map(|(a, b)| a - b))
        .collect();
    if deltas.len() < 2 || deltas.iter().all(|d| *d == 0.) {
        return None;
    }
    let opposed = deltas.iter().any(|d| *d >= 0.1) && deltas.iter().any(|d| *d <= -0.1);
    Some(if opposed {
        1. - ((a.score - b.score) / 0.25).clamp(0., 1.)
    } else {
        0.
    })
}
fn anticipated_activity(action: Action, scene: &Scene) -> Activity {
    let work = action == Action::ContinueWork;
    let shelter = action == Action::Shelter;
    Activity {
        motion: Some(if shelter {
            Motion::Walk
        } else {
            Motion::Stationary
        }),
        work: Some(if work { Work::Build } else { Work::None }),
        rest: Some(if action == Action::Rest {
            Rest::Standing
        } else {
            Rest::Off
        }),
        threat: Some(scene.emergency),
        comparisons_per_s: Some(0),
        active_goals: None,
        relevant_events_per_s: None,
    }
}

fn forecast_body<'a>(
    scene: &Scene,
    body: &Body,
    episodes: &'a [Episode],
    action: Action,
) -> (Option<BodyChange>, Option<&'a Episode>, f64) {
    let mut n1 = scene.nutrition;
    let mut evidence = None;
    let mut uncertainty = 0.;
    if action == Action::Meal {
        let gain = scene.meal.as_ref().and_then(|meal| {
            evidence = episodes.iter().rev().find(|e| {
                e.food_id.as_ref() == Some(&meal.food_id)
                    && e.context == scene.context
                    && e.nutrition_gain.is_some()
                    && e.confidence > 0.
                    && (e.from_nutrition == scene.nutrition
                        || e.next_nutrition.is_some_and(|n| n > 0. && n < 1.))
            });
            if let Some(e) = evidence {
                uncertainty = 1. - e.confidence;
                e.nutrition_gain
            } else {
                meal.predicted_nutrition_gain
            }
        });
        n1 = scene
            .nutrition
            .zip(gain)
            .map(|(n, g)| (n + g).clamp(0., 1.));
        if n1.is_none() {
            return (None, evidence, uncertainty);
        }
    }
    let f0 = body.fatigue_complete.then_some(body.fatigue);
    let f1 = f0.and_then(|f| anticipated_activity(action, scene).project(f, 30.));
    let change = BodyChange::from_pairs(scene.nutrition, n1, f0, f1);
    (Some(change), evidence, uncertainty)
}
fn decide(
    scene: &Scene,
    body: &Body,
    episodes: &[Episode],
    people: &BTreeMap<String, BTreeMap<String, Beta>>,
    revision: i64,
    sim_ms: u64,
    incumbent: Option<Action>,
) -> Result<Decision> {
    scene.validate()?;
    let person = scene
        .partner
        .as_ref()
        .and_then(|p| people.get(&p.id)?.get(&scene.context));
    let beta = person.cloned().unwrap_or_default();
    let signals = ContextSignals {
        nutrition_fraction: scene.nutrition,
        fatigue: body.fatigue_complete.then_some(body.fatigue),
        predicted_health_loss: scene.predicted_health_loss,
        load: Some(body.load_trace),
        interaction_opportunity: scene.partner.as_ref().map(|_| 1.),
        ..Default::default()
    };
    let pressure = pressure(&signals, person.map(|_| beta.signed().max(0.)))?;
    let mut options = Vec::new();
    let mut forecasts = Vec::new();
    for action in [
        Action::Rest,
        Action::Meal,
        Action::Shelter,
        Action::ContinueWork,
        Action::AskHelp,
    ] {
        let mut evidence = Vec::new();
        let mut axis = [None; 8];
        let (body_components, meal_evidence, meal_uncertainty) =
            forecast_body(scene, body, episodes, action);
        let mut unknown_effect = false;
        let mut estimated_uncertainty = 0.;
        let feasible = match action {
            Action::Meal => {
                if let Some(e) = meal_evidence {
                    evidence.push(e.event_id.clone());
                }
                estimated_uncertainty = meal_uncertainty;
                unknown_effect = body_components.is_none();
                scene.meal.is_some() && scene.nutrition.is_some_and(|n| n < 1.)
            }
            Action::Rest => scene.standing_rest_available,
            Action::Shelter => {
                axis[1] = scene.predicted_health_loss;
                unknown_effect = axis[1].is_none();
                scene.safe_shelter_available
            }
            Action::ContinueWork => {
                axis[7] = scene.predicted_project_progress;
                axis[1] = scene.predicted_health_loss.map(|p| -p);
                unknown_effect = axis[7].is_none();
                scene.work_feasible
            }
            Action::AskHelp => {
                axis[4] = Some(beta.signed());
                let total = beta.a + beta.b;
                estimated_uncertainty =
                    2. * (beta.a * beta.b / (total * total * (total + 1.))).sqrt();
                unknown_effect = person.is_none();
                if let Some(p) = &scene.partner {
                    for e in episodes
                        .iter()
                        .rev()
                        .filter(|e| {
                            e.person_id.as_ref() == Some(&p.id)
                                && e.context == scene.context
                                && e.confidence > 0.
                        })
                        .take(6)
                    {
                        evidence.push(e.event_id.clone());
                    }
                }
                scene.partner.is_some()
            }
        };
        axis[0] = body_components.and_then(BodyChange::total);
        let admissible = feasible && (!scene.emergency || action == Action::Shelter);
        let uncertainty = if unknown_effect {
            1.
        } else {
            estimated_uncertainty
        };
        options.push(Candidate {
            id: action.name().into(),
            q: axis.map(|q| q.unwrap_or(0.)),
            predicted_uncertainty: uncertainty,
            interruption_cost: 0.,
            feasible,
            permitted: true,
            emergency_allowed: !scene.emergency || action == Action::Shelter,
        });
        forecasts.push(Forecast {
            action,
            axis,
            body_components,
            evidence,
            admissible,
            uncertainty,
            score: 0.,
        });
    }
    let choice = choose([0.125; 8], pressure, &options, incumbent.map(Action::name))?;
    let ranking: Vec<_> = choice
        .ranking
        .iter()
        .map(|s| {
            let mut f = forecasts
                .iter()
                .find(|f| f.action.name() == s.id)
                .unwrap()
                .clone();
            f.score = s.score;
            f
        })
        .collect();
    let selected = choice
        .selected
        .as_ref()
        .and_then(|id| ranking.iter().find(|f| f.action.name() == id))
        .map(|f| f.action);
    Ok(Decision {
        action_id: selected.map(|a| format!("act.{revision}.{}", a.name())),
        selected,
        tradeoff: tradeoff(&ranking, &choice.current_weights),
        weights: choice.current_weights,
        ranking,
        horizon_seconds: 30,
        prediction_deadline_ms: sim_ms.checked_add(30_000).ok_or("clock overflow")?,
    })
}
impl Life {
    pub fn new(scene: Scene) -> Result<Self> {
        let b = Body::default();
        let people = BTreeMap::new();
        Ok(Self {
            format: 1,
            revision: 1,
            sim_ms: 0,
            body: b.clone(),
            decision: decide(&scene, &b, &[], &people, 1, 0, None)?,
            scene,
            episodes: vec![],
            people,
        })
    }
    pub fn next(&self, r: &Receipt) -> Result<Self> {
        id(&r.event_id)?;
        r.next.validate()?;
        unit(Some(r.confidence))?;
        unit(r.measured_project_progress)?;
        if r.start_ms != self.sim_ms
            || r.end_ms <= r.start_ms
            || r.end_ms - r.start_ms > 300000
            || r.action_id != self.decision.action_id
        {
            return Err("receipt interval or action identity mismatch".into());
        }
        if self.episodes.iter().any(|e| e.event_id == r.event_id) {
            return Err("receipt event reused".into());
        }
        let act = self.decision.selected;
        if r.activity.rest.is_some_and(|v| v != Rest::Off)
            && (!r.confirmed || act != Some(Action::Rest))
        {
            return Err("positive rest quality requires a confirmed REST execution".into());
        }
        if (!r.confirmed || r.action_id.is_none())
            && (r.consumed_food_id.is_some()
                || r.measured_project_progress.is_some()
                || r.reply.is_some()
                || r.direct_health_change)
        {
            return Err("attribution requires confirmed action receipt".into());
        }
        if r.consumed_food_id.is_some()
            && (act != Some(Action::Meal)
                || r.consumed_food_id.as_ref() != self.scene.meal.as_ref().map(|m| &m.food_id))
        {
            return Err("food receipt mismatch".into());
        }
        if r.measured_project_progress.is_some()
            && (act != Some(Action::ContinueWork)
                || !r.activity.work.is_some_and(|w| w != Work::None))
        {
            return Err("progress requires observed execution of work".into());
        }
        let mut next = self.clone();
        let seconds = (r.end_ms - r.start_ms) as f64 / 1000.;
        let f0 = self.body.fatigue_complete.then_some(self.body.fatigue);
        let f1 = f0.and_then(|f| r.activity.project(f, seconds));
        let n0 = self.scene.nutrition;
        let n1 = r.next.nutrition;
        let issued = self.decision.ranking.iter().find(|f| Some(f.action) == act);
        let predicted = issued.map(|f| f.axis).unwrap_or([None; 8]);
        // Earlier snapshots saved the scalar forecast. Reconstruct its components
        // solely from the saved pre-action state, and require it to equal the issued scalar.
        let forecast_components = issued.and_then(|f| {
            f.axis[0]?;
            f.body_components
                .or_else(|| forecast_body(&self.scene, &self.body, &self.episodes, f.action).0)
                .filter(|c| c.total() == f.axis[0])
        });
        let nutrition_pair = r.consumed_food_id.is_some() && n0.zip(n1).is_some();
        let fatigue_pair = r.confirmed && r.action_id.is_some() && f0.zip(f1).is_some();
        let observed_components = BodyChange::from_pairs(
            n0.filter(|_| nutrition_pair),
            n1.filter(|_| nutrition_pair),
            f0.filter(|_| fatigue_pair),
            f1.filter(|_| fatigue_pair),
        );
        let mut actual = [None; 8];
        if r.confirmed && r.action_id.is_some() {
            actual[0] = observed_components.total();
            if r.direct_health_change {
                actual[1] = self.scene.health.zip(r.next.health).map(|(a, b)| b - a);
            }
            actual[7] = r.measured_project_progress;
        }
        if let Some(reply) = &r.reply {
            if act != Some(Action::AskHelp)
                || self
                    .scene
                    .partner
                    .as_ref()
                    .is_none_or(|p| p.id != reply.person_id)
                || reply.context != self.scene.context
            {
                return Err("reply not tied to preceding person/context request".into());
            }
            if r.confidence > 0. {
                next.people
                    .entry(reply.person_id.clone())
                    .or_default()
                    .entry(reply.context.clone())
                    .or_default()
                    .update(reply.helped, r.confidence)?;
            }
            // An observed cooperative act can support a relationship milestone.
            // A declined request informs the response forecast only.
            actual[4] = reply.helped.then_some(1.);
        }
        let timely = r.end_ms == self.decision.prediction_deadline_ms && r.confidence > 0.;
        let body_prediction_difference = forecast_components
            .filter(|_| timely)
            .map(|p| observed_components.difference(p))
            .filter(|d| d.total().is_some());
        let mut differences =
            std::array::from_fn::<_, 8, _>(|i| actual[i].zip(predicted[i]).map(|(a, p)| a - p));
        differences[0] = body_prediction_difference.and_then(BodyChange::total);
        let signed_error = (timely && differences.iter().any(Option::is_some)).then(|| {
            differences
                .iter()
                .zip(self.decision.weights)
                .filter_map(|(d, w)| d.map(|x| w * x / 2.))
                .sum::<f64>()
                .clamp(-1., 1.)
        });
        let error = signed_error.map(|v| v.abs() * r.confidence);
        let loss = actual
            .iter()
            .flatten()
            .map(|v| (-*v).max(0.) * r.confidence)
            .reduce(f64::max);
        let mask = next
            .body
            .advance(&r.activity, seconds, loss, error, self.decision.tradeoff)?;
        next.episodes.push(Episode {
            event_id: r.event_id.clone(),
            action_id: r.action_id.clone(),
            action: act,
            prior_revision: self.revision,
            context: self.scene.context.clone(),
            place: self.scene.place.clone(),
            person_id: r.reply.as_ref().map(|p| p.person_id.clone()),
            food_id: r.consumed_food_id.clone(),
            recent_prediction_error: signed_error,
            from_nutrition: n0,
            next_nutrition: n1,
            nutrition_gain: r
                .consumed_food_id
                .as_ref()
                .and(n0.zip(n1))
                .map(|(a, b)| b - a),
            nutrition_pair,
            fatigue_pair,
            body_prediction_difference,
            actual,
            predicted,
            confidence: r.confidence,
            receipt_confirmed: r.confirmed,
            prediction_deadline_missed: r.end_ms > self.decision.prediction_deadline_ms,
            absolute_error: error,
            mask,
        });
        next.revision += 1;
        next.sim_ms = r.end_ms;
        next.scene = r.next.clone();
        next.decision = decide(
            &next.scene,
            &next.body,
            &next.episodes,
            &next.people,
            next.revision,
            next.sim_ms,
            act,
        )?;
        Ok(next)
    }
    pub fn validate(&self) -> Result<()> {
        if self.format != 1
            || self.revision != self.episodes.len() as i64 + 1
            || self
                .episodes
                .iter()
                .map(|e| &e.event_id)
                .collect::<BTreeSet<_>>()
                .len()
                != self.episodes.len()
        {
            return Err("invalid body-life revision or format".into());
        }
        self.scene.validate()
    }
}
