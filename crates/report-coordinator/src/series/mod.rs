//! One immutable registration per settled revision. The connection selects
//! exactly one of them. Its selected revision is never read from a head.
use super::*;
use clap::{Parser, Subcommand};
use postgres::NoTls;
use std::net::SocketAddr;

mod outbound;
mod retirement;

#[derive(Parser)]
#[command(name = "report-coordinator series")]
struct Args {
    #[arg(value_parser=revision)]
    rev: i64,
    #[command(subcommand)]
    op: Operation,
}

fn revision(raw: &str) -> std::result::Result<i64, String> {
    if let Ok(n @ 1..=9_007_199_254_740_991) = raw.parse::<i64>()
        && n.to_string() == raw
    {
        return Ok(n);
    }
    Err("supply one positive canonical revision".into())
}

#[derive(Subcommand)]
enum Operation {
    /// Create the four exact files under the registered directory.
    Prepare { inputs: PathBuf },
    /// Journal this request after checking authority and all prior releases.
    Issue { report: String, inputs: PathBuf },
    /// Consume once, then submit to the dedicated worker.
    Dispatch {
        report: String,
        address: SocketAddr,
        keys: PathBuf,
        blobs: PathBuf,
    },
    /// Persist the cancellation before the one notification attempt.
    Cancel {
        report: String,
        id: String,
        generation: u64,
        address: SocketAddr,
        keys: PathBuf,
    },
    /// Apply the decision to the original receipt.
    Decide { report: String },
    /// Resolve pending outcomes without dispatch.
    Recover { report: String },
    /// Recheck archived facts, retirement and the current slot.
    Inspect { report: String },
    /// Prove and persist one of the two release conditions.
    Retire { report: String },
}

// Kept in the binary because the library's private journal hands out these
// capabilities only to a transaction that obtained the consume/cancel grant.
pub(super) struct Submission {
    pub input: PathBuf,
    pub request: Envelope,
    pub control: language_worker::Control,
}
pub(super) struct Cancellation {
    pub input: PathBuf,
    pub target: CancelTarget,
    pub files_match: bool,
}

pub(super) fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

struct Route {
    directory: PathBuf,
    ca: String,
    coordinator: String,
}

impl Route {
    fn select(db: &mut Client, rev: i64, current: bool) -> Result<Self> {
        db.batch_execute(
            "SET synchronous_commit=on; SET lock_timeout='5s'; SET statement_timeout='10s'",
        )?;
        let row = db.query_one(
            "SELECT directory,ca,coordinator FROM emo_delivery.select_revision($1,$2)",
            &[&rev, &current],
        )?;
        Ok(Self {
            directory: PathBuf::from(row.try_get::<_, String>(0)?),
            ca: row.try_get(1)?,
            coordinator: row.try_get(2)?,
        })
    }

    fn inputs(&self, path: &std::path::Path) -> Result<()> {
        if path != self.directory.join("inputs")
            || self.directory.canonicalize()? != self.directory
            || path.try_exists()? && path.canonicalize()? != path
        {
            return Err("wrong distribution for this revision".into());
        }
        Ok(())
    }

    fn operate(&self, session: &mut Session<'_>, op: Operation) -> Result<Value> {
        match op {
            Operation::Prepare { inputs } => {
                self.inputs(&inputs)?;
                let locked = session.lock(None)?;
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
                self.inputs(&inputs)?;
                let mut locked = session.lock(Some(&report))?;
                locked.issue(&inputs, window)?;
                locked.commit()
            }
            Operation::Dispatch {
                report,
                address,
                keys,
                blobs,
            } => self.dispatch(session, &report, address, &keys, &blobs),
            Operation::Cancel {
                report,
                id,
                generation,
                address,
                keys,
            } => self.cancel(session, &report, &id, generation, address, &keys),
            Operation::Decide { ref report } | Operation::Recover { ref report } => {
                let mut locked = session.lock(Some(report))?;
                locked.decide(matches!(op, Operation::Recover { .. }))?;
                locked.commit()
            }
            Operation::Retire { ref report } | Operation::Inspect { ref report } => {
                retirement::inspect(session, report, matches!(op, Operation::Retire { .. }))
            }
        }
    }
}

pub(super) fn run() -> Result<Value> {
    let args = Args::parse_from(std::env::args_os().skip(1));
    let c = Contracts::new()?;
    let config: postgres::Config = std::env::var("EMO_DATABASE_URL")?.parse()?;
    if !matches!(config.get_hosts(),[postgres::config::Host::Unix(p)] if p.is_absolute())
        || !config.get_hostaddrs().is_empty()
    {
        return Err("supply a single dedicated Unix socket".into());
    }
    let mut session = Session {
        db: config.connect(NoTls)?,
        c: &c,
    };
    let route = Route::select(
        &mut session.db,
        args.rev,
        matches!(args.op, Operation::Prepare { .. }),
    )?;
    route.operate(&mut session, args.op)
}

#[cfg(test)]
mod tests;
