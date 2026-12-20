//! The expected SHA selects one cumulative receipt. Derive every prior
//! receipt from it, never from directory order or from a payload just read.
pub(super) mod fs;
mod negative;
#[cfg(test)]
mod tests;

use super::*;
use crate::resident::cohort::stream::usage;
use fs::{Location, Pair, exact, external, mkdir, names, private, publish, read, store};
use protocol::{Call, FORMAT, Pin, Plan, Work, digest, schedule};
use std::collections::{BTreeMap, BTreeSet};

pub(super) use fs::owner;
pub(super) use negative::challenge;
const MIB: u64 = 1 << 20;
const REG: &str = "registration";
const POINTS: [u64; 17] = [
    1, 10, 199, 200, 201, 399, 400, 590, 599, 600, 601, 1199, 1200, 1201, 6000, 215990, END,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    format: String,
    plan: Plan,
    locations: [Location; 2],
    call: Call,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Boundary {
    step: Step,
    manifest: Pin,
    files: BTreeMap<String, Pin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    format: String,
    id: Identity,
    plan_sha: String,
    registration: Pin,
    boundaries: Vec<Boundary>,
}
impl Receipt {
    fn new(plan: &Plan, registration: &[u8]) -> Result<Self> {
        Ok(Self {
            format: FORMAT.into(),
            id: plan.id.clone(),
            plan_sha: hash(plan)?,
            registration: Pin::new(registration),
            boundaries: vec![],
        })
    }
    fn path(expected: &str) -> Result<String> {
        Ok(format!("receipt-{}.json", digest(expected)?))
    }
    fn issue(&self, pair: &Pair<'_>) -> Result<String> {
        let raw = encode(self)?;
        let expected = sha(&raw);
        external(pair.outside, &Self::path(&expected)?, &raw)?;
        Ok(expected)
    }
    fn prefix(&self, n: usize) -> Self {
        let mut issued = self.clone();
        issued.boundaries.truncate(n);
        issued
    }
    fn grant(&self, step: Step, call: &Call) -> Result<(Origin, Grant)> {
        if self.id.schedule().get(self.boundaries.len()) != Some(&step) {
            return Err("boundary order".into());
        }
        let history: Vec<_> = self
            .boundaries
            .iter()
            .map(|r| r.manifest.sha256.clone())
            .collect();
        let last = step.end();
        let origin = Origin {
            format: FORMAT.into(),
            id: self.id.clone(),
            plan_sha: self.plan_sha.clone(),
            registration: self.registration.sha256.clone(),
            parent: history.last().unwrap_or(&self.registration.sha256).clone(),
            history,
            call: call.clone(),
            step,
            candidate: self.id.series == Series::A && step != Step::Fast1,
            first: step.first(),
            last,
            groups: [last, last / 10, last / 600],
            loss_coefficients: crate::training::LOSS_WEIGHTS.map(f32::to_bits),
            learning_rate_bits: crate::training::LR.to_bits(),
        };
        let binding = hash(&origin)?;
        Ok((
            origin,
            Grant {
                run: self.id.run.clone(),
                step,
                binding,
            },
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    format: String,
    id: Identity,
    plan_sha: String,
    registration: String,
    parent: String,
    history: Vec<String>,
    call: Call,
    step: Step,
    candidate: bool,
    first: u64,
    last: u64,
    groups: [u64; 3],
    loss_coefficients: [u32; 6],
    learning_rate_bits: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    origin: Origin,
    binding: String,
    summary: engine::Summary,
    files: BTreeMap<String, Pin>,
}
impl Manifest {
    fn authenticate(&self, prior: &Receipt, entry: &Boundary) -> Result<Grant> {
        let (origin, grant) = prior.grant(entry.step, &self.origin.call)?;
        if self.origin != origin || self.binding != grant.binding || self.files != entry.files {
            return Err("manifest origin or ownership".into());
        }
        Ok(grant)
    }
}

fn point_names(label: &str, first: u64, last: u64) -> BTreeSet<String> {
    POINTS
        .into_iter()
        .filter(|t| (first..=last).contains(t))
        .map(|t| format!("{label}-{t}.json"))
        .collect()
}
fn expected_names(step: Step) -> BTreeSet<String> {
    let mut paths = point_names("train", step.first(), step.end());
    paths.extend(
        [
            "model.bpk",
            "adam.bpk",
            "source.json",
            "forward.json",
            "rows.json",
        ]
        .map(str::to_owned),
    );
    paths
}
fn limit(name: &str) -> u64 {
    match name {
        "model.bpk" => 96 * MIB,
        "adam.bpk" => 160 * MIB,
        _ => MIB,
    }
}
fn check_bytes(files: &Files, expected: &BTreeSet<String>) -> Result<()> {
    if !files.keys().eq(expected.iter()) {
        return Err("payload names".into());
    }
    for (name, raw) in files {
        if raw.is_empty() || raw.len() as u64 > limit(name) {
            return Err("payload size".into());
        }
        if name.ends_with(".json") {
            decode::<serde_json::Value>(raw)?;
        }
    }
    Ok(())
}
fn pins(files: &Files) -> BTreeMap<String, Pin> {
    files
        .iter()
        .map(|(name, raw)| (name.clone(), Pin::new(raw)))
        .collect()
}

struct Window {
    grant: Grant,
    call: Call,
    summary: engine::Summary,
    files: Files,
}
impl Window {
    fn load(path: &Path, prior: &Receipt, entry: &Boundary) -> Result<Self> {
        let mut paths = expected_names(entry.step);
        if !entry.files.keys().eq(paths.iter()) {
            return Err("payload names".into());
        }
        paths.insert("manifest.json".into());
        exact(path, paths)?;
        let raw = read(&path.join("manifest.json"), MIB)?;
        entry.manifest.check(&raw)?;
        let manifest: Manifest = decode(&raw)?;
        let grant = manifest.authenticate(prior, entry)?;
        let mut files = Files::new();
        for (name, pin) in &entry.files {
            let raw = read(&path.join(name), limit(name))?;
            pin.check(&raw)?;
            files.insert(name.clone(), raw);
        }
        check_bytes(&files, &expected_names(entry.step))?;
        Ok(Self {
            grant,
            call: manifest.origin.call,
            summary: manifest.summary,
            files,
        })
    }
    fn recover(&self, r: &Registry, previous: Option<&Self>) -> Result<engine::State> {
        engine::restore(
            r,
            &self.grant,
            &self.files,
            &self.summary,
            previous.map(|w| &w.summary),
        )
    }
}

pub(super) fn register(root: &Path, outside: &Path, plan: Plan, pin: &str) -> Result<Output> {
    digest(pin)?;
    let bytes = encode(&plan)?;
    if sha(&bytes) != pin {
        return Err("plan SHA".into());
    }
    let pair = Pair::new(root, outside)?;
    exact(root, [])?;
    exact(outside, [])?;
    let mut reply = Reply::new(&plan, Operation::Start, pin.to_owned())?;
    let registration = Registration {
        format: FORMAT.into(),
        plan: plan.clone(),
        locations: pair.ids.clone(),
        call: reply.call.clone(),
    };
    let raw = encode(&registration)?;
    external(outside, "plan.json", &bytes)?;
    publish(root, REG, |p| {
        store(&p.join("registration.json"), &raw)?;
        exact(p, ["registration.json".into()])?;
        if read(&p.join("registration.json"), MIB)? != raw {
            return Err("staged registration".into());
        }
        Ok(())
    })?;
    reply.expected = Receipt::new(&plan, &raw)?.issue(&pair)?;
    complete(
        outside,
        None,
        Output::new(&reply, Files::new()),
        cli::deliver,
    )
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Intent {
    format: String,
    id: Identity,
    plan_sha: String,
    call: Call,
    work: Vec<Work>,
}
impl Intent {
    fn witness(step: Step) -> String {
        format!("started-{}.json", step.key())
    }
    fn new(before: &Receipt, call: &Call) -> Result<Self> {
        if call.input != hash(before)? || call.pid == 0 || call.began.utc_ns == 0 {
            return Err("call input or process".into());
        }
        Ok(Self {
            format: FORMAT.into(),
            id: before.id.clone(),
            plan_sha: before.plan_sha.clone(),
            call: call.clone(),
            work: schedule(&before.id, before.boundaries.len(), call.op),
        })
    }
    fn done(&self, issued: &str) -> Result<Vec<u8>> {
        encode(&serde_json::json!({"intent":hash(self)?,"issued":issued,"status":"complete"}))
    }
    fn key(&self) -> Result<String> {
        match self.call.op {
            Operation::Advance(step) => Ok(format!("train-{}", step.key())),
            Operation::Replay(step) => Ok(format!("replay-{}", step.key())),
            _ => Err("no publication for this operation".into()),
        }
    }
    fn reserve(&self, outside: &Path) -> Result<()> {
        let dir = outside.join(self.key()?);
        let bytes = encode(self)?;
        // A replay never changes the model receipt. Reserve its slot
        // separately before the first observation, so losing the whole
        // operation directory cannot make this candidate eligible again.
        if let Operation::Replay(step) = self.call.op {
            let name = Self::witness(step);
            if outside.join(&name).try_exists().map_err(err)? {
                return Err("candidate already reserved".into());
            }
            external(outside, &name, &bytes)?;
        }
        mkdir(&dir)?;
        external(&dir, "begin.json", &bytes)
    }
    fn finish(&self, outside: &Path, pin: &str) -> Result<()> {
        external(&outside.join(self.key()?), "done.json", &self.done(pin)?)
    }
    fn check(&self, outside: &Path, pin: &str) -> Result<String> {
        let name = self.key()?;
        if let Operation::Replay(step) = self.call.op
            && read(&outside.join(Self::witness(step)), MIB)? != encode(self)?
        {
            return Err("replay reservation mismatch".into());
        }
        let dir = outside.join(&name);
        exact(&dir, ["begin.json".into(), "done.json".into()])?;
        if read(&dir.join("begin.json"), MIB)? != encode(self)?
            || read(&dir.join("done.json"), MIB)? != self.done(pin)?
        {
            return Err("unfinished or inconsistent operation".into());
        }
        Ok(name)
    }
}

struct Prefix {
    plan: Plan,
    receipt: Receipt,
    windows: Vec<Window>,
}
impl Prefix {
    fn open(c: &Context, pair: &Pair<'_>, expected: &str, op: Operation) -> Result<Self> {
        let raw = read(&pair.outside.join(Receipt::path(expected)?), MIB)
            .map_err(|_| "missing external receipt")?;
        if sha(&raw) != expected {
            return Err("external receipt digest".into());
        }
        let receipt: Receipt = decode(&raw)?;
        let n = receipt.boundaries.len();
        if receipt.format != FORMAT || n > 4 {
            return Err("receipt format or depth".into());
        }
        let outer = names(pair.outside)?;
        let prior_replays = CANDIDATES
            .into_iter()
            .filter(|s| outer.contains(&format!("replay-{}", s.key())))
            .count();
        receipt.id.authorize(n, prior_replays, op)?;
        if !receipt
            .boundaries
            .iter()
            .map(|b| b.step)
            .eq(STEPS[..n].iter().copied())
        {
            return Err("misordered receipts".into());
        }
        let mut required = BTreeSet::from(["plan.json".to_owned()]);
        for i in 0..=n {
            let prefix = receipt.prefix(i);
            let bytes = encode(&prefix)?;
            let name = Receipt::path(&sha(&bytes))?;
            if read(&pair.outside.join(&name), MIB)? != bytes {
                return Err("inconsistent ancestor receipt".into());
            }
            required.insert(name);
        }
        exact(
            pair.root,
            std::iter::once(REG.to_owned()).chain(STEPS[..n].iter().map(|s| s.key().to_owned())),
        )?;
        let reg_path = pair.root.join(REG);
        exact(&reg_path, ["registration.json".into()])?;
        let raw = read(&reg_path.join("registration.json"), MIB)?;
        receipt.registration.check(&raw)?;
        let reg: Registration = decode(&raw)?;
        c.validate(&reg.plan)?;
        let plan_sha = hash(&reg.plan)?;
        if reg.format != FORMAT
            || reg.locations != pair.ids
            || reg.call.op != Operation::Start
            || reg.call.input != plan_sha
            || reg.call.pid == 0
            || reg.call.began.utc_ns == 0
            || receipt.prefix(0) != Receipt::new(&reg.plan, &raw)?
            || read(&pair.outside.join("plan.json"), MIB)? != encode(&reg.plan)?
        {
            return Err("registration or locations".into());
        }
        let mut windows: Vec<Window> = Vec::with_capacity(n);
        let mut pids = BTreeSet::new();
        for (i, entry) in receipt.boundaries.iter().enumerate() {
            let before = receipt.prefix(i);
            let window = Window::load(&pair.root.join(entry.step.key()), &before, entry)?;
            if window.call.op != Operation::Advance(receipt.id.stop(entry.step)) {
                return Err("update role".into());
            }
            if receipt.id.series == Series::B && i == 1 {
                if windows[0].call != window.call {
                    return Err("continuous call changed".into());
                }
            } else {
                if !pids.insert(window.call.pid) {
                    return Err("resume process reused".into());
                }
                let after = if receipt.id.series == Series::B {
                    2
                } else {
                    i + 1
                };
                required.insert(
                    Intent::new(&before, &window.call)?
                        .check(pair.outside, &hash(&receipt.prefix(after))?)?,
                );
            }
            windows.push(window);
        }
        for step in &CANDIDATES[..prior_replays] {
            let path = pair.outside.join(format!("replay-{}", step.key()));
            private(&path)?;
            let held: Intent = decode(&read(&path.join("begin.json"), MIB)?)?;
            if held.call.op != Operation::Replay(*step) || !pids.insert(held.call.pid) {
                return Err("candidate order or process".into());
            }
            required.insert(Intent::new(&receipt, &held.call)?.check(pair.outside, expected)?);
            required.insert(Intent::witness(*step));
        }
        if outer != required {
            return Err("extra, incomplete or unreceipted publication".into());
        }
        if pids.contains(&std::process::id()) {
            return Err("new process required".into());
        }
        Ok(Self {
            plan: reg.plan,
            receipt,
            windows,
        })
    }

    fn commit(
        &mut self,
        c: &Context,
        pair: &Pair<'_>,
        step: Step,
        reply: &mut Reply,
        live: Option<engine::State>,
    ) -> Result<engine::State> {
        let (origin, grant) = self.receipt.grant(step, &reply.call)?;
        let (trained, files, summary) = reply.measure(Work::Train(step), || {
            engine::train(&c.registry, &grant, live)
        })?;
        check_bytes(&files, &expected_names(step))?;
        let manifest = Manifest {
            origin,
            binding: grant.binding.clone(),
            summary: summary.clone(),
            files: pins(&files),
        };
        let raw = encode(&manifest)?;
        let entry = Boundary {
            step,
            manifest: Pin::new(&raw),
            files: manifest.files,
        };
        publish(pair.root, step.key(), |p| {
            for (name, bytes) in &files {
                store(&p.join(name), bytes)?;
            }
            store(&p.join("manifest.json"), &raw)?;
            let staged = Window::load(p, &self.receipt, &entry)?;
            reply.measure(Work::ReadBack(step), || {
                staged.recover(&c.registry, self.windows.last())
            })?;
            Ok(())
        })?;
        self.receipt.boundaries.push(entry);
        reply.expected = self.receipt.issue(pair)?;
        reply.windows.push(summary.clone());
        self.windows.push(Window {
            grant,
            call: reply.call.clone(),
            summary,
            files,
        });
        // The checked read-back never replaces the live model or the stream.
        Ok(trained)
    }

    fn run(
        mut self,
        c: &Context,
        pair: &Pair<'_>,
        mut reply: Reply,
        intent: &Intent,
    ) -> Result<Output> {
        let op = reply.call.op;
        let selected = match op {
            Operation::Replay(s) => Some(s),
            _ => self.windows.last().map(|w| w.grant.step),
        };
        let mut live = None;
        for (i, window) in self.windows.iter().enumerate() {
            let step = window.grant.step;
            let restored = reply.measure(Work::Restore(step), || {
                window.recover(&c.registry, self.windows[..i].last())
            })?;
            if Some(step) == selected {
                live = Some(restored);
            }
            reply.windows.push(window.summary.clone());
        }
        if let Operation::Advance(stop) = op {
            for &step in &self.plan.id.schedule()[self.windows.len()..] {
                live = Some(self.commit(c, pair, step, &mut reply, live)?);
                if stop == step {
                    break;
                }
            }
        }
        let mut samples = Files::new();
        if let Some((step, ticks)) = self
            .plan
            .id
            .observation(op, self.windows.last().map(|w| w.grant.step))
        {
            let w = self
                .windows
                .iter()
                .find(|w| w.grant.step == step)
                .ok_or("unavailable candidate")?;
            let state = live.as_ref().ok_or("missing frozen state")?;
            let (report, records) = reply.measure(Work::Observe(step, ticks), || {
                infer::run(&c.registry, &w.grant, state, ticks)
            })?;
            report.same_grounding(&w.summary)?;
            check_bytes(&records, &point_names("infer", 1, ticks))?;
            reply.records = pins(&records);
            report.verify_records(ticks, &reply.records)?;
            reply.inference = Some(report);
            samples = records;
        }
        reply.confirm(&intent.work)?;
        Output::new(&reply, samples)
    }
}

/// Only after authenticating *every* byte may restoration open a world.
/// Inspect has no normal filesystem effects. A failed execution poisons the
/// attempt, including any issued boundary whose receipt could not be kept.
pub(super) fn operate(
    c: Context,
    root: &Path,
    outside: &Path,
    expected: &str,
    op: Operation,
) -> Result<Output> {
    digest(expected)?;
    let pair = Pair::new(root, outside)?;
    let prefix = Prefix::open(&c, &pair, expected, op)?;
    let reply = Reply::new(&prefix.plan, op, expected.to_owned())?;
    let intent = Intent::new(&prefix.receipt, &reply.call)?;
    if op != Operation::Inspect {
        intent.reserve(outside)?;
    }
    let output = prefix.run(&c, &pair, reply, &intent);
    complete(outside, Some(&intent), output, cli::deliver)
}

// Keep the intent open through the last byte and flush. A truncated replay
// must not permit the next candidate even though its EXPECT is unchanged.
fn complete(
    outside: &Path,
    intent: Option<&Intent>,
    output: Result<Output>,
    deliver: fn(&Output) -> Result<()>,
) -> Result<Output> {
    let result = output.and_then(|response| {
        deliver(&response)?;
        if let Some(intent) = intent
            && intent.call.op != Operation::Inspect
        {
            intent.finish(outside, response.expected())?;
        }
        Ok(response)
    });
    if let Err(reason) = &result {
        let failure = serde_json::json!({"halt":reason,"intent":intent,"observed":usage(),
            "exposure":"retain whole planned interval as potentially touched, including five future horizons"});
        if let Err(e) = encode(&failure).and_then(|raw| store(&outside.join("failed.json"), &raw)) {
            eprintln!("halt record unavailable ({e})");
        }
    }
    result
}

/// Supervisor-side check of issuance. Does not open simulator/model state.
/// The child performs the common restore, including source reconstruction.
pub(super) fn attest(
    c: &Context,
    root: &Path,
    outside: &Path,
    plan: &Plan,
    reply: &Reply,
) -> Result<()> {
    let pair = Pair::new(root, outside)?;
    let prefix = Prefix::open(c, &pair, &reply.expected, Operation::Inspect)?;
    if &prefix.plan != plan || !prefix.windows.iter().map(|w| &w.summary).eq(&reply.windows) {
        return Err("publication differs from child".into());
    }
    let last = prefix.windows.last().map(|w| w.grant.step);
    if let Some((step, ticks)) = reply.id.observation(reply.call.op, last) {
        let w = prefix
            .windows
            .iter()
            .find(|w| w.grant.step == step)
            .ok_or("candidate")?;
        let report = reply.inference.as_ref().ok_or("missing inference")?;
        report.same_grounding(&w.summary)?;
        report.verify_records(ticks, &reply.records)?;
        if !reply
            .records
            .keys()
            .eq(point_names("infer", 1, ticks).iter())
        {
            return Err("missing point".into());
        }
    } else if reply.inference.is_some() || !reply.records.is_empty() {
        return Err("unauthorized observation".into());
    }
    match reply.call.op {
        Operation::Start => {
            let raw = read(&root.join(REG).join("registration.json"), MIB)?;
            prefix.receipt.registration.check(&raw)?;
            if decode::<Registration>(&raw)?.call != reply.call || !prefix.windows.is_empty() {
                return Err("registration response".into());
            }
        }
        Operation::Advance(step) => {
            let w = prefix.windows.last().ok_or("missing window")?;
            if w.call != reply.call || last != Some(step) {
                return Err("advance response".into());
            }
        }
        Operation::Replay(_) => {
            Intent::new(&prefix.receipt, &reply.call)?.check(outside, &reply.expected)?;
        }
        Operation::Inspect => (),
        Operation::Plan => return Err("unexpected plan".into()),
    }
    Ok(())
}
