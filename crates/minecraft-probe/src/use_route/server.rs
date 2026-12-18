//! Owned loopback worlds, strictly registered sessions, original records.
use super::*;
use std::net::TcpListener;
use std::os::{fd::AsRawFd, unix::net::UnixDatagram};
use std::process::Stdio;

const BASE: &str = include_str!("../../fixture/pumpkin.toml");
const BASE_SHA: &str = "8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf";
const NORMALIZED: &str = "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e";

fn config(port: u16) -> Result<String> {
    ensure!(
        port != 0 && hash(BASE.as_bytes()) == BASE_SHA,
        "unregistered server configuration"
    );
    Ok(BASE.replacen("127.0.0.1:25579", &format!("127.0.0.1:{port}"), 1))
}
pub(super) fn effective(dir: &Path, port: u16) -> Result<()> {
    let expanded = text(&dir.join("server/pumpkin.toml"))?;
    let addr = format!("[networking.java]\nenabled = true\naddress = \"127.0.0.1:{port}\"");
    let normalized = expanded.replacen(
        &addr,
        "[networking.java]\nenabled = true\naddress = \"127.0.0.1:25579\"",
        1,
    );
    ensure!(
        expanded.contains(&addr)
            && hash(normalized.as_bytes()) == NORMALIZED
            && text(&dir.join("registered.toml"))? == config(port)?,
        "effective configuration"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub world: String,
    pub boot: String,
    pub measured: bool,
    pub port: u16,
    pub image: String,
    pub cases: Vec<(Case, String)>,
}

impl Plan {
    pub fn cases(&self) -> Vec<Case> {
        use Case::*;
        if self.measured {
            vec![Setup, Full, Interrupt, First, Second]
        } else {
            vec![Setup, Control]
        }
    }
    pub fn new(measured: bool, port: u16, image: String) -> Result<Self> {
        let mut plan = Self {
            measured,
            port,
            image,
            world: random()?,
            boot: random()?,
            cases: vec![],
        };
        for case in plan.cases() {
            plan.cases.push((case, random()?))
        }
        Ok(plan)
    }
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(if self.measured { "measured" } else { "control" })
    }
    pub fn bind(
        &self,
        server: &Process,
        actor: &Process,
        connected: &Sockets,
        index: usize,
    ) -> Result<Assignment> {
        let (case, nonce) = &self.cases[index];
        Ok(Assignment {
            case: *case,
            nonce: nonce.clone(),
            world: self.world.clone(),
            server_boot: self.boot.clone(),
            branch: format!("route.{}.{}", self.world, index),
            writer: 1,
            connection: sha(&(self, server, actor, connected))?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Datagram {
    pub observed_ms: u64,
    pub sender: i32,
    pub uid: u32,
    pub body: String,
}

struct Channel {
    socket: UnixDatagram,
    file: File,
}

impl Channel {
    fn new(dir: &Path) -> Result<(Self, UnixDatagram)> {
        let (socket, end) = machine::pair()?;
        let enabled: libc::c_int = 1;
        ensure!(
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PASSCRED,
                    (&enabled as *const libc::c_int).cast(),
                    size_of_val(&enabled) as libc::socklen_t,
                )
            } == 0,
            "observer credentials"
        );
        socket.set_nonblocking(true)?;
        Ok((
            Self {
                socket,
                file: File::create_new(dir.join("observer.jsonl"))?,
            },
            end,
        ))
    }
    fn drain(&mut self, stopped: bool) -> Result<()> {
        for _ in 0..64 {
            let mut buf = [0u8; 4097];
            let mut control = [0usize; 16];
            let mut iov = libc::iovec {
                iov_base: buf.as_mut_ptr().cast(),
                iov_len: buf.len(),
            };
            let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
            header.msg_iov = &mut iov;
            header.msg_iovlen = 1;
            header.msg_control = control.as_mut_ptr().cast();
            header.msg_controllen = size_of_val(&control);
            let n = unsafe { libc::recvmsg(self.socket.as_raw_fd(), &mut header, 0) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if !stopped && e.kind() == std::io::ErrorKind::WouldBlock {
                    return Ok(());
                }
                return Err(e.into());
            }
            if n == 0 {
                ensure!(
                    stopped && header.msg_controllen == 0,
                    "premature observer end"
                );
                return Ok(());
            }
            ensure!(
                n <= 4096 && header.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) == 0,
                "observer length"
            );
            // Aligned control buffer. Only a complete SCM_CREDENTIALS message
            // from the kernel can identify a record's actual sending process.
            let cred = unsafe {
                let c = libc::CMSG_FIRSTHDR(&header);
                ensure!(
                    !c.is_null()
                        && (*c).cmsg_level == libc::SOL_SOCKET
                        && (*c).cmsg_type == libc::SCM_CREDENTIALS
                        && (*c).cmsg_len
                            == libc::CMSG_LEN(size_of::<libc::ucred>() as u32) as usize
                        && libc::CMSG_NXTHDR(&header, c).is_null(),
                    "observer source"
                );
                libc::CMSG_DATA(c).cast::<libc::ucred>().read_unaligned()
            };
            let packet = Datagram {
                observed_ms: millis()?,
                sender: cred.pid,
                uid: cred.uid,
                body: String::from_utf8(buf[..n as usize].to_vec())?,
            };
            writeln!(self.file, "{}", serde_json::to_string(&packet)?)?;
        }
        bail!("unexpected observer volume")
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.drain(false);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempt {
    pub process: Process,
    pub authority: u64,
    pub before: Sockets,
    pub connected: Sockets,
    pub assignment: Assignment,
    pub pre: Reading,
    pub commit: database::CommitRecord,
    pub actions: Vec<Enqueue>,
    pub end: End,
    pub departed_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct World {
    pub server: Process,
    pub observer: Option<u64>,
    pub launched_ms: u64,
    pub polls: usize,
    pub commands: Vec<console::Command>,
    pub attempts: Vec<Attempt>,
    pub messages: Vec<Datagram>,
    pub stopping_ms: u64,
    pub stopped_ms: u64,
    pub files: BTreeMap<String, String>,
}

fn first_sample(player: &mut Owned, path: &Path) -> Result<Reading> {
    let end = Instant::now() + Duration::from_secs(18);
    loop {
        player.alive()?;
        if let Some((line, _)) = text(path)?.split_once('\n') {
            return Ok(serde_json::from_str(line)?);
        }
        ensure!(Instant::now() < end, "actor startup");
        sleep(Duration::from_millis(20));
    }
}

impl console::Console {
    fn attempt(
        &mut self,
        plan: &Plan,
        index: usize,
        server: &Process,
        registration: &Registration,
        dsn: &str,
        probe: &File,
    ) -> Result<Attempt> {
        let case = plan.cases[index].0;
        let dir = self.dir.join(index.to_string());
        mkdir(&dir)?;
        let path = dir.join("actor.jsonl");
        let (channel, actor) = UnixDatagram::pair()?;
        channel.set_write_timeout(Some(Duration::from_millis(500)))?;
        let authority = machine::endpoint_id(&actor)?;
        let mut cmd = Owned::command(&machine::image(probe), &dir);
        cmd.args(["_use-route", &plan.port.to_string(), ACTOR])
            .env("EMO_ENQUEUE_FD", "197")
            .stdout(File::create_new(&path)?)
            .stderr(File::create_new(dir.join("actor.log"))?);
        let mut player = Owned::launch(&mut cmd, Some((&actor, 197)))?;
        drop(actor);
        let pid = player.0.id();
        let process = Process::read(pid)?;
        process.child_of(&registration.owner, &registration.probe)?;
        machine::child_fd(pid, 197, authority)?;
        let offset = self.log()?.len();
        effective(&self.dir, plan.port)?;
        let before = Sockets::read(server.pid, plan.port, None)?;
        self.server.alive()?;
        write_new(&dir.join("launch.json"), &(&process, authority, &before))?;
        channel.send(&serde_json::to_vec(
            &json!({"local_java":plan.port,"actor":ACTOR}),
        )?)?;
        let pre = first_sample(&mut player, &path)?;
        pre.check(case)?;
        self.wait(offset, &format!("{ACTOR} joined the game"), 3)?;
        let connected = Sockets::read(server.pid, plan.port, Some(pid))?;
        let assignment = plan.bind(server, &process, &connected, index)?;
        write_new(&dir.join("connection.json"), &(&connected, &assignment))?;
        for step in console::checks(plan.measured, case) {
            self.step(step, false)?;
        }
        if console::hungry(plan.measured, case) {
            sleep(Duration::from_secs(7));
        }
        self.server.alive()?;
        player.alive()?;
        let commit = database::dispatch(dsn, &mut player, &channel, &assignment, &pre)?;
        write_new(&dir.join("commit.json"), &commit)?;
        player.wait(12)?;
        self.wait(offset, &format!("{ACTOR} left the game"), 4)?;
        let departed_ms = millis()?;
        let raw = text(&path)?;
        let lines: Vec<_> = raw.lines().collect();
        ensure!(
            lines.len() == case.steps() + 2 && raw.ends_with('\n'),
            "actor record count"
        );
        let actions = lines[1..lines.len() - 1]
            .iter()
            .map(|s| serde_json::from_str(s))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let end = serde_json::from_str(lines.last().unwrap())?;
        let attempt = Attempt {
            process,
            authority,
            before,
            connected,
            assignment,
            pre,
            commit,
            actions,
            end,
            departed_ms,
        };
        write_new(&dir.join("attempt.json"), &attempt)?;
        Ok(attempt)
    }
}

pub(super) fn run(
    root: &Path,
    registration: &Registration,
    plan: &Plan,
    port: TcpListener,
    dsn: &str,
) -> Result<World> {
    let dir = plan.dir(root);
    mkdir(&dir)?;
    let cwd = dir.join("server");
    mkdir(&cwd)?;
    ensure!(port.local_addr()?.port() == plan.port, "unregistered port");
    let source = if plan.measured {
        root.join("pumpkin")
    } else {
        std::env::var("EMO_USE_CONTROL")?.into()
    };
    let binary = File::open(source)?;
    let probe = File::open(probe_path()?)?;
    ensure!(
        digest(&machine::image(&binary))? == plan.image
            && digest(&machine::image(&probe))? == registration.probe,
        "launch image"
    );
    let setup = config(plan.port)?;
    fs::write(dir.join("registered.toml"), &setup)?;
    fs::write(cwd.join("pumpkin.toml"), &setup)?;
    ensure!(text(&cwd.join("pumpkin.toml"))? == setup, "launch input");
    let log = File::create_new(dir.join("server.log"))?;
    let mut cmd = Owned::command(&machine::image(&binary), &cwd);
    cmd.stdin(Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log);
    let (mut channel, end) = if plan.measured {
        let (a, b) = Channel::new(&dir)?;
        (Some(a), Some(b))
    } else {
        (None, None)
    };
    let observer = end.as_ref().map(machine::endpoint_id).transpose()?;
    drop(port);
    let launched_ms = millis()?;
    let owned = Owned::launch(&mut cmd, end.as_ref().map(|s| (s, 196)))?;
    drop(end);
    let server = Process::read(owned.0.id())?;
    server.child_of(&registration.owner, &plan.image)?;
    if let Some(inode) = observer {
        machine::child_fd(server.pid, 196, inode)?;
    }
    write_new(&dir.join("server.json"), &(&server, observer, launched_ms))?;
    let mut live = console::Console {
        server: owned,
        dir: dir.clone(),
        history: vec![],
    };
    live.wait(0, &console::ready(plan.port), 25)?;
    effective(&dir, plan.port)?;
    Sockets::read(server.pid, plan.port, None)?;
    let polls = live.prepare(&plan.boot)?;
    let mut attempts = vec![];
    for (i, (case, _)) in plan.cases.iter().enumerate() {
        eprintln!("private {} {case:?}", plan.world);
        attempts.push(
            live.attempt(plan, i, &server, registration, dsn, &probe)
                .wrap_err_with(|| format!("{case:?}"))?,
        );
        if let Some(reader) = channel.as_mut() {
            reader.drain(false)?;
        }
        sleep(Duration::from_millis(400));
    }
    let stopping_ms = millis()?;
    writeln!(
        live.server
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("server input"))?,
        "stop"
    )?;
    live.server.wait(20)?;
    if let Some(reader) = channel.as_mut() {
        reader.drain(true)?;
    }
    drop(channel);
    let messages = if observer.is_some() {
        rows(&dir.join("observer.jsonl"))?
    } else {
        vec![]
    };
    let stopped_ms = millis()?;
    Ok(World {
        server,
        observer,
        launched_ms,
        polls,
        commands: live.history,
        attempts,
        messages,
        stopping_ms,
        stopped_ms,
        files: files(&dir)?,
    })
}

pub(super) fn files(dir: &Path) -> Result<BTreeMap<String, String>> {
    fn add(root: &Path, path: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
        for entry in fs::read_dir(path)? {
            let p = entry?.path();
            let meta = p.symlink_metadata()?;
            if meta.is_dir() {
                add(root, &p, out)?
            } else {
                ensure!(
                    meta.is_file() && out.len() < 16384,
                    "invalid server artifact"
                );
                let key = p
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or_else(|| eyre!("invalid name"))?;
                out.insert(key.into(), digest(&p)?);
            }
        }
        Ok(())
    }
    let mut map = BTreeMap::new();
    add(dir, dir, &mut map)?;
    Ok(map)
}
