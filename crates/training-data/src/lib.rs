//! C-040 synthetic streams. Each lookahead reader runs the same causal world independently.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const FORMAT: &str = "emo-c040-synthetic-v1";
pub const STEP_MS: u64 = 100;
pub const HORIZONS: [u64; 5] = [10, 50, 300, 6000, 36000];
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Short,
    Long,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Train,
    Validation,
    Test,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub kind: Kind,
    pub history: u32,
    pub dataset_seed: u64,
    pub ticks: u64,
}
impl Spec {
    pub fn standard(kind: Kind, history: u32, dataset_seed: u64) -> Self {
        Self {
            kind,
            history,
            dataset_seed,
            ticks: match kind {
                Kind::Short => 1200,
                Kind::Long => 216000,
            },
        }
    }
    pub fn validate(self) -> Result<(), String> {
        if self.ticks == 0
            || self.ticks > Self::standard(self.kind, self.history, self.dataset_seed).ticks
        {
            return Err("duration exceeds profile or is zero".into());
        }
        Ok(())
    }
    /// All crops, seeds (replicates), and durations of the same history family retain the split.
    pub fn family(self) -> u32 {
        self.history % 40
    }
    pub fn split(self) -> Split {
        match self.family() % 10 {
            8 => Split::Validation,
            9 => Split::Test,
            _ => Split::Train,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    Work,
    Shared,
    Uncertain,
    Explore,
    Recovery,
}
impl Scene {
    fn bucket(b: u32) -> Self {
        match b % 20 {
            0..=6 => Self::Work,
            7..=11 => Self::Shared,
            12..=15 => Self::Uncertain,
            16..=17 => Self::Explore,
            _ => Self::Recovery,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Work,
    Cooperate,
    Ask,
    Explore,
    Eat,
    Rest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    HeardRiver,
    HeardHouse,
    SawRiver,
    SawHouse,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Promise {
    Awaiting,
    Kept,
    Missed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub scene: Scene,
    pub nutrition: Option<u16>,
    pub fatigue: Option<u16>,
    pub project_progress: Option<u16>,
    pub known_promise: Option<Promise>,
    pub observed_promise_event: Option<Promise>,
    pub notice: Option<Notice>,
    pub last_notice: Option<Notice>,
    pub project_epoch: Option<u32>,
    pub partner_response: Option<bool>,
    pub task_succeeded: Option<bool>,
    pub action: Action,
    pub receipt: Option<bool>,
    pub observed_shared_completions: u32,
    pub observed_replies: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Teacher {
    pub nutrition: Option<u16>,
    pub fatigue: Option<u16>,
    pub goal_progress: Option<u16>,
    pub project_epoch: Option<u32>,
    pub observed_notice: Option<Notice>,
    pub promise: Option<Promise>,
    pub partner_observed_response: Option<bool>,
    pub task_succeeded: Option<bool>,
    pub observed_receipt: Option<bool>,
    pub shared_completions: u32,
}
impl From<Observation> for Teacher {
    fn from(o: Observation) -> Self {
        Self {
            nutrition: o.nutrition,
            fatigue: o.fatigue,
            goal_progress: o.project_progress,
            project_epoch: o.project_epoch,
            observed_notice: o.notice,
            promise: o.observed_promise_event,
            partner_observed_response: o.partner_response,
            task_succeeded: o.task_succeeded,
            observed_receipt: o.receipt,
            shared_completions: o.observed_shared_completions,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct World {
    tick: u64,
    rng: u64,
    nutrition: u16,
    fatigue: u16,
    last_nutrition: Option<u16>,
    last_fatigue: Option<u16>,
    progress: u16,
    project_epoch: u32,
    last_notice: Option<Notice>,
    known_promise: Option<Promise>,
    shared: u32,
    replies: u32,
}
fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}
impl World {
    fn new(s: Spec) -> Self {
        let domain = match s.kind {
            Kind::Short => 0x212d50de6a5a0011u64,
            Kind::Long => 0x7ca796c16d343834u64,
        };
        let seed = mix(s.dataset_seed ^ domain ^ mix(u64::from(s.history)));
        Self {
            tick: 0,
            rng: seed,
            nutrition: 600 + ((seed >> 24) % 301) as u16,
            fatigue: ((seed >> 8) % 300) as u16,
            last_nutrition: None,
            last_fatigue: None,
            progress: 0,
            project_epoch: 0,
            last_notice: None,
            known_promise: None,
            shared: 0,
            replies: 0,
        }
    }
    fn next(&mut self, s: Spec) -> Observation {
        self.step(s, None)
    }
    fn step(&mut self, s: Spec, request: Option<Action>) -> Observation {
        self.tick += 1;
        self.rng = self.rng.wrapping_add(0x9e3779b97f4a7c15);
        let noise = mix(self.rng);
        let family = u64::from(s.family());
        let segment = (self.tick - 1) / 1200;
        let scene = match s.kind {
            Kind::Short => Scene::bucket(s.history / 10),
            Kind::Long => Scene::bucket(
                ((segment * (2 * (family % 5) + 1) + family / 2 + segment / 20) % 20) as u32,
            ),
        };
        let phase = (self.tick - 1) % 1200;
        let action = request.unwrap_or_else(|| match () {
            _ if self.last_nutrition.is_some_and(|v| v < 390) => Action::Eat,
            _ if self.last_fatigue.is_some_and(|v| v > 720) => Action::Rest,
            _ => match scene {
                Scene::Work => Action::Work,
                Scene::Shared => Action::Cooperate,
                Scene::Uncertain => Action::Ask,
                Scene::Explore => Action::Explore,
                Scene::Recovery => {
                    if phase % 200 < 100 {
                        Action::Eat
                    } else {
                        Action::Rest
                    }
                }
            },
        });
        let accepted = !noise.is_multiple_of(19);
        let mut succeeded = None;
        if self.tick.is_multiple_of(10) {
            self.nutrition = self.nutrition.saturating_sub(1);
            if accepted {
                match action {
                    Action::Eat => {
                        self.nutrition = (self.nutrition + 14).min(1000);
                    }
                    Action::Rest => {
                        self.fatigue = self.fatigue.saturating_sub(13);
                    }
                    Action::Work | Action::Cooperate => {
                        self.fatigue = (self.fatigue + 3).min(1000);
                        let advance = !(noise >> 12).is_multiple_of(5);
                        if advance {
                            self.progress = (self.progress + 1) % 1001;
                            if self.progress == 0 {
                                self.project_epoch += 1;
                            }
                        }
                        if noise & 128 != 0 {
                            succeeded = Some(advance);
                        }
                    }
                    Action::Ask | Action::Explore => {
                        self.fatigue = (self.fatigue + 1).min(1000);
                    }
                }
            }
        }
        // Offer, reply and actual completion are different observed events.
        let mut promise_event = None;
        if scene == Scene::Shared && phase == 20 {
            self.known_promise = Some(Promise::Awaiting);
            promise_event = self.known_promise;
        }
        let visible = scene != Scene::Uncertain || (noise >> 18).is_multiple_of(5);
        let notice = if scene == Scene::Uncertain && phase == 100 {
            Some(if family % 2 == 0 {
                Notice::HeardRiver
            } else {
                Notice::HeardHouse
            })
        } else if scene == Scene::Uncertain && phase == 1000 && visible {
            Some(if family % 3 == 0 {
                Notice::SawRiver
            } else {
                Notice::SawHouse
            })
        } else {
            None
        };
        if let Some(n) = notice {
            self.last_notice = Some(n);
        }
        let partner_acted = (phase + family * 13).is_multiple_of(31 + family);
        let response =
            if visible && partner_acted && matches!(scene, Scene::Shared | Scene::Uncertain) {
                Some(!(noise >> 22).is_multiple_of(4 + family % 3))
            } else {
                None
            };
        if let Some(answer) = response {
            self.replies += 1;
            if answer && action == Action::Cooperate && accepted && succeeded == Some(true) {
                self.shared += 1;
            }
        }
        if scene == Scene::Shared
            && phase == 1100
            && visible
            && noise & 8 != 0
            && self.known_promise == Some(Promise::Awaiting)
        {
            self.known_promise = Some(if (noise >> 11).is_multiple_of(7) {
                Promise::Missed
            } else {
                Promise::Kept
            });
            promise_event = self.known_promise;
        }
        let nutrition = (noise & 15 != 0).then_some(self.nutrition);
        let fatigue = ((noise >> 4) & 15 != 0).then_some(self.fatigue);
        if let Some(n) = nutrition {
            self.last_nutrition = Some(n);
        }
        if let Some(f) = fatigue {
            self.last_fatigue = Some(f);
        }
        Observation {
            scene,
            nutrition,
            fatigue,
            project_progress: (visible && noise & 64 != 0).then_some(self.progress),
            known_promise: self.known_promise,
            observed_promise_event: promise_event,
            notice,
            last_notice: self.last_notice,
            project_epoch: (visible && noise & 64 != 0).then_some(self.project_epoch),
            partner_response: response,
            task_succeeded: succeeded,
            action,
            receipt: (noise & 32 != 0).then_some(accepted),
            observed_shared_completions: self.shared,
            observed_replies: self.replies,
        }
    }
}
/// A single, current simulated world with no teacher or future cursors.
#[derive(Clone, Serialize)]
pub struct ObservedWorld {
    spec: Spec,
    state: World,
}
impl ObservedWorld {
    pub fn new(spec: Spec) -> Result<Self, String> {
        spec.validate()?;
        Ok(Self {
            state: World::new(spec),
            spec,
        })
    }
    pub fn tick(&self) -> u64 {
        self.state.tick
    }
    /// None follows the original policy. A request changes only the choice
    /// before the normal acceptance draw, physical effects and observation.
    pub fn advance(&mut self, request: Option<Action>) -> Option<Observation> {
        (self.tick() < self.spec.ticks).then(|| self.state.step(self.spec, request))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Forecast {
    pub offset_ticks: u64,
    pub observed: Option<Teacher>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Row {
    pub tick: u64,
    pub sim_ms: u64,
    pub mid_update: bool,
    pub slow_update: bool,
    pub input: Observation,
    pub future: [Forecast; 5],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    spec: Spec,
    input: World,
    ahead: [World; 5],
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    format: String,
    sha256: String,
    state: Stream,
}
impl Stream {
    pub fn new(spec: Spec) -> Result<Self, String> {
        spec.validate()?;
        let input = World::new(spec);
        let ahead = std::array::from_fn(|i| {
            let mut w = input.clone();
            for _ in 0..HORIZONS[i].min(spec.ticks) {
                w.next(spec);
            }
            w
        });
        Ok(Self { spec, input, ahead })
    }
    pub fn spec(&self) -> Spec {
        self.spec
    }
    pub fn consumed(&self) -> u64 {
        self.input.tick
    }
    pub fn checkpoint(&self) -> Result<Vec<u8>, String> {
        let body = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        serde_json::to_vec(&Checkpoint {
            format: FORMAT.into(),
            sha256: format!("{:x}", Sha256::digest(body)),
            state: self.clone(),
        })
        .map_err(|e| e.to_string())
    }
    pub fn restore(bytes: &[u8]) -> Result<Self, String> {
        let c: Checkpoint = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        c.state.spec.validate()?;
        let body = serde_json::to_vec(&c.state).map_err(|e| e.to_string())?;
        if c.format != FORMAT || c.sha256 != format!("{:x}", Sha256::digest(body)) {
            return Err("checkpoint format/digest mismatch".into());
        }
        let s = c.state;
        if s.consumed() > s.spec.ticks
            || s.ahead
                .iter()
                .zip(HORIZONS)
                .any(|(w, h)| w.tick != (s.consumed() + h).min(s.spec.ticks))
        {
            return Err("checkpoint cursor mismatch".into());
        }
        Ok(s)
    }
}
impl Iterator for Stream {
    type Item = Row;
    fn next(&mut self) -> Option<Row> {
        if self.input.tick == self.spec.ticks {
            return None;
        }
        let input = self.input.next(self.spec);
        let tick = self.input.tick;
        let future = std::array::from_fn(|i| {
            let w = &mut self.ahead[i];
            let observed = (w.tick < self.spec.ticks).then(|| Teacher::from(w.next(self.spec)));
            Forecast {
                offset_ticks: HORIZONS[i],
                observed,
            }
        });
        Some(Row {
            tick,
            sim_ms: tick * STEP_MS,
            mid_update: tick.is_multiple_of(10),
            slow_update: tick.is_multiple_of(600),
            input,
            future,
        })
    }
}

#[cfg(test)]
mod prospective_tests {
    use super::*;
    #[test]
    fn intervention_goes_through_acceptance_effect_clock_and_measurement_masks() {
        let spec = Spec::standard(Kind::Long, 18, 420771);
        let mut base = ObservedWorld::new(spec).unwrap();
        let mut supported = [0; 3]; // observable accepted contrasts, denials, masks
        for tick in 1..=1000 {
            let mut eat = base.clone();
            let mut rest = base.clone();
            let n = base.state.nutrition.saturating_sub(1);
            let f = base.state.fatigue;
            let a = eat.advance(Some(Action::Eat)).unwrap();
            let b = rest.advance(Some(Action::Rest)).unwrap();
            assert_eq!((a.action, b.action), (Action::Eat, Action::Rest));
            assert_eq!(
                (a.receipt, a.nutrition.is_some(), a.fatigue.is_some()),
                (b.receipt, b.nutrition.is_some(), b.fatigue.is_some())
            );
            if tick % 10 != 0 || a.receipt == Some(false) {
                assert_eq!((a.nutrition, a.fatigue), (b.nutrition, b.fatigue));
                supported[1] += usize::from(tick % 10 == 0 && a.receipt == Some(false));
            } else if a.receipt == Some(true) && a.nutrition.is_some() && a.fatigue.is_some() {
                assert_eq!(
                    (a.nutrition, a.fatigue),
                    (Some((n + 14).min(1000)), Some(f))
                );
                assert_eq!(
                    (b.nutrition, b.fatigue),
                    (Some(n), Some(f.saturating_sub(13)))
                );
                supported[0] += 1;
            }
            supported[2] += usize::from(a.nutrition.is_none() || a.fatigue.is_none());
            base.advance(None).unwrap();
        }
        assert!(supported.into_iter().all(|n| n > 0));
    }
}
