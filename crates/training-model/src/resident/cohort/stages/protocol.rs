//! The same finite schedule and signed-off inputs for every front end.
mod sources;
#[cfg(test)]
mod tests;
use super::*;
use crate::resident::cohort::{
    CONFIG, DATA_SEED, Entry, GENERATION, SOFTWARE, WEIGHT_SEED,
    stream::{Usage, usage},
};
use emo_training_data::{Kind, Split};
use serde_json::Value;
use std::{
    env, fs,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const FORMAT: &str = "emo.c040.cohort.stages.v1";
const PROFILE: &[u8] = include_bytes!("../../../../profiles/cohort-stages-v1.json");
const PROFILE_SHA: &str = "sha256:9fa45c3cee1eec32984625433fbceabd6275269d40d2312039d3525af832f1ee";
const ROSTER: &str = "sha256:8a2e60af870d8a60db32b409d9cad9bb380907e4e23e67218d67a4a2e65fc794";
const INPUT: &str = "sha256:414221a90a6273fab7a35d0f1f80da4fd4aacb5615e2c122ddd084faccff1de8";

fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(super) fn digest(pin: &str) -> Result<&str> {
    pin.strip_prefix("sha256:")
        .filter(|s| hex(s, 64))
        .ok_or_else(|| "expected SHA-256".into())
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub mode: Mode,
    pub series: Series,
    pub run: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Operation {
    Plan,
    Start,
    Advance(Step),
    Inspect,
    Replay(Step),
}

impl Identity {
    pub fn new(mode: Mode, series: Series, run: &str) -> Result<Self> {
        if !hex(run, 32) || (mode, series) == (Mode::Full, Series::B) {
            return Err("run or series".into());
        }
        Ok(Self {
            mode,
            series,
            run: run.into(),
        })
    }
    pub fn schedule(&self) -> &'static [Step] {
        match (self.mode, self.series) {
            (_, Series::B) => &STEPS[..2],
            (Mode::Check, Series::A) => &STEPS[..3],
            (Mode::Full, Series::A) => &STEPS,
        }
    }
    pub fn stop(&self, step: Step) -> Step {
        if self.series == Series::B {
            Step::Fast
        } else {
            step
        }
    }
    pub fn authorize(&self, n: usize, replays: usize, op: Operation) -> Result<()> {
        let steps = self.schedule();
        if n > steps.len()
            || (self.series == Series::B && n == 1)
            || (replays > 0 && (n != 4 || replays > CANDIDATES.len()))
        {
            return Err("incomplete or out-of-plan stop".into());
        }
        match op {
            Operation::Inspect => Ok(()),
            Operation::Advance(target) if steps.get(n).is_some_and(|&s| self.stop(s) == target) => {
                Ok(())
            }
            Operation::Replay(step) if n == 4 && CANDIDATES.get(replays) == Some(&step) => Ok(()),
            _ => Err("operation outside scheduled order".into()),
        }
    }
    pub fn observation(&self, op: Operation, latest: Option<Step>) -> Option<(Step, u64)> {
        if self.series != Series::A {
            return None;
        }
        match op {
            Operation::Replay(step) => Some((step, END)),
            Operation::Inspect | Operation::Advance(_) => {
                let step = latest.filter(|s| CANDIDATES.contains(s))?;
                Some((
                    step,
                    if op == Operation::Inspect && step == Step::Fast {
                        6000
                    } else {
                        SHORT
                    },
                ))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    format: String,
    purpose: String,
    pub id: Identity,
    data: Entry,
    roster: String,
    data_profile: String,
    layout: String,
    input_schema_digest: String,
    weight_seed: u64,
    pub executable: String,
    sources: BTreeMap<String, String>,
    sources_sha: String,
    profile_sha: String,
    effective: Value,
    environment: Value,
    steps: Vec<Step>,
    targets: Vec<Step>,
    replay: Vec<Step>,
}

pub(super) struct Context {
    pub registry: Registry,
    pub executable: String,
    sources: BTreeMap<String, String>,
    environment: Value,
}

fn environment() -> Result<Value> {
    if cfg!(any(feature = "wgpu", debug_assertions))
        || !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_endian = "little"
        ))
        || env::var("RAYON_NUM_THREADS").as_deref() != Ok("1")
        || usage() != Usage::default()
    {
        return Err("requires fresh Linux x86_64 LE release process, CPU Flex, Rayon 1".into());
    }
    for name in [
        "DATABASE_URL",
        "EMO_DATABASE_URL",
        "EMO_TEST_DATABASE_URL",
        "EMO_TEST_ANCHORED_DATABASE_URL",
        "EMO_BODY_DATABASE_URL",
        "EMO_VERBAL_MODEL",
        "EMO_LLAMA_COMPLETION",
        "EMO_BOUNDARY_ROOT",
        "EMO_BOUNDARY_FIXTURES",
        "EMO_BOUNDARY_OPERATOR",
        "EMO_ADAM_RUN",
        "EMO_ADAM_REFERENCE",
        "EMO_ADAM_OPERATOR",
        "EMO_ADAM_ROOT",
        "EMO_SINGLE_REQUEST_ARCHIVE",
        "EMO_SINGLE_REQUEST_H8_PREFIX",
        "EMO_SINGLE_REQUEST_RUN",
        "EMO_SINGLE_REQUEST_EVALUATOR",
    ] {
        if env::var_os(name).is_some() {
            return Err(format!("unexpected setting {name}"));
        }
    }
    let status = fs::read_to_string("/proc/self/status").map_err(err)?;
    if !status
        .lines()
        .any(|s| s.split_whitespace().eq(["Umask:", "0077"]))
        || storage::owner()? == 0
    {
        return Err("private non-root process and umask 077 required".into());
    }
    let limits = fs::read_to_string("/proc/self/limits").map_err(err)?;
    for (key, limit) in [
        ("Max cpu time", "1800"),
        ("Max address space", "12884901888"),
    ] {
        if !limits
            .lines()
            .filter_map(|s| s.strip_prefix(key))
            .any(|x| x.split_whitespace().take(2).eq([limit, limit]))
        {
            return Err(format!("process limit {key}"));
        }
    }
    // Bind the machine and CPU without volatile per-core clock readings.
    let cpu = fs::read_to_string("/proc/cpuinfo").map_err(err)?;
    let details: Vec<_> = cpu
        .lines()
        .filter(|s| {
            s.starts_with("model name")
                || s.starts_with("vendor_id")
                || s.starts_with("flags")
                || s.starts_with("microcode")
        })
        .collect();
    if details.is_empty() {
        return Err("CPU identity unavailable".into());
    }
    Ok(
        serde_json::json!({"cpu_sha":hash(&details)?,"cpu":details.iter().find(|x|x.starts_with("model name")).ok_or("CPU model")?,
        "boot":sha(&fs::read("/proc/sys/kernel/random/boot_id").map_err(err)?),
        "backend":"Burn-0.22.1/Flex/CPU/f32","rust_toolchain":"1.100.1","platform":"linux-x86_64-le",
        "release":true,"wgpu":false,"rayon_num_threads":1,"cpu_limit":1800,"address_space_bytes":12884901888u64}),
    )
}
fn assigned(registry: &Registry, entry: &Entry) -> Result<()> {
    if registry.digest() != ROSTER
        || registry.input_schema_digest() != INPUT
        || entry != registry.entry(Kind::Long, 0)?
        || entry.split != Split::Train
        || entry.seed != DATA_SEED
        || entry.generation != GENERATION
        || entry.family != 0
        || entry.ticks != END
        || entry.rule.is_none()
    {
        return Err("expected designated Train Long 0".into());
    }
    Ok(())
}
fn roster() -> Result<Registry> {
    let (raw, digest) = Registry::manifest()?;
    if digest != ROSTER {
        return Err("data generation or allocation changed".into());
    }
    Registry::open(&raw, ROSTER)
}
impl Context {
    pub fn new() -> Result<Self> {
        let environment = environment()?;
        let sources = sources::collect()?;
        let executable = format!(
            "sha256:{}",
            crate::checkpoint::file_hash(Path::new("/proc/self/exe"))?
        );
        Ok(Self {
            registry: roster()?,
            executable,
            sources,
            environment,
        })
    }
    pub fn plan(&self, id: Identity) -> Result<Plan> {
        Identity::new(id.mode, id.series, &id.run)?;
        let data = self.registry.entry(Kind::Long, 0)?.clone();
        assigned(&self.registry, &data)?;
        if sha(PROFILE) != PROFILE_SHA {
            return Err("stage profile pin".into());
        }
        let effective = decode(PROFILE)?;
        let steps = id.schedule().to_vec();
        let targets = if id.series == Series::B {
            vec![Step::Fast]
        } else {
            steps.clone()
        };
        let replay = if id.mode == Mode::Full {
            CANDIDATES.to_vec()
        } else {
            vec![]
        };
        Ok(Plan {
            format: FORMAT.into(),
            purpose: SOFTWARE.into(),
            id,
            data,
            roster: ROSTER.into(),
            data_profile: sha(CONFIG),
            layout: sha(cycle_encoder::PROFILE),
            input_schema_digest: INPUT.into(),
            weight_seed: WEIGHT_SEED,
            executable: self.executable.clone(),
            sources: self.sources.clone(),
            sources_sha: hash(&self.sources)?,
            profile_sha: PROFILE_SHA.into(),
            effective,
            environment: self.environment.clone(),
            steps,
            targets,
            replay,
        })
    }
    pub fn validate(&self, plan: &Plan) -> Result<()> {
        assigned(&self.registry, &plan.data)?;
        if self.plan(plan.id.clone())? != *plan {
            return Err("plan or executable mismatch".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Clock {
    pub utc_ns: u64,
    pub monotonic_ns: u64,
    pub cpu_ns: u64,
}
pub(super) fn now() -> Result<Clock> {
    use rustix::time::{ClockId, clock_gettime};
    let nanos = |id| {
        let t = clock_gettime(id);
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
    };
    Ok(Clock {
        utc_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(err)?
            .as_nanos()
            .try_into()
            .map_err(err)?,
        monotonic_ns: nanos(ClockId::Monotonic),
        cpu_ns: nanos(ClockId::ProcessCPUTime),
    })
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Call {
    pub op: Operation,
    pub pid: u32,
    pub parent_pid: u32,
    pub began: Clock,
    pub input: String,
}

impl Call {
    pub fn new(op: Operation, input: String) -> Result<Self> {
        let parent_pid = fs::read_to_string("/proc/self/status")
            .map_err(err)?
            .lines()
            .find_map(|s| s.strip_prefix("PPid:"))
            .ok_or("parent")?
            .trim()
            .parse::<u32>()
            .map_err(err)?;
        Ok(Self {
            op,
            pid: std::process::id(),
            parent_pid,
            began: now()?,
            input,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Work {
    Restore(Step),
    Train(Step),
    ReadBack(Step),
    Observe(Step, u64),
}
impl Work {
    fn add(self, mut u: Usage) -> Usage {
        let (end, training) = match self {
            Self::Observe(_, ticks) => {
                u.initialized += 1;
                u.observed += ticks;
                u.steps += ticks;
                u.projected += ticks;
                return u;
            }
            Self::Train(step) => (step.end(), true),
            Self::Restore(step) | Self::ReadBack(step) => (step.end(), false),
        };
        let rows = if self == Self::Train(Step::Fast) {
            u.steps += 1400;
            200
        } else {
            u.initialized += 7;
            u.lookahead += 5;
            u.steps += 2 * end
                + [10, 50, 300, 6000, 36000]
                    .map(|h| (end + h).min(END))
                    .iter()
                    .sum::<u64>();
            end
        };
        u.observed += rows;
        u.labeled += rows;
        if training {
            let independent = (end + 36000).min(END);
            u.initialized += 1;
            u.observed += independent;
            u.steps += independent;
            u.projected += rows;
            u.gradient_steps += 1;
        }
        u
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Measured {
    work: Work,
    begin: Clock,
    end: Clock,
    before: Value,
    after: Value,
    accounts: Accounts,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply {
    pub id: Identity,
    pub call: Call,
    pub expected: String,
    pub plan: Option<Plan>,
    pub plan_sha: String,
    pub windows: Vec<engine::Summary>,
    pub inference: Option<infer::Report>,
    pub records: BTreeMap<String, Pin>,
    measurements: Vec<Measured>,
}
impl Reply {
    pub fn new(plan: &Plan, op: Operation, input: String) -> Result<Self> {
        Ok(Self {
            id: plan.id.clone(),
            call: Call::new(op, input.clone())?,
            expected: input,
            plan: None,
            plan_sha: hash(plan)?,
            windows: vec![],
            inference: None,
            records: BTreeMap::new(),
            measurements: vec![],
        })
    }
    pub fn measure<T>(&mut self, work: Work, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let start = usage();
        let begin = now()?;
        cli::trace(
            &serde_json::json!({"starting":work,"clock":begin,"confirmed":start,"planned_cumulative":work.add(start)}),
        )?;
        let result = f()?;
        let after = usage();
        if after != work.add(start) {
            return Err(format!("unexpected use during {work:?}"));
        }
        let record = Measured {
            work,
            begin,
            end: now()?,
            before: serde_json::to_value(start).map_err(err)?,
            after: serde_json::to_value(after).map_err(err)?,
            accounts: Accounts::from_delta(work, start, after),
        };
        cli::trace(&record)?;
        self.measurements.push(record);
        Ok(result)
    }
    pub fn confirm(&self, schedule: &[Work]) -> Result<()> {
        let mut total = Usage::default();
        let mut prior = self.call.began;
        if !self
            .measurements
            .iter()
            .map(|m| m.work)
            .eq(schedule.iter().copied())
        {
            return Err("different work sequence".into());
        }
        for m in &self.measurements {
            if m.begin.monotonic_ns < prior.monotonic_ns
                || m.end.monotonic_ns < m.begin.monotonic_ns
                || m.begin.cpu_ns < prior.cpu_ns
                || m.end.cpu_ns < m.begin.cpu_ns
                || m.before != serde_json::to_value(total).map_err(err)?
            {
                return Err("measurement order or initial totals".into());
            }
            let start = total;
            total = m.work.add(total);
            if m.accounts != Accounts::from_delta(m.work, start, total)
                || m.after != serde_json::to_value(total).map_err(err)?
            {
                return Err("measurement totals".into());
            }
            prior = m.end;
        }
        Ok(())
    }
}

pub(super) fn schedule(id: &Identity, n: usize, op: Operation) -> Vec<Work> {
    let mut result = STEPS[..n]
        .iter()
        .copied()
        .map(Work::Restore)
        .collect::<Vec<_>>();
    let mut end = n;
    if let Operation::Advance(target) = op {
        for &step in &id.schedule()[n..] {
            result.extend([Work::Train(step), Work::ReadBack(step)]);
            end += 1;
            if target == step {
                break;
            }
        }
    }
    if let Some((step, ticks)) = id.observation(op, STEPS[..end].last().copied()) {
        result.push(Work::Observe(step, ticks));
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    pub length: u64,
    pub sha256: String,
}
impl Pin {
    pub fn new(raw: &[u8]) -> Self {
        Self {
            length: raw.len() as u64,
            sha256: sha(raw),
        }
    }
    pub fn check(&self, raw: &[u8]) -> Result<()> {
        if self.length != raw.len() as u64 || self.sha256 != sha(raw) {
            return Err("payload identity".into());
        }
        Ok(())
    }
}

// Test-only fixture for metadata and tiny filesystem failure cases. Never
// accepted through the production constructor or fed to training.
#[cfg(test)]
pub(super) fn fixture() -> Context {
    Context {
        registry: roster().unwrap(),
        executable: sha(b"fixture"),
        sources: BTreeMap::new(),
        environment: serde_json::json!({"test":true}),
    }
}

// Attribute the checked deltas. The trainer emits exactly one labelled
// row per ordinary read. The independent oracle alone reads beyond it.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Accounts {
    paired_reads_each: u64,
    paired_transitions: u64,
    oracle_reads: u64,
    frozen_prefix: u64,
    frozen_after_prefix: u64,
}
impl Accounts {
    fn from_delta(work: Work, before: Usage, after: Usage) -> Self {
        let paired_reads_each = after.labeled - before.labeled;
        let observed = after.observed - before.observed;
        let frozen = if matches!(work, Work::Observe(..)) {
            observed
        } else {
            0
        };
        let oracle_reads = observed - paired_reads_each - frozen;
        Self {
            paired_reads_each,
            paired_transitions: after.steps - before.steps - oracle_reads - frozen,
            oracle_reads,
            frozen_prefix: frozen.min(SHORT),
            frozen_after_prefix: frozen.saturating_sub(SHORT),
        }
    }
}
