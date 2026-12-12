//! Isolated inference transport. The child cannot open the store or send game packets.
use super::*;
use emo_minecraft_probe::hud::continuous_case as case;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    sync::mpsc,
};
pub(super) struct Numeric {
    process: OwnedChild,
    receiver: mpsc::Receiver<std::io::Result<String>>,
    pub ready: Value,
}
impl Numeric {
    pub fn load(exe: &Path, checkpoint: &Path) -> Result<Self> {
        let mut process = OwnedChild::spawn(
            Command::new(exe)
                .env_clear()
                .env("RAYON_NUM_THREADS", "1")
                .arg("worker")
                .arg(checkpoint)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit()),
            false,
        )?;
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or_else(|| eyre!("missing worker output"))?;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("numeric-ready-and-responses".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })?;
        let mut op = Self {
            process,
            receiver: rx,
            ready: Value::Null,
        };
        let ready = op.next(12)?;
        ensure!(
            ready["ready"] == "physical-decision.worker.v1"
                && ready["registration"] == case::REG
                && ready["identity"]["qualification"] == "NOT_QUALIFIED"
                && ready["identity"]["manifest"]
                    == "31c4301443135ea884348587605ba439a69e1790c2b81ab28c339af195cf6013"
                && ready["identity"]["weights"]
                    == "926efbd702046f957c1b55ca2f1baba7ac0934a9046db451d5f53ebf78b3bd48"
                && ready["zero"].is_string(),
            "unregistered worker"
        );
        op.ready = ready;
        Ok(op)
    }
    fn next(&self, secs: u64) -> Result<Value> {
        let row = self.receiver.recv_timeout(Duration::from_secs(secs))??;
        ensure!(row.len() < 4_000_000, "oversized response");
        Ok(serde_json::from_str(&row)?)
    }
    pub fn call(&mut self, request: Value) -> Result<Value> {
        let stdin = self
            .process
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("worker closed"))?;
        serde_json::to_writer(&mut *stdin, &request)?;
        writeln!(stdin)?;
        stdin.flush()?;
        self.next(5)
    }
    pub fn pid(&self) -> u32 {
        self.process.child.id()
    }
    pub fn shutdown(&mut self) -> Result<()> {
        drop(self.process.child.stdin.take());
        self.process.finish(4)
    }
}
pub(super) fn restore(w: &mut Numeric, tick: u64, frame: &Value) -> Result<()> {
    let ack = w.call(json!({"restore":frame["snapshot"],"tick":tick}))?;
    ensure!(
        ack == json!({"restored":tick,"snapshot_sha256":frame["snapshot_sha256"]}),
        "worker restored different state"
    );
    Ok(())
}
