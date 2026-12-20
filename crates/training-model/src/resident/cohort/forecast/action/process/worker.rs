//! Private half of the dispatch. An argument or file is insufficient.
//! The stdin pipe transfers the live supervisor's expected grant digest,
//! and stdout transfers the checked ledger digest back before exit.
use super::*;
use cohort::evidence::Archive;
use std::os::unix::fs::FileTypeExt;

pub(super) fn run(role: Role) -> Result<()> {
    let parent = ppid()?;
    if role == Role::Supervisor
        || parent <= 1
        || fs::read_link(format!("/proc/{parent}/exe")).map_err(err)?
            != env::current_exe().map_err(err)?
        || !fs::metadata("/proc/self/fd/0")
            .map_err(err)?
            .file_type()
            .is_fifo()
        || !fs::metadata("/proc/self/fd/1")
            .map_err(err)?
            .file_type()
            .is_fifo()
    {
        return Err("expected a live supervisor and private pipes".into());
    }
    let mut packet = Vec::new();
    std::io::stdin()
        .lock()
        .take(PIPE_LIMIT + 1)
        .read_to_end(&mut packet)
        .map_err(err)?;
    if packet.len() as u64 > PIPE_LIMIT {
        return Err("oversized dispatch".into());
    }
    let request: Request = decode(&packet)?;
    if !storage::hex(&request.run, 32) {
        return Err("invalid dispatch id".into());
    }
    let root = plan::tmp()?.join(format!("cohort-action-{}", request.run));
    let dir = root.join(role.key());
    storage::private(&root)?;
    let grant: Grant = decode(&request.grant.load(&dir.join("grant.json"), MIB)?)?;
    grant.validate(&request.run, role, parent, std::process::id(), now()?)?;
    if root != grant.session.root {
        return Err("different dispatch directory".into());
    }
    exact(&dir, ["grant.json", "stderr.txt"])?;
    let (registry, registration) = grant.session.registration()?;
    let mut journal = Journal::inherit(grant.session.clone(), role, grant.prior.clone())?;
    let intent = format!("{}-intent", role.key());
    let reservation = journal.value(&intent)?;
    if journal.value("registration")? != registration
        || reservation["role"] != json!(role)
        || reservation["supervisor"] != parent
        || reservation["registration"] != journal.registration()
        || reservation["deadline"] != grant.session.deadline()?
        || reservation["run"] != request.run
        || usage() != Usage::default()
    {
        return Err("unregistered worker".into());
    }
    journal.record(
        &format!("{}-open", role.key()),
        &grant.claim(&request.grant),
    )?;
    journal.check()?;
    let (comparison, anchor) = match role {
        Role::Direct => {
            let mut archive = Archive::new(&dir)?;
            let link = verify::link(&journal)?;
            archive.record("link", link.clone())?.verify(&link)?;
            let report = model::direct(&registry, &mut archive, &mut journal)?;
            (report, Some(verify::Anchor::from_archive(&archive)?))
        }
        Role::Restore => (model::restore(&registry, &mut journal)?, None),
        Role::Supervisor => return Err("unexpected worker role".into()),
    };
    verify::comparison(&comparison)?;
    let pin = journal.record(&format!("{}-comparison", role.key()), &comparison)?;
    journal.record(
        &format!("{}-close", role.key()),
        &json!({"archive":anchor,"comparison":pin,"usage":usage()}),
    )?;
    journal.check()?;
    request.grant.load(&dir.join("grant.json"), MIB)?;
    let report = store(&dir.join("report.json"), &encode(&journal.entries())?)?;
    let response = Response {
        pid: grant.pid,
        parent,
        role,
        run: request.run,
        grant: request.grant,
        report,
        usage: json!(usage()),
        finished: now()?,
    };
    let raw = encode(&response)?;
    if raw.len() as u64 > PIPE_LIMIT {
        return Err("oversized response".into());
    }
    journal.guard()?;
    let mut out = std::io::stdout().lock();
    out.write_all(&raw).and_then(|()| out.flush()).map_err(err)
}
