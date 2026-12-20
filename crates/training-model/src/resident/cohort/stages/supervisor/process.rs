//! A single child at a time, with retained stdout/stderr and explicit reap.
use super::*;
use protocol::Pin;
use std::{
    ffi::OsStr,
    fs,
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use storage::fs::{create, read, sync};

pub(super) const MIB: u64 = 1 << 20;
const RESPONSE_LIMIT: u64 = 19 * MIB;
const MARGIN: Duration = Duration::from_secs(15);

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub(super) struct Size {
    logical: u64,
    blocks_bytes: u64,
}

impl Size {
    pub fn charged(&self) -> u64 {
        self.logical.max(self.blocks_bytes)
    }
    fn visit(&mut self, dir: &Path) -> Result<()> {
        for next in fs::read_dir(dir).map_err(err)? {
            let path = next.map_err(err)?.path();
            let Ok(m) = path.symlink_metadata() else {
                // A no-replace publish may have just renamed its staging
                // directory. Restart this measurement on the next poll.
                if !path.try_exists().map_err(err)? {
                    continue;
                }
                return Err("size metadata".into());
            };
            self.blocks_bytes += m.blocks() * 512;
            self.logical += m.len();
            if m.is_dir() {
                if let Err(e) = self.visit(&path)
                    && path.try_exists().map_err(err)?
                {
                    return Err(e);
                }
            } else if !m.is_file() {
                return Err("unexpected retained entry".into());
            }
        }
        Ok(())
    }
    pub fn at(dir: &Path) -> Result<Self> {
        let mut size = Self::default();
        size.visit(dir)?;
        Ok(size)
    }
}
pub(super) type Inventory = BTreeMap<PathBuf, Pin>;

pub(super) fn inventory(root: &Path) -> Result<Inventory> {
    fn visit(root: &Path, dir: &Path, items: &mut Inventory) -> Result<()> {
        private(dir)?;
        for item in fs::read_dir(dir).map_err(err)? {
            let path = item.map_err(err)?.path();
            let key = path.strip_prefix(root).map_err(err)?.to_path_buf();
            let m = path.symlink_metadata().map_err(err)?;
            if m.is_dir() {
                items.insert(
                    key,
                    Pin {
                        length: 0,
                        sha256: "directory".into(),
                    },
                );
                visit(root, &path, items)?;
            } else if m.is_file() && m.nlink() == 1 {
                items.insert(
                    key,
                    Pin {
                        length: m.len(),
                        sha256: format!("sha256:{}", crate::checkpoint::file_hash(&path)?),
                    },
                );
            } else {
                return Err("invalid inventory entry".into());
            }
        }
        Ok(())
    }
    let mut items = Inventory::new();
    visit(root, root, &mut items)?;
    Ok(items)
}

pub(super) struct Monitor {
    pub root: PathBuf,
    pub pids: BTreeSet<u32>,
    pub count: usize,
    executable: PathBuf,
    pin: String,
    overall: Instant,
    deadline: Instant,
    cap: u64,
}
fn clipped(deadline: Instant, overall: Instant) -> Instant {
    deadline.min(overall - MARGIN)
}
impl Monitor {
    pub fn new(root: PathBuf, c: &Context, mode: Mode, started: Instant) -> Result<Self> {
        let executable = env::current_exe()
            .map_err(err)?
            .canonicalize()
            .map_err(err)?;
        if executable.file_name() != Some(OsStr::new("cohort-stages")) {
            return Err("dedicated supervisor executable required".into());
        }
        let saved = fs::read("/proc/self/exe").map_err(err)?;
        if sha(&saved) != c.executable {
            return Err("running executable".into());
        }
        store(&root.join("cohort-stages.bin"), &saved)?;
        let (total, first, cap) = match mode {
            Mode::Check => (1800, 1800, 1536),
            Mode::Full => (9000, 900, 2048),
        };
        let overall = started + Duration::from_secs(total);
        Ok(Self {
            root,
            pids: BTreeSet::new(),
            count: 0,
            executable,
            pin: c.executable.clone(),
            overall,
            deadline: clipped(started + Duration::from_secs(first), overall),
            cap: cap * MIB,
        })
    }
    pub fn section(&mut self, seconds: u64, next_candidate: bool) -> Result<()> {
        let size = self.check()?;
        self.deadline = clipped(Instant::now() + Duration::from_secs(seconds), self.overall);
        if next_candidate {
            self.cap = size.charged() + 512 * MIB;
        }
        Ok(())
    }
    pub fn check(&self) -> Result<Size> {
        if Instant::now() >= self.deadline {
            return Err("section deadline".into());
        }
        let size = Size::at(&self.root)?;
        if size.charged() + 8 * MIB >= self.cap {
            return Err("retained byte limit".into());
        }
        Ok(size)
    }

    fn monitor(&self, child: &mut Child) -> Result<ExitStatus> {
        loop {
            if let Some(status) = child.try_wait().map_err(err)? {
                return Ok(status);
            }
            if Instant::now() + MARGIN >= self.deadline {
                return Err("child deadline".into());
            }
            self.check()?;
            thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn child(&mut self, args: Vec<String>, work: &[Work]) -> Result<Reply> {
        let size = self.check()?;
        if format!("sha256:{}", crate::checkpoint::file_hash(&self.executable)?) != self.pin {
            return Err("child executable changed".into());
        }
        let dir = self.root.join(format!("child-{:02}", self.count));
        mkdir(&dir)?;
        let at = now()?;
        let intent = json!({"utc_and_monotonic":at,"supervisor_pid":std::process::id(),"executable":self.executable,
            "sha256":self.pin,"args":args,"work":work,"before":size,"byte_cap":self.cap,
            "remaining_ms":self.deadline.saturating_duration_since(Instant::now()).as_millis() as u64,
            "exposure_if_unknown":"whole planned interval plus teachers through min(T,end+36000) and independent observations"});
        store(&dir.join("intent.json"), &encode(&intent)?)?;
        let stdout = dir.join("stdout.jsonl");
        let stderr = dir.join("stderr.txt");
        let mut command = Command::new(&self.executable);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(create(&stdout)?))
            .stderr(Stdio::from(create(&stderr)?));
        sync(&dir)?;
        if Instant::now() + MARGIN >= self.deadline {
            return Err("insufficient child budget".into());
        }
        let mut child = command.spawn().map_err(err)?;
        self.count += 1;
        let pid = child.id();
        // No fallible early return after spawn until wait has been attempted.
        let result = if self.pids.insert(pid) && pid != std::process::id() {
            now()
                .and_then(|t| {
                    store(
                        &dir.join("spawn.json"),
                        &encode(&json!({"pid":pid,"time":t}))?,
                    )
                })
                .and_then(|()| self.monitor(&mut child))
        } else {
            Err("child PID reused".into())
        };
        let (reaped, failure, kill_error) = match result {
            Ok(status) => (Ok(status), None, None),
            Err(reason) => {
                let kill = child.kill().err().map(err);
                (child.wait().map_err(err), Some(reason), kill)
            }
        };
        let status = reaped.as_ref().ok();
        let end = now()?;
        let exit = json!({"pid":pid,"supervisor_pid":std::process::id(),"time":end,"elapsed_ns":end.monotonic_ns-at.monotonic_ns,
            "code":status.and_then(ExitStatus::code),"signal":status.and_then(ExitStatusExt::signal),
            "reaped":status.is_some(),"halt":failure,"kill_error":kill_error,"wait_error":reaped.as_ref().err()});
        store(&dir.join("exit.json"), &encode(&exit)?)?;
        sync(&stdout)?;
        sync(&stderr)?;
        if !reaped?.success() || failure.is_some() {
            return Err(format!("child {pid} halted {exit}"));
        }
        let raw = read(&stdout, RESPONSE_LIMIT)?;
        let response = parse_response(&raw)?;
        if response.call.pid != pid
            || response.call.parent_pid != std::process::id()
            || response.call.began.monotonic_ns < at.monotonic_ns
            || response.call.began.monotonic_ns > end.monotonic_ns
        {
            return Err("child process identity".into());
        }
        response.confirm(work)?;
        let size = self.check()?;
        store(
            &dir.join("received.json"),
            &encode(&json!({"after":size,"pid":pid,"stdout":Pin::new(&raw),
            "stderr_sha256":format!("sha256:{}",crate::checkpoint::file_hash(&stderr)?),"issued":response.expected,"status":exit}))?,
        )?;
        Ok(response)
    }
}

fn parse_response(bytes: &[u8]) -> Result<Reply> {
    let frames = bytes
        .strip_suffix(b"\n")
        .ok_or("truncated child response")?;
    let mut lines = frames.split(|&c| c == b'\n');
    let reply: Reply = decode(lines.next().ok_or("no reply")?)?;
    for pin in reply.records.values() {
        let line = lines.next().ok_or("missing sample")?;
        pin.check(line)?;
        decode::<serde_json::Value>(line)?;
    }
    if lines.next().is_some() {
        return Err("extra child output".into());
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn earlier_deadlines_and_complete_frames_are_required() {
        let t = Instant::now();
        let bound = t + Duration::from_secs(1800);
        assert_eq!(
            clipped(t + Duration::from_secs(900), bound),
            t + Duration::from_secs(900)
        );
        assert_eq!(clipped(bound, bound), bound - MARGIN);
        assert_eq!(
            parse_response(b"{}").unwrap_err(),
            "truncated child response"
        );
        let id = Identity::new(Mode::Check, Series::A, &"7".repeat(32)).unwrap();
        let header = json!({"id":id,"call":protocol::Call::new(Operation::Inspect,sha(b"a")).unwrap(),"expected":sha(b"a"),
            "plan":null,"plan_sha":sha(b"p"),"windows":[],"inference":null,"records":{"infer-1.json":Pin::new(b"{}")},"measurements":[]});
        let mut bytes = encode(&header).unwrap();
        bytes.push(b'\n');
        assert_eq!(parse_response(&bytes).unwrap_err(), "missing sample");
        bytes.extend_from_slice(b"{}\n");
        parse_response(&bytes).unwrap();
        bytes.extend_from_slice(b"{}\n");
        assert_eq!(parse_response(&bytes).unwrap_err(), "extra child output");
    }
}
