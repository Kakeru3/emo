//! D-T09y-01 §§4.3, 7. Checks over borrowed observations and evidence only.
//! independent::trained checks the original projection and fit. The additional
//! Long 0 walk here supplies *all* ordinary teachers. independent::observed
//! checks the frozen predictor, traces, simulator and reversed requests before
//! the two head checks here. Neither head check can advance a live stream.
use super::model::{Head, Reading, Stats};
use crate::resident::cohort::{
    Result, Sample,
    audit::{Input, Outcome, Pair},
};
use emo_training_data::{Action, Promise, Row, Scene};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod numeric;
mod teachers;
#[cfg(test)]
mod tests;

pub(super) fn teachers(
    samples: &[Sample],
    rows: &[Row],
    denominators: &Value,
    labels: &[[Option<u32>; 30]],
) -> Result<Value> {
    teachers::verify(samples, rows, denominators, labels)
}

pub(super) fn issued(
    inputs: &[Input],
    pairs: &[Pair],
    outcomes: &[Outcome],
    h0: &Head,
    before: &[Reading],
) -> Result<Value> {
    numeric::compare(inputs, pairs, outcomes, None, h0, before)
}

pub(super) fn updated(
    inputs: &[Input],
    pairs: &[Pair],
    outcomes: &[Outcome],
    stats: &Stats,
    h1: &Head,
    after: &[Reading],
) -> Result<Value> {
    numeric::compare(inputs, pairs, outcomes, Some(stats), h1, after)
}

fn check(ok: bool, what: &str) -> Result<()> {
    if !ok {
        return Err(format!("T09y oracle: {what}"));
    }
    Ok(())
}

// Derive the history identifiers directly from cohort-train-v1.json. No
// simulator diagnostics, cached state, fitted labels or archive digest input.
const DATA: &str = "emo.c040.cohort.train.v1";
const CUES: [[Action; 2]; 8] = {
    use Action::*;
    [
        [Work, Cooperate],
        [Ask, Explore],
        [Rest, Eat],
        [Explore, Work],
        [Eat, Ask],
        [Rest, Work],
        [Ask, Cooperate],
        [Eat, Explore],
    ]
};

fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    format!("sha256:{:x}", Sha256::digest(value.to_string().as_bytes()))
}

// Reconstruct the resident's policy from prior observations alone. A reply
// heard at t schedules cooperation at t+3, even if the joint ledger is never
// seen. An agreement remains pending past its deadline until confirmation.
#[derive(Clone, Default)]
struct History {
    chain: String,
    tick: u64,
    last: [Option<u16>; 2],
    agreement: Option<(u64, u64)>,
    known: Option<Promise>,
    cooperate: Option<u64>,
    revisit: bool,
}

impl History {
    fn start(number: u64) -> Result<Self> {
        let condition = match number {
            0 => 0,
            5 => 1,
            _ => return Err("T09y oracle: unexpected long history".into()),
        };
        let rule = digest(json!({"pair": CUES[condition], "condition": condition}));
        Ok(Self {
            chain: digest(json!([DATA, "long", number, 481027, rule])),
            ..Self::default()
        })
    }

    fn ordinary(&self, phase: u64, cue: [Action; 2], scene: Scene) -> Action {
        use Action::*;
        let tick = self.tick + 1;
        if self.cooperate == Some(tick) {
            return Cooperate;
        }
        if self.known == Some(Promise::Awaiting)
            && self.agreement.is_some_and(|(_, end)| end == tick)
        {
            return Work;
        }
        match phase {
            1..=4 | 51..=60 => Work,
            5..=13 => Explore,
            14..=20 => Ask,
            21..=30 => cue[0],
            31..=40 => cue[1],
            41..=50 => Cooperate,
            70 if self.revisit => Explore,
            86..=95 if self.last[1].is_some_and(|v| v >= 500) => Rest,
            96..=105 if self.last[0].is_some_and(|v| v <= 650) => Eat,
            _ => match scene {
                Scene::Work => Work,
                Scene::Shared => Cooperate,
                Scene::Uncertain => Ask,
                Scene::Explore => Explore,
                Scene::Recovery if phase.is_multiple_of(2) => Work,
                Scene::Recovery => Explore,
            },
        }
    }

    fn promise(&mut self, s: &Sample, phase: u64) -> Result<()> {
        use Promise::*;
        let t = s.tick;
        let event = s.obs.observed_promise_event;
        if phase == 1 && self.known != Some(Awaiting) {
            self.agreement = Some((t, t + 65));
            check(event == Some(Awaiting), "missing initial agreement")?;
        } else if phase == 20 && self.agreement.is_some_and(|(start, _)| start + 19 == t) {
            self.agreement = Some((t - 19, t + 61));
            check(event == Some(Awaiting), "missing agreement revision")?;
        } else if let Some(result) = event {
            check(
                self.known == Some(Awaiting)
                    && self.agreement.is_some_and(|(_, end)| end <= t)
                    && matches!(result, Kept | Missed),
                "unexpected settlement",
            )?;
        }
        self.known = event.or(self.known);
        check(
            s.facts.agreement == self.agreement && s.obs.known_promise == self.known,
            "promise knowledge or deadline",
        )
    }

    fn read(&mut self, s: &Sample, request: Option<Action>) -> Result<()> {
        let o = &s.obs;
        let phase = 1 + self.tick % 120;
        let cue = CUES[(self.tick / 120 % 8) as usize];
        let scene = [
            Scene::Work,
            Scene::Shared,
            Scene::Uncertain,
            Scene::Explore,
            Scene::Recovery,
        ][(self.tick / 1200 % 5) as usize];
        check(s.tick == self.tick + 1, "observation time")?;
        check(
            o.scene == scene && s.facts.cue == cue.map(Some),
            "scene or public cue",
        )?;
        let action = request.unwrap_or_else(|| self.ordinary(phase, cue, scene));
        check(o.action == action, "action or request")?;
        check(
            [o.nutrition, o.fatigue, o.project_progress]
                .into_iter()
                .flatten()
                .all(|x| x <= 1000),
            "observation range",
        )?;
        self.promise(s, phase)?;
        let revisit = phase == 70 && self.revisit && action == Action::Explore;
        check(s.facts.revisited == revisit, "revisit")?;
        if o.partner_response == Some(true) {
            self.cooperate = Some(s.tick + 3);
        }
        self.revisit = (self.revisit && !revisit) || s.facts.joint.is_some_and(|(_, ok)| ok);
        self.last = [o.nutrition.or(self.last[0]), o.fatigue.or(self.last[1])];
        self.tick = s.tick;
        self.chain = digest(json!([DATA, self.chain, s.tick, o, s.facts]));
        check(self.chain == s.chain, "observation chain")
    }

    fn branch(&self, request: Action, branch: &[Sample]) -> Result<()> {
        check(branch.len() == 10, "branch length")?;
        let mut shadow = self.clone();
        shadow.chain = digest(json!([DATA, self.chain, self.tick, request]));
        for (offset, sample) in branch.iter().enumerate() {
            shadow.read(sample, (offset == 0).then_some(request))?;
        }
        Ok(())
    }
}
