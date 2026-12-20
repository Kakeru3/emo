//! Independent checks for D-T09v-01. No right to create streams, train,
//! issue requests or alter the evidence being checked. Negative fixtures
//! with untrusted rows are restricted to the test binary.
use super::{
    audit::{Entry, Input, Outcome, Pair, Rule},
    world,
};
use crate::training::{self, Update};
use burn::nn::Linear;
use emo_training_data::{Action, Kind, Promise, Row, Scene, Split, Teacher};
use serde_json::{Value, json};

mod input;
mod requests;
mod series;
#[cfg(test)]
mod tests;
pub(super) use series::Stream;

type Check<T> = Result<T, String>;
const INTERVALS: [u64; 5] = [10, 50, 300, 6_000, 36_000];
const GENERATION: &str = "emo.c040.cohort.train.v1";
const MOVES: [[Action; 2]; 8] = {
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

fn require(ok: bool, why: &str) -> Check<()> {
    if ok {
        Ok(())
    } else {
        Err(format!("T09v oracle: {why}"))
    }
}

// Construct a schedule by dealing the ordered scene counts round-robin
// into sets of four families. Do not call any of the allocation functions.
fn short_scenes() -> Vec<Vec<Scene>> {
    use Scene::*;
    let mut deals = (0..4).map(|_| Vec::with_capacity(25)).collect::<Vec<_>>();
    let mut next = 0;
    for (scene, n) in [
        (Work, 35),
        (Shared, 25),
        (Uncertain, 20),
        (Explore, 10),
        (Recovery, 10),
    ] {
        for _ in 0..n {
            deals[next].push(scene);
            next = (next + 1) % 4;
        }
    }
    deals
}

fn entry(row: &Entry, family: u32, scene: Scene, duration: u64) -> Check<()> {
    let name = match row.kind {
        Kind::Short => "short",
        Kind::Long => "long",
    };
    let split = match family {
        0..32 => Split::Train,
        32..36 => Split::Validation,
        36..40 => Split::Test,
        _ => return Err("T09v oracle: family out of range".into()),
    };
    require(
        row.id == format!("{name}-{}", row.history)
            && row.generation == GENERATION
            && row.seed == 481027
            && row.ticks == duration
            && row.family == family
            && row.scene == scene
            && row.split == split,
        "roster row",
    )?;
    if split == Split::Train {
        let rule = row
            .rule
            .as_ref()
            .ok_or("T09v oracle: unassigned training rule")?;
        require(
            rule.pair == MOVES[family as usize / 4] && u32::from(rule.condition) == family % 4,
            "wrong mechanism",
        )
    } else {
        require(row.rule.is_none(), "executable holdout")
    }
}

fn matrix(rules: &[Rule]) -> Check<Value> {
    require(rules.len() == 32, "missing mechanism")?;
    // Each bit represents one pair of a witnessed history and an ordered
    // two-action stimulus. Query the actual response logic in a clean state.
    let mut signatures: Vec<u32> = Vec::with_capacity(32);
    let mut comparisons = 0;
    for (family, rule) in rules.iter().enumerate() {
        let mut bits = 0_u32;
        for (order, moves) in MOVES.into_iter().enumerate() {
            for cue in 0_u8..4 {
                let positive = world::willing(rule, moves, cue);
                let test = order * 4 + usize::from(cue);
                bits |= u32::from(positive) << test;
            }
        }
        require(bits == 1 << family, "witness/ordered action response")?;
        for &previous in &signatures {
            let diff: u32 = bits ^ previous;
            require(diff.count_ones() == 2, "identical behavior")?;
            comparisons += 1;
        }
        signatures.push(bits);
    }
    require(comparisons == 496, "incomplete behavior contrast")?;
    Ok(json!({"masks":signatures, "contrasts":comparisons}))
}

pub(super) fn plan(entries: &[Entry]) -> Check<Value> {
    require(entries.len() == 1040, "roster length")?;
    let deals = short_scenes();
    let mut counts = [[0_u64; 2]; 3];
    let mut scene_counts = [0_u64; 5];
    let mut mechanisms = Vec::new();
    let mut shorts = entries[..1000].iter().enumerate();
    for (family, long) in entries[1000..].iter().enumerate() {
        require(
            long.kind == Kind::Long && long.history == family as u32,
            "long key/order",
        )?;
        entry(long, family as u32, Scene::Work, 216_000)?;
        let group = match long.split {
            Split::Train => 0,
            Split::Validation => 1,
            Split::Test => 2,
        };
        counts[group][1] += 1;
        if let Some(rule) = long.rule {
            mechanisms.push(rule);
        }
        for &scene in &deals[family % 4] {
            let (number, short) = shorts.next().ok_or("T09v oracle: missing short key")?;
            require(
                short.kind == Kind::Short && short.history == number as u32,
                "short key/order",
            )?;
            entry(short, family as u32, scene, 1200)?;
            counts[group][0] += 1;
            if group == 0 {
                let index = match scene {
                    Scene::Work => 0,
                    Scene::Shared => 1,
                    Scene::Uncertain => 2,
                    Scene::Explore => 3,
                    Scene::Recovery => 4,
                };
                scene_counts[index] += 1;
            }
        }
    }
    require(
        shorts.next().is_none()
            && counts == [[800, 32], [100, 4], [100, 4]]
            && scene_counts == [280, 200, 160, 80, 80],
        "roster totals",
    )?;
    Ok(
        json!({"split":counts, "training_scenes":scene_counts, "rules":matrix(&mechanisms)?,
            "horizons":INTERVALS,
            "stream_observed_columns":["nutrition","fatigue","progress","epoch","notice","promise_event",
                "reply","task","receipt","shared_count"],
            "stream_opportunities":["prepared","matched","heard_yes","heard_decline","joint_success",
                "correction","reunion"],
            "observed_window_columns":["nutrition","fatigue","progress","task","settled","reply"],
            "loss_columns":["body","task_and_promise","progress","reply","receipt","latent"]
        }),
    )
}

fn label(t: &Teacher) -> [Option<f32>; 6] {
    let scaled = |v: Option<u16>| v.map(|n| f32::from(n) / 1000.);
    [
        scaled(t.nutrition),
        scaled(t.fatigue),
        scaled(t.goal_progress),
        t.task_succeeded.map(f32::from),
        match t.promise {
            Some(Promise::Kept) => Some(1.),
            Some(Promise::Missed) => Some(0.),
            _ => None,
        },
        t.partner_observed_response.map(f32::from),
    ]
}

// Use the observations of the original 200 ticks, including all five
// forecast horizons. Only the latent teacher stops at the window end.
// The stream checker subsequently matches each teacher against the
// observation-only run of Long 0 and the rows actually used here.
type Denominators = ([[usize; 6]; 5], [usize; 6]);
fn denominators(rows: &[Row]) -> Check<Denominators> {
    let mut present = [[0; 6]; 5];
    let mut losses = [0; 6];
    for (index, row) in rows.iter().enumerate() {
        require(row.tick == 1 + index as u64, "training tick")?;
        let actual = training::targets(row);
        for (k, forecast) in row.future.iter().enumerate() {
            require(forecast.offset_ticks == INTERVALS[k], "training horizon")?;
            let expected = label(
                forecast
                    .observed
                    .as_ref()
                    .ok_or("T09v oracle: truncated Long 0")?,
            );
            for (j, y) in expected.into_iter().enumerate() {
                require(
                    y.map(f32::to_bits) == actual[k * 6 + j].map(f32::to_bits)
                        && y.is_none_or(|v| (0.0..=1.0).contains(&v)),
                    "training label or mask",
                )?;
                present[k][j] += usize::from(y.is_some());
            }
        }
        let o = &row.input;
        losses[4] += usize::from(o.receipt.is_some());
        if index >= 10
            && [o.nutrition, o.fatigue, o.project_progress]
                .iter()
                .any(Option::is_some)
        {
            losses[5] += 2048;
        }
    }
    for [n, f, p, t, a, r] in present {
        losses[0] += n + f;
        losses[1] += t + a;
        losses[2] += p;
        losses[3] += r;
    }
    Ok((present, losses))
}

pub(super) fn trained(
    rows: &[Row],
    inputs: &[Input],
    update: &Update,
    projection: &Linear,
) -> Check<Value> {
    require(rows.len() == 200 && inputs.len() == 200, "training length")?;
    for (row, input) in rows.iter().zip(inputs) {
        require(
            row.input == input.sample.obs && row.tick == input.sample.tick,
            "training input",
        )?;
    }
    let (horizons, counts) = denominators(rows)?;
    require(
        crate::Profile::Full.dims() == [512, 1024, 512]
            && crate::Profile::Full.width() == 512
            && crate::Profile::Full.windows()[0] == 200
            && crate::RATES == [1, 10, 600]
            && crate::TAU_SECONDS == [2., 60., 3600.]
            && training::LOSS_WEIGHTS == [1., 1., 0.5, 0.5, 0.5, 0.25]
            && training::LR == 0.001
            && update.end_tick == 200
            && update.rows == 200
            && counts == update.counts
            && !counts.contains(&0)
            && update.optimizer_step
            && update.loss.is_some_and(|v| v.is_finite() && v >= 0.),
        "training update",
    )?;
    Ok(
        json!({"inputs":input::inspect(inputs,projection)?, "observed":horizons, "loss_counts":counts}),
    )
}

pub(super) fn observed(
    inputs: &[Input],
    pairs: &[Pair],
    outcomes: &[Outcome],
    reversed: &[Pair],
    frozen: &crate::Model,
    traces: &[Vec<u8>],
) -> Check<Value> {
    require(
        inputs.len() == 1212
            && traces.len() == 1212
            && pairs.len() == 12
            && outcomes.len() == 12
            && reversed.len() == 5,
        "inference lengths",
    )?;
    let features = input::inspect(inputs, &frozen.encoder)?;
    let claims = requests::verify(inputs, pairs, outcomes, reversed, frozen, traces)?;
    Ok(json!({"inputs":features, "requests":claims}))
}
