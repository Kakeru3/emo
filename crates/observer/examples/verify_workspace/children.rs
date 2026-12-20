//! Record process ownership and visibility at startup, during use and after
//! teardown without collecting command lines, environments or browser URLs.
use super::*;
use serde::Serialize;
use std::{
    io::Read,
    process::{Child, Output},
    sync::mpsc,
};

#[derive(Clone, Serialize)]
struct Observed {
    pid: u32,
    comm: String,
    parent: u32,
    group: u32,
    start: u64,
    state: String,
}
fn stat(pid: u32) -> Option<Observed> {
    let line = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, s) = line.split_once('(')?;
    let (comm, fields) = s.rsplit_once(')')?;
    let mut info = fields.split_whitespace();
    Some(Observed {
        pid,
        comm: comm.into(),
        state: info.next()?.into(),
        parent: info.next()?.parse().ok()?,
        group: info.next()?.parse().ok()?,
        start: info.nth(16)?.parse().ok()?,
    })
}

fn sample(pid: u32, seen: &mut BTreeMap<(u32, u64), Observed>) {
    let Some(process) = stat(pid) else { return };
    seen.insert((pid, process.start), process);
    let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
        return;
    };
    for task in tasks.flatten() {
        if let Ok(children) = fs::read_to_string(task.path().join("children")) {
            for child in children.split_whitespace().filter_map(|s| s.parse().ok()) {
                sample(child, seen);
            }
        }
    }
}

pub struct Monitor {
    tx: mpsc::Sender<()>,
    handle: thread::JoinHandle<Vec<Observed>>,
}
impl Monitor {
    pub fn new(pid: u32) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let mut seen = BTreeMap::new();
            loop {
                sample(pid, &mut seen);
                if !matches!(
                    rx.recv_timeout(Duration::from_millis(175)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
            seen.into_values().collect()
        });
        Self { tx, handle }
    }
    pub fn finish(self) -> Result<V> {
        let _ = self.tx.send(());
        let seen = self
            .handle
            .join()
            .map_err(|_| anyhow::anyhow!("子プロセス観測"))?;
        ensure!(seen.len() > 1, "子プロセス未観測");
        let live =
            |s: &Observed| stat(s.pid).is_some_and(|new| new.start == s.start && new.state != "Z");
        for _ in 0..100 {
            if !seen.iter().any(live) {
                return Ok(
                    json!({"observed":seen,"interval_ms":175,"still_running":0,"coverage":"samples; short-lived children can fall between samples"}),
                );
            }
            thread::sleep(Duration::from_millis(30));
        }
        bail!("観測した子プロセスが残っています")
    }
}
pub fn stop(child: &mut Child, group: bool) -> Result<V> {
    use std::os::unix::process::ExitStatusExt;
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let pid = child.id();
    let n = i32::try_from(pid)?;
    ensure!(n > 1, "専用子の PID");
    let target = if group { -n } else { n };
    let mut sent = vec![];
    for signal in [15, 9] {
        if let Some(status) = child.try_wait()? {
            return Ok(
                json!({"pid":pid,"sent":sent,"signal":status.signal(),"exit":status.code(),"group":group}),
            );
        }
        // SAFETY: child has not been reaped, so the PID cannot be reused.
        // Only geckodriver starts as a private process group leader, via
        // CommandExt::process_group(0). Check the PGID before any group signal.
        if group {
            ensure!(
                stat(pid).is_some_and(|s| s.group == pid),
                "専用グループ所有"
            );
        }
        let result = unsafe { kill(target, signal) };
        ensure!(result == 0, "専用子の終了指示");
        sent.push(signal);
        for _ in 0..100 {
            if let Some(status) = child.try_wait()? {
                return Ok(
                    json!({"pid":pid,"sent":sent,"signal":status.signal(),"exit":status.code(),"group":group}),
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    bail!("専用プロセスの終了未確認")
}

pub struct Guard(pub Child);
impl Drop for Guard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() && stop(&mut self.0, false).is_err() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

// Drain both pipes concurrently while retaining the child handle. A stalled
// CLI must not run through the internal deadline and prevent PG shutdown.
pub fn capture(ctx: &Run, cmd: &mut Command) -> Result<Output> {
    fn drain(pipe: impl Read) -> Result<Vec<u8>> {
        let mut bytes = vec![];
        pipe.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 8 * 1024 * 1024, "CLI 応答の上限");
        Ok(bytes)
    }
    let mut guard = Guard(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?);
    let stdout = guard.0.stdout.take().context("stdout")?;
    let stderr = guard.0.stderr.take().context("stderr")?;
    let out = thread::spawn(move || drain(stdout));
    let err = thread::spawn(move || drain(stderr));
    let status = loop {
        if let Some(status) = guard.0.try_wait()? {
            break status;
        }
        ctx.time_check()?;
        thread::sleep(Duration::from_millis(15));
    };
    Ok(Output {
        status,
        stdout: out.join().map_err(|_| anyhow::anyhow!("stdout 読取"))??,
        stderr: err.join().map_err(|_| anyhow::anyhow!("stderr 読取"))??,
    })
}
