//! The two child paths. The restoration path never opens direct observations,
//! source history, prediction evidence or a continuation optimizer.
use super::{
    Result,
    archive::{Binding, Issued, retain},
    contract::{LAST, ORIGINS, TEACHER, UPDATE},
    err, now, prefix,
    records::{
        Change, Fit, Measure, Normal, Pin, Plan, Point, Pool, Prediction, Row, State, Summary,
    },
    sha,
    storage::{self, encode, save},
};
use crate::{
    checkpoint,
    resident::{
        body_delta::{self as body, Example, Forecast, Head, Life, Parent},
        parent_training::{Digests, Frozen},
    },
};
use burn::module::Module;
use burn_pack::{DType, Reader};
use cycle_encoder::model::Encoder;
use emo_training_data::Spec;
use std::{collections::BTreeMap, path::Path};

/// Read all paths from the actual inference model, including those frozen by
/// parent training. Weight and projection hashes alone are not the path table.
pub(super) fn measure(parent: &Parent) -> Result<Measure> {
    let model = parent.frozen_model();
    let record = model.clone().into_record().into_bytes().map_err(err)?;
    let reader = Reader::from_bytes(record).map_err(err)?;
    let mut paths = BTreeMap::new();
    for t in reader.into_tensors().map_err(err)? {
        let shape = t.shape.to_vec();
        if t.dtype != DType::F32 || t.byte_len() != 4 * shape.iter().product::<usize>() {
            return Err("wrong frozen tensor type or shape".into());
        }
        let name = t.name.clone();
        let bytes = t.into_bytes().map_err(err)?;
        if bytes
            .as_chunks::<4>()
            .0
            .iter()
            .any(|v| !f32::from_le_bytes(*v).is_finite())
            || paths.insert(name, (shape, sha(&bytes))).is_some()
        {
            return Err("nonfinite or repeated frozen path".into());
        }
    }
    let digests = Digests {
        weights: prefix(&checkpoint::weight_hash(model))?,
        projection: prefix(&Encoder::linear_digest(&model.encoder))?,
        per_path: sha(&encode(&paths)?),
    };
    if digests.weights != prefix(parent.weights_sha256())? || paths.len() != 56 {
        return Err("parent changed or missing parameter".into());
    }
    Ok(Measure { digests, paths })
}

fn bits(data: &[f32]) -> Result<Vec<u32>> {
    if !data.iter().all(|v| v.is_finite()) {
        return Err("nonfinite state or forecast".into());
    }
    Ok(data.iter().map(|v| v.to_bits()).collect())
}

fn pool(p: &crate::Pool) -> Result<Pool> {
    Ok(Pool {
        width: p.width,
        period: p.period,
        count: p.count,
        counts: p.counts,
        sum: bits(&p.sum)?,
        max: bits(&p.max)?,
        last: bits(&p.last)?,
        quarter: [
            bits(&p.quarter[0])?,
            bits(&p.quarter[1])?,
            bits(&p.quarter[2])?,
            bits(&p.quarter[3])?,
        ],
    })
}

fn state(life: &Life<'_>) -> Result<(State, String)> {
    let (s, stream, world) = life.state();
    let result = State {
        stream,
        world,
        h: [bits(&s.h[0])?, bits(&s.h[1])?, bits(&s.h[2])?],
        pools: [pool(&s.pools[0])?, pool(&s.pools[1])?],
    };
    Ok((result, prefix(&cycle_encoder::digest(&s))?))
}

fn prediction(p: &body::Prediction) -> Result<Prediction> {
    if p.parent.iter().chain(&p.values).any(|v| !v.is_finite())
        || p.change
            .iter()
            .flatten()
            .any(|c| !c.raw.is_finite() || !c.delta.is_finite())
    {
        return Err("nonfinite forecast".into());
    }
    Ok(Prediction {
        request: p.request,
        parent: p.parent.map(f32::to_bits),
        values: p.values.map(f32::to_bits),
        change: p.change.map(|v| {
            v.map(|c| Change {
                delta: c.delta.to_bits(),
                raw: c.raw.to_bits(),
                position: format!("{:?}", c.position),
            })
        }),
        features: bits(p.features())?,
    })
}

impl Point {
    fn issued(f: &Forecast, before: State, after: State) -> Result<Self> {
        if before != after || f.tick != before.stream || f.tick != before.world {
            return Err("issue advanced the stream or world".into());
        }
        Ok(Self {
            before,
            after,
            spec: f.spec,
            tick: f.tick,
            sim_ms: f.sim_ms,
            source_sha256: prefix(&f.source_sha256)?,
            forward_sha256: prefix(&f.forward_sha256)?,
            parent_sha256: prefix(&f.parent_sha256)?,
            head_sha256: prefix(&f.head_sha256)?,
            observed_action: f.observed_action,
            current: f.current,
            change_age: f.change_age,
            predictions: [
                prediction(&f.predictions[0])?,
                prediction(&f.predictions[1])?,
            ],
            branches: None,
        })
    }
}

fn emit(
    dir: &Path,
    life: &Life<'_>,
    head: &Head,
    generation: u8,
    examples: Option<&mut Vec<Example>>,
) -> Result<String> {
    let (before, hash) = state(life)?;
    let issued = life.issue(head)?;
    let (after, post_hash) = state(life)?;
    let mut point = Point::issued(issued.forecast(), before, after)?;
    if hash != post_hash || hash != point.forward_sha256 {
        return Err("forecast state digest".into());
    }
    if let Some(batch) = examples {
        if generation != 0 || point.tick != batch.len() as u64 + 1 || point.tick > ORIGINS[1] {
            return Err("invalid training origin".into());
        }
        let example = issued.observe()?;
        point.branches = Some(
            example
                .traces()
                .each_ref()
                .map(|trace| trace.observations.clone()),
        );
        if state(life)?.0 != point.before {
            return Err("branch moved the origin".into());
        }
        batch.push(example);
    }
    save(
        &dir.join(format!("h{generation}-{}.json", point.tick)),
        &point,
    )
}

fn advance(life: &mut Life<'_>, tick: u64) -> Result<Normal> {
    if life.advance()? != tick {
        return Err("ordinary clock".into());
    }
    let (input, source) = life.present()?;
    Ok(Normal {
        tick,
        input: input.clone(),
        source_sha256: prefix(source)?,
    })
}

pub(super) fn require_complete(tick: u64, count: usize) -> Result<()> {
    if tick != UPDATE || count != ORIGINS[1] as usize || tick != ORIGINS[1] + 10 {
        return Err("teacher unavailable".into());
    }
    Ok(())
}

fn update(head: &mut Head, batch: &[Example], tick: u64, points: Vec<String>) -> Result<Fit> {
    require_complete(tick, batch.len())?;
    if points.len() != batch.len()
        || !batch
            .iter()
            .enumerate()
            .all(|(i, e)| e.forecast().tick == i as u64 + 1)
    {
        return Err("batch correspondence".into());
    }
    let update = head.update(batch)?;
    let clocks = super::archive::inspect_rows(&head.save()?.bytes, 1)?;
    let fit = Fit {
        teacher: TEACHER.into(),
        last_tick: tick,
        points,
        rows: std::array::from_fn(|i| Row {
            valid: update.rows[i].valid,
            missing_current: update.rows[i].missing_current,
            missing_endpoint: update.rows[i].missing_endpoint,
            updated: update.rows[i].updated,
            clock: clocks[i],
        }),
        valid: update.valid,
        updated: update.updated,
        loss_sum: format!("{:016x}", update.loss_sum.to_bits()),
        loss_mean: format!("{:016x}", update.loss_mean.ok_or("empty batch")?.to_bits()),
    };
    fit.check()?;
    Ok(fit)
}

struct Session<'a> {
    root: &'a Path,
    spec: Spec,
    parent: Parent,
    identity: Binding<'a>,
    normal: Vec<Normal>,
    measures: Vec<Measure>,
}

impl Session<'_> {
    fn check_model(&mut self) -> Result<()> {
        let m = measure(&self.parent)?;
        if &m.digests != self.identity.model
            || self.measures.first().is_some_and(|prior| prior != &m)
        {
            return Err("frozen weights disagree with last window".into());
        }
        self.measures.push(m);
        Ok(())
    }

    fn direct(&mut self) -> Result<([Pin; 2], Fit)> {
        let dir = self.root.join("direct");
        let mut head = Head::new(&self.parent);
        let zero = self
            .identity
            .publish(self.root, &self.parent, &head, None)?;
        let mut life = Life::new(&self.parent, self.spec)?;
        let mut batch = Vec::new();
        let mut points = Vec::new();
        for tick in 1..=UPDATE {
            self.normal.push(advance(&mut life, tick)?);
            if tick <= ORIGINS[1] {
                points.push(emit(&dir, &life, &head, 0, Some(&mut batch))?);
            }
        }
        let fit = update(
            &mut head,
            &batch,
            self.normal.last().ok_or("no origin")?.tick,
            points,
        )?;
        let after = measure(&self.parent)?;
        if self.measures.first() != Some(&after) {
            return Err("head update altered parent".into());
        }
        self.measures.push(after);
        let next = Binding {
            previous: Some(&zero),
            ..self.identity
        };
        let one = next.publish(self.root, &self.parent, &head, Some(fit.clone()))?;
        // The first post-update forecast is out of the batch. No observation.
        self.normal.push(advance(&mut life, LAST)?);
        emit(&dir, &life, &head, 1, None)?;
        let mut replay = Life::new(&self.parent, self.spec)?;
        for tick in 1..=ORIGINS[1] {
            if advance(&mut replay, tick)? != self.normal[tick as usize - 1] {
                return Err("changed replay origin".into());
            }
            emit(&dir, &replay, &head, 1, None)?;
        }
        Ok(([zero, one], fit))
    }

    fn restored(&mut self, pins: &[Pin; 2]) -> Result<()> {
        let dir = self.root.join("restored");
        let zero = self
            .identity
            .load_from(&self.root.join("h0"), &self.parent, &pins[0])?;
        let next = Binding {
            previous: Some(&pins[0]),
            ..self.identity
        };
        let one = next.load_from(&self.root.join("h1"), &self.parent, &pins[1])?;
        let mut life = Life::new(&self.parent, self.spec)?;
        for tick in 1..=LAST {
            self.normal.push(advance(&mut life, tick)?);
            if tick <= ORIGINS[1] {
                emit(&dir, &life, &zero, 0, None)?;
                emit(&dir, &life, &one, 1, None)?;
            } else if tick == LAST {
                emit(&dir, &life, &one, 1, None)?;
            }
        }
        Ok(())
    }
}

fn parent(root: &Path, plan: &Plan, prior: Option<&Issued>) -> Result<Frozen> {
    let archive = root.join("A");
    let caller = root.join("caller");
    let reg = &plan.parent;
    if let Some(issued) = prior {
        issued.verify(&caller)?;
        let restored = reg.read(&archive, &issued.receipts)?;
        if restored.receipts() != &issued.receipts {
            return Err("different restored receipts".into());
        }
        Ok(restored)
    } else {
        storage::create(&archive)?;
        let initial = reg.register(&archive)?;
        retain(&caller, &initial)?;
        reg.train_designated(&archive, &initial, |r| retain(&caller, r))
    }
}

pub(super) fn execute(
    root: &Path,
    plan: &Plan,
    spec: Spec,
    prior: Option<Issued>,
    started_ns: u64,
) -> Result<Summary> {
    let role = if prior.is_some() {
        "restored"
    } else {
        "direct"
    };
    storage::create(&root.join(role))?;
    let frozen = parent(root, plan, prior.as_ref())?;
    if frozen.registration() != &plan.parent {
        return Err("wrong designated parent".into());
    }
    let evidence = frozen.evidence();
    super::compare::training(evidence)?;
    let model = &evidence.windows[1].current;
    let receipts = frozen.receipts();
    let mut session = Session {
        root,
        spec,
        parent: Parent::new(frozen.model().clone())?,
        identity: Binding {
            plan,
            receipts,
            model,
            previous: None,
        },
        normal: Vec::new(),
        measures: Vec::new(),
    };
    session.check_model()?;
    let (heads, fit) = match prior {
        None => {
            let (pins, fit) = session.direct()?;
            (pins, Some(fit))
        }
        Some(issued) => {
            session.restored(&issued.heads)?;
            (issued.heads, None)
        }
    };
    session.check_model()?;
    Ok(Summary {
        role: role.into(),
        pid: std::process::id(),
        supervisor: plan.supervisor,
        started_ns,
        ended_ns: now()?,
        executable: plan.parent.binding.executable.clone(),
        run_id: plan.parent.run_id.clone(),
        plan: plan.digest()?,
        receipts: receipts.clone(),
        evidence: evidence.clone(),
        measures: session.measures,
        heads,
        normal: session.normal,
        fit,
    })
}
