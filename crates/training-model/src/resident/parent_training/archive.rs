//! A complete directory per atomic publication. Every prefix, even a staged
//! candidate, goes through the same verifier with caller-supplied receipts.
use super::*;
use learning::State;
use packs::{Layout, Seeded};
use protocol::{Binding, Digests, ROWS, WINDOWS};
use std::{io::Read, os::unix::fs::MetadataExt, path::PathBuf};

const DIRS: [&str; 4] = ["registration", "window-1", "window-2", "seal"];
const REG: &str = "registration.json";
const SEAL: &str = "seal.json";
const MANIFEST: &str = "manifest.json";
const FILES: [&str; 4] = ["model.bpk", "adam.bpk", "forward.json", "source.json"];
const MIB: u64 = 1 << 20;
const LIMITS: [u64; 4] = [96 * MIB, 80 * MIB, MIB, MIB];
const WINDOW_VERSION: &str = "emo.c040.parent-window.v1";
const SEAL_VERSION: &str = "emo.c040.parent-seal.v1";

fn files(dir: &Path, names: &[&str]) -> Result<()> {
    if !dir.symlink_metadata().map_err(err)?.is_dir() {
        return Err("expected private directory".into());
    }
    let mut count = 0;
    for e in fs::read_dir(dir).map_err(err)? {
        let name = e.map_err(err)?.file_name();
        if !names.iter().any(|&n| n == name) {
            return Err(format!("unexpected entry {name:?}"));
        }
        count += 1;
    }
    if count != names.len() {
        return Err("missing entry".into());
    }
    Ok(())
}

pub(super) fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata().map_err(err)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err("expected unlinked regular file".into());
    }
    if meta.len() == 0 || meta.len() > limit {
        return Err("invalid file length".into());
    }
    let mut out = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .map_err(err)?
        .take(limit + 1)
        .read_to_end(&mut out)
        .map_err(err)?;
    if out.len() as u64 != meta.len() {
        return Err("file length changed".into());
    }
    Ok(out)
}

fn authenticated(path: &Path, limit: u64, expected: &str) -> Result<Vec<u8>> {
    let bytes = bounded_read(path, limit)?;
    if sha(&bytes) != expected {
        return Err(format!(
            "raw digest mismatch: {}",
            path.file_name().unwrap().to_string_lossy()
        ));
    }
    Ok(bytes)
}

// A staging directory temporarily occupies the last slot. An unknown directory
// left by a different attempt must still cause refusal, even during publication.
struct Prefix<'a> {
    root: &'a Path,
    issued: &'a Receipts,
    staged: Option<&'a Path>,
}
impl Prefix<'_> {
    fn directories(&self) -> Result<Vec<PathBuf>> {
        self.issued.validate()?;
        let count = 1 + self.issued.windows.len() + usize::from(self.issued.seal.is_some());
        let mut names = DIRS[..count].to_vec();
        if let Some(p) = self.staged {
            names[count - 1] = p
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("invalid staging name")?;
        }
        files(self.root, &names)?;
        Ok(names.into_iter().map(|n| self.root.join(n)).collect())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Call {
    id: String,
    pid: u32,
    start_boundary: usize,
    start_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    name: String,
    length: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    run_id: String,
    series: Series,
    registration: String,
    parent: String,
    binding: Binding,
    call: Call,
    number: usize,
    stage: usize,
    spec: Spec,
    start_tick: u64,
    end_tick: u64,
    rows: usize,
    groups: [u64; 3],
    optimizer_step: bool,
    counts: [usize; 6],
    loss_bits: u32,
    initial: Digests,
    weights: String,
    projection: String,
    layout: Layout,
    payloads: [Payload; 4],
}

impl Manifest {
    fn payload(&self, dir: &Path, i: usize) -> Result<Vec<u8>> {
        let p = &self.payloads[i];
        if p.name != FILES[i] || p.length == 0 || p.length > LIMITS[i] {
            return Err("invalid payload name or declared size".into());
        }
        let bytes = authenticated(&dir.join(FILES[i]), LIMITS[i], &p.sha256)?;
        if p.length != bytes.len() as u64 {
            return Err("payload length mismatch".into());
        }
        Ok(bytes)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Seal {
    format: String,
    purpose: String,
    run_id: String,
    series: Series,
    registration: String,
    windows: Vec<String>,
    current: Digests,
    binding: Binding,
    qualification: String,
    live: bool,
    research: bool,
    evaluation: bool,
    experience_credit: u64,
}

fn groups(end: u64) -> [u64; 3] {
    crate::RATES.map(|n| end / n as u64)
}
fn previous(issued: &Receipts, index: usize) -> &str {
    if index == 0 {
        &issued.registration
    } else {
        &issued.windows[index - 1]
    }
}

// One reference initialization per operation. Staging checks must not reset
// the random stream or initialize a second training model between updates.
struct Execution {
    device: Device,
    seed: std::cell::OnceCell<Result<Seeded>>,
}
impl Execution {
    fn new() -> Self {
        Self {
            device: Device::flex().autodiff(),
            seed: std::cell::OnceCell::new(),
        }
    }
    fn initial(&self) -> Result<&Seeded> {
        self.seed
            .get_or_init(|| Seeded::new(&self.device))
            .as_ref()
            .map_err(Clone::clone)
    }
}

struct Restored {
    state: State,
    layout: Layout,
    evidence: Evidence,
    first_pid: Option<u32>,
}

impl Registration {
    fn call(&self, issued: &Receipts, index: usize, pid: u32) -> Call {
        let start = if self.series == Series::A { 0 } else { index };
        Call {
            id: format!("{}-{}", self.run_id, start + 1),
            pid,
            start_boundary: start,
            start_sha256: previous(issued, start).to_owned(),
        }
    }

    fn seal_record(&self, issued: &Receipts, evidence: &Evidence) -> Result<Seal> {
        let current = evidence
            .windows
            .get(1)
            .ok_or("incomplete final state")?
            .current
            .clone();
        Ok(Seal {
            format: SEAL_VERSION.into(),
            purpose: self.purpose.clone(),
            run_id: self.run_id.clone(),
            series: self.series,
            registration: issued.registration.clone(),
            windows: issued.windows.clone(),
            current,
            binding: self.binding.clone(),
            qualification: self.qualification.clone(),
            live: self.live,
            research: self.research,
            evaluation: self.evaluation,
            experience_credit: self.experience_credit,
        })
    }

    fn check_registration(&self, prefix: &Prefix) -> Result<Vec<PathBuf>> {
        self.verify()?;
        let dirs = prefix.directories()?;
        files(&dirs[0], &[REG])?;
        let bytes = authenticated(&dirs[0].join(REG), MIB, &prefix.issued.registration)?;
        if decode::<Self>(&bytes)? != *self {
            return Err("registration differs from caller".into());
        }
        Ok(dirs)
    }

    /// Publish in an exclusively owned, empty, already-created directory.
    pub fn register(&self, root: &Path) -> Result<Receipts> {
        self.verify()?;
        files(root, &[])?;
        checkpoint::publish(&root.join(DIRS[0]), |p| {
            let bytes = envelope(self)?;
            fs::write(p.join(REG), &bytes).map_err(err)?;
            let issued = Receipts {
                registration: sha(&bytes),
                windows: vec![],
                seal: None,
            };
            self.check_registration(&Prefix {
                root,
                issued: &issued,
                staged: Some(p),
            })?;
            Ok(issued)
        })
    }

    fn recover(&self, prefix: Prefix, execution: &Execution) -> Result<Restored> {
        let dirs = self.check_registration(&prefix)?;
        let issued = prefix.issued;
        let seal = if let Some(hash) = &issued.seal {
            files(&dirs[3], &[SEAL])?;
            let bytes = authenticated(&dirs[3].join(SEAL), MIB, hash)?;
            Some(decode::<Seal>(&bytes)?)
        } else {
            None
        };

        // Authenticate and check the full chain before opening the source.
        let mut records: Vec<Manifest> = vec![];
        for (i, hash) in issued.windows.iter().enumerate() {
            let dir = &dirs[i + 1];
            files(dir, &[MANIFEST, FILES[0], FILES[1], FILES[2], FILES[3]])?;
            let raw = authenticated(&dir.join(MANIFEST), MIB, hash)?;
            let m: Manifest = decode(&raw)?;
            if m.format != WINDOW_VERSION
                || m.run_id != self.run_id
                || m.series != self.series
                || m.binding != self.binding
                || m.registration != issued.registration
                || m.parent != previous(issued, i)
            {
                return Err("window origin or predecessor mismatch".into());
            }
            if m.call.pid == 0 || m.call != self.call(issued, i, m.call.pid) {
                return Err("training call mismatch".into());
            }
            if let Some(first) = records.first() {
                if (m.call.pid == first.call.pid) != (self.series == Series::A) {
                    return Err("training call process mismatch".into());
                }
                if m.layout != first.layout {
                    return Err("model IDs or paths changed between windows".into());
                }
            }
            let start = (i * ROWS) as u64;
            let end = start + ROWS as u64;
            if m.number != i + 1
                || m.stage != 0
                || m.spec != self.spec
                || m.start_tick != start
                || m.end_tick != end
                || m.rows != ROWS
                || m.groups != groups(end)
                || !m.optimizer_step
            {
                return Err("window schedule mismatch".into());
            }
            let loss = f32::from_bits(m.loss_bits);
            if !loss.is_finite() || loss < 0. {
                return Err("invalid loss".into());
            }
            records.push(m);
        }

        let d = &execution.device;
        let seed = execution.initial()?;
        let mut evidence = Evidence {
            initial: seed.initial.clone(),
            windows: vec![],
            probe: None,
        };
        let mut source = self.admit(CycleStream::new)?;
        let mut latest = None;
        for (i, m) in records.iter().enumerate() {
            let dir = &dirs[i + 1];
            if m.initial != seed.initial {
                return Err("seeded model mismatch".into());
            }
            let cursor = m.payload(dir, 3)?;
            let counts = learning::replay(&mut source, m.start_tick, &cursor)?;
            if counts != m.counts {
                return Err("observation denominator mismatch".into());
            }
            let forward = m.payload(dir, 2)?;
            let f = learning::restore_forward(&forward, m.end_tick, d)?;
            let time = (i + 1) as u64;
            let loaded = packs::load(
                seed,
                &m.layout,
                time,
                m.payload(dir, 0)?,
                m.payload(dir, 1)?,
            )?;
            if loaded.current.weights != m.weights || loaded.current.projection != m.projection {
                return Err("model or projection digest mismatch".into());
            }
            let prior = evidence
                .windows
                .last()
                .map_or(&seed.initial, |w| &w.current);
            if m.weights == prior.weights
                || m.projection == prior.projection
                || m.weights == seed.initial.weights
                || m.projection == seed.initial.projection
            {
                return Err("missing joint training change".into());
            }
            evidence.windows.push(WindowEvidence {
                current: loaded.current,
                rows: m.rows,
                end_tick: m.end_tick,
                counts,
                loss_bits: m.loss_bits,
                optimizer_step: m.optimizer_step,
                groups: m.groups,
                model_paths: m.layout.len(),
                moment_paths: loaded.moments.count,
                moment_time: time,
                moments: loaded.moments.digest,
                projection_nonzero: loaded.moments.projection_nonzero,
                forward: sha(&forward),
                source: sha(&cursor),
            });
            latest = Some((loaded.model, loaded.opt, f));
        }
        if let Some(seal) = seal
            && seal != self.seal_record(issued, &evidence)?
        {
            return Err("seal content mismatch".into());
        }
        let layout = records
            .last()
            .map_or_else(|| seed.layout.clone(), |m| m.layout.clone());
        let (model, opt, forward) = latest.unwrap_or_else(|| {
            (
                seed.model.clone(),
                AdamWConfig::new().init(),
                Forward::new(Profile::Full, d),
            )
        });
        Ok(Restored {
            state: State {
                model,
                opt,
                forward,
                source,
            },
            layout,
            evidence,
            first_pid: records.first().map(|m| m.call.pid),
        })
    }

    fn publish_window(
        &self,
        root: &Path,
        issued: &Receipts,
        run: &Restored,
        update: &training::Update,
        execution: &Execution,
    ) -> Result<(Receipts, WindowEvidence)> {
        let state = &run.state;
        let i = issued.windows.len();
        checkpoint::publish(&root.join(DIRS[i + 1]), |p| {
            let mut payloads = vec![];
            // Bind to bytes produced by the live state before reading any file.
            let mut write = |name: &str, bytes: &[u8]| -> Result<()> {
                fs::write(p.join(name), bytes).map_err(err)?;
                payloads.push(Payload {
                    name: name.to_owned(),
                    length: bytes.len() as u64,
                    sha256: sha(bytes),
                });
                Ok(())
            };
            write(FILES[0], &packs::encode_model(&state.model)?)?;
            write(FILES[1], &packs::encode_adam(&state.opt)?)?;
            write(FILES[2], &json(&state.forward.save())?)?;
            write(FILES[3], &state.source.snapshot()?)?;
            let m = Manifest {
                format: WINDOW_VERSION.into(),
                run_id: self.run_id.clone(),
                series: self.series,
                registration: issued.registration.clone(),
                parent: previous(issued, i).to_owned(),
                binding: self.binding.clone(),
                call: self.call(issued, i, std::process::id()),
                number: i + 1,
                stage: 0,
                spec: state.source.spec(),
                start_tick: (i * ROWS) as u64,
                end_tick: update.end_tick,
                rows: update.rows,
                groups: groups(update.end_tick),
                optimizer_step: update.optimizer_step,
                counts: update.counts,
                loss_bits: update.loss.ok_or("missing loss")?.to_bits(),
                initial: run.evidence.initial.clone(),
                weights: format!("sha256:{}", checkpoint::weight_hash(&state.model)),
                projection: format!("sha256:{}", Encoder::linear_digest(&state.model.encoder)),
                layout: run.layout.clone(),
                payloads: payloads.try_into().map_err(|_| "payload count")?,
            };
            let bytes = envelope(&m)?;
            fs::write(p.join(MANIFEST), &bytes).map_err(err)?;
            let mut next = issued.clone();
            next.windows.push(sha(&bytes));
            let mut checked = self.recover(
                Prefix {
                    root,
                    issued: &next,
                    staged: Some(p),
                },
                execution,
            )?;
            let window = checked
                .evidence
                .windows
                .pop()
                .ok_or("missing staged boundary")?;
            if checked.evidence != run.evidence {
                return Err("previous publication changed".into());
            }
            Ok((next, window))
        })
    }

    /// A trains both windows continuously. B trains one, then requires a fresh
    /// process and the externally retained first-window receipt. Each callback
    /// must durably retain its receipt before the next update can start.
    pub fn train(
        &self,
        root: &Path,
        issued: &Receipts,
        retain: impl FnMut(&Receipts) -> Result<()>,
    ) -> Result<Evidence> {
        Ok(self.train_windows(root, issued, retain)?.0)
    }

    /// Only the live inference copy used for the final probe can cross this
    /// boundary. No recovered copy is returned, even during seal validation.
    pub(in crate::resident) fn train_designated(
        &self,
        root: &Path,
        issued: &Receipts,
        mut retain: impl FnMut(&Receipts) -> Result<()>,
    ) -> Result<Frozen> {
        if self.series != Series::A {
            return Err("only A can release a live model".into());
        }
        let (evidence, current, live) = self.train_windows(root, issued, &mut retain)?;
        let model = live.ok_or("missing final live model")?;
        let receipts = self.seal(root, &current)?;
        retain(&receipts)?;
        Ok(Frozen {
            model,
            registration: self.clone(),
            receipts,
            evidence,
        })
    }

    fn train_windows(
        &self,
        root: &Path,
        issued: &Receipts,
        mut retain: impl FnMut(&Receipts) -> Result<()>,
    ) -> Result<(Evidence, Receipts, Option<Model>)> {
        issued.validate()?;
        let start = issued.windows.len();
        if issued.seal.is_some()
            || !matches!((self.series, start), (Series::A, 0) | (Series::B, 0 | 1))
        {
            return Err("not a resumable boundary".into());
        }
        let execution = Execution::new();
        let mut run = self.recover(
            Prefix {
                root,
                issued,
                staged: None,
            },
            &execution,
        )?;
        if run.first_pid == Some(std::process::id()) {
            return Err("B resume requires a new process".into());
        }
        let end = if self.series == Series::A {
            WINDOWS
        } else {
            start + 1
        };
        let mut current = issued.clone();
        let mut live = None;
        for i in start..end {
            let update = run.state.advance(&execution.device, (i * ROWS) as u64)?;
            if i + 1 == WINDOWS {
                live = Some(run.state.model.valid());
            }
            let (next, window) = self.publish_window(root, &current, &run, &update, &execution)?;
            retain(&next)?;
            // Keep the live forward, source, model and optimizer for continuous A.
            run.evidence.windows.push(window);
            current = next;
        }
        if let Some(model) = &live {
            run.evidence.probe = Some(learning::probe(self, model)?);
        }
        Ok((run.evidence, current, live))
    }

    /// Seal once after validating both windows. No optimizer step is performed.
    pub fn seal(&self, root: &Path, issued: &Receipts) -> Result<Receipts> {
        if issued.windows.len() != WINDOWS || issued.seal.is_some() {
            return Err("expected complete unsealed receipts".into());
        }
        let execution = Execution::new();
        let checked = self.recover(
            Prefix {
                root,
                issued,
                staged: None,
            },
            &execution,
        )?;
        let bytes = envelope(&self.seal_record(issued, &checked.evidence)?)?;
        checkpoint::publish(&root.join(DIRS[3]), |p| {
            fs::write(p.join(SEAL), &bytes).map_err(err)?;
            let next = Receipts {
                seal: Some(sha(&bytes)),
                ..issued.clone()
            };
            let sealed = self.recover(
                Prefix {
                    root,
                    issued: &next,
                    staged: Some(p),
                },
                &execution,
            )?;
            if sealed.evidence != checked.evidence {
                return Err("state changed while sealing".into());
            }
            Ok(next)
        })
    }

    fn frozen(&self, root: &Path, issued: &Receipts) -> Result<Frozen> {
        if issued.seal.is_none() || issued.windows.len() != WINDOWS {
            return Err("sealed receipts required".into());
        }
        let checked = self.recover(
            Prefix {
                root,
                issued,
                staged: None,
            },
            &Execution::new(),
        )?;
        let model = checked.state.model.valid();
        let mut evidence = checked.evidence;
        let last = evidence.windows.last().ok_or("missing final boundary")?;
        if last.current.weights != format!("sha256:{}", checkpoint::weight_hash(&model))
            || last.current.projection
                != format!("sha256:{}", Encoder::linear_digest(&model.encoder))
        {
            return Err("frozen weights changed".into());
        }
        evidence.probe = Some(learning::probe(self, &model)?);
        Ok(Frozen {
            model,
            registration: self.clone(),
            receipts: issued.clone(),
            evidence,
        })
    }

    /// Only designated A can be supplied to an inference caller.
    pub fn read(&self, root: &Path, issued: &Receipts) -> Result<Frozen> {
        if self.series != Series::A {
            return Err("comparison series cannot supply the parent".into());
        }
        self.frozen(root, issued)
    }

    /// Compare either sealed run without exposing a model or training state.
    pub fn audit(&self, root: &Path, issued: &Receipts) -> Result<Evidence> {
        Ok(self.frozen(root, issued)?.evidence)
    }
}
