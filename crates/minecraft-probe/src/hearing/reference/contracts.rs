//! The stable workspace owns strict JSON and the schema registry. Exercise
//! that exact executable for every admission, without joining workspaces.
use super::{Capture, Samples};
use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    runtime::{Builder, Runtime},
    time::timeout,
};

const SOUND: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/DiscreteObservation";
const FRAME: &str = "urn:emotion-ai:contracts:2026-12-08-v2#/$defs/PerceptionFrame";
// Pin the diagnostics of the locked validator. Usage, I/O and startup
// failures can also exit 1 and must never count as successful rejections.
const DUPLICATE: &str = "invalid JSON: duplicate member \"schema_version\"\n";
const PAYLOAD: &str = "JSON Schema violation at /payload: value is not valid under any of the schemas listed in the 'oneOf' keyword\n";
const REQUIRED: &str = "JSON Schema violation at : \"audible_event_refs\" is a required property\n";
const EXCESS: &str = "JSON Schema violation at /audible_event_refs: value has more than 64 items\n";

fn check_reply(
    schema: &str,
    rejection: Option<&str>,
    code: Option<i32>,
    out: &[u8],
    err: &[u8],
) -> Result<()> {
    let accepted = match rejection {
        None => code == Some(0) && out == format!("valid {schema}\n").as_bytes() && err.is_empty(),
        Some(diagnostic) => code == Some(1) && out.is_empty() && err == diagnostic.as_bytes(),
    };
    ensure!(accepted, "contract response");
    Ok(())
}

fn digest(path: &Path, file: &mut File) -> Result<String> {
    ensure!(
        path.is_absolute()
            && path.ends_with("debug/emo-contracts")
            && path.canonicalize()?.as_os_str() == path.as_os_str(),
        "validator path"
    );
    file.rewind()?;
    let mut hash = Sha256::new();
    let mut block = [0; 16384];
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            break;
        }
        hash.update(&block[..n]);
    }
    let meta = file.metadata()?;
    let at_path = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file()
            && meta.len() > 0
            && at_path.is_file()
            && (meta.dev(), meta.ino()) == (at_path.dev(), at_path.ino()),
        "validator identity"
    );
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("sha256:{hex}"))
}

async fn bounded(pipe: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(4097).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

pub(super) struct Validator {
    path: PathBuf,
    file: File,
    sha: String,
    runtime: Runtime,
    calls: usize,
}

impl Validator {
    pub(super) fn open() -> Result<Self> {
        Self::from_env(env::var_os("EMO_HEARING_CONTRACTS"))
    }

    fn from_env(path: Option<std::ffi::OsString>) -> Result<Self> {
        let path = PathBuf::from(path.ok_or_else(|| eyre!("missing validator"))?);
        ensure!(
            path.is_absolute()
                && path.ends_with("debug/emo-contracts")
                && fs::symlink_metadata(&path)?.is_file(),
            "validator path"
        );
        let mut file = File::open(&path)?;
        let sha = digest(&path, &mut file)?;
        let runtime = Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()?;
        Ok(Self {
            path,
            file,
            sha,
            runtime,
            calls: 0,
        })
    }

    fn record(&mut self, schema: &str, bytes: &[u8], rejection: Option<&str>) -> Result<()> {
        // Pin the inode also during exec. Only the resident bytes go into
        // the dedicated pipe. Reap before starting another child on all paths.
        self.runtime.block_on(async {
            let mut child = Command::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
                .env_clear()
                .args(["record", schema, "/dev/stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            let exchange = async {
                let mut input = child.stdin.take().ok_or_else(|| eyre!("stdin"))?;
                let output = child.stdout.take().ok_or_else(|| eyre!("stdout"))?;
                let diagnostic = child.stderr.take().ok_or_else(|| eyre!("stderr"))?;
                let send = async move {
                    input.write_all(bytes).await?;
                    input.shutdown().await
                };
                let (_, out, err, status) =
                    tokio::try_join!(send, bounded(output), bounded(diagnostic), child.wait())?;
                check_reply(schema, rejection, status.code(), &out, &err)
            };
            if !matches!(timeout(Duration::from_secs(10), exchange).await, Ok(Ok(()))) {
                let _ = child.start_kill();
                child.wait().await?;
                eyre::bail!("contract check")
            }
            Ok::<(), eyre::Report>(())
        })?;
        self.calls += 1;
        Ok(())
    }

    fn syntax(&mut self, estimated: &[u8], unknown: &[u8], frame: &[u8]) -> Result<()> {
        ensure!(estimated.first() == Some(&b'{'), "object");
        let mut duplicate = br#"{"schema_version":2,"#.to_vec();
        duplicate.extend_from_slice(&estimated[1..]);
        self.record(SOUND, &duplicate, Some(DUPLICATE))?;
        let estimate: Value = serde_json::from_slice(estimated)?;
        let mut missing = estimate.clone();
        missing["payload"]["perceived_location"]["position"] = Value::Null;
        let mut added: Value = serde_json::from_slice(unknown)?;
        added["payload"]["perceived_location"]["position"] =
            estimate["payload"]["perceived_location"]["position"].clone();
        let mut extra = estimate;
        extra["payload"]["uuid"] = json!("00000000-0000-4000-8000-000000000000");
        for mut invalid in [missing, added, extra] {
            invalid.sort_all_objects();
            self.record(SOUND, &serde_json::to_vec(&invalid)?, Some(PAYLOAD))?;
        }
        let mut many: Value = serde_json::from_slice(frame)?;
        let mut absent = many.clone();
        ensure!(
            absent
                .as_object_mut()
                .and_then(|v| v.remove("audible_event_refs"))
                .is_some(),
            "refs"
        );
        absent.sort_all_objects();
        self.record(FRAME, &serde_json::to_vec(&absent)?, Some(REQUIRED))?;
        many["audible_event_refs"] = (1..=65)
            .map(|n| json!(format!("hearing.boot1.{n}")))
            .collect();
        self.record(FRAME, &serde_json::to_vec(&many)?, Some(EXCESS))
    }

    fn semantic(&mut self, sample: &Capture) -> Result<()> {
        let original = sample.published();
        for (key, replacement) in [
            ("location_quality", json!("observed")),
            ("position_error_radius_blocks", json!(0)),
        ] {
            let mut copy = original.clone();
            let mut event: Value = serde_json::from_slice(&copy.sounds[0])?;
            event["payload"]["perceived_location"][key] = replacement;
            event.sort_all_objects();
            copy.sounds[0] = serde_json::to_vec(&event)?;
            self.record(SOUND, &copy.sounds[0], None)?;
            ensure!(sample.verify(&copy).is_err(), "invalid location");
        }
        let mut copy = original.clone();
        let mut frame: Value = serde_json::from_slice(&copy.frame)?;
        frame["audible_event_refs"] = json!(["hearing.boot1.2"]);
        frame.sort_all_objects();
        copy.frame = serde_json::to_vec(&frame)?;
        self.record(FRAME, &copy.frame, None)?;
        ensure!(sample.verify(&copy).is_err(), "invalid reference");
        Ok(())
    }

    pub(super) fn validate(mut self, samples: &Samples) -> Result<Value> {
        for sample in samples.values() {
            let bundle = sample.published();
            for raw in &bundle.sounds {
                self.record(SOUND, raw, None)?;
            }
            self.record(FRAME, &bundle.frame, None)?;
        }
        let positive = self.calls;
        let estimated = samples["E0"].published();
        self.syntax(
            &estimated.sounds[0],
            &samples["U"].published().sounds[0],
            &estimated.frame,
        )?;
        let negative = self.calls - positive;
        self.semantic(&samples["E0"])?;
        let semantic = self.calls - positive - negative;
        ensure!(
            (positive, negative, semantic, self.calls) == (28, 6, 3, 37),
            "contract totals"
        );
        ensure!(
            digest(&self.path, &mut self.file)? == self.sha,
            "validator changed"
        );
        Ok(
            json!({"sha256":self.sha,"calls":self.calls,"valid":positive,"syntax_rejections":negative,"semantic_rejections":semantic}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_relative_or_unrelated_executor_is_rejected() {
        assert!(Validator::from_env(None).is_err());
        for path in ["", "debug/emo-contracts", "/dev/null", "/usr/bin/true"] {
            assert!(Validator::from_env(Some(path.into())).is_err());
        }
    }

    #[test]
    fn abnormal_child_or_wrong_diagnostic_is_never_evidence() {
        let ok = format!("valid {SOUND}\n");
        assert!(check_reply(SOUND, None, Some(0), ok.as_bytes(), b"").is_ok());
        for status in [None, Some(1), Some(2)] {
            assert!(check_reply(SOUND, None, status, ok.as_bytes(), b"").is_err());
        }
        for output in [
            b"".as_slice(),
            b"valid\n",
            format!("valid {FRAME}\n").as_bytes(),
            format!("{ok}\n").as_bytes(),
        ] {
            assert!(check_reply(SOUND, None, Some(0), output, b"").is_err());
        }
        assert!(check_reply(SOUND, None, Some(0), ok.as_bytes(), b"warning").is_err());
        assert!(check_reply(SOUND, Some(PAYLOAD), Some(1), b"", PAYLOAD.as_bytes()).is_ok());
        for err in ["", "read error\n", DUPLICATE, "usage\n"] {
            assert!(check_reply(SOUND, Some(PAYLOAD), Some(1), b"", err.as_bytes()).is_err());
        }
        for status in [None, Some(0), Some(2)] {
            assert!(check_reply(SOUND, Some(PAYLOAD), status, b"", PAYLOAD.as_bytes()).is_err());
        }
        assert!(check_reply(SOUND, Some(PAYLOAD), Some(1), b"noise", PAYLOAD.as_bytes()).is_err());
    }
}
