//! One research-only online head for a confirmed fixture-world action's energy delta.
pub mod journal;
pub mod provider;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn hash<T: Serialize>(x: &T) -> Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(x)?)))
}
fn require(ok: bool, why: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub agent: String,
    pub branch: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub fresh: Scope,
    pub replay: Scope,
    pub heldout: Scope,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Fresh,
    Replay,
    Heldout,
}
impl Setup {
    pub fn scope(&self, r: Role) -> &Scope {
        match r {
            Role::Fresh => &self.fresh,
            Role::Replay => &self.replay,
            Role::Heldout => &self.heldout,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Recover,
    AvoidLoss,
}
impl Action {
    fn slot(self) -> usize {
        match self {
            Self::Recover => 0,
            Self::AvoidLoss => 1,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub scope: Scope,
    pub revision: u64,
    pub sim_ms: u64,
    pub frame: String,
    pub message: String,
    pub request: String,
    pub action: Action,
    pub before: i32,
    pub sequence: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observed {
    pub scope: Scope,
    pub revision: u64,
    pub frame: String,
    pub parent: String,
    pub message: String,
    pub request: String,
    pub input_id: String,
    pub input_sha256: String,
    pub sequence: u64,
    pub after: i32,
    pub sim_ms: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Mask {
    Unknown,
    Censored,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Issue {
        role: Role,
        selected: Selection,
    },
    Gap {
        selection: String,
        mask: Mask,
    },
    Observe {
        role: Role,
        result: Observed,
    },
    Tick,
    Train,
    Decide {
        candidate: String,
        base: String,
        allow_research: bool,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    pub role: Role,
    pub selection: Selection,
    pub features: [f64; 2],
    pub forecast: f64,
    pub read_revision: u64,
    pub read_model: String,
    pub mask: Option<Mask>,
    pub result: Option<Observed>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FeatureArtifact {
    pub id: String,
    pub inputs: [String; 2],
    pub matrix: [[f64; 2]; 2],
}
impl FeatureArtifact {
    fn fixed() -> Self {
        Self {
            id: "c055.reference.action_one_hot.v1".into(),
            inputs: ["recover".into(), "avoid-loss".into()],
            matrix: [[1., 0.], [0., 1.]],
        }
    }
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Adam {
    pub step: u64,
    pub first: [f64; 2],
    pub second: [f64; 2],
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Head {
    pub feature_sha256: String,
    pub provider: String,
    pub weights: [f64; 2],
    pub optimizer: Adam,
}
impl Head {
    fn predict(&self, f: [f64; 2]) -> f64 {
        self.weights[0] * f[0] + self.weights[1] * f[1]
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Evaluation {
    pub per_action_count: [u64; 2],
    pub incumbent_mae: [Option<f64>; 2],
    pub candidate_mae: [Option<f64>; 2],
    pub acceptable: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub base: String,
    pub artifact: String,
    pub created: u64,
    pub fresh: Vec<String>,
    pub replay: Vec<String>,
    pub heldout: Vec<String>,
    pub evaluation: Evaluation,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Adoption {
    pub commit: u64,
    pub sim_ms: u64,
    pub candidate: String,
    pub prior: String,
    pub after: String,
    pub applied_in_research: bool,
    pub research_application_requested: bool,
    pub evaluation_passed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub setup: Setup,
    pub revision: u64,
    pub now_ms: u64,
    pub last_training_ms: u64,
    pub features: FeatureArtifact,
    pub active: String,
    pub versions: BTreeMap<String, Head>,
    pub forecasts: BTreeMap<String, Pending>,
    pub fresh: Vec<String>,
    pub replay: Vec<String>,
    pub heldout: Vec<String>,
    pub replay_cursor: u64,
    pub candidate: Option<String>,
    pub candidates: BTreeMap<String, Candidate>,
    pub decisions: Vec<Adoption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrainingBlocker {
    PendingCandidate,
    NoFreshResults,
    CountOrTimeGate,
    NoReplayResults,
}

impl TrainingBlocker {
    fn message(self) -> &'static str {
        match self {
            Self::PendingCandidate => "a candidate is already pending",
            Self::NoFreshResults => "requires new eligible outcomes",
            Self::CountOrTimeGate => "requires 32 new outcomes or 60000 elapsed AI logical ms",
            Self::NoReplayResults => "requires observed previous experience for 1:1 replay",
        }
    }
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}
impl State {
    /// Execute the same frozen features and head used to issue a historical forecast.
    pub fn predict_action(&self, digest: &str, action: Action) -> Result<([f64; 2], f64)> {
        let head = self.versions.get(digest).ok_or("unknown saved head")?;
        require(
            head.feature_sha256 == hash(&self.features)?
                && head.provider == "emo.reference.action.energy-delta.v1",
            "unsupported feature or physical output profile",
        )?;
        let inputs = self.features.matrix[action.slot()];
        Ok((inputs, head.predict(inputs)))
    }

    pub fn new(setup: Setup, start: u64) -> Result<Self> {
        require(
            setup.fresh.agent != setup.replay.agent
                && setup.fresh.agent != setup.heldout.agent
                && setup.replay.agent != setup.heldout.agent,
            "partitions require three different source histories",
        )?;
        for s in [&setup.fresh, &setup.replay, &setup.heldout] {
            require(valid_id(&s.agent) && valid_id(&s.branch), "invalid scope")?;
        }
        let features = FeatureArtifact::fixed();
        let head = Head {
            feature_sha256: hash(&features)?,
            provider: "emo.reference.action.energy-delta.v1".into(),
            weights: [0.; 2],
            optimizer: Adam::default(),
        };
        let active = hash(&head)?;
        Ok(Self {
            setup,
            revision: 0,
            now_ms: start,
            last_training_ms: start,
            features,
            versions: BTreeMap::from([(active.clone(), head)]),
            active,
            forecasts: BTreeMap::new(),
            fresh: vec![],
            replay: vec![],
            heldout: vec![],
            replay_cursor: 0,
            candidate: None,
            candidates: BTreeMap::new(),
            decisions: vec![],
        })
    }
    /// The count/time trigger at the currently committed logical time.
    pub fn count_or_time_due(&self) -> bool {
        self.fresh.len() >= 32 || self.now_ms - self.last_training_ms >= 60_000
    }

    /// First unmet prerequisite for training on the current evidence and logical time.
    pub fn training_blocker(&self) -> Option<TrainingBlocker> {
        if self.candidate.is_some() {
            Some(TrainingBlocker::PendingCandidate)
        } else if self.fresh.is_empty() {
            Some(TrainingBlocker::NoFreshResults)
        } else if !self.count_or_time_due() {
            Some(TrainingBlocker::CountOrTimeGate)
        } else if self.replay.is_empty() {
            Some(TrainingBlocker::NoReplayResults)
        } else {
            None
        }
    }

    /// Whether Train can begin at this committed revision and its logical time.
    pub fn ready(&self) -> bool {
        self.training_blocker().is_none()
    }
    /// A false result is a byte-identical provider retry. No clock or revision is consumed.
    pub fn transition(&self, time: u64, event: &Event) -> Result<Option<Self>> {
        let mut next = self.clone();
        match event {
            Event::Issue { role, selected }
                if self
                    .forecasts
                    .get(&selected.frame)
                    .is_some_and(|p| p.role == *role && p.selection == *selected) =>
            {
                return Ok(None);
            }
            Event::Observe { role, result }
                if self
                    .forecasts
                    .get(&result.parent)
                    .is_some_and(|p| p.role == *role && p.result.as_ref() == Some(result)) =>
            {
                return Ok(None);
            }
            _ => {}
        }
        require(time >= self.now_ms, "logical clock regression")?;
        next.now_ms = time;
        next.revision = next.revision.checked_add(1).ok_or("revision overflow")?;
        match event {
            Event::Issue { role, selected: s } => {
                require(
                    &s.scope == self.setup.scope(*role)
                        && valid_hash(&s.frame)
                        && valid_id(&s.message)
                        && valid_id(&s.request)
                        && (*role != Role::Fresh || time == s.sim_ms)
                        && s.revision >= 2
                        && (0..=1000).contains(&s.before),
                    "invalid issued observation",
                )?;
                require(
                    !self.forecasts.values().any(|p| {
                        p.selection.frame == s.frame
                            || (p.selection.scope == s.scope
                                && (p.selection.message == s.message
                                    || p.selection.revision >= s.revision))
                    }),
                    "duplicate identity or stale selection",
                )?;
                let (f, forecast) = self.predict_action(&self.active, s.action)?;
                next.forecasts.insert(
                    s.frame.clone(),
                    Pending {
                        role: *role,
                        selection: s.clone(),
                        features: f,
                        forecast,
                        read_revision: self.revision,
                        read_model: self.active.clone(),
                        mask: None,
                        result: None,
                    },
                );
            }
            Event::Gap { selection, mask } => {
                let p = next
                    .forecasts
                    .get_mut(selection)
                    .ok_or("unknown selection")?;
                require(p.result.is_none(), "observed label already exists")?;
                if p.mask == Some(*mask) {
                    return Ok(None);
                }
                p.mask = Some(*mask);
            }
            Event::Observe { role, result: r } => {
                let p = next
                    .forecasts
                    .get_mut(&r.parent)
                    .ok_or("missing issued prediction")?;
                let s = &p.selection;
                require(
                    p.role == *role
                        && (*role != Role::Fresh || time >= r.sim_ms)
                        && r.scope == s.scope
                        && valid_hash(&r.frame)
                        && valid_hash(&r.input_sha256)
                        && r.frame != s.frame
                        && r.message == s.message
                        && r.request == s.request
                        && Some(r.revision) == s.revision.checked_add(1)
                        && r.input_id == format!("result.{}", s.request)
                        && r.sim_ms == s.sim_ms
                        && Some(r.sequence) == s.sequence.checked_add(1)
                        && (0..=1000).contains(&r.after),
                    "receipt does not match issued action/scope/sequence",
                )?;
                require(
                    p.result.is_none()
                        && !self.forecasts.values().any(|x| {
                            x.result.as_ref().is_some_and(|old| {
                                old.frame == r.frame
                                    || (old.scope == r.scope && old.input_id == r.input_id)
                            })
                        }),
                    "conflicting or duplicate outcome",
                )?;
                p.result = Some(r.clone());
                p.mask = None;
                match role {
                    Role::Fresh => &mut next.fresh,
                    Role::Replay => &mut next.replay,
                    Role::Heldout => &mut next.heldout,
                }
                .push(r.parent.clone());
            }
            Event::Tick => {}
            Event::Train => {
                next.make_candidate()?;
            }
            Event::Decide {
                candidate,
                base,
                allow_research,
            } => {
                require(
                    self.candidate.as_ref() == Some(candidate) && base == &self.active,
                    "stale or unknown candidate/base",
                )?;
                let c = &self.candidates[candidate];
                require(&c.base == base, "base artifact changed")?;
                let apply = *allow_research && c.evaluation.acceptable;
                if apply {
                    next.active = c.artifact.clone();
                }
                next.decisions.push(Adoption {
                    commit: next.revision,
                    sim_ms: time,
                    candidate: candidate.clone(),
                    prior: base.clone(),
                    after: next.active.clone(),
                    applied_in_research: apply,
                    research_application_requested: *allow_research,
                    evaluation_passed: c.evaluation.acceptable,
                });
                next.candidate = None;
            }
        }
        Ok(Some(next))
    }

    fn label(&self, id: &str) -> (&Pending, f64) {
        let p = &self.forecasts[id];
        (
            p,
            f64::from(p.result.as_ref().expect("observed partition").after - p.selection.before),
        )
    }
    fn make_candidate(&mut self) -> Result<()> {
        if let Some(blocker) = self.training_blocker() {
            return Err(blocker.message().into());
        }
        let take = self.fresh.len().min(32);
        let fresh: Vec<_> = self.fresh[..take].to_vec();
        let sample = |pool: &[String], offset: u64| {
            (0..32)
                .map(|i| {
                    pool[((offset % pool.len() as u64 + i) % pool.len() as u64) as usize].clone()
                })
                .collect::<Vec<_>>()
        };
        let new_draws = sample(&fresh, 0);
        let old_draws = sample(&self.replay, self.replay_cursor);
        self.replay_cursor = self
            .replay_cursor
            .checked_add(32)
            .ok_or("replay cursor exhausted")?;
        let prev = &self.versions[&self.active];
        let mut head = prev.clone();
        let mut grad = [0.; 2];
        for id in new_draws.iter().chain(&old_draws) {
            let (p, target) = self.label(id);
            let err = head.predict(p.features) - target;
            for (g, f) in grad.iter_mut().zip(p.features) {
                *g += err * f / 64.;
            }
        }
        let norm = f64::hypot(grad[0], grad[1]).max(1.);
        head.optimizer.step += 1;
        for (i, g) in grad.into_iter().enumerate() {
            let g = g / norm;
            let o = &mut head.optimizer;
            o.first[i] = 0.9 * o.first[i] + 0.1 * g;
            o.second[i] = 0.999 * o.second[i] + 0.001 * g * g;
            let m = o.first[i] / (1. - 0.9_f64.powf(o.step as f64));
            let v = o.second[i] / (1. - 0.999_f64.powf(o.step as f64));
            head.weights[i] -= 0.0001 * m / (v.sqrt() + 1e-8);
        }
        let mut count = [0; 2];
        let mut before = [0.; 2];
        let mut after = [0.; 2];
        for id in &self.heldout {
            let (p, y) = self.label(id);
            let i = p.selection.action.slot();
            count[i] += 1;
            before[i] += (prev.predict(p.features) - y).abs();
            after[i] += (head.predict(p.features) - y).abs();
        }
        let mae = |loss: [f64; 2]| {
            std::array::from_fn(|i| (count[i] > 0).then(|| loss[i] / count[i] as f64))
        };
        let evaluation = Evaluation {
            per_action_count: count,
            incumbent_mae: mae(before),
            candidate_mae: mae(after),
            acceptable: count.iter().all(|&n| n > 0)
                && after.iter().zip(before).all(|(a, b)| *a <= b)
                && after.iter().sum::<f64>() < before.iter().sum::<f64>(),
        };
        let artifact = hash(&head)?;
        let c = Candidate {
            base: self.active.clone(),
            artifact: artifact.clone(),
            created: self.revision,
            fresh: new_draws,
            replay: old_draws,
            heldout: self.heldout.clone(),
            evaluation,
        };
        let id = hash(&c)?;
        self.versions.insert(artifact, head);
        self.candidates.insert(id.clone(), c);
        self.candidate = Some(id);
        self.replay.extend(self.fresh.drain(..take));
        self.last_training_ms = self.now_ms;
        Ok(())
    }
}
