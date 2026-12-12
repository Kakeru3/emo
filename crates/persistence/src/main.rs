use clap::{Args, Parser, Subcommand};
use persistence::{Commit, Delivery, FrameStorage, Message, Scope, Source, Store, Writer};
use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Inspect and exercise the local PostgreSQL state store (EMO_DATABASE_URL).")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Identity {
    agent: String,
    branch: String,
}
impl Identity {
    fn scope(&self) -> Scope<'_> {
        Scope {
            agent_id: &self.agent,
            branch_id: &self.branch,
        }
    }
}

#[derive(Args)]
struct Token {
    #[command(flatten)]
    identity: Identity,
    epoch: i64,
}
impl Token {
    fn writer(&self) -> Writer<'_> {
        Writer {
            scope: self.identity.scope(),
            epoch: self.epoch,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Initialize or verify the schema and migration digest.
    Init {
        /// Choose only on first initialization; omit to reopen an existing profile.
        #[arg(long, value_enum)]
        frame_storage: Option<FrameStorage>,
    },
    /// Obtain a new writer epoch and fence every older writer for this agent/branch.
    Acquire(Identity),
    /// Retire an abandoned local admission after verifying the old actuator exited. Delivery stays unchanged.
    RecoverEnqueue {
        #[command(flatten)]
        identity: Identity,
        message_id: String,
    },
    /// Durably journal exact source bytes. Print the canonical sequence and duplicate flag.
    Ingest {
        #[command(flatten)]
        token: Token,
        record_id: String,
        world: String,
        world_epoch: i64,
        world_boot: String,
        source: String,
        source_boot: String,
        source_seq: i64,
        payload: PathBuf,
    },
    /// Print the next batch of unapplied record IDs and ingest sequences.
    Pending(Identity),
    /// Atomically publish a full state, its inputs, and zero or more outbox messages.
    Commit {
        #[command(flatten)]
        token: Token,
        expected_revision: i64,
        commit_id: String,
        state: PathBuf,
        /// SHA-256 as 64 hex digits, optionally prefixed with sha256:.
        sha256: String,
        #[arg(long = "input")]
        inputs: Vec<String>,
        /// Stable message ID and file containing its exact bytes, ID=PATH.
        #[arg(long = "message")]
        messages: Vec<String>,
    },
    /// Recover the revision for a commit whose acknowledgment was lost.
    Lookup {
        #[command(flatten)]
        identity: Identity,
        commit_id: String,
    },
    /// Write verified state bytes to stdout. Omit the revision for the latest.
    Replay {
        #[command(flatten)]
        identity: Identity,
        revision: Option<i64>,
    },
    /// Write verified input bytes to stdout.
    Input {
        #[command(flatten)]
        identity: Identity,
        record_id: String,
    },
    /// Claim once, then write the payload to stdout. Its effect is now UNKNOWN.
    Claim {
        #[command(flatten)]
        token: Token,
        message_id: String,
    },
    /// Persist reconciled evidence for a previously claimed operation.
    Confirm {
        #[command(flatten)]
        token: Token,
        message_id: String,
        evidence: PathBuf,
    },
    /// Show message ID, revision, origin epoch, and PENDING/UNKNOWN/CONFIRMED.
    Outbox {
        #[command(flatten)]
        identity: Identity,
        message_id: Option<String>,
    },
}

fn run() -> Result<(), Box<dyn Error>> {
    let args = Cli::parse();
    let mut store = Store::connect(&env::var("EMO_DATABASE_URL")?)?;
    match args.command {
        Command::Init { frame_storage } => store.init_with_frame_storage(frame_storage)?,
        Command::Acquire(identity) => println!("{}", store.acquire(identity.scope())?.epoch),
        Command::RecoverEnqueue {
            identity,
            message_id,
        } => store.recover_enqueue(identity.scope(), &message_id)?,
        Command::Ingest {
            token,
            record_id,
            world,
            world_epoch,
            world_boot,
            source,
            source_boot,
            source_seq,
            payload,
        } => {
            let source = Source {
                world_id: &world,
                world_epoch,
                world_boot_id: &world_boot,
                source_id: &source,
                source_boot_id: &source_boot,
                source_seq,
            };
            let ack = store.ingest(token.writer(), &record_id, source, &fs::read(payload)?)?;
            println!("{}\t{}", ack.sequence, ack.duplicate);
        }
        Command::Pending(identity) => {
            for (sequence, id) in store.pending_inputs(identity.scope())? {
                println!("{sequence}\t{id}");
            }
        }
        Command::Commit {
            token,
            expected_revision,
            commit_id,
            state,
            sha256,
            inputs,
            messages,
        } => {
            let mut hash = [0; 32];
            hex::decode_to_slice(sha256.strip_prefix("sha256:").unwrap_or(&sha256), &mut hash)?;
            let inputs: Vec<_> = inputs.iter().map(String::as_str).collect();
            let mut files = Vec::new();
            for message in &messages {
                let (id, path) = message.split_once('=').ok_or("message requires ID=PATH")?;
                files.push((id, fs::read(path)?));
            }
            let messages: Vec<_> = files
                .iter()
                .map(|(id, bytes)| Message { id, payload: bytes })
                .collect();
            let revision = store.commit(
                token.writer(),
                Commit {
                    id: &commit_id,
                    expected_revision,
                    state: &fs::read(state)?,
                    digest: hash,
                    inputs: &inputs,
                    messages: &messages,
                },
            )?;
            println!("{revision}");
        }
        Command::Lookup {
            identity,
            commit_id,
        } => println!(
            "{}",
            store
                .committed_revision(identity.scope(), &commit_id)?
                .ok_or("commit not found")?
        ),
        Command::Replay { identity, revision } => {
            let frame = store
                .frame(identity.scope(), revision)?
                .ok_or("revision not found")?;
            io::stdout().lock().write_all(&frame.state)?;
        }
        Command::Input {
            identity,
            record_id,
        } => {
            let bytes = store
                .input(identity.scope(), &record_id)?
                .ok_or("record not found")?;
            io::stdout().lock().write_all(&bytes)?;
        }
        Command::Claim { token, message_id } => {
            let bytes = store.claim(token.writer(), &message_id)?;
            io::stdout().lock().write_all(&bytes)?;
        }
        Command::Confirm {
            token,
            message_id,
            evidence,
        } => store.confirm(token.writer(), &message_id, &fs::read(evidence)?)?,
        Command::Outbox {
            identity,
            message_id,
        } => {
            let records = store.outbox(identity.scope(), message_id.as_deref())?;
            if message_id.is_some() && records.is_empty() {
                return Err("message not found".into());
            }
            for record in records {
                let status = match record.delivery {
                    Delivery::Pending => "PENDING",
                    Delivery::Unknown => "UNKNOWN",
                    Delivery::Confirmed => "CONFIRMED",
                };
                println!(
                    "{}\t{}\t{}\t{}",
                    record.id, record.revision, record.committed_epoch, status
                );
            }
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            let mut source = error.source();
            while let Some(cause) = source {
                eprintln!("  {cause}");
                source = cause.source();
            }
            std::process::ExitCode::FAILURE
        }
    }
}
