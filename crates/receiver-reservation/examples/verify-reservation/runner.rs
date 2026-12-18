//! Own the complete process tree, even pg_ctl's detached postmaster.
//! The parent does no PostgreSQL I/O and never blocks waiting for a worker.
use anyhow::{Context, Result, ensure};
use persistence::digest;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env,
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};

const GIB: u64 = 1 << 30;
const LEGACY: &str = "801431d50f585c7e87d6235cb03008e351efb14a6d8651eae6e78ab46928faf6";
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn record(area: &Path, event: Value) -> Result<()> {
    let item = json!({"unix_ms":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis(),
        "pid":std::process::id(),"event":event});
    let mut line = serde_json::to_vec(&item)?;
    line.push(b'\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(area.join("events.jsonl"))?
        .write_all(&line)?;
    Ok(())
}

pub fn path(name: &str) -> Result<PathBuf> {
    // Use precisely the Cargo that built this executable.
    let path = if name == "CARGO" {
        PathBuf::from(env!("CARGO"))
    } else {
        PathBuf::from(env::var(name)?)
    }
    .canonicalize()?;
    ensure!(
        path.as_os_str()
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._+".contains(b)),
        "unsafe path for PG tools"
    );
    Ok(path)
}

fn private(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_dir() && m.mode() & 0o777 == 0o700 && m.uid() == fs::metadata("/proc/self")?.uid(),
        "expected private path {}",
        path.display()
    );
    Ok(())
}

fn space(path: &Path) -> Result<u64> {
    let p = CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: C path lives through the call, read only on success.
    unsafe {
        if libc::statvfs(p.as_ptr(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let stat = stat.assume_init();
        Ok(stat.f_bavail * stat.f_frsize)
    }
}

fn size(path: &Path) -> Result<u64> {
    measure(path, &mut HashSet::new())
}

fn measure(path: &Path, seen: &mut HashSet<(u64, u64)>) -> Result<u64> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
        return Ok(0);
    }
    let mut bytes = meta.len().max(512 * meta.blocks());
    if meta.is_dir() {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            bytes += measure(&entry?.path(), seen)?;
        }
    }
    Ok(bytes)
}

extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

pub fn adopt() -> Result<()> {
    // SAFETY: Linux process-local controls. No privilege or user changes.
    unsafe {
        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1usize, 0usize, 0usize, 0usize) != 0
            || libc::signal(libc::SIGCHLD, libc::SIG_DFL) == libc::SIG_ERR
        {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

fn collect(area: &Path, deadline: Instant) -> Result<()> {
    let mut killed = false;
    let mut clean = true;
    let grace = Instant::now() + Duration::from_secs(1);
    loop {
        let mut status = 0;
        // SAFETY: after monitoring, this single-threaded parent is the only waiter.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid < 0 {
            ensure!(
                io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD),
                "unreaped children"
            );
            ensure!(!killed, "forced cleanup");
            ensure!(clean, "unexpected descendant status or missing exit record");
            return Ok(());
        }
        if pid > 0 {
            clean &= record(area, json!({"reaped":pid,"status":status})).is_ok() && status == 0;
            continue;
        }
        ensure!(Instant::now() < deadline, "cleanup timeout");
        if Instant::now() < grace {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        for child in fs::read_to_string("/proc/thread-self/children")?.split_whitespace() {
            let pid: i32 = child.parse()?;
            ensure!(pid > 1, "invalid child");
            // SAFETY: positive PID waitable by us, no concurrent reaper.
            let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if waited == 0 {
                killed = true;
                let _ = record(area, json!({"forced":pid}));
                unsafe { libc::kill(pid, libc::SIGKILL) };
            } else {
                clean &= record(area, json!({"reaped":pid,"status":status})).is_ok()
                    && waited == pid
                    && status == 0;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

struct Budget {
    start: Instant,
    previous: u64,
    target: PathBuf,
    peak: u64,
    build_peak: u64,
}

impl Budget {
    fn sample(&mut self, area: &Path) -> Result<()> {
        let elapsed = self.start.elapsed();
        self.peak = self.peak.max(size(area)?);
        self.build_peak = self.build_peak.max(size(&self.target)?);
        let free = space(area)?;
        record(
            area,
            json!({"elapsed_ms":elapsed.as_millis(),"trial_peak":self.peak,
            "previous":self.previous,"build_peak":self.build_peak,"free":free}),
        )?;
        ensure!(
            !INTERRUPTED.load(Ordering::Relaxed)
                && elapsed < Duration::from_secs(1130)
                && self.peak < 1900 * 1024 * 1024
                && self.previous + self.peak < 8 * GIB
                && self.build_peak < 10 * GIB
                && free > 3 * GIB,
            "watchdog limit"
        );
        Ok(())
    }
}

fn preflight(area: &Path, target: &Path) -> Result<()> {
    let legacy = path("EMO_LEGACY_STORE")?;
    let bin = path("EMO_PG17_BIN")?;
    let cargo = path("CARGO")?;
    let exe = env::current_exe()?;
    ensure!(
        exe.starts_with(target)
            && !legacy.starts_with(target)
            && !area.starts_with(target)
            && env::var("EMO_LEGACY_STORE_SHA256")? == LEGACY,
        "overlapping paths or wrong legacy fingerprint"
    );
    for file in [
        legacy.clone(),
        exe,
        cargo,
        bin.join("postgres"),
        bin.join("initdb"),
        bin.join("pg_ctl"),
        bin.join("pg_dump"),
        bin.join("pg_restore"),
    ] {
        let meta = fs::metadata(&file)?;
        ensure!(
            meta.is_file() && meta.mode() & 0o111 != 0 && meta.mode() & 0o022 == 0,
            "untrusted executable {file:?}"
        );
        let hash = hex::encode(digest(&fs::read(&file)?));
        if file == legacy {
            ensure!(hash == LEGACY, "wrong legacy executable");
        }
        record(area, json!({"executable":file,"sha256":hash}))?;
    }
    Ok(())
}

pub fn run() -> Result<()> {
    let start = Instant::now();
    adopt()?;
    // SAFETY: handlers only store to an atomic flag.
    for n in [libc::SIGTERM, libc::SIGINT] {
        ensure!(
            unsafe { libc::signal(n, interrupted as *const () as usize) } != libc::SIG_ERR,
            "signal handler"
        );
    }
    let root = path("EMO_RESERVATION_ROOT")?;
    let target = path("CARGO_TARGET_DIR")?;
    let base = root.parent().context("trial base")?;
    let mount = base.parent().context("mount")?;
    let uuid = mount.file_name().context("SSD UUID")?;
    private(&root)?;
    private(base)?;
    let device = fs::metadata(Path::new("/dev/disk/by-uuid").join(uuid))?.rdev();
    ensure!(
        device != 0
            && fs::metadata(&root)?.dev() == device
            && fs::metadata(&target)?.dev() == device
            && target.parent() == Some(base)
            && path("EMO_REGISTERED_CARGO_TARGET")? == target
            && space(&root)? > 12 * GIB,
        "SSD, target or free space mismatch"
    );
    let mut previous = 0;
    let mut attempts = 0;
    for entry in fs::read_dir(&root)? {
        let path = entry?.path();
        if path
            .file_name()
            .is_some_and(|s| s.as_bytes().starts_with(b"rr-"))
        {
            attempts += 1;
            previous += size(&path)?;
        }
    }
    ensure!(
        attempts < 4 && previous <= 6 * GIB,
        "trial budget exhausted"
    );
    let mut nonce = [0u8; 4];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let area = root.join(format!("rr-{}", hex::encode(nonce)));
    ensure!(
        area.join(".s.PGSQL.5432").as_os_str().len() < 108,
        "socket too long"
    );
    fs::DirBuilder::new().mode(0o700).create(&area)?;
    private(&area)?;
    println!("REFERENCE_ONLY {}", area.display());
    record(
        &area,
        json!({"trial":area,"uuid":uuid.to_str(),"target":target,"prior_attempts":attempts,
        "limits":{"seconds":1200,"trial_bytes":2*GIB,"all_bytes":8*GIB,"registered_build":10*GIB}}),
    )?;
    let mut budget = Budget {
        start,
        previous,
        target,
        peak: 0,
        build_peak: 0,
    };
    preflight(&area, &budget.target)?;
    budget.sample(&area)?;
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg("--trial")
        .arg(&area)
        .stdin(Stdio::null())
        .stdout(File::create_new(area.join("runner.log"))?)
        .stderr(File::create_new(area.join("runner.err"))?);
    for name in env::vars_os().map(|v| v.0) {
        let bytes = name.as_bytes();
        if bytes.starts_with(b"PG") || bytes.ends_with(b"DATABASE_URL") {
            cmd.env_remove(name);
        }
    }
    record(
        &area,
        json!({"spawn":cmd.get_program().to_str(),"args":cmd.get_args().map(|s|s.to_str()).collect::<Vec<_>>()}),
    )?;
    let mut child = cmd.spawn()?;
    let result = (|| -> Result<()> {
        loop {
            if let Some(status) = child.try_wait()? {
                record(
                    &area,
                    json!({"worker":child.id(),"status":status.to_string()}),
                )?;
                ensure!(status.success(), "trial failed, see runner.err");
                return Ok(());
            }
            budget.sample(&area)?;
            thread::sleep(Duration::from_millis(300));
        }
    })();
    let cleanup = collect(
        &area,
        (Instant::now() + Duration::from_secs(45)).min(start + Duration::from_secs(1195)),
    );
    budget.sample(&area)?;
    record(
        &area,
        json!({"result":format!("{result:?}"),"cleanup":format!("{cleanup:?}"),
        "elapsed_ms":start.elapsed().as_millis()}),
    )?;
    cleanup?;
    result?;
    ensure!(start.elapsed() < Duration::from_secs(1200), "time budget");
    println!(
        "verified in {:?}, {} bytes peak, registered build {} bytes",
        start.elapsed(),
        budget.peak,
        budget.build_peak
    );
    Ok(())
}
