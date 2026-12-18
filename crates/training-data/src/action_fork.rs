//! T09a's prospective simulation, kept separate from the registered teacher stream.
//! Both use the same observation types. Its explicit request is applied before acceptance.
use crate::{Action, Kind, Notice, Observation, Promise, Scene, Spec};
use serde::{Deserialize, Serialize};
fn scene_bucket(b: u32) -> Scene {
    match b % 20 {
        0..=6 => Scene::Work,
        7..=11 => Scene::Shared,
        12..=15 => Scene::Uncertain,
        16..=17 => Scene::Explore,
        _ => Scene::Recovery,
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
    fn step(&mut self, s: Spec, request: Option<Action>) -> Observation {
        self.tick += 1;
        self.rng = self.rng.wrapping_add(0x9e3779b97f4a7c15);
        let noise = mix(self.rng);
        let family = u64::from(s.family());
        let segment = (self.tick - 1) / 1200;
        let scene = match s.kind {
            Kind::Short => scene_bucket(s.history / 10),
            Kind::Long => scene_bucket(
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
