//! Linux supervisor dedicated to the two reference trials. pg_ctl detaches
//! the server, so killing only the foreground worker or its process group
//! would leave part of a failed trial running.
use anyhow::{Result, ensure};
use std::{
    ffi::{c_int, c_ulong},
    fs, io,
    process::Child,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const PR_SET_CHILD_SUBREAPER: c_int = 36;
const WNOHANG: c_int = 1;
const SIGKILL: c_int = 9;
const SIGCHLD: c_int = 17;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn prctl(op: c_int, ...) -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn signal(sig: c_int, handler: usize) -> usize;
}

extern "C" fn interrupt(_: c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn children() -> Result<Vec<c_int>> {
    let mut children = Vec::new();
    for task in fs::read_dir("/proc/self/task")? {
        let owned = fs::read_to_string(task?.path().join("children"))?;
        for s in owned.split_whitespace() {
            let pid: c_int = s.parse()?;
            ensure!(pid > 1, "invalid child PID");
            children.push(pid);
        }
    }
    Ok(children)
}

pub fn install() -> Result<()> {
    ensure!(children()?.is_empty(), "expected a dedicated supervisor");
    // SAFETY: Linux scalar prctl arguments and signal handlers with C ABI.
    // This CLI parent owns all wait operations. Restore SIG_DFL on SIGCHLD
    // so an exited child stays waitable until we explicitly reap it.
    unsafe {
        if prctl(
            PR_SET_CHILD_SUBREAPER,
            1 as c_ulong,
            0 as c_ulong,
            0 as c_ulong,
            0 as c_ulong,
        ) != 0
            || signal(SIGCHLD, 0) == usize::MAX
            || signal(SIGINT, interrupt as *const () as usize) == usize::MAX
            || signal(SIGTERM, interrupt as *const () as usize) == usize::MAX
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub fn interrupted() -> bool {
    STOP.load(Ordering::Relaxed)
}

// Reap detached processes throughout the run. On failure kill direct children
// only. Each generation of orphans is then adopted and handled in turn.
fn reap(primary: Option<u32>, stop: bool) -> Result<usize> {
    let mut live = 0;
    for pid in children()? {
        if primary == Some(pid as u32) {
            continue;
        }
        // SAFETY: waitpid accepts a null status. A zero return for this
        // positive PID proves it's our still-unreaped child. No other waiter
        // runs here, so its PID cannot be recycled before the kill below.
        let status = unsafe { waitpid(pid, ptr::null_mut(), WNOHANG) };
        if status == -1 {
            return Err(io::Error::last_os_error().into());
        }
        if status == 0 {
            live += 1;
            // SAFETY: single, positive, waitpid-confirmed private child.
            if stop && unsafe { kill(pid, SIGKILL) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
    }
    Ok(live)
}

pub fn monitor(worker: &mut Child, mut sample: impl FnMut() -> Result<()>) -> Result<()> {
    loop {
        sample()?;
        reap(Some(worker.id()), false)?;
        if let Some(status) = worker.try_wait()? {
            ensure!(status.success(), "trial failed ({status}), see runner.log");
            // pg_ctl can observe lock file removal just before the kernel
            // makes the postmaster's exit status available.
            let until = Instant::now() + Duration::from_secs(5);
            while reap(None, false)? != 0 {
                sample()?;
                ensure!(Instant::now() < until, "trial left running children");
                thread::sleep(Duration::from_millis(20));
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }
}

pub fn stop_all() -> Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        reap(None, true)?;
        if children()?.is_empty() {
            return Ok(());
        }
        ensure!(Instant::now() < until, "child shutdown timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, path::Path, process::Command};

    const ROLE: &str = "EMO_CLOCK_SUPERVISOR_TEST_ROLE";
    const MARKER: &str = "EMO_CLOCK_SUPERVISOR_TEST_MARKER";

    fn helper(role: &str, path: &Path) -> Command {
        let mut cmd = Command::new("/proc/self/exe");
        cmd.args([
            "--exact",
            "supervisor::tests::stop_private_worker_and_adopted_descendant",
        ])
        .env(ROLE, role)
        .env(MARKER, path);
        cmd
    }

    // An isolated test executable owns only a synthetic worker and its child.
    // The Cargo test process never installs signal handlers or adopts orphans.
    #[test]
    fn stop_private_worker_and_adopted_descendant() -> Result<()> {
        let Ok(role) = env::var(ROLE) else {
            let temp = tempfile::tempdir()?;
            let marker = temp.path().join("ready");
            let result = helper("owner", &marker).output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert!(marker.with_extension("stopped").is_file());
            return Ok(());
        };
        let marker = env::var(MARKER)?;
        let path = Path::new(&marker);
        match role.as_str() {
            "owner" => {
                install()?;
                let mut finished = helper("finished", path).spawn()?;
                monitor(&mut finished, || Ok(()))?;
                let mut worker = helper("worker", path).spawn()?;
                let until = Instant::now() + Duration::from_secs(5);
                let outcome = monitor(&mut worker, || {
                    ensure!(Instant::now() < until, "helper timeout");
                    ensure!(!path.try_exists()?, "simulated limit");
                    Ok(())
                });
                stop_all()?;
                assert_eq!(outcome.unwrap_err().to_string(), "simulated limit");
                assert!(children()?.is_empty());
                fs::File::create_new(path.with_extension("stopped"))?;
            }
            "finished" => {}
            "worker" => {
                helper("leaf", path).status()?;
            }
            "leaf" => {
                fs::File::create_new(path)?;
                thread::sleep(Duration::from_secs(10));
            }
            _ => anyhow::bail!("unexpected test process"),
        }
        Ok(())
    }
}
