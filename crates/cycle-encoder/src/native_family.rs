//! Prospective validation-only environments. Neither family has a training-data Spec.
use crate::{Result, SourceKey, Verified, digest, sha, source::History};
use emo_training_data::{
    Action, Forecast, HORIZONS, Notice, Observation, Promise, Row, Scene, Teacher,
};
use serde::{Deserialize, Serialize};

pub const LIFE_TICKS: u64 = 216000;
pub const ORIGINS: u64 = 12000;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    FerryPantryV1,
    RelayWorkshopV1,
}
pub const FAMILIES: [Family; 2] = [Family::FerryPantryV1, Family::RelayWorkshopV1];
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Rules {
    pub period: u64,
    pub scene_ends: [u64; 3],
    pub delivery: u64,
    pub allotment: u16,
    pub initial_stock: u16,
    pub meal_gain: u16,
    pub depletion: u16,
    pub recovery: u16,
    pub effort: u16,
    pub reply_delay: u64,
    pub offer: u64,
    pub deadline: u64,
}
impl Family {
    pub fn rules(self) -> Rules {
        match self {
            Self::FerryPantryV1 => Rules {
                period: 1200,
                scene_ends: [300, 800, 1000],
                delivery: 310,
                allotment: 36,
                initial_stock: 24,
                meal_gain: 21,
                depletion: 2,
                recovery: 9,
                effort: 3,
                reply_delay: 17,
                offer: 325,
                deadline: 120,
            },
            Self::RelayWorkshopV1 => Rules {
                period: 1020,
                scene_ends: [180, 420, 600],
                delivery: 650,
                allotment: 24,
                initial_stock: 30,
                meal_gain: 17,
                depletion: 1,
                recovery: 17,
                effort: 5,
                reply_delay: 39,
                offer: 631,
                deadline: 155,
            },
        }
    }
    pub fn seed(self) -> u64 {
        match self {
            Self::FerryPantryV1 => 721215,
            Self::RelayWorkshopV1 => 721216,
        }
    }
    pub fn fingerprint(self) -> String {
        digest(&(
            "native_c040_validation_rule.v1",
            self,
            self.rules(),
            sha(include_bytes!("native_family.rs")),
        ))
    }
    fn scene(self, p: u64) -> Scene {
        let [a, b, c] = self.rules().scene_ends;
        if p < a {
            return Scene::Work;
        }
        match self {
            Self::FerryPantryV1 => {
                if p < b {
                    Scene::Shared
                } else if p < c {
                    Scene::Explore
                } else {
                    Scene::Recovery
                }
            }
            Self::RelayWorkshopV1 => {
                if p < b {
                    Scene::Uncertain
                } else if p < c {
                    Scene::Recovery
                } else {
                    Scene::Shared
                }
            }
        }
    }
}
#[derive(Clone)]
struct World {
    family: Family,
    tick: u64,
    rng: u64,
    food: u16,
    fatigue: u16,
    stock: u16,
    progress: u16,
    epoch: u32,
    seen_food: Option<u16>,
    seen_fatigue: Option<u16>,
    notice: Option<Notice>,
    pending: Option<(u64, bool, bool)>,
    replies: u32,
    shared: u32,
    supply_answer: bool,
    offered_at_shared: Option<u32>,
    promise: Option<Promise>,
}
impl World {
    fn new(family: Family) -> Self {
        Self {
            family,
            tick: 0,
            rng: family.seed(),
            food: 680,
            fatigue: 260,
            stock: family.rules().initial_stock,
            progress: 0,
            epoch: 0,
            seen_food: None,
            seen_fatigue: None,
            notice: None,
            pending: None,
            replies: 0,
            shared: 0,
            supply_answer: false,
            offered_at_shared: None,
            promise: None,
        }
    }
    fn next(&mut self) -> Observation {
        let r = self.family.rules();
        let phase = self.tick % r.period;
        self.tick += 1;
        // Fixed SplitMix64 sequence; noise is private to the simulated environment.
        self.rng = self.rng.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        let noise = z ^ (z >> 31);
        let scene = self.family.scene(phase);
        let visible = scene != Scene::Uncertain || noise.is_multiple_of(3);
        let action = if self.seen_food.is_some_and(|v| v < 430) && !self.tick.is_multiple_of(3) {
            Action::Eat
        } else if self.seen_fatigue.is_some_and(|v| v > 730) {
            Action::Rest
        } else {
            match scene {
                Scene::Work => Action::Work,
                Scene::Shared => Action::Cooperate,
                Scene::Explore => Action::Explore,
                Scene::Uncertain => Action::Ask,
                Scene::Recovery => {
                    if phase % 80 < 30 {
                        Action::Eat
                    } else {
                        Action::Rest
                    }
                }
            }
        };
        let accepted = !noise.is_multiple_of(19);
        if phase == r.delivery {
            if self.family == Family::FerryPantryV1 || self.supply_answer {
                self.stock = (self.stock + r.allotment).min(60);
            }
            self.supply_answer = false;
        }
        let mut task = None;
        if self.tick.is_multiple_of(10) {
            self.food = self.food.saturating_sub(r.depletion);
            if accepted {
                match action {
                    Action::Eat if self.stock > 0 => {
                        self.stock -= 1;
                        self.food = (self.food + r.meal_gain).min(1000);
                    }
                    Action::Rest => self.fatigue = self.fatigue.saturating_sub(r.recovery),
                    Action::Work | Action::Cooperate => {
                        self.fatigue = (self.fatigue + r.effort).min(1000);
                        let completed = !(noise >> 10).is_multiple_of(5);
                        if completed {
                            self.progress += 1;
                            if self.progress > 1000 {
                                self.epoch += 1;
                                self.progress = 0;
                            }
                        }
                        if visible && noise & 128 != 0 {
                            task = Some(completed);
                        }
                    }
                    Action::Explore | Action::Ask => self.fatigue = (self.fatigue + 1).min(1000),
                    Action::Eat => {}
                }
            }
        }
        let mut response = None;
        if let Some((due, answer, completed_joint_task)) = self.pending
            && due == self.tick
        {
            self.pending = None;
            if visible {
                response = Some(answer);
                self.replies += 1;
                self.supply_answer |= answer;
                if answer && completed_joint_task {
                    self.shared += 1;
                }
            }
        }
        let eligible = match self.family {
            Family::FerryPantryV1 => action == Action::Cooperate,
            Family::RelayWorkshopV1 => matches!(action, Action::Cooperate | Action::Ask),
        };
        if self.pending.is_none() && accepted && eligible && self.tick.is_multiple_of(10) {
            let answer = match self.family {
                Family::FerryPantryV1 => phase % 100 < 75,
                Family::RelayWorkshopV1 => phase % 130 >= 35,
            };
            self.pending = Some((
                self.tick + r.reply_delay,
                answer,
                action == Action::Cooperate && task == Some(true),
            ));
        }
        let mut event = None;
        if phase == r.offer {
            self.offered_at_shared = Some(self.shared);
            event = Some(Promise::Awaiting);
        } else if phase == r.offer + r.deadline
            && let Some(base) = self.offered_at_shared.take()
            && visible
            && noise & 8 != 0
        {
            event = Some(if self.shared > base {
                Promise::Kept
            } else {
                Promise::Missed
            });
        }
        if event.is_some() {
            self.promise = event;
        }
        let notice = if phase == 200 && visible {
            Some(Notice::SawRiver)
        } else {
            None
        };
        if notice.is_some() {
            self.notice = notice;
        }
        let nutrition = (noise & 15 != 0).then_some(self.food);
        let fatigue = ((noise >> 4) & 15 != 0).then_some(self.fatigue);
        if nutrition.is_some() {
            self.seen_food = nutrition;
        }
        if fatigue.is_some() {
            self.seen_fatigue = fatigue;
        }
        let project_visible = visible && noise & 64 != 0;
        Observation {
            scene,
            nutrition,
            fatigue,
            project_progress: project_visible.then_some(self.progress),
            known_promise: self.promise,
            observed_promise_event: event,
            notice,
            last_notice: self.notice,
            project_epoch: project_visible.then_some(self.epoch),
            partner_response: response,
            task_succeeded: task,
            action,
            receipt: (noise & 32 != 0).then_some(accepted),
            observed_shared_completions: self.shared,
            observed_replies: self.replies,
        }
    }
}

pub struct ValidationRows {
    input: World,
    ahead: [World; 5],
    ticks: u64,
    history: History,
    rules: String,
}
impl ValidationRows {
    pub fn new(family: Family) -> Self {
        Self::with_duration(family, LIFE_TICKS)
    }
    fn with_duration(family: Family, ticks: u64) -> Self {
        let input = World::new(family);
        let ahead = std::array::from_fn(|i| {
            let mut w = input.clone();
            for _ in 0..HORIZONS[i].min(ticks) {
                w.next();
            }
            w
        });
        let rules = family.fingerprint();
        let history = History::native_validation(&rules, family.seed());
        Self {
            input,
            ahead,
            ticks,
            history,
            rules,
        }
    }
}
impl Iterator for ValidationRows {
    type Item = Result<(Row, Verified)>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.input.tick >= self.ticks {
            return None;
        }
        let obs = self.input.next();
        let tick = self.input.tick;
        let family = self.input.family;
        let key = SourceKey::C040NativeValidationV1 {
            family,
            seed: family.seed(),
            rule_sha256: self.rules.clone(),
            tick,
        };
        // The history encoder has only this origin's ordinary observation.
        let verified = self.history.observe(tick, tick * 100, &obs).map(|mut v| {
            v.0.source = key;
            v
        });
        let future = std::array::from_fn(|j| {
            let offset_ticks = HORIZONS[j];
            let observed =
                (tick + offset_ticks <= self.ticks).then(|| Teacher::from(self.ahead[j].next()));
            Forecast {
                offset_ticks,
                observed,
            }
        });
        Some(verified.map(|v| {
            (
                Row {
                    tick,
                    sim_ms: tick * 100,
                    mid_update: tick.is_multiple_of(10),
                    slow_update: tick.is_multiple_of(600),
                    input: obs,
                    future,
                },
                v,
            )
        }))
    }
}
pub(crate) fn verify_origin(family: Family, seed: u64, rules: &str, tick: u64) -> Result<Verified> {
    if seed != family.seed() || rules != family.fingerprint() || !(1..=LIFE_TICKS).contains(&tick) {
        return Err("wrong native validation family, rules, seed or origin".into());
    }
    // Rebuild only the participant's causal prefix; teachers are unnecessary for verification.
    let mut world = World::new(family);
    let mut history = History::native_validation(rules, seed);
    for t in 1..=tick {
        let obs = world.next();
        let mut v = history.observe(t, t * 100, &obs)?;
        if t == tick {
            v.0.source = SourceKey::C040NativeValidationV1 {
                family,
                seed,
                rule_sha256: rules.into(),
                tick,
            };
            return Ok(v);
        }
    }
    Err("empty origin".into())
}

#[cfg(test)]
#[path = "native_family_tests.rs"]
mod tests;
