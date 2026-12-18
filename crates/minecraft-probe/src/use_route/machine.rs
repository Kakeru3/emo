//! Same-host process custody. Only selected endpoints cross exec.
use super::*;
use std::os::{
    fd::{AsRawFd, FromRawFd},
    unix::{fs::MetadataExt, net::UnixDatagram, process::CommandExt},
};
use std::process::{Child, Command, Stdio};

pub(super) fn private(dir: &Path) -> Result<()> {
    let m = dir.symlink_metadata()?;
    ensure!(
        dir.is_absolute()
            && dir.canonicalize()? == dir
            && m.is_dir()
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0,
        "owner-only directory required"
    );
    Ok(())
}

pub(super) fn image(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub(super) fn pair() -> Result<(UnixDatagram, UnixDatagram)> {
    let mut raw = [-1; 2];
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            raw.as_mut_ptr(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe {
        (
            UnixDatagram::from_raw_fd(raw[0]),
            UnixDatagram::from_raw_fd(raw[1]),
        )
    })
}

pub(super) fn endpoint_id(endpoint: &UnixDatagram) -> Result<u64> {
    Ok(fs::metadata(image_fd(endpoint.as_raw_fd()))?.ino())
}
fn image_fd(fd: i32) -> String {
    format!("/proc/self/fd/{fd}")
}

pub(super) fn child_fd(pid: u32, fd: i32, inode: u64) -> Result<()> {
    ensure!(
        fs::read_link(format!("/proc/{pid}/fd/{fd}"))? == Path::new(&format!("socket:[{inode}]")),
        "private endpoint lost"
    );
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Process {
    pub pid: u32,
    pub parent: u32,
    pub start: String,
    pub host: String,
    pub boot: String,
    pub namespace: String,
    pub uid: u32,
    pub exe: String,
}

impl Process {
    pub fn read(pid: u32) -> Result<Self> {
        let base = PathBuf::from(format!("/proc/{pid}"));
        let stat = fs::read_to_string(base.join("stat"))?;
        let parts: Vec<_> = stat
            .rsplit_once(')')
            .ok_or_else(|| eyre!("process stat"))?
            .1
            .split_whitespace()
            .collect();
        ensure!(
            parts.len() >= 20 && !matches!(parts[0], "Z" | "X"),
            "dead process"
        );
        Ok(Self {
            pid,
            parent: parts[1].parse()?,
            start: parts[19].into(),
            host: fs::read_to_string("/etc/machine-id")?.trim().into(),
            boot: fs::read_to_string("/proc/sys/kernel/random/boot_id")?
                .trim()
                .into(),
            namespace: fs::read_link(base.join("ns/pid"))?.display().to_string(),
            uid: base.metadata()?.uid(),
            exe: digest(&base.join("exe"))?,
        })
    }
    pub fn child_of(&self, parent: &Self, sha: &str) -> Result<()> {
        ensure!(
            self.pid > 1
                && self.pid != parent.pid
                && self.parent == parent.pid
                && self.start.parse::<u64>()? >= parent.start.parse::<u64>()?
                && self.host == parent.host
                && self.boot == parent.boot
                && self.namespace == parent.namespace
                && self.uid == parent.uid
                && self.exe == sha,
            "child provenance"
        );
        Ok(())
    }
}

pub(super) struct Owned(pub Child);
impl Owned {
    pub fn command(exe: &Path, cwd: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.current_dir(cwd)
            .env_clear()
            .env("TZ", "UTC0")
            .env("LC_ALL", "C")
            .env("HOME", cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }
    pub fn launch(cmd: &mut Command, pass: Option<(&UnixDatagram, i32)>) -> Result<Self> {
        let parent = std::process::id() as libc::pid_t;
        let fd = pass.map(|(s, dest)| (s.as_raw_fd(), dest));
        // Only async-signal-safe syscalls run in this gap. The parent's CLOEXEC
        // executable fd remains usable for /proc/self/fd/N until exec succeeds.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::syscall(
                        libc::SYS_close_range,
                        3u32,
                        u32::MAX,
                        libc::CLOSE_RANGE_CLOEXEC,
                    ) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                if let Some((src, dest)) = fd
                    && (libc::dup2(src, dest) < 0 || libc::fcntl(dest, libc::F_SETFD, 0) < 0)
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self(cmd.spawn()?))
    }
    pub fn alive(&mut self) -> Result<()> {
        if let Some(s) = self.0.try_wait()? {
            bail!("child {} exited {s}", self.0.id())
        }
        Ok(())
    }
    pub fn wait(&mut self, seconds: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            if let Some(s) = self.0.try_wait()? {
                ensure!(s.success(), "child {} exit {s}", self.0.id());
                return Ok(());
            }
            ensure!(Instant::now() < end, "child {} deadline", self.0.id());
            sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Socket {
    pub family: String,
    pub local: String,
    pub remote: String,
    pub state: String,
    pub inode: u64,
    pub owner: Option<u32>,
}

fn descriptors(pid: u32) -> Result<BTreeSet<u64>> {
    let mut result = BTreeSet::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let path = entry?.path();
        let target = match fs::read_link(path) {
            Ok(link) => link,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if let Some(raw) = target
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
        {
            result.insert(raw.parse()?);
        }
    }
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sockets {
    pub stamp_ms: u64,
    pub rows: Vec<Socket>,
}

impl Sockets {
    /// Keep only owned network sockets and competitors on this port. No
    /// unrelated users' remote addresses enter the archive.
    pub fn read(server: u32, port: u16, actor: Option<u32>) -> Result<Self> {
        let sockets = Self::scan(server, port, actor)?;
        sockets.validate(server, port, actor)?;
        Ok(sockets)
    }

    pub(super) fn scan(server: u32, port: u16, actor: Option<u32>) -> Result<Self> {
        let mut rows = vec![];
        let a = descriptors(server)?;
        let b = actor.map(descriptors).transpose()?.unwrap_or_default();
        ensure!(a.is_disjoint(&b), "shared socket");
        for family in ["tcp", "tcp6", "udp", "udp6"] {
            let table = fs::read_to_string(format!("/proc/net/{family}"))?;
            for line in table.lines().skip(1) {
                let cols: Vec<_> = line.split_whitespace().collect();
                ensure!(cols.len() > 9, "socket list truncated");
                let inode: u64 = cols[9].parse()?;
                let owner = if a.contains(&inode) {
                    Some(server)
                } else if b.contains(&inode) {
                    actor
                } else {
                    None
                };
                if owner.is_some()
                    || (cols[1].ends_with(&format!(":{port:04X}")) && cols[3] == "0A")
                {
                    rows.push(Socket {
                        family: family.into(),
                        local: cols[1].into(),
                        remote: cols[2].into(),
                        state: cols[3].into(),
                        inode,
                        owner,
                    });
                }
            }
        }
        Ok(Self {
            stamp_ms: millis()?,
            rows,
        })
    }

    pub fn validate(&self, server: u32, port: u16, actor: Option<u32>) -> Result<(u64, String)> {
        let java = format!("0100007F:{port:04X}");
        let listener = self
            .rows
            .iter()
            .find(|r| r.state == "0A")
            .ok_or_else(|| eyre!("missing listener"))?;
        let unique: BTreeSet<_> = self.rows.iter().map(|r| r.inode).collect();
        ensure!(
            port > 0
                && self.rows.iter().all(|r| r.family == "tcp" && r.inode > 0)
                && unique.len() == self.rows.len()
                && listener.owner == Some(server)
                && listener.local == java
                && listener.remote == "00000000:0000"
                && self.rows.len() == if actor.is_some() { 3 } else { 1 },
            "unowned or ambiguous Java listener"
        );
        let Some(actor) = actor else {
            return Ok((listener.inode, String::new()));
        };
        let client = self
            .rows
            .iter()
            .find(|r| r.owner == Some(actor) && r.state == "01")
            .ok_or_else(|| eyre!("missing client endpoint"))?;
        let peer = client
            .local
            .strip_prefix("0100007F:")
            .ok_or_else(|| eyre!("non-loopback peer"))?;
        let remote = u16::from_str_radix(peer, 16)?;
        ensure!(
            actor != server
                && peer.len() == 4
                && remote > 0
                && client.remote == java
                && self.rows.iter().any(|r| r.owner == Some(server)
                    && r.state == "01"
                    && r.local == java
                    && r.remote == client.local),
            "Java socket pair"
        );
        Ok((listener.inode, format!("127.0.0.1:{remote}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_private_listener_before_either_connection() {
        let server = 7;
        let listener = Socket {
            family: "tcp".into(),
            local: "0100007F:1234".into(),
            remote: "00000000:0000".into(),
            state: "0A".into(),
            inode: 11,
            owner: Some(server),
        };
        let mut captured = Sockets {
            stamp_ms: 1,
            rows: vec![listener.clone()],
        };
        let check = |s: &Sockets| s.validate(server, 0x1234, None);
        assert_eq!(check(&captured).unwrap().0, 11);
        for (family, addr, owner) in [
            ("tcp", "0100007F:1234", Some(8)),
            ("tcp", "0100007F:1234", None),
            ("tcp", "00000000:1234", Some(7)),
            ("tcp", "0100007F:1235", Some(7)),
            ("tcp6", "00000000000000000000000000000000:1234", Some(7)),
            ("udp", "0100007F:1234", Some(7)),
        ] {
            captured.rows[0] = Socket {
                family: family.into(),
                local: addr.into(),
                owner,
                ..listener.clone()
            };
            assert!(check(&captured).is_err());
        }
        captured.rows.push(listener.clone());
        assert!(check(&captured).is_err());
        captured.rows = vec![listener];
        captured.rows.push(Socket {
            family: "tcp".into(),
            local: "0100007F:1234".into(),
            remote: "0100007F:0013".into(),
            state: "01".into(),
            inode: 12,
            owner: Some(server),
        });
        captured.rows.push(Socket {
            family: "tcp".into(),
            remote: "0100007F:1234".into(),
            local: "0100007F:0013".into(),
            state: "01".into(),
            inode: 13,
            owner: Some(8),
        });
        assert_eq!(
            captured.validate(server, 0x1234, Some(8)).unwrap().1,
            "127.0.0.1:19"
        );
        captured.rows[2].owner = Some(9);
        assert!(captured.validate(server, 0x1234, Some(8)).is_err());
    }
}
