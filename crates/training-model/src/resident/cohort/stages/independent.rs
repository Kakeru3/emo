//! D-T09w-01 §6.2. These checks borrow the measured values. The additional
//! observation walk is private to the check and supplies no training inputs.
use super::{Registry, Result, Step};
use crate::resident::cohort::{
    Rule, Sample,
    audit::{Input, Prediction},
};
use crate::{Model, Profile, SavedForward, training};
use burn::nn::Linear;
use emo_training_data::{Action, Kind, Observation, Promise, Row, Scene, Split, Teacher};
use features::Prefix;
use numeric::{Accumulator, Layer};

mod features;
mod numeric;
#[cfg(test)]
mod tests;
mod weights;

const GENERATION: &str = "emo.c040.cohort.train.v1";
const H: [u64; 5] = [10, 50, 300, 6_000, 36_000];
const LAST: u64 = 216_000;
const WIDTHS: [usize; 3] = [512, 1024, 512];
const RULE: Rule = Rule {
    pair: [Action::Work, Action::Cooperate],
    condition: 0,
};

fn need(ok: bool, message: &str) -> Result<()> {
    if !ok {
        return Err(format!("T09w independent: {message}"));
    }
    Ok(())
}

fn architecture() -> Result<()> {
    need(
        Profile::Full.dims() == WIDTHS
            && Profile::Full.width() == 512
            && Profile::Full.windows() == [200, 600, 360]
            && crate::RATES == [1, 10, 600]
            && crate::TAU_SECONDS == [2., 60., 3600.]
            && emo_training_data::HORIZONS == H
            && emo_training_data::STEP_MS == 100
            && training::LOSS_WEIGHTS == [1., 1., 0.5, 0.5, 0.5, 0.25]
            && training::LR == 0.001,
        "architecture, training or time constants",
    )
}

fn action_index(action: Action) -> usize {
    match action {
        Action::Work => 0,
        Action::Cooperate => 1,
        Action::Ask => 2,
        Action::Explore => 3,
        Action::Eat => 4,
        Action::Rest => 5,
    }
}

fn unit(measurement: Option<u16>) -> Option<f32> {
    measurement.map(|v| f32::from(v) / 1000.)
}

fn measurements(o: &Observation) -> [Option<u16>; 3] {
    [o.nutrition, o.fatigue, o.project_progress]
}

fn bounded(o: &Observation) -> Result<()> {
    need(
        measurements(o).into_iter().flatten().all(|v| v <= 1000),
        "measurement outside 0..1000",
    )
}

// Compare even those observed fields that have no numerical loss channel.
fn matches_endpoint(label: &Teacher, o: &Observation) -> bool {
    label.nutrition == o.nutrition
        && label.fatigue == o.fatigue
        && label.goal_progress == o.project_progress
        && label.project_epoch == o.project_epoch
        && label.observed_notice == o.notice
        && label.promise == o.observed_promise_event
        && label.partner_observed_response == o.partner_response
        && label.task_succeeded == o.task_succeeded
        && label.observed_receipt == o.receipt
        && label.shared_completions == o.observed_shared_completions
}

fn observed(o: &Observation) -> [Option<f32>; 6] {
    [
        unit(o.nutrition),
        unit(o.fatigue),
        unit(o.project_progress),
        o.task_succeeded.map(f32::from),
        match o.observed_promise_event {
            Some(Promise::Kept) => Some(1.),
            Some(Promise::Missed) => Some(0.),
            Some(Promise::Awaiting) | None => None,
        },
        o.partner_response.map(f32::from),
    ]
}

#[derive(Clone, Copy)]
struct Window {
    first: u64,
    end: u64,
    rate: u64,
}

impl Window {
    fn for_step(step: Step) -> Self {
        let (first, end, rate) = match step {
            Step::Fast1 => (1, 200, 1),
            Step::Fast => (201, 400, 1),
            Step::Mid => (1, 6000, 10),
            Step::Slow => (1, LAST, 600),
        };
        Self { first, end, rate }
    }

    // A due comparison requires an estimate from *inside* the same window.
    // Slow estimates are at 590,1190,...,215990 (not at activation ticks).
    fn latent_origin(self, due: u64) -> Option<u64> {
        due.checked_sub(10)
            .filter(|&t| t >= self.first && due <= self.end && due.is_multiple_of(self.rate))
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Support {
    rows: u64,
    active: u64,
    raw: [u64; 5],
    usable: [u64; 5],
    losses: [usize; 6],
    latent_pairs: u64,
    long_body: [usize; 2],
}

impl Support {
    fn check_row(
        &mut self,
        w: Window,
        row: &Row,
        current: &Observation,
        endpoints: [Option<&Observation>; 5],
    ) -> Result<()> {
        let t = self.rows + w.first;
        need(
            t <= w.end
                && row.tick == t
                && row.sim_ms == 100 * t
                && row.mid_update == t.is_multiple_of(10)
                && row.slow_update == t.is_multiple_of(600)
                && row.input == *current,
            "row origin, clock or current observation",
        )?;
        bounded(current)?;
        let active = t.is_multiple_of(w.rate);
        // The function used by train_with_readout is the subject of this
        // comparison. Expectations and all counts use only Observe below.
        let actual = training::targets(row);
        for (i, endpoint) in endpoints.into_iter().enumerate() {
            let forecast = &row.future[i];
            need(
                forecast.offset_ticks == H[i]
                    && endpoint.is_some() == (t <= LAST - H[i])
                    && forecast.observed.is_some() == endpoint.is_some(),
                "horizon or endpoint presence",
            )?;
            let expected = if let Some(o) = endpoint {
                bounded(o)?;
                need(
                    forecast
                        .observed
                        .as_ref()
                        .is_some_and(|y| matches_endpoint(y, o)),
                    "observed endpoint fields",
                )?;
                self.raw[i] += 1;
                self.usable[i] += u64::from(active);
                observed(o)
            } else {
                [None; 6]
            };
            for (j, value) in expected.into_iter().enumerate() {
                need(
                    actual[6 * i + j].map(f32::to_bits) == value.map(f32::to_bits),
                    "numerical label or mask",
                )?;
                if active && value.is_some() {
                    self.losses[[0, 0, 2, 1, 1, 3][j]] += 1;
                    if i >= 3 && j <= 1 {
                        self.long_body[i - 3] += 1;
                    }
                }
            }
        }
        if active {
            self.active += 1;
            self.losses[4] += usize::from(current.receipt.is_some());
        }
        if w.latent_origin(t).is_some() {
            self.latent_pairs += 1;
            if measurements(current).iter().any(Option::is_some) {
                self.losses[5] += 2048;
            }
        }
        self.rows += 1;
        Ok(())
    }

    fn check_update(&self, step: Step, update: &training::Update) -> Result<()> {
        let w = Window::for_step(step);
        let (rows, active, latent) = match step {
            Step::Fast1 | Step::Fast => (200, 200, 190),
            Step::Mid => (6000, 600, 599),
            Step::Slow => (216_000, 360, 360),
        };
        let (raw, usable) = if step == Step::Slow {
            (
                [215990, 215950, 215700, 210000, 180000],
                [359, 359, 359, 350, 300],
            )
        } else {
            ([rows; 5], [active; 5])
        };
        need(
            self.rows == rows
                && self.active == active
                && self.latent_pairs == latent
                && self.raw == raw
                && self.usable == usable,
            "window schedule or incomplete support walk",
        )?;
        need(!self.long_body.contains(&0), "missing long body support")?;
        need(
            update.rows == rows as usize
                && update.end_tick == w.end
                && update.counts == self.losses
                && update.optimizer_step
                && update.loss.is_some_and(|x| x.is_finite() && x >= 0.),
            "update, loss or six denominators",
        )
    }
}

pub(super) struct Training {
    step: Step,
    samples: Vec<Sample>,
    history: Prefix,
    support: Support,
    pools: Option<Accumulator>,
    projection: Option<Layer>,
}

impl Training {
    pub(super) fn new(registry: &Registry, step: Step) -> Result<Self> {
        architecture()?;
        let w = Window::for_step(step);
        let entry = registry.entry(Kind::Long, 0)?;
        need(
            step.first() == w.first
                && step.end() == w.end
                && registry.digest()
                    == "sha256:8a2e60af870d8a60db32b409d9cad9bb380907e4e23e67218d67a4a2e65fc794"
                && entry.kind == Kind::Long
                && entry.history == 0
                && entry.family == 0
                && entry.id == "long-0"
                && entry.ticks == LAST
                && entry.split == Split::Train
                && entry.scene == Scene::Work
                && entry.rule == Some(RULE)
                && entry.generation == GENERATION
                && entry.seed == 481027,
            "training source or prescribed window",
        )?;
        let mut stream = registry.observations(entry)?;
        let through = (w.end + 36_000).min(LAST);
        let mut samples = Vec::with_capacity(through as usize);
        let mut history = Prefix::new()?;
        for t in 1..=through {
            let s = stream
                .read()?
                .ok_or("T09w independent: truncated observations")?;
            need(s.tick == t, "observation clock")?;
            // Replay 1..=200 as history only when checking the second window.
            if t < w.first {
                history.remember(&s)?;
            }
            samples.push(s);
        }
        Ok(Self {
            step,
            samples,
            history,
            support: Support::default(),
            pools: None,
            projection: None,
        })
    }

    pub(super) fn start(&mut self, initial: &SavedForward) -> Result<()> {
        need(self.pools.is_none(), "duplicate start")?;
        self.pools = Some(Accumulator::start(
            initial,
            Window::for_step(self.step).first - 1,
        )?);
        Ok(())
    }

    pub(super) fn tick(&mut self, input: &Input, row: &Row, encoder: &Linear) -> Result<()> {
        let w = Window::for_step(self.step);
        let t = w.first + self.support.rows;
        let current = self
            .samples
            .get(t as usize - 1)
            .ok_or("T09w independent: extra row")?;
        need(
            t <= w.end && input.sample == *current,
            "input differs from Observe",
        )?;
        let projection = Layer::read(encoder, 32, 128)?;
        need(
            self.projection
                .as_ref()
                .is_none_or(|previous| previous.same(&projection)),
            "projection changed during a window",
        )?;
        self.history
            .check(input, &projection)
            .map_err(|e| format!("{e} at {t}"))?;
        self.projection = Some(projection);
        let endpoints = H.map(|h| self.samples.get((t + h - 1) as usize).map(|s| &s.obs));
        self.support
            .check_row(w, row, &current.obs, endpoints)
            .map_err(|e| format!("{e} at {t}"))?;
        self.pools
            .as_mut()
            .ok_or("T09w independent: missing start")?
            .push(t, &input.vector)
    }

    pub(super) fn finish(self, update: &training::Update, state: &SavedForward) -> Result<()> {
        self.support.check_update(self.step, update)?;
        self.pools
            .ok_or("T09w independent: missing start")?
            .check(state, update.end_tick)
    }
}

pub(super) fn packs(
    step: Step,
    before_model: &[u8],
    after_model: &[u8],
    adam: &[u8],
) -> Result<()> {
    weights::verify(step, before_model, after_model, adam)
}

pub(super) struct Inference<'a> {
    step: Step,
    model: &'a Model,
    identity: String,
    history: Prefix,
    encoder: Layer,
    heads: numeric::Heads,
    pools: Accumulator,
    hidden: numeric::Held,
    ticks: u64,
    dot_checks: usize,
}

impl<'a> Inference<'a> {
    pub(super) fn new(step: Step, model: &'a Model) -> Result<Self> {
        need(step != Step::Fast1, "unfinished fast candidate")?;
        architecture()?;
        weights::frozen(model)?;
        Ok(Self {
            step,
            model,
            identity: crate::checkpoint::weight_hash(model),
            history: Prefix::new()?,
            encoder: Layer::read(&model.encoder, 32, 128)?,
            heads: numeric::Heads::read(model)?,
            pools: Accumulator::empty(),
            hidden: numeric::Held::new(),
            ticks: 0,
            dot_checks: 0,
        })
    }

    pub(super) fn tick(
        &mut self,
        input: &Input,
        state: &SavedForward,
        prediction: &Prediction,
    ) -> Result<()> {
        let t = self.ticks + 1;
        need(input.sample.tick == t && t <= LAST, "inference order")?;
        let at = |e: String| format!("{e} at {t}");
        self.history.check(input, &self.encoder).map_err(at)?;
        self.pools.push(t, &input.vector).map_err(at)?;
        self.pools.check(state, t).map_err(at)?;
        self.hidden.check(t, &state.h).map_err(at)?;
        numeric::readout(&input.sample.obs, prediction).map_err(at)?;
        if matches!(t, 600 | 1201 | LAST) {
            self.heads.check(state, prediction).map_err(at)?;
            self.dot_checks += 1;
        }
        self.ticks = t;
        Ok(())
    }

    pub(super) fn finish(self) -> Result<()> {
        let updates = match self.ticks {
            1201 => [1201, 120, 2],
            6000 if self.step == Step::Fast => [6000, 600, 10],
            LAST => [LAST, 21600, 360],
            _ => return Err("T09w independent: incomplete inference".into()),
        };
        need(
            self.dot_checks == 2 + usize::from(self.ticks == LAST)
                && self.hidden.updates == updates,
            "inference periods or numerical check coverage",
        )?;
        need(
            self.identity == crate::checkpoint::weight_hash(self.model),
            "frozen values changed",
        )
    }
}
