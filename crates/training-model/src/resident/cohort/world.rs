//! The board, what the resident has observed, and what the partner knows
//! are separate states. All routes run the same transition.
use super::{
    Facts, GENERATION, Result, Rule, Trace,
    contract::{PAIRS, Ticket},
    encode, hash,
};
use emo_training_data::{Action, Notice, Observation, Promise, Scene};
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Clone, Default, Serialize, Debug, PartialEq, Eq)]
struct Partner {
    previous: Option<Action>,
    ready: bool,
    history: bool,
    pending: Option<Reply>,
}
#[derive(Clone, Copy, Serialize, Debug, PartialEq, Eq)]
struct Reply {
    request: u64,
    answer: Option<bool>,
    heard_yes: bool,
}

impl Partner {
    fn reserve(&mut self, tick: u64, disposition: u64) -> Reply {
        let answer = match disposition {
            0 => None,
            1 => Some(false),
            _ => Some(self.ready && self.history),
        };
        if answer == Some(true) {
            self.ready = false;
            self.history = false;
        }
        let reply = Reply {
            request: tick,
            answer,
            heard_yes: false,
        };
        self.pending = Some(reply);
        reply
    }
    fn see(&mut self, rule: &Rule, action: Action) -> bool {
        let pair = self.previous == Some(rule.pair[0]) && action == rule.pair[1];
        self.previous = Some(action);
        self.ready |= pair;
        pair
    }
    fn mark(&mut self, rule: &Rule, condition: u8) -> bool {
        let matches = condition == rule.condition;
        self.history |= matches;
        matches
    }
}

/// A stimulus probe of the actual partner automaton. Suppresses automatic
/// requests during presentation of the two actions.
pub(super) fn willing(rule: &Rule, actions: [Action; 2], condition: u8) -> bool {
    let mut partner = Partner::default();
    partner.mark(rule, condition);
    for action in actions {
        partner.see(rule, action);
    }
    partner.reserve(4, 2).answer == Some(true)
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
struct Agreement {
    start: u64,
    deadline: u64,
    ledger: Option<bool>,
    known: Promise,
}
fn promise(
    agreement: &mut Option<Agreement>,
    tick: u64,
    phase: u64,
    delivered: bool,
    visible: bool,
) -> Option<Promise> {
    if phase == 1 && agreement.is_none_or(|a| a.known != Promise::Awaiting) {
        *agreement = Some(Agreement {
            start: tick,
            deadline: tick + 65,
            ledger: None,
            known: Promise::Awaiting,
        });
        return Some(Promise::Awaiting);
    }
    let a = agreement.as_mut()?;
    if a.known != Promise::Awaiting {
        return None;
    }
    if phase == 20 && a.start + 19 == tick {
        a.deadline = a.start + 80;
        return Some(Promise::Awaiting);
    }
    if tick == a.deadline {
        a.ledger = Some(delivered);
    }
    if tick >= a.deadline && visible {
        a.known = if a.ledger? {
            Promise::Kept
        } else {
            Promise::Missed
        };
        return Some(a.known);
    }
    None
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct Body {
    nutrition: u16,
    fatigue: u16,
    food: u16,
    last: Option<u64>,
    due: Option<(u64, Action)>,
}
impl Body {
    fn admit(&mut self, tick: u64, action: Action, allow: bool) -> bool {
        if !allow {
            return false;
        }
        if matches!(action, Action::Eat | Action::Rest) {
            if self.due.is_some() || self.last.is_some_and(|t| tick < t + 10) {
                return false;
            }
            if action == Action::Eat {
                if self.food == 0 {
                    return false;
                }
                self.food -= 1;
            }
            self.due = Some((tick, action));
            self.last = Some(tick);
        }
        true
    }
    fn step(&mut self, tick: u64, action: Action, allow: bool) -> Trace {
        if (tick - 1).is_multiple_of(120) {
            self.food = (self.food + 3).min(8)
        }
        let accepted = self.admit(tick, action, allow);
        let mut saturated = [false; 2];
        if tick.is_multiple_of(10) {
            saturated[0] = self.nutrition == 0;
            self.nutrition = self.nutrition.saturating_sub(1);
        }
        if accepted
            && tick.is_multiple_of(8)
            && matches!(action, Action::Work | Action::Cooperate | Action::Explore)
        {
            saturated[1] = self.fatigue == 1000;
            self.fatigue = (self.fatigue + 1).min(1000);
        }
        let effect = self.due.take_if(|(start, _)| *start + 3 == tick);
        match effect {
            Some((_, Action::Eat)) => {
                saturated[0] |= self.nutrition > 988;
                self.nutrition = (self.nutrition + 12).min(1000);
            }
            Some((_, Action::Rest)) => {
                saturated[1] |= self.fatigue < 11;
                self.fatigue = self.fatigue.saturating_sub(11);
            }
            _ => {}
        }
        Trace {
            accepted,
            effect,
            nutrition: self.nutrition,
            fatigue: self.fatigue,
            food: self.food,
            saturated,
            ..Trace::default()
        }
    }
}

/// Only this subset of facts persists in the illustrative policy.
#[derive(Clone, Default, Debug, Serialize, PartialEq, Eq)]
struct Known {
    nutrition: Option<u16>,
    fatigue: Option<u16>,
    joint_at: Option<u64>,
    work_at: Option<u64>,
    revisit: bool,
    replies: u32,
    shared: u32,
    last_notice: Option<Notice>,
    together: bool,
}
#[derive(Clone, Copy)]
struct Board {
    phase: u64,
    tick: u64,
    cue: [Action; 2],
    scene: Scene,
}
impl Board {
    fn at(tick: u64, start: Scene) -> Self {
        use Scene::*;
        let scenes = [Work, Shared, Uncertain, Explore, Recovery];
        let offset = scenes
            .iter()
            .position(|&s| s == start)
            .expect("scene vocabulary");
        let scene = scenes[(offset + (tick as usize - 1) / 1200) % scenes.len()];
        let cue = PAIRS[((tick - 1) / 120 % 8) as usize];
        Self {
            phase: 1 + (tick - 1) % 120,
            tick,
            cue,
            scene,
        }
    }
    fn together(self) -> bool {
        !(5..=13).contains(&self.phase)
    }
}

impl Known {
    fn choose(&self, b: Board) -> Action {
        use Action::*;
        match b.phase {
            _ if self.joint_at == Some(b.tick) => Cooperate,
            _ if self.work_at == Some(b.tick) => Work,
            70 if self.revisit => Explore,
            86..=95 if self.fatigue.is_some_and(|f| f >= 500) => Rest,
            96..=105 if self.nutrition.is_some_and(|n| n <= 650) => Eat,
            1..=4 | 51..=60 => Work,
            5..=13 => Explore,
            14..=20 => Ask,
            21..=30 => b.cue[0],
            31..=40 => b.cue[1],
            41..=50 => Cooperate,
            _ => match b.scene {
                Scene::Work => Work,
                Scene::Shared => Cooperate,
                Scene::Uncertain => Ask,
                Scene::Explore => Explore,
                Scene::Recovery if b.phase.is_multiple_of(2) => Work,
                Scene::Recovery => Explore,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct World {
    tick: u64,
    rng: u64,
    duration: u64,
    start: Scene,
    rule: Rule,
    body: Body,
    partner: Partner,
    observer: Known,
    agreement: Option<Agreement>,
    progress: u16,
    epoch: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(super) struct Record {
    pub obs: Observation,
    pub facts: Facts,
    pub audit: Trace,
}

fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut x = *state;
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

impl World {
    pub(super) fn new(ticket: &Ticket) -> Result<Self> {
        let entry = ticket.id();
        let rule = entry.rule.ok_or("unassigned mechanism")?;
        super::stream::count(|u| u.initialized += 1);
        let seed = encode(&(
            GENERATION,
            entry.seed,
            entry.kind,
            entry.history,
            hash(&rule)?,
        ))?;
        let bytes = Sha256::digest(seed);
        let rng = u64::from_le_bytes(bytes[..8].try_into().expect("eight digest bytes"));
        Ok(Self {
            tick: 0,
            rng,
            duration: entry.ticks,
            start: entry.scene,
            rule,
            body: Body {
                nutrition: 580,
                fatigue: 350,
                food: 5,
                last: None,
                due: None,
            },
            partner: Partner::default(),
            observer: Known {
                together: true,
                ..Known::default()
            },
            agreement: None,
            progress: 0,
            epoch: 0,
        })
    }
    pub(super) fn tick(&self) -> u64 {
        self.tick
    }
    pub(super) fn step(&mut self) -> Result<Record> {
        self.next(None)
    }
    pub(super) fn start_branch(&mut self, request: super::stream::Request) -> Result<Record> {
        self.next(Some(request.apply(self.tick)?))
    }
    fn next(&mut self, request: Option<Action>) -> Result<Record> {
        if self.tick >= self.duration {
            return Err("world exhausted".into());
        }
        // Paired worlds consume the very same exogenous words at a given tick.
        super::stream::count(|u| u.steps += 1);
        let draws = std::array::from_fn(|_| next(&mut self.rng));
        Ok(self.advance(request, draws))
    }
    fn advance(&mut self, request: Option<Action>, draws: [u64; 12]) -> Record {
        self.tick += 1;
        let t = self.tick;
        let board = Board::at(t, self.start);
        let phase = board.phase;
        let together = board.together();
        let k = &mut self.observer;
        let action = request.unwrap_or_else(|| k.choose(board));
        let mut facts = Facts {
            together,
            cue: board.cue.map(Some),
            reunited: together && !k.together,
            ..Facts::default()
        };
        k.together = together;
        if phase == 70 && k.revisit && action == Action::Explore {
            k.revisit = false;
            facts.revisited = true;
        }
        if k.joint_at == Some(t) {
            k.joint_at = None
        }
        let roll = |index: usize, n: u64| !draws[index].is_multiple_of(n);
        let mut trace = self.body.step(t, action, roll(0, 16));
        trace.rng_end = self.rng;
        let task = trace.accepted && matches!(action, Action::Work | Action::Cooperate);
        trace.completed = task && roll(5, 8);
        if trace.completed {
            self.progress += 5;
            if self.progress == 1000 {
                self.epoch += 1;
                self.progress = 0;
            }
        }
        let task_succeeded = (task && roll(6, 8)).then_some(trace.completed);
        let nutrition = roll(1, 32).then_some(trace.nutrition);
        let fatigue = roll(2, 32).then_some(trace.fatigue);
        k.nutrition = nutrition.or(k.nutrition);
        k.fatigue = fatigue.or(k.fatigue);
        let event = promise(
            &mut self.agreement,
            t,
            phase,
            action == Action::Work && trace.completed,
            roll(11, 8),
        );
        facts.agreement = self.agreement.map(|a| (a.start, a.deadline));
        if let Some(p) = event {
            k.work_at = if p == Promise::Awaiting {
                self.agreement.map(|a| a.deadline)
            } else {
                None
            };
        }
        let notice = match phase {
            6 => Some(Notice::HeardRiver),
            16 => Some(Notice::SawHouse),
            _ => None,
        };
        facts.corrected = together
            && k.last_notice == Some(Notice::HeardRiver)
            && notice == Some(Notice::SawHouse);
        k.last_notice = notice.or(k.last_notice);

        let partner = &mut self.partner;
        if together
            && trace.accepted
            && matches!(action, Action::Ask | Action::Cooperate)
            && partner.pending.is_none()
        {
            let reservation = partner.reserve(t, draws[8] % 8);
            trace.reserved = reservation.answer;
            trace.reserved_silence = reservation.answer.is_none();
        }
        let mut response = None;
        if let Some(pending) = &mut partner.pending {
            let start = pending.request;
            match t - start {
                2 => trace.spoken = pending.answer.map(|a| (start, a)),
                3 if together && roll(9, 8) => {
                    response = pending.answer;
                    if let Some(yes) = response {
                        k.replies += 1;
                        facts.reply_to = Some(start);
                        if yes {
                            pending.heard_yes = true;
                            k.joint_at = Some(start + 6);
                        }
                    }
                }
                6 => {
                    if pending.heard_yes && together && roll(10, 8) {
                        facts.joint = Some((start, trace.completed));
                        if trace.completed {
                            k.shared += 1;
                            k.revisit = true;
                        }
                    }
                    partner.pending = None;
                }
                _ => {}
            }
        }

        // An offer made on this tick cannot supply its own prerequisites.
        trace.seen = together && trace.accepted && roll(7, 8);
        if trace.seen {
            trace.prepared = partner.see(&self.rule, action);
        }
        let clues = [
            trace.seen && task_succeeded == Some(true),
            response == Some(false),
            facts.corrected,
            facts.reunited,
        ];
        for (i, observed) in clues.into_iter().enumerate() {
            if observed {
                trace.matched |= partner.mark(&self.rule, i as u8);
            }
        }
        let obs = Observation {
            scene: board.scene,
            nutrition,
            fatigue,
            project_progress: roll(3, 8).then_some(self.progress),
            known_promise: self.agreement.map(|a| a.known),
            observed_promise_event: event,
            notice,
            last_notice: k.last_notice,
            project_epoch: roll(3, 8).then_some(self.epoch),
            partner_response: response,
            task_succeeded,
            action,
            receipt: roll(4, 8).then_some(trace.accepted),
            observed_shared_completions: k.shared,
            observed_replies: k.replies,
        };
        Record {
            obs,
            facts,
            audit: trace,
        }
    }
}

#[cfg(test)]
mod tests;
