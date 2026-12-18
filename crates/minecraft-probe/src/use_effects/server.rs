//! Owned loopback worlds, strictly registered sessions, original records.
use super::*;
use std::net::TcpListener;
use std::os::{fd::AsRawFd, unix::net::UnixDatagram};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
#[path = "connections.rs"]
mod connections;
#[path = "intervention.rs"]
pub(super) mod intervention;
pub(super) use connections::validate;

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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Suite {
    Full,
    FirstProbe,
    SecondProbe,
}
impl Suite {
    pub fn scenarios(self) -> Vec<Scenario> {
        use Scenario::*;
        match self {
            Self::Full => vec![Meals, External, Rival, Nearby, Control],
            Self::FirstProbe => vec![Single],
            Self::SecondProbe => vec![Rival],
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scenario {
    Meals,
    External,
    Rival,
    Nearby,
    Control,
    Single,
}

impl Scenario {
    pub fn cases(self) -> Vec<Case> {
        use Case::*;
        match self {
            Self::Meals => vec![Prepare, Full, Interrupt, Use, Use, Use, Observe],
            Self::External => vec![Prepare, Full, Interrupt, Observe],
            Self::Rival | Self::Single => vec![Prepare, Use],
            Self::Nearby => vec![Prepare, Wait, Use],
            Self::Control => vec![Prepare, Control],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub scenario: Scenario,
    pub world: String,
    pub boot: String,
    pub measured: bool,
    pub port: u16,
    pub image: String,
    pub cases: Vec<(Case, String)>,
}

impl Plan {
    pub fn cases(&self) -> Vec<Case> {
        self.scenario.cases()
    }
    pub fn actor(&self, i: usize) -> &'static str {
        if self.scenario == Scenario::Nearby && i != 1 {
            VISITOR
        } else {
            ACTOR
        }
    }
    pub fn new(scenario: Scenario, port: u16, image: String) -> Result<Self> {
        let mut plan = Self {
            scenario,
            measured: scenario != Scenario::Control,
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
        root.join(&self.world)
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
            branch: format!("fx.{nonce}"),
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Measurement {
    pub raw: Datagram,
}

struct Channel {
    socket: UnixDatagram,
    file: File,
    effects: File,
}

impl Channel {
    fn new(dir: &Path) -> Result<(Self, UnixDatagram)> {
        Self::with_files(
            File::create_new(dir.join("observer.jsonl"))?,
            File::create_new(dir.join("effects.jsonl"))?,
        )
    }
    fn with_files(file: File, effects: File) -> Result<(Self, UnixDatagram)> {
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
                file,
                effects,
            },
            end,
        ))
    }
    fn start(self, server: &Process, launched: u64) -> Result<Reader> {
        let (tx, queue) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let server = server.clone();
        let thread = std::thread::Builder::new()
            .name("private-observer".into())
            .spawn(move || self.read(&server, launched, &stop, tx))?;
        Ok(Reader {
            queue,
            cancel,
            thread: Some(thread),
        })
    }

    fn read(
        mut self,
        server: &Process,
        launched: u64,
        cancel: &AtomicBool,
        tx: mpsc::Sender<Value>,
    ) -> Result<()> {
        let mut count = 0;
        let mut prior = launched;
        let mut ended = false;
        loop {
            ensure!(
                !cancel.load(Ordering::Acquire)
                    && millis()?.checked_sub(launched).is_some_and(|d| d <= 240000),
                "observer deadline"
            );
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
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    sleep(Duration::from_millis(2));
                    continue;
                }
                return Err(e.into());
            }
            if n == 0 {
                ensure!(
                    ended && header.msg_controllen == 0,
                    "premature observer end"
                );
                return Ok(());
            }
            ensure!(
                !ended
                    && count < 4096
                    && n <= 4096
                    && header.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC) == 0,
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
            count += 1;
            ensure!(
                packet.sender > 1 && packet.sender as u32 == server.pid && packet.uid == server.uid,
                "observer credentials mismatch"
            );
            let row: Value = unique::decode(packet.body.as_bytes())?;
            let ms = row["ms"].as_u64().ok_or_else(|| eyre!("event time"))?;
            ensure!(
                row["v"] == 2
                    && row["pid"] == server.pid
                    && row["n"] == count
                    && prior <= ms
                    && ms <= packet.observed_ms,
                "invalid observer sequence"
            );
            prior = ms;
            match row["kind"].as_str() {
                Some("effect") => {
                    writeln!(
                        self.effects,
                        "{}",
                        serde_json::to_string(&Measurement { raw: packet })?
                    )?;
                    ensure!(self.effects.metadata()?.len() <= MAX, "measurement size");
                }
                Some(
                    "join" | "leave" | "write" | "marker" | "use" | "active" | "release"
                    | "complete" | "clear" | "end",
                ) => {
                    writeln!(self.file, "{}", serde_json::to_string(&packet)?)?;
                    ensure!(self.file.metadata()?.len() <= MAX, "observer size");
                    ended = row["kind"] == "end";
                    if row["kind"] != "write" {
                        tx.send(row).map_err(|_| eyre!("private observer ended"))?;
                    }
                }
                _ => bail!("unknown observer type"),
            }
        }
    }
}

struct Reader {
    queue: mpsc::Receiver<Value>,
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<Result<()>>>,
}
impl Reader {
    fn finish(&mut self) -> Result<()> {
        if let Some(thread) = self.thread.take() {
            thread.join().map_err(|_| eyre!("observer panic"))??;
        }
        Ok(())
    }
    fn alive(&self) -> Result<()> {
        ensure!(
            self.thread.as_ref().is_some_and(|t| !t.is_finished()),
            "observer lost"
        );
        Ok(())
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.finish();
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
    pub effects: Vec<Measurement>,
    pub stopping_ms: u64,
    pub stopped_ms: u64,
    pub files: BTreeMap<String, String>,
}

fn first_sample(player: &mut Owned, path: &Path) -> Result<Reading> {
    let end = Instant::now() + Duration::from_secs(18);
    loop {
        player.alive()?;
        if let Some((line, _)) = text(path)?.split_once('\n') {
            return Ok(unique::decode(line.as_bytes())?);
        }
        ensure!(Instant::now() < end, "actor startup");
        sleep(Duration::from_millis(20));
    }
}

struct AttemptStart {
    player: Owned,
    limit: Instant,
    dir: PathBuf,
    offset: usize,
    process: Process,
    authority: u64,
    before: Sockets,
    connected: Sockets,
    assignment: Assignment,
    pre: Reading,
    commit: database::CommitRecord,
}

struct Prepared {
    player: Owned,
    process: Process,
    channel: UnixDatagram,
    authority: u64,
    dir: PathBuf,
}

struct Session<'a> {
    registration: &'a Registration,
    plan: &'a Plan,
    server: &'a Process,
    probe: &'a File,
    binary: &'a File,
    reader: Option<&'a Reader>,
    dsn: &'a str,
}

impl console::Console {
    fn prepare_actor(&self, scene: &Session<'_>, index: usize) -> Result<Prepared> {
        let plan = scene.plan;
        let name = plan.actor(index);
        let registration = scene.registration;
        let probe = scene.probe;
        if let Some(reader) = scene.reader {
            reader.alive()?;
        }
        let dir = self.dir.join(&plan.cases[index].1);
        mkdir(&dir)?;
        let path = dir.join("actor.jsonl");
        let (channel, actor) = UnixDatagram::pair()?;
        channel.set_write_timeout(Some(Duration::from_millis(500)))?;
        let authority = machine::endpoint_id(&actor)?;
        let mut cmd = Owned::command(&machine::image(probe), &dir);
        cmd.args(["_use-effects", &plan.port.to_string(), name])
            .env("EMO_ENQUEUE_FD", "197")
            .stdout(File::create_new(&path)?)
            .stderr(File::create_new(dir.join("actor.log"))?);
        let player = Owned::launch(&mut cmd, Some((&actor, 197)))?;
        drop(actor);
        let pid = player.0.id();
        let process = Process::read(pid)?;
        process.child_of(&registration.owner, &registration.probe)?;
        machine::child_fd(pid, 197, authority)?;
        Ok(Prepared {
            player,
            process,
            channel,
            authority,
            dir,
        })
    }

    fn attempt(
        &mut self,
        scene: &Session<'_>,
        index: usize,
        prepared: Prepared,
        waiting: Option<&AttemptStart>,
    ) -> Result<AttemptStart> {
        let plan = scene.plan;
        let name = plan.actor(index);
        let server = scene.server;
        let case = plan.cases[index].0;
        let Prepared {
            mut player,
            process,
            channel,
            authority,
            dir,
        } = prepared;
        let path = dir.join("actor.jsonl");
        let pid = process.pid;
        ensure!(
            dir == self.dir.join(&plan.cases[index].1),
            "wrong pending authorization"
        );
        player.alive()?;
        machine::child_fd(pid, 197, authority)?;
        let offset = self.log()?.len();
        effective(&self.dir, plan.port)?;
        connections::current(server, scene.binary)?;
        connections::current(&process, scene.probe)?;
        if let Some(w) = waiting {
            connections::current(&w.process, scene.probe)?;
        }
        let before = connections::capture(server.pid, plan.port, waiting, None)?;
        self.server.alive()?;
        write_new(&dir.join("launch.json"), &(&process, authority, &before))?;
        let launch = serde_json::to_vec(&json!({"local_java":plan.port,"actor":name}))?;
        ensure!(channel.send(&launch)? == launch.len(), "partial launch");
        let pre = first_sample(&mut player, &path)?;
        pre.check(case)?;
        ensure!(pre.profile == name, "unexpected connected actor");
        self.wait(offset, &format!("{name} joined the game"), 3)?;
        effective(&self.dir, plan.port)?;
        connections::current(server, scene.binary)?;
        connections::current(&process, scene.probe)?;
        if let Some(w) = waiting {
            connections::current(&w.process, scene.probe)?;
        }
        let connected = connections::capture(server.pid, plan.port, waiting, Some(pid))?;
        let other = waiting.map(|w| w.process.pid);
        let (listener, peer) = validate(&connected, server.pid, plan.port, other, Some(pid))?;
        ensure!(
            validate(&before, server.pid, plan.port, other, None)?.0 == listener,
            "changed listener"
        );
        let assignment = plan.bind(server, &process, &connected, index)?;
        write_new(&dir.join("connection.json"), &(&connected, &assignment))?;
        for step in console::checks(plan, index) {
            self.step(step, false)?;
        }
        if console::hungry(plan.scenario, case) {
            sleep(Duration::from_secs(7));
        }
        self.server.alive()?;
        player.alive()?;
        if let Some(reader) = scene.reader {
            reader.alive()?;
        }
        let commit = database::dispatch(scene.dsn, &mut player, &channel, &assignment, &pre)?;
        write_new(&dir.join("commit.json"), &commit)?;
        let mut start = AttemptStart {
            player,
            limit: Instant::now() + Duration::from_secs(12),
            dir,
            offset,
            process,
            authority,
            before,
            connected,
            assignment,
            pre,
            commit,
        };
        let steps = intervention::steps(plan.scenario, case);
        if !steps.is_empty() {
            let reader = scene
                .reader
                .ok_or_else(|| eyre!("intervention with no observer"))?;
            intervention::online(reader, &start, index, &peer)?;
            for step in steps {
                start.player.alive()?;
                reader.alive()?;
                self.step(step, false)?;
            }
        }
        Ok(start)
    }

    fn finish(&mut self, start: AttemptStart) -> Result<Attempt> {
        let AttemptStart {
            mut player,
            limit,
            dir,
            offset,
            process,
            authority,
            before,
            connected,
            assignment,
            pre,
            commit,
        } = start;
        let case = assignment.case;
        loop {
            if let Some(status) = player.0.try_wait()? {
                ensure!(status.success(), "actor exit {status}");
                break;
            }
            ensure!(Instant::now() < limit, "actor shutdown deadline");
            sleep(Duration::from_millis(10));
        }
        self.wait(offset, &format!("{} left the game", pre.profile), 4)?;
        let departed_ms = millis()?;
        let raw = text(&dir.join("actor.jsonl"))?;
        let lines: Vec<_> = raw.lines().collect();
        ensure!(
            lines.len() == case.steps() + 2 && raw.ends_with('\n'),
            "actor record count"
        );
        let actions = lines[1..lines.len() - 1]
            .iter()
            .map(|s| unique::decode(s.as_bytes()))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let end = unique::decode(lines.last().unwrap().as_bytes())?;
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
    let (channel, end) = if plan.measured {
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
    let mut reader = channel.map(|c| c.start(&server, launched_ms)).transpose()?;
    write_new(&dir.join("server.json"), &(&server, observer, launched_ms))?;
    let mut live = console::Console {
        server: owned,
        dir: dir.clone(),
        history: vec![],
    };
    live.wait(0, &console::ready(plan.port), 25)?;
    effective(&dir, plan.port)?;
    Sockets::read(server.pid, plan.port, None)?;
    let polls = live.prepare(plan)?;
    let scene = Session {
        registration,
        plan,
        server: &server,
        probe: &probe,
        binary: &binary,
        reader: reader.as_ref(),
        dsn,
    };
    let mut attempts = vec![];
    let mut waiting = None;
    let mut next = None;
    for (i, (case, _)) in plan.cases.iter().enumerate() {
        ensure!(
            millis()?
                .checked_sub(launched_ms)
                .is_some_and(|ms| ms < 240000),
            "world deadline"
        );
        eprintln!("private {} {} {case:?}", plan.world, i);
        if plan.scenario == Scenario::Nearby && i == 1 {
            live.step(console::spawn(8), false)?;
        }
        let actor = match next.take() {
            Some(pending) => pending,
            None => live.prepare_actor(&scene, i)?,
        };
        if *case == Case::Wait {
            // Hash both children before either connection. The second actor
            // is blocked on its own private launch endpoint until the first
            // participant has joined and committed the fixed wait.
            next = Some(live.prepare_actor(&scene, i + 1)?);
        }
        let start = live
            .attempt(&scene, i, actor, waiting.as_ref())
            .wrap_err_with(|| format!("{case:?}"))?;
        if *case == Case::Wait {
            waiting = Some(start);
            continue;
        }
        let actor = live.finish(start)?;
        if let Some(other) = waiting.take() {
            let held = live.finish(other)?;
            ensure!(
                actor.end.post.hud.stamp_ms <= held.end.post.hud.stamp_ms,
                "waiting actor left early"
            );
            attempts.push(held);
        }
        attempts.push(actor);
        sleep(Duration::from_millis(400));
    }
    ensure!(waiting.is_none() && next.is_none(), "unpaired session");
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
    if let Some(mut reader) = reader.take() {
        reader.finish()?;
    }
    let messages = if observer.is_some() {
        rows(&dir.join("observer.jsonl"))?
    } else {
        vec![]
    };
    let effects = if observer.is_some() {
        rows(&dir.join("effects.jsonl"))?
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
        effects,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;
    use std::os::fd::FromRawFd;

    // 実データの場所や外部のソケットを使わず、同じ SCM_CREDENTIALS
    // の照合と、記録ストリームの分離・順番・終端を通す。
    fn memory() -> File {
        let fd = unsafe { libc::memfd_create(c"observer-test".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0);
        unsafe { File::from_raw_fd(fd) }
    }
    fn source() -> Process {
        Process {
            pid: std::process::id(),
            uid: unsafe { libc::geteuid() },
            parent: 0,
            start: String::new(),
            host: String::new(),
            boot: String::new(),
            namespace: String::new(),
            exe: String::new(),
        }
    }
    fn launch() -> u64 {
        static START: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *START.get_or_init(|| millis().unwrap())
    }
    fn frame(n: u32, kind: &str) -> String {
        json!({"n":n,"kind":kind,"v":2,"ms":launch(),"pid":std::process::id()}).to_string()
    }
    fn ingest(process: Process, frames: &[String]) -> Result<(String, String, Vec<Value>)> {
        let mut audit = memory();
        let mut effects = memory();
        let (reader, sender) = Channel::with_files(audit.try_clone()?, effects.try_clone()?)?;
        let (tx, rx) = mpsc::channel();
        for frame in frames {
            assert_eq!(sender.send(frame.as_bytes())?, frame.len());
        }
        drop(sender);
        reader.read(&process, launch(), &AtomicBool::new(false), tx)?;
        audit.rewind()?;
        effects.rewind()?;
        Ok((
            std::io::read_to_string(audit)?,
            std::io::read_to_string(effects)?,
            rx.iter().collect(),
        ))
    }
    #[test]
    fn one_authenticated_source_and_disjoint_originals() {
        let (audit, effects, queue) = ingest(
            source(),
            &[
                frame(1, "join"),
                frame(2, "effect"),
                frame(3, "write"),
                frame(4, "end"),
            ],
        )
        .unwrap();
        let audit = audit
            .lines()
            .map(|line| unique::decode::<Datagram>(line.as_bytes()).unwrap().body)
            .collect::<Vec<_>>();
        assert_eq!(
            audit,
            [frame(1, "join"), frame(3, "write"), frame(4, "end")]
        );
        let measurement = unique::decode::<Measurement>(effects.as_bytes()).unwrap();
        assert_eq!(measurement.raw.body, frame(2, "effect"));
        assert_eq!(measurement.raw.sender as u32, source().pid);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0]["kind"], "join");
        assert_eq!(queue[1]["kind"], "end");
    }
    #[test]
    fn reject_uncertain_sender_ambiguous_record_or_incomplete_seal() {
        let mut foreign = source();
        foreign.pid += 1;
        let mut other_uid = source();
        other_uid.uid ^= 1;
        let end = frame(1, "end");
        for invalid in [foreign, other_uid] {
            assert_eq!(
                ingest(invalid, std::slice::from_ref(&end))
                    .unwrap_err()
                    .to_string(),
                "observer credentials mismatch"
            );
        }
        for (records, reason) in [
            (vec![], "premature observer end"),
            (vec![frame(1, "effect")], "premature observer end"),
            (
                vec![frame(1, "join"), frame(1, "end")],
                "invalid observer sequence",
            ),
            (
                vec![frame(1, "join"), frame(3, "end")],
                "invalid observer sequence",
            ),
            (vec![end.clone(), frame(2, "end")], "observer length"),
            (
                vec![frame(1, "unknown"), frame(2, "end")],
                "unknown observer type",
            ),
            (
                vec![end.replacen('{', r#"{"ki\u006ed":"join","#, 1)],
                "duplicate JSON field",
            ),
            (
                vec![end.replacen('{', r#"{"n":1,"#, 1)],
                "duplicate JSON field",
            ),
            (vec![end + " ".repeat(4096).as_str()], "observer length"),
        ] {
            let error = ingest(source(), &records).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
    }
}
