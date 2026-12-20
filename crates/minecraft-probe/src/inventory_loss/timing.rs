//! 監督が開始できる処理を制限し、子の停止・回収用に時間を残す。
//! 親が同期の待機中でも、監督が開いたその子の pidfd にだけ期限を適用する。
use super::*;
use std::{
    cell::Cell,
    ops::{Deref, DerefMut},
    os::fd::FromRawFd,
    process::Command,
    sync::mpsc,
    thread::JoinHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ceiling {
    work: u64,
    hard: u64,
    world: bool,
}
impl Ceiling {
    fn postgres(start: u64, used: u64) -> Result<Self> {
        let total = 900 * SECONDS;
        ensure!(used < total, "exhausted PostgreSQL budget");
        let remaining = total - used;
        ensure!(
            remaining > 120 * SECONDS,
            "insufficient PostgreSQL startup and recovery time"
        );
        let hard = until(start, remaining)?;
        Ok(Self {
            work: hard - 40 * SECONDS,
            hard,
            world: false,
        })
    }
    fn world(self, start: u64) -> Result<Self> {
        let hard = until(start, 240 * SECONDS)?;
        ensure!(
            !self.world && hard <= self.work,
            "insufficient world budget"
        );
        Ok(Self {
            work: hard - 25 * SECONDS,
            hard,
            world: true,
        })
    }
    fn check(self, at: u64) -> Result<()> {
        ensure!(at < self.work, "reserved child cleanup time");
        Ok(())
    }
}
thread_local! {
    static ACTIVE:Cell<Option<Ceiling>>=const{Cell::new(None)};
}
fn current() -> Result<Ceiling> {
    ACTIVE
        .get()
        .ok_or_else(|| eyre!("missing acquisition budget"))
}
pub struct Budget(Option<Ceiling>);
impl Budget {
    pub fn postgres(start: u64, used: u64) -> Result<Self> {
        ensure!(ACTIVE.get().is_none(), "nested PostgreSQL budget");
        let limit = Ceiling::postgres(start, used)?;
        limit.check(now()?)?;
        Ok(Self(ACTIVE.replace(Some(limit))))
    }
    pub fn world(start: u64) -> Result<Self> {
        let limit = current()?.world(start)?;
        limit.check(now()?)?;
        Ok(Self(ACTIVE.replace(Some(limit))))
    }
    pub fn close(self) -> Result<()> {
        ensure!(now()? < current()?.hard, "child cleanup over deadline");
        Ok(())
    }
}
impl Drop for Budget {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}
pub fn proceed() -> Result<()> {
    current()?.check(now()?)
}
pub fn bound(limit: u64) -> Result<u64> {
    let c = current()?;
    c.check(now()?)?;
    Ok(c.work.min(limit))
}

struct Watch {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}
fn descriptor(pid: u32) -> Result<File> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}
fn signal(fd: &File, sig: i32) -> Result<()> {
    let ok = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            sig,
            std::ptr::null::<libc::siginfo_t>(),
            0u32,
        )
    };
    if ok < 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e.into());
        }
    }
    Ok(())
}
impl Watch {
    fn start(warnings: Vec<(u64, i32)>, mut act: impl FnMut(i32) + Send + 'static) -> Result<Self> {
        let (stop, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("transfer-time-limit".into())
            .spawn(move || {
                for (limit, sig) in warnings {
                    let left = limit.saturating_sub(now().unwrap_or(u64::MAX));
                    if !matches!(
                        rx.recv_timeout(Duration::from_nanos(left)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                    act(sig);
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("deadline monitor failed")
        }
    }
}

// Owned が先に drop される。通常も異常も kill / wait は既存の所有者で行い、
// deadline スレッドは PID の再利用の影響を受けない pidfd だけを使う。
pub(super) struct Owned {
    process: machine::Owned,
    _watch: Watch,
}
impl Deref for Owned {
    type Target = machine::Owned;
    fn deref(&self) -> &Self::Target {
        &self.process
    }
}
impl DerefMut for Owned {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.process
    }
}
impl Owned {
    pub fn command(exe: &Path, cwd: &Path) -> Command {
        machine::Owned::command(exe, cwd)
    }
    pub fn launch(cmd: &mut Command, pass: Option<(&UnixDatagram, i32)>) -> Result<Self> {
        proceed()?;
        Self::monitor(machine::Owned::launch(cmd, pass)?, false)
    }
    pub fn participant(cmd: &mut Command) -> Result<Self> {
        proceed()?;
        ensure!(current()?.world, "participant outside world");
        Self::monitor(machine::Owned(cmd.spawn()?), true)
    }
    fn monitor(process: machine::Owned, participant: bool) -> Result<Self> {
        let c = current()?;
        let pid = process.0.id();
        let fd = descriptor(pid)?;
        let warnings = if participant {
            vec![(c.work, libc::SIGKILL)]
        } else if c.world {
            vec![(c.hard - 2 * SECONDS, libc::SIGKILL)]
        } else {
            vec![
                (c.work + 5 * SECONDS, libc::SIGINT),
                (c.hard - 5 * SECONDS, libc::SIGKILL),
            ]
        };
        let watch = Watch::start(warnings, move |sig| {
            if let Err(e) = signal(&fd, sig) {
                eprintln!("child {pid} deadline failed {e:#}");
            }
        })?;
        Ok(Self {
            process,
            _watch: watch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_loss_budget_reserves_cleanup_and_interrupts_active_waits() -> Result<()> {
        let start = now()?;
        let pg = Ceiling::postgres(start, 120 * SECONDS)?;
        assert_eq!(pg.hard, start + 780 * SECONDS);
        assert!(Ceiling::postgres(start, 780 * SECONDS).is_err());
        assert!(Ceiling::postgres(u64::MAX, 0).is_err());
        let world = pg.world(start)?;
        assert!(world.check(world.work - 1).is_ok());
        assert!(world.check(world.work).is_err());
        assert!(world.check(world.hard).is_err());
        assert!(pg.world(pg.work - 240 * SECONDS + 1).is_err());
        let budget = Budget::postgres(start, 120 * SECONDS)?;
        let child = Budget::world(start)?;
        assert_eq!(bound(u64::MAX)?, world.work);
        child.close()?;
        assert_eq!(bound(u64::MAX)?, pg.work);
        budget.close()?;
        assert!(proceed().is_err());
        // 所有する試験プロセスへの 0 で pidfd を照合。実 signal は送らない。
        signal(&descriptor(std::process::id())?, 0)?;
        let (tx, rx) = mpsc::channel();
        let now = now()?;
        let monitor = Watch::start(
            vec![
                (now + 10 * MS, libc::SIGINT),
                (now + 20 * MS, libc::SIGKILL),
            ],
            move |sig| tx.send(sig).unwrap(),
        )?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(2))?, libc::SIGINT);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2))?, libc::SIGKILL);
        drop(monitor);
        Ok(())
    }
}
