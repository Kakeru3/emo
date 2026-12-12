//! Only a model prompt crosses the local process boundary; no live worker API is involved.
use crate::source::Row;
use crate::{Result, digest, require};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const MODEL: &str = "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db";
pub const EXEC: &str = "b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0";
pub const TIMEOUT_MS: u64 = 30_000;
pub const NIX_EXE: &str =
    "/nix/store/qx0ymhaqpzc321sv2k4isxxka8ccwbh1-llama-cpp-1.0.0/bin/llama-completion";
pub const FLAGS: [&str; 18] = [
    "--offline",
    "--no-display-prompt",
    "--no-conversation",
    "--no-warmup",
    "--no-context-shift",
    "--perf",
    "-t",
    "2",
    "-tb",
    "2",
    "-ngl",
    "0",
    "-c",
    "8192",
    "-n",
    "64",
    "--temp",
    "0",
];
pub struct Backend {
    model: File,
    exe: PathBuf,
    pub setup_ms: u128,
}
impl Backend {
    pub fn open(model: &Path, exe: &Path) -> Result<Self> {
        let start = Instant::now();
        let exe = fs::canonicalize(exe)?;
        require(
            exe == Path::new(NIX_EXE) && digest(&fs::read(&exe)?) == EXEC,
            "llama.cpp Nix package/decoder mismatch",
        )?;
        let mut src = File::open(model)?;
        require(
            src.metadata()?.is_file() && src.metadata()?.len() == 491_400_032,
            "unexpected local GGUF",
        )?;
        let mut snapshot = tempfile::tempfile()?;
        let mut hasher = Sha256::new();
        let mut b = [0u8; 65536];
        loop {
            let n = src.read(&mut b)?;
            if n == 0 {
                break;
            }
            hasher.update(&b[..n]);
            snapshot.write_all(&b[..n])?;
        }
        require(
            format!("{:x}", hasher.finalize()) == MODEL,
            "model digest mismatch",
        )?;
        snapshot.rewind()?;
        Ok(Self {
            model: snapshot,
            exe,
            setup_ms: start.elapsed().as_millis(),
        })
    }
    pub fn infer(&self, row: &Row, dir: &Path) -> Result<Value> {
        let temp = tempfile::tempdir()?;
        let prompt = dir.join("prompt.txt");
        let out = dir.join("decoder.stdout");
        let err = dir.join("decoder.stderr");
        let start = Instant::now();
        let mut child = Command::new(&self.exe)
            .current_dir(temp.path())
            .env_clear()
            .env("LC_ALL", "C")
            .env("HOME", temp.path())
            .args(FLAGS)
            .args([
                "--seed",
                &(row.evaluation % u64::from(u32::MAX)).to_string(),
                "-m",
                &format!("/proc/{}/fd/{}", std::process::id(), self.model.as_raw_fd()),
                "-f",
            ])
            .arg(&prompt)
            .stdin(Stdio::null())
            .stdout(File::create_new(&out)?)
            .stderr(File::create_new(&err)?)
            .spawn()?;
        let exit = loop {
            if start.elapsed() >= Duration::from_millis(TIMEOUT_MS) {
                let _ = child.kill();
                break child.wait()?;
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // Snapshot once after observing exit. Live classification and replay use this same clock.
        let elapsed = u64::try_from(start.elapsed().as_millis())?;
        let stderr = fs::read(&err)?;
        let stdout = fs::read(&out)?;
        Ok(interpret(row.order, &stdout, &stderr, elapsed, exit.code()))
    }
}
pub fn interpret(
    order: [usize; 3],
    stdout: &[u8],
    stderr: &[u8],
    elapsed: u64,
    exit: Option<i32>,
) -> Value {
    let timeout = elapsed >= TIMEOUT_MS;
    let log = String::from_utf8_lossy(stderr);
    let metrics = |name: &str| -> Option<(f64, u64)> {
        let tail = log
            .lines()
            .find_map(|line| line.split_once(name).map(|(_, tail)| tail))?;
        let (ms, rest) = tail.split_once(" ms")?;
        Some((
            ms.trim().parse().ok()?,
            rest.split_once('/')?
                .1
                .split_whitespace()
                .next()?
                .parse()
                .ok()?,
        ))
    };
    let pre = metrics("prompt eval time =");
    let decode = log
        .lines()
        .filter(|line| !line.contains("prompt eval time"))
        .find_map(|line| {
            let (_, rest) = line.split_once(" eval time =")?;
            let (ms, count) = rest.split_once(" ms")?;
            Some((
                ms.trim().parse::<f64>().ok()?,
                count
                    .split_once('/')?
                    .1
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?,
            ))
        });
    let total = metrics("total time =");
    let text = std::str::from_utf8(stdout)
        .ok()
        .map(|s| s.trim().trim_end_matches("[end of text]").trim());
    let status = if timeout {
        "timeout"
    } else if exit != Some(0) {
        "decoder_error"
    } else if pre.is_none() || total.is_none() {
        "missing_metrics"
    } else if log.contains("truncating")
        || log.contains("truncated")
        || pre.is_some_and(|p| p.1 > 8192 - 64)
    {
        "context_overflow"
    } else if text == Some("PASS") {
        "refusal"
    } else if matches!(text, Some("A" | "B" | "C")) {
        "legal"
    } else {
        "no_legal_output"
    };
    let slot = if status == "legal" {
        Some(
            order[["A", "B", "C"]
                .iter()
                .position(|s| Some(*s) == text)
                .unwrap()],
        )
    } else {
        None
    };
    json!({"status":status,"slot":slot,"elapsed_ms":elapsed,"exit":exit,"timed_out":timeout,"stdout_sha256":digest(stdout),
            "stderr_sha256":digest(stderr),"prompt_tokens":pre.map(|p|p.1),"prefill_ms":pre.map(|p|p.0),
            "generation_runs":decode.map(|p|p.1),"generation_ms":decode.map(|p|p.0),"llama_total_tokens":total.map(|p|p.1),
            "llama_total_ms":total.map(|p|p.0),"generated_tokens_from_total":total.zip(pre).and_then(|(t,p)|t.1.checked_sub(p.1))})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_parser_and_failure_precedence() {
        let log=b"prompt eval time = 1.1 ms / 18 tokens\n eval time = 0.5 ms / 2 runs\n total time = 1.7 ms / 20 tokens";
        for (bytes, expected) in [
            (" B [end of text]", "legal"),
            ("PASS", "refusal"),
            ("A or B", "no_legal_output"),
            ("B. Because...", "no_legal_output"),
        ] {
            let r = interpret([2, 0, 1], bytes.as_bytes(), log, 100, Some(0));
            assert_eq!(r["status"], expected);
            if expected == "legal" {
                assert_eq!(r["slot"], 0);
                assert_eq!(r["generated_tokens_from_total"], 2);
            } else {
                assert!(r["slot"].is_null());
            }
        }
        for (log, elapsed, exit, status) in [
            (log.as_slice(), 30_000, Some(0), "timeout"),
            (&b""[..], 29_999, Some(0), "missing_metrics"),
            (log.as_slice(), 29_999, Some(1), "decoder_error"),
        ] {
            assert_eq!(
                interpret([0, 1, 2], b"A", log, elapsed, exit)["status"],
                status
            );
        }
    }

    #[test]
    fn successful_exit_exactly_at_the_deadline_is_too_late() {
        let log = b"prompt eval time = 1 ms / 18 tokens\n total time = 2 ms / 19 tokens";
        for (elapsed, timeout, status, slot) in [
            (29_999, false, "legal", json!(2)),
            (30_000, true, "timeout", Value::Null),
            (30_001, true, "timeout", Value::Null),
        ] {
            let decision = interpret([2, 0, 1], b"A", log, elapsed, Some(0));
            assert_eq!(decision["elapsed_ms"], elapsed);
            assert_eq!(decision["timed_out"], timeout);
            assert_eq!(decision["status"], status);
            assert_eq!(decision["slot"], slot);
        }
    }
}
