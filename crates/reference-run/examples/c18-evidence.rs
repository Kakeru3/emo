//! REFERENCE_ONLY supplementary C18 evidence. No production inputs or writes.
#[path = "c18_evidence/audit.rs"]
mod audit;
#[path = "c18_evidence/checks.rs"]
mod checks;
#[path = "c18_evidence/cluster.rs"]
mod cluster;
// Independent numerical and Adam oracles from the earlier experiment.
#[path = "c18_credit/learning.rs"]
mod learning;
#[path = "c18_evidence/observer.rs"]
mod observer;
#[path = "c18_evidence/plan.rs"]
mod plan;
#[path = "c18_evidence/probes.rs"]
mod probes;
#[path = "c18_evidence/resolve.rs"]
mod resolve;
#[path = "c18_evidence/world.rs"]
mod world;

use persistence::{Scope, Store, digest};
use postgres::{Client, NoTls};
use reference_run::{Result, Run, credit::*};
use resolve::sha;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn ensure(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
fn save(out: &Path, name: &str, value: &impl serde::Serialize) -> Result<()> {
    fs::write(out.join(format!("{name}.json")), serde_json::to_vec(value)?)?;
    Ok(())
}
fn scope(p: &Profile) -> Scope<'_> {
    Scope {
        agent_id: &p.setup.fresh.agent,
        branch_id: &p.setup.fresh.branch,
    }
}
fn seed(url: &str, p: &Profile) -> Result<()> {
    let mut run = Run::connect(url)?;
    for source in [&p.setup.replay, &p.setup.heldout] {
        let s = Scope {
            agent_id: &source.agent,
            branch_id: &source.branch,
        };
        run.init(s)?;
        for i in 1..=21 {
            run.step(s, &format!("old.{i}"), None)?;
        }
    }
    Ok(())
}
fn advance(r: &mut Resident, until: u64) -> Result<()> {
    while !r.complete() && r.snapshot().head.now_ms < until {
        if let Some(claim) = r.prepare()?.commit()? {
            claim.apply()?;
        }
    }
    if until == u64::MAX {
        assert!(r.complete())
    } else {
        assert_eq!(r.snapshot().head.now_ms, until);
    }
    Ok(())
}
fn worker(stage: &str, root: &Path, out: &Path, bin: &Path) -> Result<()> {
    let cases = plan::plans();
    assert_eq!(
        serde_json::to_vec(&cases)?,
        fs::read(out.join("plans.json"))?
    );
    let admin = cluster::url(root, "postgres")?;
    let started: String = Client::connect(&admin, NoTls)?
        .query_one("SELECT pg_postmaster_start_time()::text", &[])?
        .get(0);
    let process = json!({"stage":stage,"pid":std::process::id(),"pg_started":started,"plans_sha256":sha(&serde_json::to_vec(&cases)?)});
    println!("{process}");
    save(out, stage, &process)?;
    if stage == "audit" {
        let noted = cluster::url(root, "noted")?;
        observer::cold(&noted, out)?;
        probes::cross_scope(&noted, &cases["noted"], &cases["peer"], out)?;
        return audit::compare(root, out, &cases);
    }
    for (&name, p) in &cases {
        let dir = out.join(name);
        let paired = matches!(name, "noted" | "control");
        if !paired && stage != "finish" {
            continue;
        }
        let url = cluster::url(root, if name == "peer" { "noted" } else { name })?;
        if stage == "unknown" || !paired {
            fs::create_dir(&dir)?;
            if name != "peer" {
                seed(&url, p)?;
            }
        }
        let mut r = Resident::open(&url, p)?;
        match stage {
            "unknown" => {
                advance(&mut r, 1100)?;
                if name == "noted" {
                    observer::write(bin, &url, p, &r, out)?;
                }
                advance(&mut r, 1300)?;
                world::checkpoint(&url, p, &r, &dir, false)?;
            }
            "gate" => {
                if name == "noted" {
                    observer::cold(&url, out)?;
                }
                world::checkpoint(&url, p, &r, &dir, true)?;
                advance(&mut r, 600_000)?;
                world::checkpoint(&url, p, &r, &dir, false)?;
            }
            "finish" => {
                if paired {
                    world::checkpoint(&url, p, &r, &dir, true)?;
                }
                advance(&mut r, u64::MAX)?;
            }
            _ => return Err("invalid worker stage".into()),
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [mode] if mode == "prove" => cluster::prove(),
        [stage, root, out, bin] => worker(stage, Path::new(root), Path::new(out), Path::new(bin)),
        _ => Err("usage: c18-evidence prove".into()),
    }
}
