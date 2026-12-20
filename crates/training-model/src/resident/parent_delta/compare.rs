//! Structural and bitwise checks. The separately authored checker reconstructs
//! the observations, recurrent state, predictions, losses and optimizer.
use super::{
    Result,
    contract::LAST,
    records::{Fit, Plan, Point, Route, Summary},
    sha,
    storage::{encode, entries, load},
};
use crate::resident::parent_training::Evidence;
use emo_training_data::Action;
use std::path::Path;

pub(super) fn training(e: &Evidence) -> Result<()> {
    if e.windows.len() != 2
        || e.probe.as_ref().is_none_or(|probe| {
            probe.tick != 10
                || probe
                    .output_bits
                    .iter()
                    .any(|&b| !f32::from_bits(b).is_finite())
        })
    {
        return Err("two windows and finite probe required".into());
    }
    let mut prior = &e.initial;
    for (index, w) in e.windows.iter().enumerate() {
        let t = 1 + index as u64;
        let loss = f32::from_bits(w.loss_bits);
        if w.rows != 200
            || w.end_tick != 200 * t
            || w.groups != [200 * t, 20 * t, 0]
            || !w.optimizer_step
            || !loss.is_finite()
            || loss < 0.
            || w.model_paths != 56
            || w.moment_paths != 24
            || w.moment_time != t
            || w.counts[..4].iter().all(|&n| n == 0)
            || w.counts[4..].contains(&0)
            || (index == 0 && w.projection_nonzero != [true, true])
            || w.current.weights == prior.weights
            || w.current.weights == e.initial.weights
            || w.current.projection == prior.projection
            || w.current.projection == e.initial.projection
        {
            return Err("training boundary".into());
        }
        prior = &w.current;
    }
    Ok(())
}

impl Route {
    pub(super) fn load(dir: &Path, summary: Summary) -> Result<Self> {
        let mut names = vec!["summary.json".to_owned()];
        let mut point = |generation: u8, tick: u64| -> Result<Point> {
            let file = format!("h{generation}-{tick}.json");
            let value = load(&dir.join(&file))?;
            names.push(file);
            Ok(value)
        };
        let h0 = (1..=20).map(|t| point(0, t)).collect::<Result<_>>()?;
        let h1 = (1..=20)
            .chain([LAST])
            .map(|t| point(1, t))
            .collect::<Result<_>>()?;
        entries(dir, &names.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(Self { summary, h0, h1 })
    }
}

fn point(plan: &Plan, s: &Summary, p: &Point, generation: usize, tick: u64) -> Result<()> {
    if p.spec != plan.spec || p.tick != tick || p.sim_ms != 100 * tick {
        return Err("origin sequence".into());
    }
    let normal = &s.normal[tick as usize - 1];
    if normal.tick != tick
        || normal.source_sha256 != p.source_sha256
        || normal.input.action != p.observed_action
        || normal.input.receipt.is_some()
        || p.parent_sha256 != s.evidence.windows[1].current.weights
        || p.head_sha256 != s.heads[generation].body
    {
        return Err("origin binding".into());
    }
    if p.before != p.after
        || p.before.stream != tick
        || p.before.world != tick
        || p.before.h.each_ref().map(Vec::len) != [512, 1024, 512]
        || p.before.h[2].iter().any(|&b| b != 0)
        || p.before.pools[0].count != tick as usize % 10
        || p.before.pools[1].count != tick as usize
    {
        return Err("issue state".into());
    }
    if p.current != [normal.input.nutrition, normal.input.fatigue] {
        return Err("current mask or value".into());
    }
    for (y, request) in p.predictions.iter().zip([Action::Eat, Action::Rest]) {
        if y.request != request || y.features.len() != 2064 {
            return Err("request or width".into());
        }
        if y.parent[2..] != y.values[2..] {
            return Err("maintained outputs".into());
        }
        for (axis, observed) in p.current.iter().enumerate() {
            if y.change[axis].is_some() != observed.is_some() {
                return Err("forecast mask".into());
            }
            match observed {
                None if y.values[axis] != y.parent[axis] => {
                    return Err("missing axis fallback".into());
                }
                Some(x)
                    if generation == 0 && y.values[axis] != (f32::from(*x) / 1000.).to_bits() =>
                {
                    return Err("initial known axis".into());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

// Exact equality on a shared origin, comparing all values carried across
// generations. Between processes the head and its changed values must match too.
fn compare(a: &Point, b: &Point, same_generation: bool) -> Result<()> {
    if a.before != b.before || a.forward_sha256 != b.forward_sha256 {
        return Err("forward comparison".into());
    }
    if a.source_sha256 != b.source_sha256
        || a.change_age != b.change_age
        || a.current != b.current
        || a.observed_action != b.observed_action
        || a.parent_sha256 != b.parent_sha256
        || (same_generation && a.head_sha256 != b.head_sha256)
    {
        return Err("common origin".into());
    }
    for (x, y) in a.predictions.iter().zip(&b.predictions) {
        if x.parent != y.parent {
            return Err("parent forecast".into());
        }
        if x.features != y.features {
            return Err("forecast features".into());
        }
        if same_generation && x != y {
            return Err("head forecast".into());
        }
    }
    Ok(())
}

fn training_points(route: &Route, fit: &Fit) -> Result<()> {
    let mut counts = [[0_usize; 3]; 4];
    for (i, p) in route.h0.iter().enumerate() {
        if fit.points[i] != sha(&encode(p)?) {
            return Err("training point digest".into());
        }
        for (request, observations) in p
            .branches
            .as_ref()
            .ok_or("missing branches")?
            .iter()
            .enumerate()
        {
            if observations[0].action != p.predictions[request].request {
                return Err("branch request".into());
            }
            let end = &observations[9];
            for (axis, value) in [end.nutrition, end.fatigue].into_iter().enumerate() {
                let row = &mut counts[2 * request + axis];
                row[0] += usize::from(value.is_some() && p.current[axis].is_some());
                row[1] += usize::from(p.current[axis].is_none());
                row[2] += usize::from(value.is_none());
            }
        }
    }
    for (counts, row) in counts.iter().zip(&fit.rows) {
        if *counts != [row.valid, row.missing_current, row.missing_endpoint] {
            return Err("training denominators".into());
        }
    }
    Ok(())
}

pub(super) fn verify(plan: &Plan, direct: &Route, restored: &Route) -> Result<usize> {
    let d = &direct.summary;
    let r = &restored.summary;
    if d.role != "direct"
        || r.role != "restored"
        || d.pid == r.pid
        || d.ended_ns > r.started_ns
        || r.fit.is_some()
        || d.heads != r.heads
        || d.receipts != r.receipts
        || d.evidence != r.evidence
        || d.normal != r.normal
        || d.normal.len() != 31
    {
        return Err("route identity".into());
    }
    training(&d.evidence)?;
    if d.measures.len() != 3
        || r.measures.len() != 2
        || d.measures[0].digests != d.evidence.windows[1].current
        || d.measures[0].paths.len() != 56
        || d.measures
            .iter()
            .chain(&r.measures)
            .any(|m| m != &d.measures[0])
    {
        return Err("measured paths".into());
    }
    for route in [direct, restored] {
        if route.h0.len() != 20 || route.h1.len() != 21 {
            return Err("point count".into());
        }
        if route.h1.iter().any(|p| p.branches.is_some()) {
            return Err("unexpected H1 branches".into());
        }
    }
    if restored.h0.iter().any(|p| p.branches.is_some()) {
        return Err("restoration branched".into());
    }
    let fit = d.fit.as_ref().ok_or("no update")?;
    fit.check()?;
    let mut changed = 0;
    for i in 0..=20 {
        let tick = if i == 20 { LAST } else { i as u64 + 1 };
        point(plan, d, &direct.h1[i], 1, tick)?;
        point(plan, r, &restored.h1[i], 1, tick)?;
        compare(&direct.h1[i], &restored.h1[i], true)?;
        if i < 20 {
            let a = &direct.h0[i];
            let b = &direct.h1[i];
            point(plan, d, a, 0, tick)?;
            point(plan, r, &restored.h0[i], 0, tick)?;
            compare(a, &restored.h0[i], true)?;
            compare(a, b, false)?;
            for (x, y) in a.predictions.iter().zip(&b.predictions) {
                for (axis, known) in a.current.iter().enumerate() {
                    changed += usize::from(known.is_some() && x.values[axis] != y.values[axis]);
                }
            }
        }
    }
    if changed == 0 {
        return Err("no known-axis output changed".into());
    }
    training_points(direct, fit)?;
    Ok(changed)
}
