//! Fixed software verification of a live, sealed A and its separately restored
//! counterpart. The only ordinary command is the verify-parent-delta example.
mod archive;
mod compare;
mod contract;
mod independent;
mod negative;
mod records;
mod run;
mod storage;
#[cfg(test)]
mod tests;

use archive::Issued;
use records::{Plan, Route, Summary};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use storage::{create, decode, encode, entries, inventory, read, save, store};

type Result<T> = std::result::Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha(bytes: &[u8]) -> String {
    format!("sha256:{}", cycle_encoder::sha(bytes))
}

fn hex(hash: &str) -> Result<&str> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid lower-case SHA-256".into());
    }
    Ok(hash)
}

fn prefix(hash: &str) -> Result<String> {
    Ok(format!("sha256:{}", hex(hash)?))
}

fn bare(digest: &str) -> Result<&str> {
    hex(digest
        .strip_prefix("sha256:")
        .ok_or("missing SHA-256 prefix")?)
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(err)?
        .as_nanos()
        .try_into()
        .map_err(err)
}

fn metrics() -> Result<serde_json::Value> {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    let status = fs::read_to_string("/proc/self/status").map_err(err)?;
    let kb = |field: &str| -> Result<u64> {
        status
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .and_then(|tail| tail.split_whitespace().next())
            .ok_or("missing process metric")?
            .parse()
            .map_err(err)
    };
    Ok(json!({"cpu_ms":t.tv_sec*1000+t.tv_nsec/1_000_000,
        "peak_rss_kib":kb("VmHWM:")?,"peak_virtual_kib":kb("VmPeak:")?}))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    supervisor: u32,
    started_ns: u64,
    plan: String,
    prior: Option<Issued>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    pid: u32,
    issued: Issued,
    summary: String,
}

fn tmp() -> Result<PathBuf> {
    let tmp = PathBuf::from(std::env::var_os("TMPDIR").ok_or("dedicated TMPDIR required")?);
    storage::directory(&tmp)?;
    if !tmp.is_absolute() {
        return Err("absolute TMPDIR required".into());
    }
    tmp.canonicalize().map_err(err)
}

fn role(prior: &Option<Issued>) -> &'static str {
    if prior.is_some() {
        "restored"
    } else {
        "direct"
    }
}

fn pinned(caller: &Path, expected: &str) -> Result<Plan> {
    let bytes = read(&caller.join("plan.json"))?;
    if sha(&bytes) != expected || read(&caller.join("plan.sha256"))? != expected.as_bytes() {
        return Err("operator plan pin".into());
    }
    decode(&bytes)
}

// Internal IPC only. The supervisor supplies the fresh working directory and
// the original pins. No command accepts the location of an earlier run.
fn child() -> Result<()> {
    let started = now()?;
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(storage::LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    let req: Request = decode(&bytes)?;
    let root = std::env::current_dir().map_err(err)?;
    let status = fs::read_to_string("/proc/self/status").map_err(err)?;
    let actual_parent = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .ok_or("missing supervisor")?
        .trim()
        .parse::<u32>()
        .map_err(err)?;
    if req.supervisor != actual_parent
        || actual_parent == 0
        || fs::read_link(format!("/proc/{actual_parent}/exe")).map_err(err)?
            != fs::read_link("/proc/self/exe").map_err(err)?
        || root.parent() != Some(tmp()?.as_path())
        || !root
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("verify-parent-delta-"))
        || root.metadata().map_err(err)?.permissions().mode() & 0o077 != 0
        || !(0..1_800_000_000_000)
            .contains(&started.checked_sub(req.started_ns).ok_or("start time")?)
    {
        return Err("invalid supervision".into());
    }
    let caller = root.join("caller");
    if req.prior.is_some() {
        entries(&root, &["caller", "A", "h0", "h1", "direct"])?;
    } else {
        entries(&root, &["caller"])?;
        entries(&caller, &["plan.json", "plan.sha256"])?;
    }
    let plan = pinned(&caller, &req.plan)?;
    let here = Plan::prospective(req.supervisor, req.started_ns)?;
    let summary = plan.admit(&here, |spec| {
        run::execute(&root, &plan, spec, req.prior, started)
    })?;
    let issued = Issued {
        receipts: summary.receipts.clone(),
        heads: summary.heads.clone(),
    };
    issued.verify(&caller)?;
    let digest = save(&root.join(&summary.role).join("summary.json"), &summary)?;
    let reply = Reply {
        pid: summary.pid,
        issued,
        summary: digest,
    };
    eprintln!(
        "{}",
        json!({"role":summary.role,"pid":summary.pid,"run":summary.run_id,
        "start_ns":started,"end_ns":summary.ended_ns,"metrics":metrics()?,"summary":reply.summary})
    );
    std::io::stdout()
        .lock()
        .write_all(&encode(&reply)?)
        .map_err(err)
}

fn invoke(
    root: &Path,
    plan: &Plan,
    previous: Option<(&Issued, u32)>,
    elapsed: &Instant,
) -> Result<(Issued, Route)> {
    if elapsed.elapsed().as_secs() >= 1800 {
        return Err("trial time".into());
    }
    let request = Request {
        supervisor: plan.supervisor,
        started_ns: plan.started_ns,
        plan: plan.digest()?,
        prior: previous.map(|(pins, _)| pins.clone()),
    };
    let wire = encode(&request)?;
    let stage = role(&request.prior);
    let start = now()?;
    let mut child = Command::new("/proc/self/exe")
        .arg("--worker-v1")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(err)?;
    let pid = child.id();
    eprintln!(
        "{}",
        json!({"launch":stage,"pid":pid,"supervisor":plan.supervisor,"unix_ns":start,
        "executable":plan.parent.binding.executable,"plan":request.plan,"prior":request.prior})
    );
    // Even failed writes and a reused PID close stdin and reap this exact child.
    let write = match child.stdin.take() {
        Some(mut pipe) if pid != plan.supervisor && previous.is_none_or(|(_, p)| pid != p) => {
            pipe.write_all(&wire).map_err(err)
        }
        _ => Err("reused child PID or missing stdin".into()),
    };
    let output = child.wait_with_output().map_err(err)?;
    let end = now()?;
    eprintln!(
        "{}",
        json!({"reaped":stage,"pid":pid,"unix_ns":end,"exit":output.status.code(),
        "elapsed_ms":elapsed.elapsed().as_millis()})
    );
    write?;
    if !output.status.success() {
        return Err(format!("{stage} child exited {}", output.status));
    }
    let reply: Reply = decode(&output.stdout)?;
    if reply.pid != pid || request.prior.as_ref().is_some_and(|p| *p != reply.issued) {
        return Err("child response identity".into());
    }
    let caller = root.join("caller");
    reply.issued.verify(&caller)?;
    if pinned(&caller, &request.plan)? != *plan {
        return Err("changed plan".into());
    }
    let dir = root.join(stage);
    let raw = read(&dir.join("summary.json"))?;
    let summary: Summary = decode(&raw)?;
    if sha(&raw) != reply.summary
        || summary.pid != pid
        || summary.supervisor != plan.supervisor
        || summary.role != stage
        || summary.plan != request.plan
        || summary.executable != plan.parent.binding.executable
        || summary.run_id != plan.parent.run_id
        || !(start..=end).contains(&summary.started_ns)
        || !(summary.started_ns..=end).contains(&summary.ended_ns)
        || reply.issued.receipts != summary.receipts
        || reply.issued.heads != summary.heads
    {
        return Err("child summary identity".into());
    }
    eprintln!(
        "{}",
        json!({"stage":stage,"summary":reply.summary,"issued":reply.issued,
        "training":summary.evidence,"fit":summary.fit})
    );
    Ok((reply.issued, Route::load(&dir, summary)?))
}

fn verify() -> Result<()> {
    let start = Instant::now();
    let root = tempfile::Builder::new()
        .prefix("verify-parent-delta-")
        .tempdir_in(tmp()?)
        .map_err(err)?
        .keep();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).map_err(err)?;
    eprintln!("private trial retained at {}", root.display());
    let caller = root.join("caller");
    create(&caller)?;
    let plan = Plan::prospective(std::process::id(), now()?)?;
    let expected = save(&caller.join("plan.json"), &plan)?;
    store(&caller.join("plan.sha256"), expected.as_bytes())?;
    eprintln!(
        "{}",
        json!({"root":root,"plan_digest":expected,"prospective_plan":plan})
    );

    let (issued, direct) = invoke(&root, &plan, None, &start)?;
    entries(&root, &["caller", "A", "h0", "h1", "direct"])?;
    let before = inventory(&root)?;
    let (_, restored) = invoke(&root, &plan, Some((&issued, direct.summary.pid)), &start)?;
    entries(&root, &["caller", "A", "h0", "h1", "direct", "restored"])?;
    let after = inventory(&root)?;
    if !after
        .iter()
        .filter(|(p, _)| !p.starts_with("restored"))
        .eq(before.iter())
    {
        return Err("restoration changed originals".into());
    }
    let changed = compare::verify(&plan, &direct, &restored)?;
    independent::verify(&root, &plan, &direct, &restored)?;
    let checks = root.join("checks");
    create(&checks)?;
    let rejected = negative::verify(&root, &plan, &issued, &direct, &restored)?;
    let final_files = inventory(&root)?;
    if !final_files
        .iter()
        .filter(|(p, _)| !p.starts_with("checks"))
        .eq(after.iter())
    {
        return Err("verification changed originals".into());
    }
    let report = json!({
        "run":plan.parent.run_id,"supervisor":plan.supervisor,
        "direct":direct.summary.pid,"restored":restored.summary.pid,
        "plan":expected,"executable":plan.parent.binding.executable,
        "implementation":plan.sources_sha256,"pins":issued,
        "parent_updates":2,"head_updates":1,"fit":direct.summary.fit,
        "normal_ticks_per_route":31,"training_pairs":20,"training_branches":40,
        "training_branch_observations":400,"restored_branches":0,"restored_updates":0,
        "known_axis_bit_changes":changed,"rejections":rejected,
        "experience_credit":0,"qualification":"NOT_QUALIFIED",
        "subjective_experience_verdict":"not_determined",
        "live":false,"research":false,"evaluation":false,"metrics":metrics()?,
        "wall_ms":start.elapsed().as_millis(),
    });
    save(&checks.join("before.json"), &before)?;
    save(&checks.join("after.json"), &after)?;
    save(&checks.join("report.json"), &report)?;
    inventory(&root)?;
    println!("{report}");
    Ok(())
}

/// Entry point reserved for the single-binary CPU verification example.
pub fn entry() -> std::result::Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "verify-v1" => verify(),
        [cmd] if cmd == "--worker-v1" => child(),
        _ => Err("usage: verify-parent-delta verify-v1".into()),
    }
}
