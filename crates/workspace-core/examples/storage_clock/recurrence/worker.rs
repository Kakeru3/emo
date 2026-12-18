//! Private, trusted same-host prediction experiment. The controller owns both
//! pipes. Neither writer inherits them or executes the supervision protocol.
use super::{Branch, now_ns, receive, send};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufReader, Write},
    process::{self, Child, ChildStdout, Command, Stdio},
};
use trace_export::sha;

pub const TASK: &str = "predict-energy";
pub const RESULT: &str = "prediction-1";
pub const VERSION: &str = "synthetic-unit-predictor.v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub agent: String,
    pub branch: String,
    pub task: String,
    pub attempt: u32,
    generation: u32,
    base_revision: u32,
    base_sim_ms: u64,
    pub deadline_ms: u64,
    predictor: String,
    goal_epoch: u32,
    pub energy: i32,
    effect: i32,
}

pub fn request(scope: Branch<'_>, energy: i32) -> Request {
    Request {
        agent: scope.agent.into(),
        branch: scope.name.into(),
        task: TASK.into(),
        attempt: 1,
        generation: 1,
        base_revision: 1,
        base_sim_ms: 0,
        deadline_ms: 1000,
        predictor: VERSION.into(),
        goal_epoch: 1,
        energy,
        effect: 1,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claim {
    pub payload: Vec<u8>,
    pub claimed_ns: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ready {
    pub pid: u32,
    pub request_sha256: String,
    pub received_ns: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub request_sha256: String,
    pub tables_sha256: String,
    pub sent_ns: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub pid: u32,
    pub request: Request,
    pub request_sha256: String,
    pub candidate: i32,
    pub release_sha256: String,
    pub computed_ns: u64,
    pub returned_ns: u64,
}

pub fn digest<T: Serialize>(v: &T) -> Result<String> {
    Ok(sha(&serde_json::to_vec(v)?))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub received_ms: u64,
    pub result_sha256: String,
    pub request_sha256: String,
    pub current_energy: i32,
    pub expired: bool,
    pub dependency_changed: bool,
    pub eligible: bool,
}

pub fn assess(
    scope: Branch<'_>,
    original: &Request,
    reply: &Reply,
    at: u64,
    energy: i32,
) -> Result<Assessment> {
    ensure!(
        *original == request(scope, 500),
        "unregistered prediction request"
    );
    ensure!(
        reply.request == *original && reply.request_sha256 == digest(original)?,
        "prediction binding"
    );
    ensure!(reply.candidate == 501, "prediction value");
    let expired = at > original.deadline_ms;
    let dependency_changed = energy != original.energy;
    Ok(Assessment {
        received_ms: at,
        result_sha256: digest(reply)?,
        request_sha256: reply.request_sha256.clone(),
        current_energy: energy,
        expired,
        dependency_changed,
        eligible: !expired && !dependency_changed,
    })
}

/// Only an energy and hypothetical effect plus task metadata arrive here.
/// Ready is flushed before the wait. No candidate leaves before Release.
pub(super) fn predict() -> Result<()> {
    ensure!(!cfg!(debug_assertions), "release only");
    let mut input = io::stdin().lock();
    let req: Request = receive(&mut input)?;
    ensure!(req.predictor == VERSION, "predictor version");
    let ready = Ready {
        pid: process::id(),
        request_sha256: digest(&req)?,
        received_ns: now_ns(),
    };
    let predicted = req
        .energy
        .checked_add(req.effect)
        .context("prediction overflow")?;
    let computed_ns = now_ns();
    send(io::stdout(), &ready)?;
    let release: Release = receive(&mut input)?;
    ensure!(
        release.request_sha256 == ready.request_sha256,
        "wrong release"
    );
    send(
        io::stdout(),
        &Reply {
            pid: process::id(),
            request: req,
            request_sha256: ready.request_sha256,
            candidate: predicted,
            computed_ns,
            release_sha256: digest(&release)?,
            returned_ns: now_ns(),
        },
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Probe {
    pub pid: u32,
    pub unread: u64,
    pub checked_ns: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Exchange {
    pub claim: Claim,
    pub spawned_ns: u64,
    pub ready: Ready,
    pub stopped: Probe,
    pub restarted: Probe,
    pub release: Release,
    pub reply: Reply,
    pub joined_ns: u64,
}

pub struct Pending {
    pub claim: Claim,
    pub spawned_ns: u64,
    pub ready: Ready,
    child: Child,
    reader: BufReader<ChildStdout>,
}

impl Pending {
    pub fn spawn(scope: Branch<'_>, claim: Claim) -> Result<Self> {
        ensure!(
            serde_json::to_vec(&request(scope, 500))? == claim.payload,
            "wrong claim"
        );
        let mut child = Command::new("/proc/self/exe")
            .arg("--recurrence-predict")
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let spawned_ns = now_ns();
        let input = child.stdin.as_mut().context("worker stdin")?;
        input.write_all(&claim.payload)?;
        input.write_all(b"\n")?;
        input.flush()?;
        let mut reader = BufReader::new(child.stdout.take().context("worker stdout")?);
        let ready: Ready = receive(&mut reader)?;
        ensure!(
            child.id() == ready.pid && ready.request_sha256 == sha(&claim.payload),
            "invalid ready"
        );
        Ok(Self {
            claim,
            spawned_ns,
            ready,
            child,
            reader,
        })
    }

    pub fn probe(&mut self) -> Result<Probe> {
        let unread =
            self.reader.buffer().len() as u64 + rustix::io::ioctl_fionread(self.reader.get_ref())?;
        ensure!(
            self.child.try_wait()?.is_none() && unread == 0,
            "worker exited or replied before release"
        );
        Ok(Probe {
            pid: self.child.id(),
            unread,
            checked_ns: now_ns(),
        })
    }

    pub fn finish(mut self, stopped: Probe, restarted: Probe, pin: &str) -> Result<Exchange> {
        let release = Release {
            request_sha256: self.ready.request_sha256.clone(),
            tables_sha256: pin.into(),
            sent_ns: now_ns(),
        };
        send(
            self.child.stdin.take().context("closed worker pipe")?,
            &release,
        )?;
        let reply: Reply = receive(&mut self.reader)?;
        ensure!(self.child.wait()?.success(), "worker failed");
        ensure!(
            io::BufRead::fill_buf(&mut self.reader)?.is_empty(),
            "extra worker message"
        );
        Ok(Exchange {
            claim: self.claim,
            spawned_ns: self.spawned_ns,
            ready: self.ready,
            stopped,
            restarted,
            release,
            reply,
            joined_ns: now_ns(),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Protocol {
    pub initial_writer: u32,
    pub start_ns: u64,
    pub exited_ns: u64,
    pub restart_begin_ns: u64,
    pub restart_end_ns: u64,
    pub tables_sha256: String,
    pub workers: [Exchange; 2],
}

impl Protocol {
    pub fn check(&self, branches: [Branch<'_>; 2]) -> Result<()> {
        let [a, b] = &self.workers;
        ensure!(a.ready.pid != b.ready.pid, "shared worker");
        let both = a.restarted.checked_ns.max(b.restarted.checked_ns);
        for (x, scope) in self.workers.iter().zip(branches) {
            let pid = x.ready.pid;
            ensure!(
                pid > 1
                    && pid != self.initial_writer
                    && x.stopped.pid == pid
                    && x.restarted.pid == pid
                    && x.reply.pid == pid
                    && x.restarted.unread == 0
                    && x.stopped.unread == 0,
                "worker liveness"
            );
            let req = request(scope, 500);
            ensure!(
                x.claim.payload == serde_json::to_vec(&req)?
                    && x.ready.request_sha256 == digest(&req)?
                    && x.release.request_sha256 == x.ready.request_sha256
                    && x.release.tables_sha256 == self.tables_sha256
                    && x.reply.release_sha256 == digest(&x.release)?,
                "worker protocol binding"
            );
            assess(scope, &req, &x.reply, 30200, 502)?;
            ensure!(
                [
                    x.claim.claimed_ns,
                    x.spawned_ns,
                    x.ready.received_ns,
                    x.reply.computed_ns,
                    self.start_ns,
                    self.exited_ns,
                    x.stopped.checked_ns,
                    self.restart_begin_ns,
                    self.restart_end_ns,
                    x.restarted.checked_ns,
                    both,
                    x.release.sent_ns,
                    x.reply.returned_ns,
                    x.joined_ns
                ]
                .is_sorted()
                    && self.start_ns < self.exited_ns
                    && self.restart_begin_ns < self.restart_end_ns,
                "worker order"
            );
        }
        Ok(())
    }
}
