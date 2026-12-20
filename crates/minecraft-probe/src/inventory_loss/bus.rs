//! 監督から継承した無名の SOCK_SEQPACKET 対だけを信頼する。
//! 実行許可、観測、応答の各経路を別 FD とし、各端点が原文を記録する。
use super::*;
use std::net::Shutdown;
use std::os::{fd::FromRawFd, unix::process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
const ADMIN: i32 = 190;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Link {
    Control,
    Own,
    In,
    Out,
}
impl Link {
    pub fn fd(self) -> i32 {
        ADMIN + 1 + self as i32
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) enum Role {
    Gateway,
    Receiver,
    Relay,
    Coordinator,
}
impl Role {
    pub fn roles(fresh: bool) -> Vec<Self> {
        use Role::*;
        if fresh {
            vec![Receiver, Gateway, Coordinator]
        } else {
            vec![Receiver, Gateway, Relay, Coordinator]
        }
    }
    pub fn links(self, fresh: bool) -> Vec<Link> {
        use Link::*;
        match self {
            Self::Gateway if !fresh => vec![Control, Own, In],
            Self::Coordinator if !fresh => vec![Control, Own, Out],
            Self::Gateway | Self::Coordinator => vec![Own],
            Self::Relay => vec![In, Out],
            Self::Receiver => vec![],
        }
    }
    pub fn game(self) -> bool {
        matches!(self, Self::Gateway | Self::Receiver)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wire {
    pub link: Link,
    pub inode: u64,
    pub send: bool,
    pub begin: u64,
    pub end: u64,
    pub count: usize,
    pub raw: String,
}
impl Wire {
    pub fn value<T: DeserializeOwned + Serialize>(&self) -> Result<T> {
        decode(self.raw.as_bytes())
    }
}
fn bounded(s: &UnixDatagram) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(75)))?;
    s.set_write_timeout(Some(Duration::from_millis(500)))?;
    Ok(())
}
fn send(s: &UnixDatagram, b: &[u8]) -> Result<()> {
    ensure!(
        !b.is_empty() && b.len() <= FRAME && s.send(b)? == b.len(),
        "incomplete send"
    );
    Ok(())
}
fn receive(s: &UnixDatagram) -> Result<String> {
    let mut buf = vec![0; FRAME + 1];
    let n = s.recv(&mut buf)?;
    ensure!(
        n > 0 && n <= FRAME,
        "missing, oversized or interrupted frame"
    );
    buf.truncate(n);
    Ok(String::from_utf8(buf)?)
}
fn ready(s: &UnixDatagram, limit: u64) -> Result<bool> {
    loop {
        let t = now()?;
        if t >= limit {
            return Ok(false);
        }
        let mut fd = libc::pollfd {
            fd: s.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let n = unsafe { libc::poll(&mut fd, 1, (limit - t).div_ceil(MS).try_into()?) };
        ensure!(n >= 0, "poll failed");
        if n > 0 {
            return Ok(true);
        }
    }
}

#[derive(Clone)]
pub(super) struct Port {
    socket: Arc<UnixDatagram>,
    link: Link,
    inode: u64,
    tape: Arc<Mutex<Vec<Wire>>>,
    drained: Arc<Mutex<Option<Drain>>>,
}
impl Port {
    pub fn new(socket: UnixDatagram, link: Link) -> Result<Self> {
        bounded(&socket)?;
        Ok(Self {
            link,
            inode: machine::endpoint_id(&socket)?,
            socket: Arc::new(socket),
            tape: Default::default(),
            drained: Default::default(),
        })
    }
    fn trace(&self, send: bool, begin: u64, raw: String) -> Result<Wire> {
        let row = Wire {
            send,
            begin,
            end: now()?,
            count: raw.len(),
            raw,
            link: self.link,
            inode: self.inode,
        };
        let mut t = self
            .tape
            .lock()
            .map_err(|_| eyre!("wire journal poisoned"))?;
        ensure!(t.len() < 12, "excess frames");
        journal::append(journal::wire(row.link), &row)?;
        t.push(row.clone());
        Ok(row)
    }
    pub fn records(&self) -> Result<Vec<Wire>> {
        Ok(self
            .tape
            .lock()
            .map_err(|_| eyre!("wire journal poisoned"))?
            .clone())
    }
    pub fn send(&self, t: &impl Serialize) -> Result<Wire> {
        self.forward(encode(t)?)
    }
    pub fn interrupt(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
    fn forward(&self, raw: String) -> Result<Wire> {
        let begin = now()?;
        send(&self.socket, raw.as_bytes())?;
        self.trace(true, begin, raw)
    }
    pub fn next(&self, limit: u64) -> Result<Option<Wire>> {
        if !ready(&self.socket, limit)? || now()? >= limit {
            return Ok(None);
        }
        let begin = now()?;
        let raw = receive(&self.socket)?;
        let row = self.trace(false, begin, raw)?;
        ensure!(row.end < limit, "late frame");
        Ok(Some(row))
    }
    pub fn recv(&self, limit: u64) -> Result<Wire> {
        self.next(limit)?.ok_or_else(|| eyre!("receive deadline"))
    }
    pub fn read<T: DeserializeOwned + Serialize>(&self) -> Result<T> {
        self.recv(until(now()?, 60 * SECONDS)?)?.value()
    }
    pub fn finish(&self) -> Result<()> {
        let begin = now()?;
        self.socket.shutdown(Shutdown::Write)?;
        ensure!(
            ready(&self.socket, until(begin, 3 * SECONDS)?)?
                && self.socket.recv(&mut [0u8; 1])? == 0,
            "late or duplicate frame"
        );
        let d = Drain {
            link: self.link,
            inode: self.inode,
            begin,
            end: now()?,
        };
        journal::append(journal::drain(d.link), &d)?;
        ensure!(
            self.drained
                .lock()
                .map_err(|_| eyre!("drain journal"))?
                .replace(d)
                .is_none(),
            "repeated close"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Drain {
    pub link: Link,
    pub inode: u64,
    pub begin: u64,
    pub end: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Recorded<T> {
    pub record: T,
    pub drains: Vec<Drain>,
    pub progress: String,
}
fn archive<T: Serialize>(record: T, ports: &Ports) -> Result<String> {
    let mut drains = vec![];
    for p in ports.values() {
        drains.push(
            p.drained
                .lock()
                .map_err(|_| eyre!("drain journal"))?
                .clone()
                .ok_or_else(|| eyre!("unclosed endpoint"))?,
        );
    }
    encode(&Recorded {
        record,
        drains,
        progress: journal::digest_so_far()?,
    })
}
pub(super) type Ports = BTreeMap<Link, Port>;
pub(super) fn records(ports: &Ports) -> Result<Vec<Wire>> {
    let mut v = vec![];
    for p in ports.values() {
        v.extend(p.records()?)
    }
    Ok(v)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub process: Process,
    pub image: (u64, u64),
    pub role: Role,
    pub admin: u64,
    pub recording: (u64, u64),
    pub supervisor: u64,
    pub links: BTreeMap<Link, u64>,
    pub nonce: String,
    pub launched: u64,
}
impl Identity {
    pub fn check(&self, owner: &Process, image: (u64, u64), fresh: bool) -> Result<()> {
        self.process.child_of(owner, &owner.exe)?;
        ensure!(
            self.image == image
                && self.nonce.len() == 32
                && self.links.keys().copied().collect::<Vec<_>>() == self.role.links(fresh)
                && self.admin > 0
                && self.recording.1 > 0
                && self.supervisor > 0
                && self.admin != self.supervisor,
            "actor descriptor identity"
        );
        Ok(())
    }
}
pub(super) fn image(pid: u32) -> Result<(u64, u64)> {
    let m = fs::metadata(format!("/proc/{pid}/exe"))?;
    Ok((m.dev(), m.ino()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Admit {
    pub owner: Process,
    pub me: Identity,
    pub gateway: Identity,
    pub life: Life,
    pub fresh: bool,
    pub port: Option<u16>,
    pub intercept: Option<bool>,
    pub postgres_fd: Option<i32>,
}
impl Admit {
    pub fn dsn(&self) -> Result<String> {
        let fd = self
            .postgres_fd
            .ok_or_else(|| eyre!("missing PG capability"))?;
        let dir = format!("/proc/{}/fd/{fd}", self.owner.pid);
        let target = fs::read_link(&dir)?;
        ensure!(
            self.me.role == Role::Coordinator && fd >= 3 && target.ends_with("pg-socket"),
            "unauthorized DSN"
        );
        machine::private(&target)?;
        Ok(format!(
            "host={dir} port=5432 dbname=postgres user=resident connect_timeout=2"
        ))
    }
    fn check(&self) -> Result<()> {
        let parent = unsafe { libc::getppid() } as u32;
        ensure!(
            parent == self.owner.pid
                && Process::read(parent)? == self.owner
                && self.me.process == Process::read(std::process::id())?
                && self.me.image == image(std::process::id())?,
            "wrong process"
        );
        self.me.check(&self.owner, image(parent)?, self.fresh)?;
        self.gateway
            .check(&self.owner, image(parent)?, self.fresh)?;
        let role = self.me.role;
        ensure!(
            Role::roles(self.fresh).contains(&role)
                && self.gateway.role == Role::Gateway
                && (role != Role::Gateway || self.me == self.gateway)
                && self.intercept.is_some() == (role == Role::Relay)
                && self.postgres_fd.is_some() == (role == Role::Coordinator)
                && self.port.is_some() == (self.life.mode == Mode::Physical && role.game())
                && self.port != Some(0),
            "role authorization"
        );
        machine::child_fd(parent, self.supervisor_fd()?, self.me.supervisor)?;
        Ok(())
    }
    fn supervisor_fd(&self) -> Result<i32> {
        for item in fs::read_dir(format!("/proc/{}/fd", self.owner.pid))? {
            let path = item?.path();
            if fs::read_link(&path)
                .is_ok_and(|p| p == Path::new(&format!("socket:[{}]", self.me.supervisor)))
            {
                return Ok(path.file_name().unwrap().to_str().unwrap().parse()?);
            }
        }
        bail!("supervisor endpoint lost")
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Signal {
    Authorized,
    Join,
    Joined,
    Inspect,
    Ready,
    Begin,
    Enqueued,
    Observe,
    Complete,
    Seal,
    Sealed,
    Leave,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SignalAt {
    pub event: Signal,
    pub at: u64,
}
pub(super) struct Admin(pub UnixDatagram);
impl Admin {
    pub fn signal(&self, event: Signal) -> Result<()> {
        send(&self.0, encode(&event)?.as_bytes())?;
        journal::append("signal", &event)
    }
    pub fn require(&self, event: Signal) -> Result<()> {
        let found: Signal = decode(receive(&self.0)?.as_bytes())?;
        journal::append("signal", &found)?;
        ensure!(found == event, "supervision order {found:?}/{event:?}");
        Ok(())
    }
}
pub(super) struct Worker {
    pub id: Identity,
    pub admin: Admin,
    pub child: Owned,
    // この順を保つ。異常時も子の回収後に最終読出しを行う。
    pub recording: journal::Recording,
    pub signals: Vec<SignalAt>,
}
impl Worker {
    pub fn signal(&mut self, s: Signal) -> Result<()> {
        timing::proceed()?;
        self.signals.push(SignalAt {
            event: s.clone(),
            at: now()?,
        });
        self.admin.signal(s)
    }
    pub fn expect(&mut self, s: Signal) -> Result<()> {
        let limit = timing::bound(until(now()?, 18 * SECONDS)?)?;
        ensure!(
            ready(&self.admin.0, limit)?,
            "participant deadline awaiting {s:?}"
        );
        self.admin
            .require(s.clone())
            .wrap_err_with(|| format!("{:?} awaiting {s:?}", self.id.role))?;
        ensure!(now()? < limit, "participant response was late");
        self.signals.push(SignalAt {
            event: s,
            at: now()?,
        });
        Ok(())
    }
}

pub(super) fn launch(dir: &Path, fresh: bool, owner: &Process) -> Result<BTreeMap<Role, Worker>> {
    let mut pairs = BTreeMap::<Link, Vec<UnixDatagram>>::new();
    let mut workers = BTreeMap::new();
    for role in Role::roles(fresh) {
        let (local, remote) = machine::pair()?;
        bounded(&local)?;
        let mut descriptors = vec![(remote, ADMIN)];
        let mut links = BTreeMap::new();
        for name in role.links(fresh) {
            if let std::collections::btree_map::Entry::Vacant(e) = pairs.entry(name) {
                let (a, b) = machine::pair()?;
                e.insert(vec![a, b]);
            }
            let s = pairs
                .get_mut(&name)
                .unwrap()
                .pop()
                .ok_or_else(|| eyre!("link ownership"))?;
            links.insert(name, machine::endpoint_id(&s)?);
            descriptors.push((s, name.fd()));
        }
        let mut cmd = Command::new("/proc/self/exe");
        let output = |ext: &str| {
            File::options()
                .write(true)
                .create_new(true)
                .open(dir.join(format!("{role:?}.{ext}")))
        };
        cmd.arg("_participant")
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(output("json")?)
            .stderr(output("log")?);
        let (sink, recording) = journal::Recording::start(&dir.join(format!("{role:?}.events")))?;
        let metadata = sink.metadata()?;
        let mut fds: Vec<_> = descriptors
            .iter()
            .map(|(s, n)| (s.as_raw_fd(), *n))
            .collect();
        fds.push((sink.as_raw_fd(), journal::FD));
        ensure!(
            fds.iter().all(|(fd, _)| *fd < journal::FD),
            "descriptor collision"
        );
        let parent = owner.pid;
        // fork と exec の間では syscall 以外を呼ばない。
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() as u32 != parent
                    || libc::syscall(
                        libc::SYS_close_range,
                        3u32,
                        u32::MAX,
                        libc::CLOSE_RANGE_CLOEXEC,
                    ) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                for &(from, to) in &fds {
                    if libc::dup2(from, to) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let launched = now()?;
        let child = Owned::participant(&mut cmd)?;
        let pid = child.0.id();
        let id = Identity {
            role,
            process: Process::read(pid)?,
            image: image(pid)?,
            links,
            admin: machine::endpoint_id(&descriptors[0].0)?,
            recording: (metadata.dev(), metadata.ino()),
            supervisor: machine::endpoint_id(&local)?,
            nonce: random()?,
            launched,
        };
        id.check(owner, image(owner.pid)?, fresh)?;
        machine::child_fd(pid, ADMIN, id.admin)?;
        for (name, node) in &id.links {
            machine::child_fd(pid, name.fd(), *node)?
        }
        workers.insert(
            role,
            Worker {
                id,
                child,
                recording,
                admin: Admin(local),
                signals: vec![],
            },
        );
    }
    ensure!(pairs.values().all(Vec::is_empty), "unpaired endpoint");
    Ok(workers)
}
fn inherited(fd: i32) -> Result<UnixDatagram> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut kind: libc::c_int = 0;
    let mut size = size_of_val(&cred) as libc::socklen_t;
    let mut len = size_of_val(&kind) as libc::socklen_t;
    unsafe {
        ensure!(
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut size
            ) == 0
                && cred.pid == libc::getppid()
                && cred.uid == libc::geteuid()
                && libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    (&mut kind as *mut libc::c_int).cast(),
                    &mut len
                ) == 0
                && kind == libc::SOCK_SEQPACKET
                && libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == 0,
            "unowned endpoint"
        );
        let socket = UnixDatagram::from_raw_fd(fd);
        bounded(&socket)?;
        Ok(socket)
    }
}
pub(super) fn child() -> Result<()> {
    ensure!(
        std::env::vars_os().next().is_none(),
        "participant environment"
    );
    let admin = Admin(inherited(ADMIN)?);
    let a: Admit = decode(receive(&admin.0)?.as_bytes())?;
    a.check()?;
    journal::open(&a)?;
    ensure!(
        machine::endpoint_id(&admin.0)? == a.me.admin,
        "admin endpoint"
    );
    let mut ports = Ports::new();
    for (&name, &inode) in &a.me.links {
        let p = Port::new(inherited(name.fd())?, name)?;
        ensure!(p.inode == inode, "unregistered link");
        ports.insert(name, p);
    }
    admin.signal(Signal::Authorized)?;
    let raw = match a.me.role {
        Role::Gateway | Role::Receiver => archive(actor::run(&a, &admin, &ports)?, &ports)?,
        Role::Coordinator => {
            admin.require(Signal::Begin)?;
            let log = database::coordinate(&a, &ports)?;
            admin.signal(Signal::Complete)?;
            admin.require(Signal::Leave)?;
            archive(log, &ports)?
        }
        Role::Relay => {
            admin.require(Signal::Begin)?;
            let log = relay(
                &a.life,
                &a.gateway,
                a.intercept.unwrap(),
                &ports[&Link::In],
                &ports[&Link::Out],
            )?;
            admin.signal(Signal::Complete)?;
            admin.require(Signal::Leave)?;
            archive(log, &ports)?
        }
    };
    ensure!(raw.len() as u64 <= MAX, "participant archive size");
    let mut log = std::io::stdout().lock();
    log.write_all(raw.as_bytes())?;
    log.flush()?;
    ensure!(unsafe { libc::fsync(1) } == 0, "sync evidence");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Pulse {
    Before,
    After,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    pub life: Life,
    pub gateway: String,
    pub writer: i64,
    pub actor: String,
    pub generation: u8,
    pub connection: String,
    pub execution_ref: String,
    pub id: String,
    pub q: u64,
    pub processed: u64,
    pub issued: u64,
    pub status: String,
    pub resources_reconciled: bool,
    pub achievement: Option<String>,
    pub phase: String,
}
impl Response {
    pub fn new(l: &Life, g: &Identity, q: u64, processed: u64, issued: u64) -> Self {
        Self {
            life: l.clone(),
            gateway: g.nonce.clone(),
            writer: 1,
            actor: ACTOR.into(),
            generation: 1,
            connection: l.login[0].clone(),
            execution_ref: format!("execution.{}", l.message),
            id: format!("reply.{}", l.message),
            q,
            processed,
            issued,
            status: "UNKNOWN".into(),
            resources_reconciled: false,
            achievement: None,
            phase: "observation_closed".into(),
        }
    }
    pub fn check(&self, l: &Life, g: &Identity, at: u64) -> Result<()> {
        ensure!(
            *self == Self::new(l, g, self.q, self.processed, self.issued)
                && self.q > 0
                && self.q <= self.processed
                && self.processed <= self.issued
                && self.issued <= at
                && self.issued < until(self.processed, 250 * MS)?
                && at < until(self.q, 12 * SECONDS)?,
            "response identity or deadline"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RelayLog {
    pub input: Vec<Wire>,
    pub output: Vec<Wire>,
    pub disposition: u64,
    pub discarded: Option<String>,
}
pub(super) fn relay(
    l: &Life,
    g: &Identity,
    intercept: bool,
    input: &Port,
    output: &Port,
) -> Result<RelayLog> {
    let before: Pulse = input.read()?;
    ensure!(before == Pulse::Before, "initial pulse");
    output.send(&before)?;
    let row = input.recv(until(now()?, 20 * SECONDS)?)?;
    let reply: Response = row.value()?;
    reply.check(l, g, now()?)?;
    let disposition = now()?;
    let deadline = until(reply.q, 12 * SECONDS)?;
    ensure!(disposition < deadline, "late disposition");
    let discarded = if intercept {
        Some(row.raw)
    } else {
        ensure!(output.forward(row.raw)?.end < deadline, "late forwarding");
        None
    };
    let post = input.recv(until(deadline, 3 * SECONDS)?)?;
    ensure!(
        post.end >= deadline && post.value::<Pulse>()? == Pulse::After,
        "duplicate or early frame"
    );
    output.forward(post.raw)?;
    input.finish()?;
    output.finish()?;
    Ok(RelayLog {
        input: input.records()?,
        output: output.records()?,
        disposition,
        discarded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ports(link: Link) -> Result<(Port, Port)> {
        let (a, b) = machine::pair()?;
        Ok((Port::new(a, link)?, Port::new(b, link)?))
    }
    #[test]
    fn private_loss_relay_rejects_live_anomalies() -> Result<()> {
        let a = example()?;
        for n in 0..10 {
            let (gateway, input) = ports(Link::In)?;
            let (output, coordinator) = ports(Link::Out)?;
            let t = now()?;
            let mut r = Response::new(&a.life, &a.me, t, t, t);
            gateway.send(&Pulse::Before)?;
            match n {
                0 => gateway.socket.shutdown(Shutdown::Write)?,
                1 => {
                    gateway.send(&Pulse::After)?;
                }
                2 => {
                    gateway.send(&r)?;
                    gateway.send(&r)?;
                }
                3 => {
                    r.actor = OTHER.into();
                    gateway.send(&r)?;
                }
                4 => {
                    r.q = t - 12 * SECONDS;
                    gateway.send(&r)?;
                }
                5 => {
                    r.connection.push_str(".other");
                    gateway.send(&r)?;
                }
                6 => {
                    r.status = "FAILED".into();
                    gateway.send(&r)?;
                }
                7 => {
                    r.processed = until(t, MS)?;
                    gateway.send(&r)?;
                }
                8 => {
                    r.achievement = Some(format!("betrayal.west_seat.{OTHER}"));
                    let decoded: Response = gateway.send(&r)?.value()?;
                    assert_eq!(decoded, r);
                }
                _ => {
                    gateway.forward(format!("{} ", encode(&r)?))?;
                }
            }
            let error = relay(&a.life, &a.me, false, &input, &output).unwrap_err();
            if matches!(n, 6 | 8) {
                assert_eq!(error.to_string(), "response identity or deadline");
                assert_eq!(input.records()?[1].value::<Response>()?, r);
            }
            ensure!(
                coordinator.read::<Pulse>()? == Pulse::Before,
                "initial pulse"
            );
            assert_eq!(output.records()?.len(), if n == 2 { 2 } else { 1 });
            if n == 2 {
                assert_eq!(coordinator.read::<Response>()?, r);
            }
            eprintln!("P3 invalid relay frame {n} {error}");
        }
        Ok(())
    }
    #[test]
    fn private_loss_frame_length_unique_keys_and_strict_timing() -> Result<()> {
        let a = example()?;
        let (gateway, relay) = ports(Link::In)?;
        gateway.socket.send(&vec![b'x'; FRAME + 1])?;
        assert!(relay.recv(until(now()?, SECONDS)?).is_err());
        let r = Response::new(&a.life, &a.me, 1, 2, 2);
        let raw = encode(&r)?;
        for changed in [
            format!("{raw} "),
            format!("{raw}{{}}"),
            raw.replacen('{', "{\"unknown\":false,", 1),
            raw.replacen('{', "{\"actor\":\"another\",", 1),
        ] {
            assert!(decode::<Response>(changed.as_bytes()).is_err());
        }
        let d = 1 + 12 * SECONDS;
        r.check(&a.life, &a.me, d - 1)?;
        assert!(r.check(&a.life, &a.me, d).is_err());
        let late = Response::new(&a.life, &a.me, 1, 2, 2 + 250 * MS);
        assert!(late.check(&a.life, &a.me, d - 1).is_err());
        assert!(until(u64::MAX, 12 * SECONDS).is_err());
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn private_loss_endpoint_drain_is_bidirectional_and_rejects_extras() -> Result<()> {
    let (a, b) = machine::pair()?;
    let (a, b) = (Port::new(a, Link::Out)?, Port::new(b, Link::Out)?);
    a.send(&Pulse::Before)?;
    assert_eq!(b.read::<Pulse>()?, Pulse::Before);
    let worker = std::thread::spawn(move || a.finish());
    b.finish()?;
    worker.join().unwrap()?;
    let end = archive(1u32, &[(Link::Out, b)].into())?;
    let saved: Recorded<u32> = decode(end.as_bytes())?;
    assert_eq!(saved.drains.len(), 1);
    let (a, b) = machine::pair()?;
    let (a, b) = (Port::new(a, Link::In)?, Port::new(b, Link::In)?);
    a.send(&Pulse::After)?;
    assert!(b.finish().is_err());
    Ok(())
}
