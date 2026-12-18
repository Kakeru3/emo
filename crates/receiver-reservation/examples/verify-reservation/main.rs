//! Dedicated PostgreSQL 17 reference fixture. No game or network client.
mod cases;
mod fixtures;
mod pg;
mod runner;
mod snapshot;

use anyhow::{Context, Result, bail, ensure};
use emo_receiver_reservation::{CHILD_ARGUMENT, child_main};
use persistence::FrameStorage;
use pg::{Cluster, Db, tag};
use runner::record;
use serde_json::json;
use std::{env, fs, io, path::PathBuf};

fn trial(area: PathBuf) -> Result<()> {
    runner::adopt()?;
    const CASES: [&str; 11] = [
        "init",
        "ordinary",
        "invalid",
        "takeover_first",
        "rollback",
        "live",
        "witness",
        "ack_loss",
        "late",
        "abandoned",
        "backups",
    ];
    record(
        &area,
        json!({"expected":{"raw":CASES,"anchored":CASES,"migration":1}}),
    )?;
    let mut cluster = Cluster::create(area.clone())?;
    let old = cluster.database("migration", FrameStorage::Raw)?;
    fixtures::migration(&old)?;
    snapshot::compare_restore(&cluster, &old, false)?;
    record(&area, json!({"passed":"migration"}))?;
    let mut completed = 1;
    for profile in [FrameStorage::Raw, FrameStorage::AnchoredV1] {
        let db = cluster.database("dedicated", profile)?;
        let ordinary = cluster.database("ordinary", profile)?;
        for case in CASES {
            record(&area, json!({"profile":tag(profile),"started":case}))?;
            match case {
                "init" => fixtures::init_checks(&cluster, &db, &ordinary)?,
                "ordinary" => fixtures::ordinary(&cluster, &ordinary)?,
                "invalid" => cases::invalid_requests(&db)?,
                "takeover_first" => cases::takeover_first(&db)?,
                "rollback" => cases::rollback(&db)?,
                "live" => cases::live(&mut cluster, &db)?,
                "witness" => cases::witness(&cluster, &db)?,
                "ack_loss" => cases::ack_loss(&db)?,
                "late" => cases::late(&db)?,
                "abandoned" => cases::restart_supervisor(&cluster, &db)?,
                "backups" => {
                    snapshot::compare_restore(&cluster, &ordinary, false)?;
                    snapshot::compare_restore(&cluster, &db, true)?;
                }
                _ => bail!("missing case"),
            }
            completed += 1;
            record(&area, json!({"profile":tag(profile),"passed":case}))?;
        }
    }
    cluster.stop()?;
    ensure!(completed == 23, "incomplete suite");
    record(
        &area,
        json!({"cases_passed":completed,"ignored":0,"postgres_regressions":15}),
    )
}

fn main() -> Result<()> {
    let Some(mode) = env::args().nth(1) else {
        return runner::run();
    };
    if mode == CHILD_ARGUMENT {
        return child_main();
    }
    if mode == "--idle" {
        io::copy(&mut io::stdin(), &mut io::sink())?;
        return Ok(());
    }
    // Internal workers are direct invocations by this exact verifier.
    // SAFETY: getppid has no arguments.
    let parent = unsafe { libc::getppid() };
    ensure!(
        fs::read_link(format!("/proc/{parent}/exe"))? == env::current_exe()?,
        "not launched by verifier"
    );
    let area = PathBuf::from(env::args().nth(2).context("missing private area")?);
    if mode == "--trial" {
        return trial(area);
    }
    let name = env::args().nth(3).context("missing database")?;
    let profile = if name.ends_with("_anchored") {
        FrameStorage::AnchoredV1
    } else {
        FrameStorage::Raw
    };
    let db = Db::local(&area, &name, profile)?;
    match mode.as_str() {
        "--read" => snapshot::read(&db, env::args().nth(4).context("snapshot kind")? == "final"),
        "--interrupt" => cases::interrupt(&db),
        _ => bail!("internal worker mode"),
    }
}
