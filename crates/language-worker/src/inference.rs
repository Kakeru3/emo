//! Linux local llama.cpp backend. Model bytes are pinned by an open descriptor
//! and digest; the child receives only that model and the rendered prompt.
use crate::{Control, Job, MODEL_SHA256, Result};
use emo_contracts::{Contracts, MAX_ENVELOPE_BYTES};
use ring::digest::{Context, SHA256};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Open before inspecting type, without waiting for a producer on a FIFO.
fn regular_file(path: &Path) -> Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err("local input must be a regular file".into());
    }
    Ok(file)
}
pub fn bounded(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    regular_file(path)?
        .take(MAX_ENVELOPE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENVELOPE_BYTES {
        return Err("oversize local input".into());
    }
    Ok(bytes)
}
pub struct Backend {
    pub executable: PathBuf,
    pub model: PathBuf,
    pub control: PathBuf,
}
struct Watch<'a> {
    job: &'a Job,
    contracts: &'a Contracts,
    path: &'a Path,
    start: Instant,
    last_sim: u64,
}
impl Watch<'_> {
    fn deadline(&self) -> Instant {
        self.start + Duration::from_millis(self.job.budget_ms())
    }

    fn check(&mut self) -> Result<()> {
        let deadline = self.deadline();
        before_deadline(deadline)?;
        self.validate_live()?;
        before_deadline(deadline)
    }

    fn validate_live(&mut self) -> Result<()> {
        let raw = bounded(self.path)?;
        let control: Control = serde_json::from_value(
            self.contracts
                .validate_language_control(&raw)
                .map_err(|_| "invalid_live_control")?,
        )?;
        if control.sim_ms < self.last_sim {
            return Err("logical_clock_regression".into());
        }
        self.job.check(&control)?;
        self.last_sim = control.sim_ms;
        Ok(())
    }
}
fn before_deadline(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err("wall_budget_exceeded".into());
    }
    Ok(())
}
impl Backend {
    pub fn run(&self, c: &Contracts, job: &Job) -> Result<Value> {
        self.run_with_clock(c, job, None)
            .map(|(outcome, _)| outcome)
    }

    /// Retain the caller's validated clock across admission, inference and
    /// transport publication. The final control can be newer than the candidate.
    pub fn run_with_clock(
        &self,
        c: &Contracts,
        job: &Job,
        admitted: Option<&Control>,
    ) -> Result<(Value, u64)> {
        if let Some(control) = admitted {
            job.check(control)?;
        }
        let mut watch = Watch {
            job,
            path: &self.control,
            start: Instant::now(),
            contracts: c,
            last_sim: admitted.map_or_else(|| job.admitted_sim_ms(), |control| control.sim_ms),
        };
        let generated = self.generate(job, &mut watch);
        let outcome = self.finish(c, job, &mut watch, generated)?;
        Ok((outcome, watch.last_sim))
    }
    fn finish(
        &self,
        c: &Contracts,
        job: &Job,
        watch: &mut Watch<'_>,
        generated: Result<String>,
    ) -> Result<Value> {
        let start = watch.start;
        let elapsed = || start.elapsed().as_millis() as u64;
        // Invalid decoder bytes or a rejected candidate still have a valid
        // WorkerTask: report the failure as a terminal no-output WorkerResult.
        let deadline = watch.deadline();
        let proposed = generated
            .and_then(|text| {
                job.result(c, "proposed", Some(&text), None, elapsed(), watch.last_sim)
            })
            .and_then(|mut candidate| {
                // The validated result already exists. Read the last authoritative
                // control, release its parsing buffers and account for that work.
                watch.check()?;
                candidate["worker_result"]["elapsed_ms"] = Value::from(elapsed());
                before_deadline(deadline)?;
                Ok(candidate)
            });
        match proposed {
            Ok(candidate) => Ok(candidate),
            Err(e) => {
                let code = e.to_string();
                let status = if matches!(
                    code.as_str(),
                    "cancelled"
                        | "stale_attempt_or_dependencies"
                        | "stale_source_state"
                        | "logical_deadline_or_clock"
                        | "logical_clock_regression"
                        | "wall_budget_exceeded"
                ) {
                    "cancelled"
                } else {
                    "failed"
                };
                job.result(c, status, None, Some(&code), elapsed(), watch.last_sim)
            }
        }
    }
    fn generate(&self, job: &Job, watch: &mut Watch<'_>) -> Result<String> {
        watch.check()?;
        let model = regular_file(&self.model)?;
        if model.metadata()?.len() != 491_400_032 {
            return Err("unregistered model size or file type".into());
        }
        // The source file may be replaced or edited by its owner. Verify and
        // infer from the same private, unlinked copy of the actual bytes.
        let mut verified_model = tempfile::tempfile()?;
        let mut reader = &model;
        let mut digest = Context::new(&SHA256);
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            watch.check()?;
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            verified_model.write_all(&buffer[..n])?;
            digest.update(&buffer[..n]);
        }
        if format!(
            "sha256:{}",
            digest
                .finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ) != MODEL_SHA256
        {
            return Err("unregistered_model_digest".into());
        }
        let work = tempfile::tempdir()?;
        let prompt = work.path().join("prompt");
        fs::write(&prompt, job.prompt()?)?;
        let mut out = tempfile::tempfile()?;
        let model_ref = format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            verified_model.as_raw_fd()
        );
        watch.check()?;
        let exe = fs::canonicalize(&self.executable)?;
        // The caller installs the trusted executable. No untrusted text becomes
        // a command or a shell argument, and filesystem paths in blobs are inert.
        let mut child = Command::new(exe)
            .env_clear()
            .env("HOME", work.path())
            .env("LC_ALL", "C")
            .current_dir(work.path())
            .args([
                "--offline",
                "--no-display-prompt",
                "--no-conversation",
                "--no-warmup",
                "--no-context-shift",
                "-t",
                "2",
                "-ngl",
                "0",
                "-c",
                "8192",
                "-n",
                "64",
                "--temp",
                "0",
                "--seed",
            ])
            .arg(job.seed().to_string())
            .arg("-m")
            .arg(model_ref)
            .arg("-f")
            .arg(&prompt)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::from(out.try_clone()?))
            .spawn()?;
        eprintln!("llama.cpp inference started");
        loop {
            if let Err(e) = watch.check() {
                let _ = child.kill();
                child.wait()?;
                return Err(e);
            }
            if let Some(exit) = child.try_wait()? {
                if !exit.success() {
                    return Err("llama_cpp_failed".into());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        out.rewind()?;
        let mut text = String::new();
        out.take(8193).read_to_string(&mut text)?;
        if text.len() > 8192 {
            return Err("oversize_generated_output".into());
        }
        let trimmed = text.trim().trim_end_matches("[end of text]").trim();
        if trimmed.is_empty() || trimmed.chars().count() > 2048 {
            return Err("empty_or_oversize_generated_output".into());
        }
        watch.check()?;
        Ok(trimmed.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_control_decode_crossing_deadline_suppresses_output() {
        let c = Contracts::new().unwrap();
        let job = Job::validate(
            &c,
            include_bytes!("../fixtures/task.json"),
            include_bytes!("../fixtures/view.json"),
            include_bytes!("../fixtures/intent.json"),
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("control.json");
        let mut live: Value =
            serde_json::from_slice(include_bytes!("../fixtures/control.json")).unwrap();
        live["sim_ms"] = Value::from(120100);
        let mut bytes = serde_json::to_vec(&live).unwrap();
        bytes.resize(6 * 1024 * 1024, b' ');
        fs::write(&path, &bytes).unwrap();
        let backend = Backend {
            executable: "unused".into(),
            model: "unused".into(),
            control: path.clone(),
        };
        let make_watch = |start| Watch {
            job: &job,
            contracts: &c,
            path: &path,
            start,
            last_sim: job.admitted_sim_ms(),
        };
        let mut timely = make_watch(Instant::now());
        let accepted = backend
            .finish(&c, &job, &mut timely, Ok("local proposal".into()))
            .unwrap();
        assert_eq!(accepted["worker_result"]["status"], "proposed");
        assert_eq!(
            accepted["candidate"]["created_sim_time_ms"],
            job.admitted_sim_ms()
        );
        assert_eq!(timely.last_sim, 120100);
        // A caller can already have observed a later valid control. Its
        // admission watermark survives a regression before model IO.
        let mut admitted: Control = serde_json::from_value(live.clone()).unwrap();
        admitted.sim_ms = 120200;
        let (stale, watermark) = backend.run_with_clock(&c, &job, Some(&admitted)).unwrap();
        assert_eq!(watermark, 120200);
        assert_eq!(
            stale["worker_result"]["error_code"],
            "logical_clock_regression"
        );
        assert_eq!(stale["worker_result"]["outputs"], serde_json::json!([]));
        assert_eq!(
            accepted["worker_result"]["outputs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // Measure this valid padded read on this machine. Leave half of the
        // shortest observed decode time for the terminal control read.
        let cost = (0..3)
            .map(|_| {
                let mut w = make_watch(Instant::now());
                w.validate_live().unwrap();
                w.start.elapsed()
            })
            .min()
            .unwrap();
        let budget = Duration::from_millis(job.budget_ms());
        let mut near = make_watch(Instant::now() - (budget - cost / 2));
        let expired = backend
            .finish(&c, &job, &mut near, Ok("local proposal".into()))
            .unwrap();
        assert_eq!(expired["worker_result"]["status"], "cancelled");
        assert_eq!(
            expired["worker_result"]["error_code"],
            "wall_budget_exceeded"
        );
        assert_eq!(expired["worker_result"]["outputs"], serde_json::json!([]));
        assert!(expired["candidate"].is_null() && expired["candidate_utf8_json"].is_null());
        assert_eq!(
            expired["worker_result"]["provenance"]["created_sim_time_ms"],
            120100
        );
        assert!(expired["worker_result"]["elapsed_ms"].as_u64().unwrap() >= job.budget_ms());
    }
    #[test]
    fn final_control_failure_uses_last_validated_time() {
        let c = Contracts::new().unwrap();
        let job = Job::validate(
            &c,
            include_bytes!("../fixtures/task.json"),
            include_bytes!("../fixtures/view.json"),
            include_bytes!("../fixtures/intent.json"),
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("control");
        let mut live: Value =
            serde_json::from_slice(include_bytes!("../fixtures/control.json")).unwrap();
        live["sim_ms"] = serde_json::json!(120100);
        fs::write(&path, serde_json::to_vec(&live).unwrap()).unwrap();
        let mut watch = Watch {
            job: &job,
            contracts: &c,
            path: &path,
            start: Instant::now(),
            last_sim: job.admitted_sim_ms(),
        };
        watch.check().unwrap();
        live["sim_ms"] = serde_json::json!(9007199254740992u64);
        fs::write(&path, serde_json::to_vec(&live).unwrap()).unwrap();
        let backend = Backend {
            executable: "unused".into(),
            model: "unused".into(),
            control: path.clone(),
        };
        let result = backend
            .finish(&c, &job, &mut watch, Ok("local proposal".into()))
            .unwrap();
        assert_eq!(result["worker_result"]["status"], "failed");
        assert_eq!(
            result["worker_result"]["error_code"],
            "invalid_live_control"
        );
        assert_eq!(
            result["worker_result"]["provenance"]["created_sim_time_ms"],
            120100
        );
        assert_eq!(result["worker_result"]["outputs"], serde_json::json!([]));
    }
    #[test]
    fn invalid_generated_candidate_returns_a_failed_result() {
        let c = Contracts::new().unwrap();
        let job = Job::validate(
            &c,
            include_bytes!("../fixtures/task.json"),
            include_bytes!("../fixtures/view.json"),
            include_bytes!("../fixtures/intent.json"),
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let control = temp.path().join("control");
        let backend = Backend {
            executable: "unused".into(),
            model: "unused".into(),
            control: control.clone(),
        };
        let mut watch = Watch {
            job: &job,
            contracts: &c,
            path: &control,
            start: Instant::now(),
            last_sim: 120000,
        };
        let v = backend
            .finish(&c, &job, &mut watch, Ok("bad\u{0001}text".into()))
            .unwrap();
        assert_eq!(v["worker_result"]["status"], "failed");
        assert!(v["worker_result"]["outputs"].as_array().unwrap().is_empty());
        assert!(v["candidate"].is_null());
        c.validate_record(
            crate::RESULT,
            &serde_json::to_vec(&v["worker_result"]).unwrap(),
        )
        .unwrap();
    }
}
