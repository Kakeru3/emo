//! One shared budget covers initialization, both paced histories, both cold
//! checks and all retained and staging files. No retries or partial success.
use crate::{
    Mode, Trial, execute, file_sha, pg, prepare, put, read, registered, sha, supervisor, timing,
    waits,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    time::{Duration, Instant},
};

const GIB: u64 = 1 << 30;
const MAX_BYTES: u64 = 4 * GIB;
pub const MAX_SECS: u64 = 1800;
const STOP_SECS: u64 = MAX_SECS - 120;
const STOP_BYTES: u64 = MAX_BYTES - GIB;
const SOCKET_ALLOWANCE: u64 = 128 * 1024;

// Count files once at their destination, with the larger of apparent and
// allocated lengths. Ignore a transient PG file disappearing mid-scan.
fn tree_bytes(path: &Path) -> io::Result<u64> {
    let meta = path.symlink_metadata()?;
    let mut bytes = meta.len().max(meta.blocks() * 512);
    if meta.is_dir() {
        for entry in path.read_dir()? {
            match tree_bytes(&entry?.path()) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                n => bytes = bytes.saturating_add(n?),
            }
        }
    }
    Ok(bytes)
}

pub(super) struct Budget {
    start: Instant,
    initial_free: u64,
    min_free: u64,
    tree: u64,
    peak_tree: u64,
    scanned: Option<Instant>,
    samples: usize,
}

impl Budget {
    pub(super) fn new(start: Instant, initial_free: u64) -> Self {
        Self {
            start,
            initial_free,
            min_free: initial_free,
            tree: 0,
            peak_tree: 0,
            scanned: None,
            samples: 0,
        }
    }

    fn estimate(&self) -> u64 {
        self.peak_tree
            .max(self.initial_free - self.min_free)
            .saturating_add(SOCKET_ALLOWANCE)
    }

    fn check(&self, elapsed: Duration) -> Result<()> {
        ensure!(
            self.initial_free >= MAX_BYTES,
            "insufficient initial free space"
        );
        ensure!(
            elapsed < Duration::from_secs(STOP_SECS),
            "shared time budget, reserving shutdown time"
        );
        ensure!(
            self.estimate() < STOP_BYTES && self.min_free >= GIB,
            "shared output budget, reserving shutdown space"
        );
        ensure!(!supervisor::interrupted(), "supervisor interrupted");
        Ok(())
    }

    pub(super) fn sample(&mut self, dir: &Path, force: bool) -> Result<()> {
        self.min_free = self.min_free.min(timing::free_bytes(dir)?);
        self.samples += 1;
        if force
            || self
                .scanned
                .is_none_or(|s| s.elapsed() >= Duration::from_secs(1))
        {
            self.tree = tree_bytes(dir)?;
            self.peak_tree = self.peak_tree.max(self.tree);
            self.scanned = Some(Instant::now());
        }
        self.check(self.start.elapsed())
    }

    pub(super) fn report(&self) -> Value {
        json!({"elapsed_ns":timing::now(self.start),"max_seconds":MAX_SECS,"stop_seconds":STOP_SECS,
            "max_bytes":MAX_BYTES,"stop_bytes":STOP_BYTES,"samples":self.samples,
            "initial_free_bytes":self.initial_free,"minimum_free_bytes":self.min_free,
            "tree_bytes":self.tree,"peak_tree_bytes":self.peak_tree,
            "socket_allowance_bytes":SOCKET_ALLOWANCE,"peak_estimate_bytes":self.estimate()})
    }
}

pub fn internal_trial() -> Result<()> {
    let (trial, socket, parent): (Trial, PathBuf, u32) = serde_json::from_reader(io::stdin())?;
    registered(&trial, parent)?;
    ensure!(
        trial.mode.is_some() && !cfg!(debug_assertions),
        "expected a registered release diagnostic"
    );
    execute(&trial, &socket)
}

fn run_trial(dir: &Path, mode: Mode, exe: &str, budget: &mut Budget) -> Result<Value> {
    let start = Instant::now();
    budget.sample(dir, true)?;
    ensure!(
        budget.start.elapsed().as_secs() + 360 < STOP_SECS,
        "insufficient time for a complete trial"
    );
    let trial = prepare(dir, waits::TICKS, true, Some(mode))?;
    let plan = read(&trial.dir, "plan.json")?;
    ensure!(
        plan["executable_sha256"] == exe,
        "paired executable changed"
    );
    let socket = pg::socket()?;
    let log = File::create_new(trial.dir.join("runner.log"))?;
    let mut worker = Command::new("/proc/self/exe")
        .arg("--internal-trial")
        .env("EMO_CLOCK_ROOT", dir)
        .stdin(Stdio::piped())
        .stderr(log)
        .spawn()?;
    let result = (|| -> Result<()> {
        let input = worker.stdin.take().context("trial pipe")?;
        serde_json::to_writer(input, &(&trial, socket.path(), process::id()))?;
        supervisor::monitor(&mut worker, || budget.sample(dir, false))
    })();
    if let Err(e) = result {
        supervisor::stop_all().with_context(|| format!("failed to stop {mode:?} after {e:#}"))?;
        return Err(e.context(format!("{mode:?} trial {}", trial.agent)));
    }
    socket.close()?;
    budget.sample(dir, true)?;

    let bytes = fs::read(trial.dir.join("report.json"))?;
    let report: Value = serde_json::from_slice(&bytes)?;
    let semantics = &report["semantics"];
    let archive = &report["archive"];
    let counters = &semantics["value_state"];
    let expected = if mode == Mode::On { waits::TICKS } else { 0 };
    ensure!(
        report["complete"] == true
            && report["plan"] == plan
            && report["plan_sha256"] == trial.plan_sha256
            && report["commit_waits"]["mode"] == json!(mode)
            && report["commit_waits"]["normal_journal_commits_measured"] == expected
            && report["commit_waits"]["normal_state_commits_measured"] == expected
            && semantics["revisions"] == 3601
            && semantics["latent_updates"] == json!([3600, 360, 6])
            && semantics["passes"] == 7200
            && semantics["selections"] == 12
            && semantics["receipts"] == 12
            && counters["total_unique_credited_outcomes"] == 12
            && counters["weight_update_count"] == 0
            && archive["rows_compared"] == 3601
            && archive["journal_rows"] == 3600
            && archive["columns_compared"] == 15
            && archive["read_only"] == true,
        "paired readback totals"
    );
    let pg = &report["restart"]["before"];
    Ok(
        json!({"agent":trial.agent,"mode":mode,"elapsed_ns":timing::now(start),
        "system_id":pg["system_id"],"socket":pg["socket"],"executable_sha256":exe,
        "report_sha256":sha(&bytes),"manifest_sha256":archive["manifest_sha256"],
        "ticks_sha256":read(&trial.dir,"ack.json")?["log_sha256"],
        "waits_sha256":report["commit_waits"]["log_sha256"],
        "pg_bytes":report["timing"]["pg_including_birth_bytes"],
        "wal_generated_bytes":report["timing"]["wal_including_birth_delta_bytes"],
        "parquet_bytes":archive["parquet_bytes"],"overall":report["commit_waits"]["overall"]}),
    )
}

fn run(dir: &Path, budget: &mut Budget) -> Result<Value> {
    budget.sample(dir, true)?;
    let exe = file_sha("/proc/self/exe")?;
    put(
        dir,
        "plan.json",
        &json!({"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
        "order":[Mode::Off, Mode::On],"ticks_each":waits::TICKS,"period_ns":timing::PERIOD_NS,
        "executable_sha256":exe,"budget":budget.report()}),
    )?;
    let off = run_trial(dir, Mode::Off, &exe, budget)?;
    let on = run_trial(dir, Mode::On, &exe, budget)?;
    for field in ["agent", "system_id", "socket"] {
        ensure!(
            off[field].is_string() && on[field].is_string() && off[field] != on[field],
            "shared trial identity: {field}"
        );
    }
    budget.sample(dir, true)?;
    let mut result = json!({"complete":true,"mode":"REFERENCE_ONLY","qualification":"NOT_QUALIFIED",
        "trials":[off,on],"budget_before_receipt":budget.report()});
    put(dir, "pair.tmp", &result)?;
    budget.sample(dir, true)?;
    fs::rename(dir.join("pair.tmp"), dir.join("pair.json"))?;
    File::open(dir)?.sync_all()?;
    result["budget_including_receipt"] = budget.report();
    Ok(result)
}

pub fn diagnose(start: Instant) -> Result<()> {
    ensure!(
        !cfg!(debug_assertions),
        "diagnose-commit-waits requires a prebuilt release executable"
    );
    supervisor::install()?;
    let root = fs::canonicalize(env::var("EMO_CLOCK_ROOT")?)?;
    let mut budget = Budget::new(start, timing::free_bytes(&root)?);
    let dir = tempfile::Builder::new()
        .prefix("commit-waits-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?
        .keep();
    eprintln!("REFERENCE_ONLY paired evidence at {}", dir.display());
    match run(&dir, &mut budget) {
        Ok(report) => {
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        Err(error) => {
            let _ = budget.sample(&dir, true);
            let failed =
                json!({"complete":false,"reason":format!("{error:#}"),"budget":budget.report()});
            eprintln!("{failed}");
            put(&dir, "incomplete.json", &failed)?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_caps_reserve_shutdown_and_include_transient_growth() {
        let mut b = Budget::new(Instant::now(), MAX_BYTES - 1);
        assert!(b.check(Duration::ZERO).is_err());
        b = Budget::new(Instant::now(), 8 * GIB);
        assert!(b.check(Duration::from_secs(1679)).is_ok());
        assert!(b.check(Duration::from_secs(1680)).is_err());
        b.min_free -= 3 * GIB;
        assert!(b.check(Duration::ZERO).is_err());
        b.min_free = b.initial_free;
        b.peak_tree = 3 * GIB - SOCKET_ALLOWANCE;
        assert!(b.check(Duration::ZERO).is_err());
        b.peak_tree -= 1;
        assert!(b.check(Duration::ZERO).is_ok());
    }

    #[test]
    fn paired_directory_meter_includes_both_trials_and_copies() -> Result<()> {
        let root = tempfile::tempdir()?;
        for trial in ["off", "on"] {
            for file in [
                "pgdata/pg_wal/segment",
                "damaged-first-part/copy",
                "parquet/chunk",
                "ticks.jsonl",
            ] {
                let path = root.path().join(trial).join(file);
                fs::create_dir_all(path.parent().unwrap())?;
                File::create_new(path)?.set_len(1 << 20)?;
            }
        }
        assert!(tree_bytes(root.path())? >= 8 << 20);
        Ok(())
    }
}
