//! REFERENCE_ONLY delivery of one enrolled publication. Database transactions
//! are synchronous and end before entering the asynchronous RPC runtime.
mod clock;
mod contract;
mod journal;

use clap::{Parser, Subcommand};
use clock::{Dispatch, Notification, Window};
use contract::Observation;
use emo_contracts::{Contracts, Envelope, sha256};
use episode_memory::Authorized;
use journal::Session;
use postgres::{Client, NoTls};
use serde_json::{Value, json};
use std::{fs, net::SocketAddr, path::PathBuf, time::Instant};
use worker_rpc::coordinator::{CancelTarget, cancel_until, response::Destination};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    /// Create a new, private worker input directory. No request is issued.
    Prepare { inputs: PathBuf },
    /// Reauthorize this report ID and issue one durable request.
    Issue { report: String, inputs: PathBuf },
    /// Consume a delivery right and journal the actual Execute response.
    Dispatch {
        report: String,
        address: SocketAddr,
        keys: PathBuf,
        blobs: PathBuf,
    },
    /// Decide on a durable receipt, with no inference.
    Decide { report: String },
    /// Fence this report in PG before attempting the ordinary Cancel RPC.
    /// A false cancel_rpc leaves the fence in place. Repeating never resends.
    Cancel {
        report: String,
        id: String,
        generation: u64,
        address: SocketAddr,
        keys: PathBuf,
    },
    /// Decide a recorded response, or close an unresolved delivery without retry.
    Recover { report: String },
    /// Verify authorized bytes, ordering, decisions and any private archive.
    Inspect { report: String },
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

struct Submission {
    input: PathBuf,
    request: Envelope,
    control: language_worker::Control,
}

struct Cancellation {
    input: PathBuf,
    target: CancelTarget,
    files_match: bool,
}

// Retain the observed clocks on failures as well as on authorized calls.
struct Outbound<Request, Timing> {
    send: Result<(Request, Instant)>,
    timing: Timing,
}

impl Cancellation {
    fn notify(&self, address: SocketAddr, keys: &std::path::Path, end: Instant) -> Result<Value> {
        Ok(runtime()?
            .block_on(cancel_until(address, keys, &self.input, &self.target, end))
            .map_err(worker_rpc::err)?)
    }
}

impl Session<'_> {
    // Only the session which observed its consume commit may obtain a
    // submission. A prior consume, including a commit with lost ACK, is final.
    fn begin_delivery(
        &mut self,
        report: &str,
    ) -> Result<(Value, Option<Outbound<Submission, Dispatch>>)> {
        let mut lock = self.lock(Some(report))?;
        let granted = lock.consume()?;
        let status = lock.commit()?;
        if !granted {
            return Ok((status, None));
        }
        let lock = self.lock(Some(report))?;
        let (consumed, check, submission) = lock.submission()?;
        let preflight = lock.commit()?;
        let mut timing = Dispatch::new(&status, &check, &preflight)?;
        let send = submission.and_then(|request| Ok((request, timing.authorize(&consumed)?)));
        Ok((status, Some(Outbound { send, timing })))
    }

    fn finish_delivery(
        &mut self,
        report: &str,
        observation: Observation,
        dispatch: &Dispatch,
    ) -> Result<Value> {
        let mut lock = self.lock(Some(report))?;
        lock.record(observation, dispatch)?;
        lock.commit()
    }

    fn begin_cancellation(
        &mut self,
        report: &str,
        id: &str,
        generation: u64,
    ) -> Result<(Value, Option<Outbound<Cancellation, Notification>>)> {
        let mut locked = self.lock(Some(report))?;
        let m = locked.material().clone();
        let send = locked.cancel(id, generation)?;
        let status = locked.commit()?;
        // A failed preflight still needs a durable notification outcome.
        let Some((pending, cancelled)) = send else {
            return Ok((status, None));
        };
        let mut timing = Notification::new(&status)?;
        let send = if !pending.files_match || !contract::unchanged(&pending.input, &m) {
            Err("cancellation inputs changed".into())
        } else {
            timing.authorize(&cancelled).map(|end| (pending, end))
        };
        Ok((status, Some(Outbound { send, timing })))
    }

    fn finish_cancellation(
        &mut self,
        report: &str,
        reply: Result<Value>,
        notification: &Notification,
    ) -> Result<Value> {
        let mut locked = self.lock(Some(report))?;
        locked.cancel_ack(reply, notification)?;
        locked.commit()
    }

    fn operate(&mut self, op: Operation) -> Result<Value> {
        match op {
            Operation::Prepare { inputs } => {
                let locked = self.lock(None)?;
                if locked.issue.is_some() {
                    return Err("publication already issued".into());
                }
                let m = locked.material().clone();
                let status = locked.commit()?;
                contract::prepare(&inputs, &m)?;
                Ok(status)
            }
            Operation::Issue { report, inputs } => {
                let window = Window::start()?;
                let mut locked = self.lock(Some(&report))?;
                locked.issue(&inputs, window)?;
                locked.commit()
            }
            Operation::Dispatch {
                report,
                address,
                keys,
                blobs,
            } => {
                let (status, submission) = self.begin_delivery(&report)?;
                let Some(submission) = submission else {
                    return Ok(status);
                };
                let received = (|| -> worker_rpc::Result<_> {
                    let (
                        Submission {
                            input,
                            request,
                            control,
                        },
                        end,
                    ) = submission.send.map_err(worker_rpc::err)?;
                    let dest = Destination {
                        address,
                        keys: &keys,
                        blobs: &blobs,
                        input: &input,
                    };
                    runtime()
                        .map_err(worker_rpc::err)?
                        .block_on(dest.execute(self.c, request, &control, end))
                })();
                let mut done = self.finish_delivery(
                    &report,
                    Observation::from_wire(received),
                    &submission.timing,
                )?;
                done["consume_ack"] = status["commit_ack"].clone();
                Ok(done)
            }
            Operation::Cancel {
                report,
                id,
                generation,
                address,
                keys,
            } => {
                let (status, send) = self.begin_cancellation(&report, &id, generation)?;
                let Some(pending) = send else {
                    return Ok(status);
                };
                let reply = pending
                    .send
                    .and_then(|(cancel, end)| cancel.notify(address, &keys, end));
                let mut done = self.finish_cancellation(&report, reply, &pending.timing)?;
                done["cancellation_ack"] = status["commit_ack"].clone();
                Ok(done)
            }
            Operation::Decide { ref report } | Operation::Recover { ref report } => {
                let mut locked = self.lock(Some(report))?;
                locked.decide(matches!(op, Operation::Recover { .. }))?;
                locked.commit()
            }
            Operation::Inspect { report } => self.lock(Some(&report))?.commit(),
        }
    }
}

pub fn run() -> Result<Value> {
    let args = Args::parse();
    let c = Contracts::new()?;
    let config: postgres::Config = std::env::var("EMO_DATABASE_URL")?.parse()?;
    if !matches!(config.get_hosts(),[postgres::config::Host::Unix(path)] if path.is_absolute())
        || !config.get_hostaddrs().is_empty()
    {
        return Err("supply a single dedicated Unix socket".into());
    }
    let mut session = Session {
        db: config.connect(NoTls)?,
        c: &c,
    };
    session.operate(args.operation)
}

#[cfg(test)]
mod pg17;
#[cfg(test)]
mod tests;
