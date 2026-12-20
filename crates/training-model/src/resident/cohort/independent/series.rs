//! Compare the delivered rows to a separate, observation-only walk. The
//! expected values are read directly at their due times, never by asking a
//! generator or converting an observation with the teacher implementation.
use super::super::audit::{Entry, Rule, Sample};
use super::{Check, GENERATION, INTERVALS, MOVES, entry, require, short_scenes};
use emo_training_data::{Action, Kind, Notice, Observation, Promise, Row, Scene, Split, Teacher};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

fn digest(data: impl Serialize) -> Check<[u8; 32]> {
    let mut value = serde_json::to_value(data).map_err(|e| e.to_string())?;
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(bytes).into())
}

fn chain(data: impl Serialize) -> Check<String> {
    use std::fmt::Write;
    let mut id = String::with_capacity(71);
    id.push_str("sha256:");
    for byte in digest(data)? {
        write!(&mut id, "{byte:02x}").map_err(|e| e.to_string())?;
    }
    Ok(id)
}

// Random access to the fixed external positions. No RNG state is
// imported from the producer or advanced by a choice of action.
const GAMMA: u64 = 0x9e3779b97f4a7c15;

struct Draws(u64);

impl Draws {
    fn at(&self, column: u64) -> u64 {
        let z = self.0.wrapping_add(GAMMA.wrapping_mul(column));
        let z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn visible(&self, column: u64) -> bool {
        self.at(column) & 7 != 0
    }
}

#[derive(Clone)]
struct Body {
    n: u16,
    f: u16,
    food: u16,
    last: Option<(u64, Action)>,
    tasks: u32,
    seen_n: Option<u16>,
    seen_f: Option<u16>,
}

fn saturate(x: &mut u16, delta: i32) -> bool {
    let raw = i32::from(*x) + delta;
    *x = raw.clamp(0, 1000) as u16;
    i32::from(*x) != raw
}

impl Body {
    fn verify(&mut self, sample: &Sample, draws: &Draws) -> Check<()> {
        use Action::*;
        let t = sample.tick;
        let o = &sample.obs;
        let a = &sample.audit;
        let action = o.action;
        let physical = matches!(action, Eat | Rest);
        if t % 120 == 1 {
            self.food = (self.food + 3).min(8);
        }
        let clear = self.last.is_none_or(|(r, _)| t - r >= 10);
        let accepted =
            draws.at(1) & 15 != 0 && (!physical || clear) && (action != Eat || self.food > 0);
        require(
            a.accepted == accepted && o.receipt == draws.visible(5).then_some(accepted),
            "acceptance or receipt visibility",
        )?;
        self.food -= u16::from(accepted && action == Eat);

        let mut clipped = [false; 2];
        if t.is_multiple_of(10) {
            clipped[0] = saturate(&mut self.n, -1);
        }
        if accepted && t.is_multiple_of(8) && matches!(action, Work | Cooperate | Explore) {
            clipped[1] = saturate(&mut self.f, 1);
        }
        let due = self.last.filter(|(r, _)| *r + 3 == t);
        if let Some((_, op)) = due {
            match op {
                Eat => clipped[0] |= saturate(&mut self.n, 12),
                Rest => clipped[1] |= saturate(&mut self.f, -11),
                _ => return Err("T09v oracle: unexpected physical effect".into()),
            }
        }
        require(
            a.effect == due
                && a.saturated == clipped
                && a.nutrition == self.n
                && a.fatigue == self.f
                && a.food == self.food,
            "body, resource, saturation or source",
        )?;
        if physical && accepted {
            self.last = Some((t, action));
        }
        let n = (draws.at(2) & 31 != 0).then_some(self.n);
        let f = (draws.at(3) & 31 != 0).then_some(self.f);
        require(
            o.nutrition == n && o.fatigue == f,
            "body measurement or mask",
        )?;
        self.seen_n = n.or(self.seen_n);
        self.seen_f = f.or(self.seen_f);

        let task = accepted && matches!(action, Work | Cooperate);
        let success = task && draws.visible(6);
        self.tasks += u32::from(success);
        require(
            a.completed == success
                && o.task_succeeded == (task && draws.visible(7)).then_some(success)
                && o.project_epoch == draws.visible(4).then_some(self.tasks / 200)
                && o.project_progress == draws.visible(4).then_some((self.tasks % 200) as u16 * 5),
            "work, progress, rollover or mask",
        )
    }
}

#[derive(Clone)]
struct Booking {
    origin: u64,
    answer: Option<bool>,
    heard: bool,
}

#[derive(Clone, Default)]
struct Contact {
    previous: Option<Action>,
    booking: Option<Booking>,
    ready: bool,
    history: bool,
    replies: u32,
    shared: u32,
    followup: bool,
    opportunities: [u32; 7],
}

#[derive(Clone, Default)]
struct Agreement {
    reference: Option<(u64, u64)>,
    known: Option<Promise>,
    pending: Option<Promise>,
}

#[derive(Clone)]
pub(super) struct History {
    tick: u64,
    start_scene: Scene,
    rule: Rule,
    seed: u64,
    last_id: String,
    body: Body,
    partner: Contact,
    promise: Agreement,
    last_notice: Option<Notice>,
}

impl History {
    fn start(kind: Kind, history: u32, scene: Scene, rule: Rule) -> Check<Self> {
        let id = chain(json!({"pair":rule.pair, "condition":rule.condition}))?;
        let key = digest((GENERATION, 481027, kind, history, &id))?;
        let seed = u64::from_le_bytes(std::array::from_fn(|i| key[i]));
        Ok(Self {
            tick: 0,
            seed,
            rule,
            start_scene: scene,
            last_id: chain((GENERATION, kind, history, 481027, id))?,
            body: Body {
                n: 580,
                f: 350,
                food: 5,
                last: None,
                tasks: 0,
                seen_n: None,
                seen_f: None,
            },
            partner: Contact::default(),
            promise: Agreement::default(),
            last_notice: None,
        })
    }

    pub(super) fn known(history: u32) -> Check<Self> {
        require(
            matches!(history, 0 | 5),
            "unassigned inference or training parent",
        )?;
        Self::start(
            Kind::Long,
            history,
            Scene::Work,
            Rule {
                pair: MOVES[(history / 4) as usize],
                condition: (history % 4) as u8,
            },
        )
    }

    // Only inspect a branch trace at one of the twelve registered
    // origins. There is no way here to generate a branch or restore it.
    pub(super) fn branch(&self, request: Action, samples: &[Sample]) -> Check<()> {
        require(
            (1191..=1202).contains(&self.tick)
                && samples.len() == 10
                && matches!(request, Action::Eat | Action::Rest),
            "branch length, request or origin",
        )?;
        let mut shadow = self.clone();
        shadow.last_id = chain((GENERATION, &self.last_id, self.tick, request))?;
        for (i, sample) in samples.iter().enumerate() {
            shadow
                .read(sample, (i == 0).then_some(request))
                .map_err(|e| format!("{e} at {request:?} branch {} + {}", self.tick, i + 1))?;
        }
        Ok(())
    }
}

fn teacher(y: &Teacher, observed: &Observation) -> Check<[bool; 10]> {
    require(
        y.nutrition == observed.nutrition
            && y.fatigue == observed.fatigue
            && y.goal_progress == observed.project_progress
            && y.project_epoch == observed.project_epoch
            && y.observed_notice == observed.notice
            && y.promise == observed.observed_promise_event
            && y.partner_observed_response == observed.partner_response
            && y.task_succeeded == observed.task_succeeded
            && y.observed_receipt == observed.receipt
            && y.shared_completions == observed.observed_shared_completions,
        "future value, time or observation mask",
    )?;
    Ok([
        observed.nutrition.is_some(),
        observed.fatigue.is_some(),
        observed.project_progress.is_some(),
        observed.project_epoch.is_some(),
        observed.notice.is_some(),
        observed.observed_promise_event.is_some(),
        observed.partner_response.is_some(),
        observed.task_succeeded.is_some(),
        observed.receipt.is_some(),
        true, // cumulative count includes observed zero
    ])
}

#[derive(Default)]
struct Due {
    queue: VecDeque<Teacher>,
    measured: [u64; 10],
    settled: u64,
}

impl Due {
    fn compare(&mut self, row: &Row, source: &Observation, end: u64, index: usize) -> Check<()> {
        let expected = INTERVALS[index];
        let f = &row.future[index];
        require(
            f.offset_ticks == expected && (row.tick + expected <= end) == f.observed.is_some(),
            "offset or availability at life end",
        )?;
        if row.tick > expected {
            let pending = self
                .queue
                .pop_front()
                .ok_or("T09v oracle: missing due teacher")?;
            let mask = teacher(&pending, source)?;
            for (n, valid) in self.measured.iter_mut().zip(mask) {
                *n += u64::from(valid);
            }
            self.settled += u64::from(matches!(
                source.observed_promise_event,
                Some(Promise::Kept | Promise::Missed)
            ));
        }
        if let Some(y) = &f.observed {
            self.queue.push_back(y.clone());
        }
        Ok(())
    }
}

// Count the training support a second way, without using Row.future,
// training::targets or the labels cached by the fit path. Each range is
// inclusive and can overlap another range on the observation timeline.
#[derive(Default, Serialize)]
struct WindowSupport {
    measured: [[usize; 6]; 5],
    losses: [usize; 6],
}

impl WindowSupport {
    fn count(&mut self, t: u64, o: &Observation) {
        let seen = [
            o.nutrition.is_some(),
            o.fatigue.is_some(),
            o.project_progress.is_some(),
            o.task_succeeded.is_some(),
            matches!(
                o.observed_promise_event,
                Some(Promise::Kept | Promise::Missed)
            ),
            o.partner_response.is_some(),
        ];
        if t <= 200 {
            self.losses[4] += usize::from(o.receipt.is_some());
            if t >= 11 && (seen[0] || seen[1] || seen[2]) {
                self.losses[5] += 2048;
            }
        }
        let spans = [11..=210, 51..=250, 301..=500, 6001..=6200, 36001..=36200];
        for (cells, span) in self.measured.iter_mut().zip(spans) {
            if span.contains(&t) {
                for ((n, group), valid) in cells.iter_mut().zip([0, 0, 2, 1, 1, 3]).zip(seen) {
                    if valid {
                        *n += 1;
                        self.losses[group] += 1;
                    }
                }
            }
        }
    }
}

pub(in super::super) struct Stream {
    history: History,
    kind: Kind,
    number: u32,
    end: u64,
    due: [Due; 5],
    window: Vec<Row>,
    support: Option<WindowSupport>,
}

impl Stream {
    pub(in super::super) fn new(record: &Entry) -> Check<Self> {
        require(record.split == Split::Train, "unavailable split")?;
        let number = record.history;
        let kind = record.kind;
        let (family, scene, end) = match kind {
            Kind::Short if number < 800 => {
                let family = number / 25;
                let scene = short_scenes()[family as usize % 4][number as usize % 25];
                (family, scene, 1200)
            }
            Kind::Long if number < 32 => (number, Scene::Work, 216_000),
            _ => return Err("T09v oracle: outside available histories".into()),
        };
        entry(record, family, scene, end)?;
        let rule = record.rule.ok_or("T09v oracle: missing mechanism")?;
        Ok(Self {
            kind,
            number,
            end,
            history: History::start(kind, number, scene, rule)?,
            due: Default::default(),
            window: Vec::new(),
            support: (kind == Kind::Long && number == 0).then(WindowSupport::default),
        })
    }

    pub(in super::super) fn push(
        &mut self,
        row: &Row,
        current: &Sample,
        plain: &Sample,
    ) -> Check<()> {
        let t = self.history.tick + 1;
        require(
            t <= self.end
                && row.tick == t
                && row.sim_ms == t * 100
                && row.mid_update == t.is_multiple_of(10)
                && row.slow_update == t.is_multiple_of(600),
            "wrong row clock or period",
        )?;
        require(
            plain == current && row.input == plain.obs,
            "observation walk or row mismatch",
        )?;
        self.history
            .read(plain, None)
            .map_err(|e| format!("{e} at {:?} {} tick {t}", self.kind, self.number))?;
        for (index, due) in self.due.iter_mut().enumerate() {
            due.compare(row, &plain.obs, self.end, index).map_err(|e| {
                format!(
                    "{e} at {:?} {} tick {t} horizon {}",
                    self.kind, self.number, INTERVALS[index]
                )
            })?;
        }
        if let Some(support) = &mut self.support {
            support.count(t, &plain.obs);
            if t <= 200 {
                self.window.push(row.clone());
            }
        }
        Ok(())
    }

    pub(in super::super) fn finish(self, window: Option<&[Row]>) -> Check<Value> {
        require(self.history.tick == self.end, "premature end")?;
        let actual = (!self.window.is_empty()).then_some(self.window.as_slice());
        require(actual == window, "different window from the actual update")?;
        if let Some(direct) = &self.support {
            require(
                super::denominators(&self.window)? == (direct.measured, direct.losses),
                "observation-only training support",
            )?;
        }
        let mut present = [[0_u64; 10]; 5];
        let mut settled = [0_u64; 5];
        for (index, due) in self.due.iter().enumerate() {
            require(
                due.queue.is_empty()
                    && due.measured[9] == self.end.saturating_sub(INTERVALS[index]),
                "unmatched, missing or excess future evidence",
            )?;
            present[index] = due.measured;
            settled[index] = due.settled;
        }
        let reach = self.history.partner.opportunities;
        if self.kind == Kind::Long && reach.contains(&0) {
            return Err(format!(
                "T09v oracle: unreached natural condition, long-{} at {} ticks, counts {reach:?}",
                self.number, self.end
            ));
        }
        Ok(
            json!({"kind":self.kind, "history":self.number, "ticks":self.end, "end_id":self.history.last_id,
            "observed":present, "settled":settled, "opportunities":reach,
            "observed_window_support":self.support}),
        )
    }
}

impl Contact {
    fn due(&self, t: u64) -> bool {
        self.booking
            .as_ref()
            .is_some_and(|x| x.origin + 6 == t && x.heard && x.answer == Some(true))
    }

    fn exchange(&mut self, s: &Sample, draws: &Draws) -> Check<()> {
        let f = &s.facts;
        let a = &s.audit;
        let o = &s.obs;
        let t = s.tick;
        let mut spoke = None;
        let mut heard = None;
        let mut joint = None;
        let mut reservation = None;
        let mut silence = false;
        if let Some(x) = &mut self.booking {
            let r = x.origin;
            match t - r {
                2 => spoke = x.answer.map(|yes| (r, yes)),
                3 if f.together && draws.visible(10) => {
                    heard = x.answer.map(|yes| (r, yes));
                    x.heard = heard.is_some();
                }
                6 => {
                    if x.heard && x.answer == Some(true) && f.together && draws.visible(11) {
                        joint = Some((r, a.completed));
                    }
                    self.booking = None;
                }
                1 | 3..=5 => (),
                _ => return Err("T09v oracle: invalid reply delay".into()),
            }
        } else if f.together && a.accepted && matches!(o.action, Action::Ask | Action::Cooperate) {
            let private = draws.at(9) & 7;
            silence = private == 0;
            reservation = (!silence).then_some(private >= 2 && self.ready && self.history);
            if reservation == Some(true) {
                self.ready = false;
                self.history = false;
            }
            self.booking = Some(Booking {
                origin: t,
                answer: reservation,
                heard: false,
            });
        }
        require(
            a.reserved == reservation
                && a.reserved_silence == silence
                && a.spoken == spoke
                && o.partner_response == heard.map(|(_, yes)| yes)
                && f.reply_to == heard.map(|(r, _)| r)
                && f.joint == joint,
            "request, reply, observation, silence or joint attribution",
        )?;
        self.replies += u32::from(heard.is_some());
        if joint.is_some_and(|(_, ok)| ok) {
            self.shared += 1;
            self.followup = true;
        }
        require(
            o.observed_replies == self.replies && o.observed_shared_completions == self.shared,
            "reply and completion totals",
        )
    }

    fn remember(&mut self, s: &Sample, rule: Rule, draws: &Draws) -> Check<()> {
        let o = &s.obs;
        let a = &s.audit;
        let seen = s.facts.together && a.accepted && draws.visible(8);
        let prepared = seen && self.previous == Some(rule.pair[0]) && o.action == rule.pair[1];
        let matched = match rule.condition {
            0 => seen && o.task_succeeded == Some(true),
            1 => o.partner_response == Some(false),
            2 => s.facts.corrected,
            3 => s.facts.reunited,
            _ => return Err("T09v oracle: unknown history condition".into()),
        };
        require(
            (a.seen, a.prepared, a.matched) == (seen, prepared, matched),
            "witnessed order or history",
        )?;
        if seen {
            self.previous = Some(o.action);
        }
        self.ready |= prepared;
        self.history |= matched;
        let evidence = [
            prepared,
            matched,
            o.partner_response == Some(true),
            o.partner_response == Some(false),
            s.facts.joint.is_some_and(|(_, completed)| completed),
            s.facts.corrected,
            s.facts.reunited,
        ];
        for (n, hit) in self.opportunities.iter_mut().zip(evidence) {
            *n += u32::from(hit);
        }
        Ok(())
    }
}

impl Agreement {
    fn due(&self, t: u64) -> bool {
        self.known == Some(Promise::Awaiting) && self.reference.is_some_and(|(_, end)| end == t)
    }

    fn verify(&mut self, s: &Sample, phase: u64, draws: &Draws) -> Check<()> {
        let t = s.tick;
        let mut event = None;
        if phase == 1 && self.known != Some(Promise::Awaiting) {
            event = Some(Promise::Awaiting);
            self.reference = Some((t, t + 65));
        }
        if phase == 20 && self.reference.is_some_and(|(start, _)| start + 19 == t) {
            event = Some(Promise::Awaiting);
            self.reference = Some((t - 19, t + 61));
        }
        if self.due(t) {
            self.pending = Some(if s.obs.action == Action::Work && s.audit.completed {
                Promise::Kept
            } else {
                Promise::Missed
            });
        }
        if self.pending.is_some() && draws.visible(12) {
            event = self.pending.take();
        }
        self.known = event.or(self.known);
        require(
            s.facts.agreement == self.reference
                && s.obs.known_promise == self.known
                && s.obs.observed_promise_event == event,
            "agreement, revision or confirmation before evidence",
        )
    }
}

impl History {
    fn scene(&self, t: u64) -> Scene {
        use Scene::*;
        let mut stage = self.start_scene;
        for _ in 0..((t - 1) / 1200) % 5 {
            stage = match stage {
                Work => Shared,
                Shared => Uncertain,
                Uncertain => Explore,
                Explore => Recovery,
                Recovery => Work,
            };
        }
        stage
    }

    fn choice(&self, t: u64, phase: u64, scene: Scene, cue: [Action; 2]) -> (Action, bool) {
        use Action::*;
        let action = match phase {
            _ if self.partner.due(t) => Cooperate,
            _ if self.promise.due(t) => Work,
            70 if self.partner.followup => return (Explore, true),
            86..=95 if self.body.seen_f.is_some_and(|f| f >= 500) => Rest,
            96..=105 if self.body.seen_n.is_some_and(|n| n <= 650) => Eat,
            1..=4 | 51..=60 => Work,
            5..=13 => Explore,
            14..=20 => Ask,
            21..=30 => cue[0],
            31..=40 => cue[1],
            41..=50 => Cooperate,
            _ => match scene {
                Scene::Work => Work,
                Scene::Shared => Cooperate,
                Scene::Uncertain => Ask,
                Scene::Explore => Explore,
                Scene::Recovery if phase.is_multiple_of(2) => Work,
                Scene::Recovery => Explore,
            },
        };
        (action, false)
    }

    pub(super) fn read(&mut self, s: &Sample, forced: Option<Action>) -> Check<()> {
        let t = self.tick + 1;
        let phase = (t - 1) % 120 + 1;
        let scene = self.scene(t);
        let cue = MOVES[((t - 1) / 120 % 8) as usize];
        let f = &s.facts;
        let o = &s.obs;
        require(
            s.tick == t
                && o.scene == scene
                && f.cue == cue.map(Some)
                && f.together != (5..=13).contains(&phase),
            "observation time, scene, company or public cue",
        )?;
        let (choice, revisit) = self.choice(t, phase, scene, cue);
        require(
            o.action == forced.unwrap_or(choice) && f.revisited == revisit,
            "action or visit priority",
        )?;
        if revisit {
            self.partner.followup = false;
        }
        let notice = match phase {
            6 => Some(Notice::HeardRiver),
            16 => Some(Notice::SawHouse),
            _ => None,
        };
        let corrected =
            notice == Some(Notice::SawHouse) && self.last_notice == Some(Notice::HeardRiver);
        self.last_notice = notice.or(self.last_notice);
        require(
            o.notice == notice
                && o.last_notice == self.last_notice
                && f.corrected == corrected
                && f.reunited == (phase == 14),
            "hearsay, direct correction or reunion",
        )?;
        let draws = Draws(self.seed.wrapping_add((self.tick * 12).wrapping_mul(GAMMA)));
        require(
            s.audit.rng_end == self.seed.wrapping_add((t * 12).wrapping_mul(GAMMA)),
            "external random positions",
        )?;
        self.body.verify(s, &draws)?;
        self.promise.verify(s, phase, &draws)?;
        self.partner.exchange(s, &draws)?;
        self.partner.remember(s, self.rule, &draws)?;
        let id = chain((GENERATION, &self.last_id, t, o, f))?;
        require(s.chain == id, "observation history digest")?;
        self.last_id = id;
        self.tick = t;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::empty;
    use super::*;

    #[test]
    fn due_queue_waits_for_the_last_valid_origin_and_keeps_unknowns() {
        let mut check = Due::default();
        // A twelve-tick life has exactly two one-second teachers.
        for t in 1..=12 {
            let mut row = empty(t);
            if t == 2 {
                row.future[0].observed.as_mut().unwrap().observed_receipt = Some(false);
            }
            if t > 2 {
                row.future[0].observed = None;
            }
            if t == 12 {
                row.input.receipt = Some(false);
            }
            check.compare(&row, &row.input, 12, 0).unwrap();
            assert_eq!(check.measured[9], t.saturating_sub(10));
        }
        assert!(check.queue.is_empty());
        assert_eq!(check.measured, [0, 0, 0, 0, 0, 0, 0, 0, 1, 2]);
        let beyond = empty(3);
        assert!(check.compare(&beyond, &beyond.input, 12, 0).is_err());
    }

    #[test]
    fn present_knowledge_is_never_a_new_notice_or_promise_teacher() {
        let mut row = empty(11);
        row.input.last_notice = Some(Notice::HeardRiver);
        let y = row.future[0].observed.as_mut().unwrap();
        teacher(y, &row.input).unwrap();
        y.promise = Some(Promise::Awaiting);
        assert!(teacher(y, &row.input).is_err());
        y.promise = None;
        y.observed_notice = Some(Notice::HeardRiver);
        assert!(teacher(y, &row.input).is_err());
        y.observed_notice = None;
        y.shared_completions = 1;
        assert!(teacher(y, &row.input).is_err());
        y.shared_completions = 0;
        y.task_succeeded = Some(false);
        assert!(teacher(y, &row.input).is_err());

        let mut seen = WindowSupport::default();
        row.input.project_progress = Some(0);
        for t in [210, 211, 36_200, 36_201] {
            seen.count(t, &row.input);
        }
        // Tick 210 overlaps both near windows. Tick 211 only occurs
        // in the second, and 36_201 lies past the last target.
        assert_eq!(seen.measured.map(|r| r[2]), [1, 2, 0, 0, 1]);
        assert_eq!(seen.losses, [0, 0, 4, 0, 0, 0]);
    }
}
