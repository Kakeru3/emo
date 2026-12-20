// The original library remains the entry point for legacy deployments.
// Compile its admission, journal and clock modules at their original paths
// so that both clients apply exactly the same policy and canonical encodings.
mod clock;
mod contract;
mod journal;
mod series;
#[cfg(test)]
mod tests;

use clock::{Dispatch, Notification, Window};
use contract::Observation;
use emo_contracts::{Contracts, Envelope, sha256};
use episode_memory::Authorized;
use journal::Session;
use postgres::Client;
use serde_json::{Value, json};
#[cfg(test)]
use series::runtime;
use series::{Cancellation, Submission};
use std::{fs, path::PathBuf};
use worker_rpc::coordinator::{CancelTarget, cancel_until};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> std::process::ExitCode {
    let series = std::env::args_os().nth(1).is_some_and(|s| s == "series");
    let result = if series {
        series::run()
    } else {
        report_coordinator::run()
    };
    match result {
        Ok(result) => {
            println!("{result}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            if let Some(detail) = e
                .downcast_ref::<postgres::Error>()
                .and_then(|p| p.as_db_error())
            {
                eprintln!("{}", detail.message());
            }
            std::process::ExitCode::FAILURE
        }
    }
}
