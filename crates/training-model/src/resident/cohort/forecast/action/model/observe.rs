//! Advance only the ordinary observer here. A direct grant can consume
//! sealed requests between advances. Restore never has such a grant.
use super::*;
use head::Recent;

pub(super) struct Recorded {
    pub(super) walk: Walk,
    pub(super) before: Vec<Reading>,
    pub(super) end: u64,
    trace: Trace,
}

#[derive(Default)]
struct Trace {
    normal: Vec<String>,
    groups: [u64; 3],
    pending: [usize; 2],
}

fn digest(trace: &[u8], age: Option<u8>) -> Result<String> {
    hash(&(sha(trace), age))
}

struct Stream<'a> {
    parent: &'a Parent<'a>,
    cursor: Cursor,
    forward: Forward,
    device: Device,
    recent: Recent,
    trace: Trace,
}

impl<'a> Stream<'a> {
    fn open(parent: &'a Parent<'a>, archive: Option<&mut Archive>) -> Result<Self> {
        let role = if archive.is_some() {
            Purpose::Forecast
        } else {
            Purpose::Observe
        };
        let registry = parent.registry;
        let ticket = registry.issue(registry.entry(Kind::Long, 5)?, role)?;
        let device = Device::flex();
        let forward = Forward::new(Profile::Full, &device);
        let empty = learn::forward(&forward, 0)?;
        if let Some(archive) = archive {
            archive.record(
                "forecast-open",
                json!({"ticket":ticket,"empty":empty,
                "weights":parent.summary["model"],"source":parent.identity}),
            )?;
        }
        Ok(Self {
            parent,
            cursor: Cursor::open(ticket)?,
            forward,
            device,
            recent: Recent::default(),
            trace: Trace::default(),
        })
    }

    fn step(&mut self, tick: u64) -> Result<(Input, Value, Vec<u8>)> {
        if self.cursor.tick() + 1 != tick || tick > END {
            return Err("ordinary forecast clock".into());
        }
        let model = self.parent.model;
        let d = &self.device;
        let (sample, future, (input, x, values)) = self
            .cursor
            .advance(|past, current| {
                let (input, x) = past.project(current, past.slots(current)?, &model.encoder, d)?;
                let values = evidence::input(&input, past)?;
                Ok((input, x, values))
            })?
            .ok_or("missing ordinary observation")?;
        if future.is_some() || sample != input.sample || sample.tick != tick {
            return Err("forecast observation origin or teacher".into());
        }
        self.recent.observe(body(&sample.obs));
        self.forward
            .step_encoded(&RecurrentPass::inference(model, d), x);
        let state = learn::forward(&self.forward, tick)?;
        self.trace.groups[0] += 1;
        for (index, (pool, period)) in self.forward.pools.iter().zip([10, 600]).enumerate() {
            let mut expected = [0; 4];
            for i in 0..tick as usize % period {
                expected[i * 4 / period] += 1;
            }
            if pool.counts != expected {
                return Err("incorrect partial pool support".into());
            }
            self.trace.pending[index] = pool.count;
            self.trace.groups[index + 1] += u64::from(pool.count == 0);
        }
        if state["due"] != json!(self.trace.groups)
            || state["remaining"] != json!(self.trace.pending)
        {
            return Err("incomplete forward schedule".into());
        }
        // Keep exactly the same trace shape as forecast::step for replay.
        let trace = json!({"normal":self.cursor.state()?,"input":values,"forward":state});
        let raw = encode(&trace)?;
        self.trace.normal.push(digest(&raw, self.recent.age)?);
        Ok((input, trace, raw))
    }

    fn unchanged(&self, trace: &Value) -> Result<()> {
        unchanged(&trace["normal"], &self.cursor.state()?)?;
        if trace["forward"] != learn::forward(&self.forward, self.cursor.tick())?
            || self.trace.normal.last() != Some(&digest(&encode(trace)?, self.recent.age)?)
        {
            return Err("altered ordinary trace or forward state".into());
        }
        Ok(())
    }

    fn read(&self, input: &Input, trace: &Value, initial: &Head) -> Result<(Pair, Reading)> {
        let current = &input.sample;
        if current.tick != self.cursor.tick()
            || trace["input"]["observation"] != json!(current.obs)
            || trace["input"]["chain"] != current.chain
            || self.recent.current != body(&current.obs)
        {
            return Err("wrong read origin".into());
        }
        let predict = |request| {
            forecast::predict(
                self.parent.model,
                &self.forward,
                current,
                request,
                &self.device,
            )
        };
        let pair = Pair {
            tick: current.tick,
            predictions: [predict(ORDER[0])?, predict(ORDER[1])?],
        };
        forecast::validate(&pair, ORDER)?;
        let reading = initial.first(&pair, self.recent)?;
        self.unchanged(trace)?;
        Ok((pair, reading))
    }
}

pub(super) fn unchanged(normal: &Value, current: &str) -> Result<()> {
    if normal != current {
        return Err("branch or forecast wrote back to ordinary state".into());
    }
    Ok(())
}

pub(super) fn direct(
    parent: &Parent<'_>,
    h0: &Head,
    grant: &mut permit::Grant<'_>,
    archive: &mut Archive,
    journal: &mut Journal,
) -> Result<Recorded> {
    let mut stream = Stream::open(parent, Some(archive))?;
    let mut inputs = Vec::new();
    let mut pairs = Vec::new();
    let mut outcomes = Vec::new();
    let mut original = Vec::new();
    let mut before = Vec::new();
    let mut anchor = None;
    let mut distinct = 0;
    let mut different = 0;
    for tick in 1..=END {
        if tick.is_multiple_of(50) {
            journal.guard()?;
        }
        let (input, trace, raw) = stream.step(tick)?;
        let record = archive.record("normal", trace.clone())?.binding();
        if (START..=LAST).contains(&tick) {
            stream.cursor.eligible()?;
            let (pair, reading) = stream.read(&input, &trace, h0)?;
            let [a, b] = &pair.predictions;
            different += usize::from(a.values[..18] != b.values[..18]);
            let origin = permit::Origin {
                current: &input.sample,
                trace: &trace,
                record: &record,
                parent: &pair,
                reading: &reading,
            };
            let (outcome, checkpoint) =
                grant.acquire(origin, &mut stream.cursor, archive, journal)?;
            if let Some(checkpoint) = checkpoint
                && anchor.replace(checkpoint).is_some()
            {
                return Err("multiple anchors".into());
            }
            stream.unchanged(&trace)?;
            distinct += usize::from(forecast::contrast(&outcome, &input.sample));
            pairs.push(pair);
            outcomes.push(outcome);
            before.push(reading);
        }
        inputs.push(input);
        original.push(raw);
    }
    if distinct == 0 || different == 0 || pairs.len() != 12 || outcomes.len() != 12 {
        return Err("short-output or endpoint contrast".into());
    }
    let end = stream.cursor.tick();
    archive.record(
        "observed",
        json!({"pairs":pairs.len(),"observed_contrasts":distinct,
        "short_differences":different,"normal":stream.cursor.state()?,
        "end":learn::forward(&stream.forward,end)?}),
    )?;
    parent.check(journal)?;
    let walk = Walk {
        inputs,
        pairs,
        outcomes,
        original,
        anchor: anchor.ok_or("missing anchor")?,
    };
    Ok(Recorded {
        walk,
        before,
        end,
        trace: stream.trace,
    })
}

pub(super) fn restore(
    parent: &Parent<'_>,
    h0: &Head,
    h1: &Head,
    journal: &Journal,
) -> Result<Value> {
    let mut stream = Stream::open(parent, None)?;
    let mut compared = Comparison::default();
    for tick in 1..=END {
        if tick.is_multiple_of(50) {
            journal.guard()?;
        }
        let (input, trace, _) = stream.step(tick)?;
        if stream.cursor.eligible().is_ok() {
            return Err("restore has branch access".into());
        }
        if (START..=LAST).contains(&tick) {
            let (pair, first) = stream.read(&input, &trace, h0)?;
            let current = body(&input.sample.obs);
            let second = h1.again(&pair, current, &first)?;
            compared.add(current, &pair, &first, &second)?;
            stream.unchanged(&trace)?;
        }
    }
    compared.finish(&stream.trace, h0, h1)
}

impl Recorded {
    pub(super) fn read_again(&self, h1: &Head) -> Result<Vec<Reading>> {
        self.walk
            .pairs
            .iter()
            .zip(&self.before)
            .map(|(pair, first)| {
                let current = &self.walk.inputs[pair.tick as usize - 1].sample.obs;
                h1.again(pair, body(current), first)
            })
            .collect()
    }

    pub(super) fn comparison(&self, h0: &Head, h1: &Head, after: &[Reading]) -> Result<Value> {
        let mut compared = Comparison::default();
        for ((pair, first), second) in self.walk.pairs.iter().zip(&self.before).zip(after) {
            let current = &self.walk.inputs[pair.tick as usize - 1].sample.obs;
            compared.add(body(current), pair, first, second)?;
        }
        compared.finish(&self.trace, h0, h1)
    }
}

#[derive(Default)]
struct Comparison {
    pairs: Vec<String>,
    transition: usize,
    raw: usize,
    parent: usize,
    features: usize,
    read: [usize; 2],
    retained: [usize; 2],
    changed: usize,
}

impl Comparison {
    fn add(&mut self, current: Body, pair: &Pair, first: &Reading, second: &Reading) -> Result<()> {
        forecast::validate(pair, ORDER)?;
        if pair.tick != START + self.pairs.len() as u64
            || pair.tick != first.tick
            || pair.tick != second.tick
            || first.age != second.age
            || first.phi != second.phi
        {
            return Err("comparison order or changed features".into());
        }
        for (i, p) in pair.predictions.iter().enumerate() {
            self.transition += p.transition.len();
            self.raw += p.raw.len();
            self.parent += p.values.len();
            self.features += first.phi[i].len();
            for (generation, reading) in [first, second].into_iter().enumerate() {
                let values = &reading.values[i];
                if values.len() != 30 || values[2..] != p.values[2..] {
                    return Err("changed non-body reading".into());
                }
                self.read[generation] += values.len();
                self.retained[generation] += values[2..].len();
                for (axis, x) in current.into_iter().enumerate() {
                    match (x, reading.changes[i][axis]) {
                        (None, None) if values[axis] == p.values[axis] => {}
                        (Some(v), Some(c)) => {
                            if values[axis] != (f64::from_bits(c.clipped) as f32).to_bits()
                                || (generation == 0
                                    && values[axis] != (f32::from(v) / 1000.).to_bits())
                            {
                                return Err("incorrect body replacement".into());
                            }
                            self.changed += usize::from(values[axis] != first.values[i][axis]);
                        }
                        _ => return Err("unknown axis replacement or mask".into()),
                    }
                }
            }
        }
        self.pairs.push(hash(&(pair, first, second))?);
        Ok(())
    }

    fn finish(self, trace: &Trace, h0: &Head, h1: &Head) -> Result<Value> {
        if trace.normal.len() != END as usize
            || trace.groups != [1212, 121, 2]
            || trace.pending != [2, 12]
            || self.pairs.len() != 12
            || self.transition != 49152
            || self.raw != 720
            || self.parent != 720
            || self.features != 49536
            || self.read != [720; 2]
            || self.retained != [672; 2]
            || self.changed == 0
        {
            return Err("forecast comparison coverage or no changed reading".into());
        }
        Ok(json!({
            "normal":trace.normal,"pairs":self.pairs,"counts":{
                "normal":trace.normal.len(),"groups":trace.groups,"pending":trace.pending,
                "pairs":self.pairs.len(),"transition":self.transition,"raw":self.raw,
                "parent":self.parent,"features":self.features,"h0":self.read[0],"h1":self.read[1],
                "retained":self.retained,"changed":self.changed,"clocks":[h0.clocks(),h1.clocks()]
            }
        }))
    }
}
