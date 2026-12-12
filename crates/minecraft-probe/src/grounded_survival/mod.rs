//! Private, one-generation Overworld setup for ordinary Survival fixtures.
//! The caller owns the live server. Only a successfully prepared server can place anyone.
use eyre::{Result, WrapErr, bail, ensure, eyre};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    num::NonZeroU16,
    os::fd::AsRawFd,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

mod archive;
mod protocol;
pub use archive::read;
use protocol::*;

const PUMPKIN: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const INPUT: &str = include_str!("../../fixture/pumpkin.toml");
const PLAN: &str = include_str!("../../fixture/grounded-survival-v1.md");

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    Solo,
    Pair,
    Obstructed,
}

#[derive(Clone, Copy)]
struct Seat {
    name: &'static str,
    x: u8,
}
const SEATS: [Seat; 2] = [
    Seat {
        name: "GroundOne",
        x: 8,
    },
    Seat {
        name: "GroundTwo",
        x: 6,
    },
];
impl Seat {
    fn uuid(self) -> String {
        azalea::account::Account::offline(self.name)
            .uuid()
            .to_string()
    }
    fn words(self) -> [i32; 4] {
        let uuid = azalea::account::Account::offline(self.name).uuid();
        std::array::from_fn(|i| {
            i32::from_be_bytes(uuid.as_bytes()[i * 4..i * 4 + 4].try_into().unwrap())
        })
    }
}
impl Plan {
    fn seats(self) -> &'static [Seat] {
        if self == Self::Pair {
            &SEATS
        } else {
            &SEATS[..1]
        }
    }
    fn material(self) -> &'static str {
        if self == Self::Pair {
            "glowstone"
        } else {
            "stone"
        }
    }
    fn players(self) -> &'static [Seat] {
        if self == Self::Obstructed {
            &[]
        } else {
            self.seats()
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    run: String,
    plan: Plan,
    port: NonZeroU16,
    server_pid: u32,
    started_unix_us: i64,
    artifacts: Value,
}

fn config(port: NonZeroU16) -> String {
    INPUT.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").unwrap();
    }
    out
}
fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
fn digest(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    ensure!(f.metadata()?.is_file(), "not a regular file");
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex(&hash.finalize()))
}
fn probe() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("emo-minecraft-probe"))
}
// Use the same open executable for hashing and every corresponding exec, including
// the three short-lived probe processes. A path replacement cannot switch builds.
fn executable(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn artifacts(port: NonZeroU16, client: &File) -> Result<Value> {
    Ok(json!({
        "contract":"mc-grounded-survival-setup.v1",
        "pumpkin_revision":"78a398a077bf4dbc74e42f718a9b042478a47a65",
        "azalea_revision":"d9735f79bb9837503eb4e72af2090d8c1ed2aee7",
        "pumpkin":PUMPKIN,"operator":digest(Path::new("/proc/self/exe"))?,
        "probe":digest(&executable(client))?,"document":sha(PLAN.as_bytes()),
        "input":sha(INPUT.as_bytes()),"expanded":sha(config(port).as_bytes()),
    }))
}
fn text(path: &Path) -> Result<String> {
    ensure!(
        fs::metadata(path)?.len() <= 8_388_608,
        "oversize transcript"
    );
    Ok(fs::read_to_string(path)?)
}

// Kill and reap on every error path. Preserve the status even for incomplete sessions.
struct Owned {
    child: Child,
    name: &'static str,
    root: PathBuf,
}
impl Owned {
    fn launch(root: &Path, exe: &Path, name: &'static str, argv: &[&str]) -> Result<Self> {
        let server = name == "pumpkin";
        let cwd = root.join(if server { "server" } else { name });
        if !server {
            fs::create_dir(&cwd)?;
        }
        let out = File::create_new(root.join(if server {
            "server.log".into()
        } else {
            format!("{name}.jsonl")
        }))?;
        let err = if server {
            out.try_clone()?
        } else {
            File::create_new(root.join(format!("{name}.stderr")))?
        };
        let mut cmd = Command::new(exe);
        cmd.args(argv)
            .current_dir(&cwd)
            .env_clear()
            .env("TZ", "UTC0")
            .env("HOME", &cwd)
            .stdin(if server {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(out)
            .stderr(err);
        // Only async-signal-safe system calls run between fork and exec on Linux.
        let parent = std::process::id() as libc::pid_t;
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
        Ok(Self {
            child: cmd.spawn()?,
            name,
            root: root.into(),
        })
    }
    fn process(&self, exit: Option<i32>) -> Process {
        Process {
            name: self.name.into(),
            pid: self.child.id(),
            exit,
            observation: None,
        }
    }
    fn alive(&mut self) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            bail!("{} exited unexpectedly: {status}", self.name)
        }
        Ok(())
    }
    fn wait(&mut self, deadline: Instant) -> Result<Process> {
        loop {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "{} exited {status}", self.name);
                return Ok(self.process(status.code()));
            }
            ensure!(
                Instant::now() < deadline,
                "{} completion timeout",
                self.name
            );
            sleep(Duration::from_millis(20));
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        if let Ok(status) = self.child.wait() {
            let _ = fs::write(
                self.root.join(format!("{}.exit", self.name)),
                format!("{} {status}\n", self.child.id()),
            );
        }
    }
}

// A startup announcement alone is not proof that the port belongs to this generation.
fn owns_listener(id: &Identity) -> Result<()> {
    let addr = format!("0100007F:{:04X}", id.port);
    let tcp = fs::read_to_string("/proc/net/tcp")?;
    let mut sockets = tcp.lines().filter_map(|s| {
        let cols: Vec<_> = s.split_ascii_whitespace().collect();
        (cols.len() > 9 && cols[1] == addr && cols[3] == "0A").then(|| cols[9])
    });
    let inode = sockets
        .next()
        .ok_or_else(|| eyre!("no matching Java listener"))?;
    let target = PathBuf::from(format!("socket:[{inode}]"));
    ensure!(
        sockets.next().is_none()
            && fs::read_dir(format!("/proc/{}/fd", id.server_pid))?
                .flatten()
                .any(|e| fs::read_link(e.path()).is_ok_and(|link| link == target)),
        "foreign Java endpoint"
    );
    Ok(())
}

fn outside(root: &Path) -> Result<PathBuf> {
    let name = root
        .file_name()
        .ok_or_else(|| eyre!("missing output name"))?;
    let parent = root.parent().unwrap_or(Path::new("."));
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    }
    .canonicalize()?;
    let build = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    ensure!(
        !parent.starts_with(build) && !parent.ancestors().any(|p| p.join(".git").exists()),
        "checkout output prohibited"
    );
    Ok(parent.join(name))
}

/// Exclusive control of a fresh server, with no public console or player handle.
pub struct Server {
    root: PathBuf,
    id: Identity,
    server: Owned,
    client: File,
    players: Vec<Owned>,
    clock: Instant,
    transcript: File,
    commands: File,
    history: History,
}
/// Single-use capability. No public constructor, cloning, or deserialization.
pub struct Ready(Server);

impl Server {
    pub fn start(pumpkin: &Path, root: &Path, port: NonZeroU16, plan: Plan) -> Result<Self> {
        let root = outside(root)?;
        let binary = File::open(pumpkin)?;
        let exe = executable(&binary);
        ensure!(digest(&exe)? == PUMPKIN, "unregistered Pumpkin executable");
        let client = File::open(probe()?)?;
        let artifacts = artifacts(port, &client)?;
        let run = fs::read_to_string("/proc/sys/kernel/random/uuid")?
            .trim()
            .replace('-', "");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.get()))?;
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let init = || -> Result<Self> {
            fs::create_dir(root.join("server"))?;
            fs::write(root.join("protocol.md"), PLAN)?;
            fs::write(root.join("input.toml"), INPUT)?;
            fs::write(root.join("expanded.toml"), config(port))?;
            fs::write(root.join("server/pumpkin.toml"), config(port))?;
            let mut commands = File::create_new(root.join("commands"))?;
            let transcript = File::create_new(root.join("history.jsonl"))?;
            writeln!(commands, "pumpkin")?;
            drop(listener);
            let clock = Instant::now();
            let origin = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
            let server = Owned::launch(&root, &exe, "pumpkin", &[])?;
            let id = Identity {
                run,
                plan,
                port,
                server_pid: server.child.id(),
                started_unix_us: i64::try_from(origin.as_micros())?,
                artifacts,
            };
            fs::write(root.join("identity.json"), serde_json::to_vec(&id)?)?;
            let mut live = Self {
                root: root.clone(),
                id,
                server,
                client,
                players: vec![],
                clock,
                transcript,
                commands,
                history: History::default(),
            };
            for step in Step::startup(port) {
                live.perform(step)?;
            }
            Ok(live)
        };
        init().inspect_err(|e| failure(&root, e))
    }
    fn log(&self) -> Result<String> {
        text(&self.root.join("server.log"))
    }
    fn now(&self) -> u64 {
        self.clock.elapsed().as_micros() as u64
    }
    fn active(&mut self) -> Result<()> {
        self.server.alive()?;
        for p in &mut self.players {
            p.alive()?;
        }
        Ok(())
    }
    fn perform(&mut self, step: Step) -> Result<bool> {
        self.execute(&step)
            .wrap_err_with(|| format!("during {}", step.command))
    }
    // Observe both clients on each pass. Waiting for the first child in isolation
    // would erase the second child's lower bound and could conceal an early exit.
    fn completions(
        &mut self,
        before: usize,
        started: u64,
        deadline: Instant,
    ) -> Result<Vec<Process>> {
        let mut prior = started;
        let mut leaves = vec![None; self.players.len()];
        let mut exits = vec![None; self.players.len()];
        loop {
            self.server.alive()?;
            ensure!(Instant::now() < deadline, "player completion timeout");
            let lower = self.now();
            let log = self.log()?;
            let observed = self.now();
            for (i, client) in self.players.iter_mut().enumerate() {
                if leaves[i].is_none()
                    && let Some(offset) = departure(&log, before, client.name)?
                {
                    leaves[i] = Some((
                        Window {
                            earliest_us: prior,
                            observed_us: observed,
                        },
                        offset,
                    ));
                }
                if exits[i].is_none()
                    && let Some(status) = client.child.try_wait()?
                {
                    ensure!(status.success(), "{} exited {status}", client.name);
                    exits[i] = Some(Window {
                        earliest_us: prior,
                        observed_us: self.clock.elapsed().as_micros() as u64,
                    });
                }
            }
            if leaves.iter().all(Option::is_some) && exits.iter().all(Option::is_some) {
                break;
            }
            prior = lower;
            sleep(Duration::from_millis(10));
        }
        let mut complete = vec![];
        for (i, client) in self.players.drain(..).enumerate() {
            let mut p = client.process(Some(0));
            let (left, offset) = leaves[i].unwrap();
            p.observation = Some(ClientEvent::Close {
                left,
                offset,
                exited: exits[i].unwrap(),
                capture: archive::capture(&self.root, client.name)?,
            });
            complete.push(p);
        }
        Ok(complete)
    }
    fn execute(&mut self, step: &Step) -> Result<bool> {
        if matches!(step.op, Op::Settle) {
            sleep(Duration::from_micros(SETTLE_US));
        }
        self.active()?;
        let (before, started_us) = if matches!(step.op, Op::Start) {
            (0, 0)
        } else {
            if matches!(step.op, Op::Status | Op::Join(_)) {
                archive::effective_config(&self.root, self.id.port)?;
                owns_listener(&self.id)?;
            }
            let log = self.log()?;
            quiet(&log, self.history.end, log.len())?;
            self.history.before(self.now(), step)?;
            writeln!(self.commands, "{}", step.command)?;
            (log.len(), self.now())
        };
        let deadline = self.clock + Duration::from_micros(started_us + step.limit);
        let mut processes = vec![];
        let port = self.id.port.to_string();
        match step.op {
            Op::Start => processes.push(self.server.process(None)),
            Op::Status => {
                let mut status = Owned::launch(
                    &self.root,
                    &executable(&self.client),
                    "status",
                    &["status", &port],
                )?;
                processes.push(status.wait(deadline)?);
                archive::capture(&self.root, "status")?;
            }
            Op::Join(name) => {
                let p = Owned::launch(
                    &self.root,
                    &executable(&self.client),
                    name,
                    &["fixture-hold", &port, name],
                )?;
                processes.push(p.process(None));
                self.players.push(p);
            }
            Op::Finish => {
                processes = self.completions(before, started_us, deadline)?;
            }
            _ => {
                let stdin = self
                    .server
                    .child
                    .stdin
                    .as_mut()
                    .ok_or_else(|| eyre!("server stdin"))?;
                writeln!(stdin, "{}", step.command)?;
                stdin.flush()?;
                if matches!(step.op, Op::Stop) {
                    processes.push(self.server.wait(deadline)?);
                }
            }
        }
        if !matches!(step.op, Op::Status | Op::Stop) {
            let mut last_missing = started_us;
            loop {
                self.active()?;
                let spawned = match step.op {
                    Op::Join(name) => {
                        let lower = self.now();
                        let stderr = text(&self.root.join(format!("{name}.stderr")))?;
                        if stderr == "gateway spawned\n" {
                            processes[0]
                                .observation
                                .get_or_insert(ClientEvent::Spawn(Window {
                                    earliest_us: last_missing,
                                    observed_us: self.now(),
                                }));
                            true
                        } else {
                            ensure!(
                                "gateway spawned\n".starts_with(&stderr)
                                    && processes[0].observation.is_none(),
                                "invalid pre-transfer client output"
                            );
                            last_missing = lower;
                            false
                        }
                    }
                    _ => true,
                };
                if step.observed(&self.log()?, before, self.id.plan.seats())? && spawned {
                    break;
                }
                if Instant::now() >= deadline {
                    ensure!(
                        matches!(step.op, Op::Poll | Op::Obstruction),
                        "response timeout"
                    );
                    break;
                }
                sleep(Duration::from_millis(10));
            }
        }
        let log = self.log()?;
        let finished_us = self.now();
        let response = step.response(&log, before, log.len(), self.id.plan.seats())?;
        let observed = !response.offsets.is_empty();
        let record = Record {
            run: self.id.run.clone(),
            command: step.command.clone(),
            before,
            after: log.len(),
            started_us,
            finished_us,
            response,
            processes,
            saved_sha256: if matches!(step.op, Op::Stop) {
                Some(archive::snapshot(&self.root, &self.id)?)
            } else {
                None
            },
        };
        writeln!(self.transcript, "{}", serde_json::to_string(&record)?)?;
        self.history.check(&self.id, step, &record, &log)?;
        Ok(observed)
    }
    fn geometry(&mut self) -> Result<()> {
        self.perform(Step::force())?;
        for i in 0..60 {
            if self.perform(Step::poll(&self.id, i))? {
                for step in Step::geometry(&self.id) {
                    self.perform(step)?;
                }
                return Ok(());
            }
        }
        bail!("destination never loaded")
    }
    pub fn prepare(mut self) -> Result<Ready> {
        ensure!(
            self.id.plan != Plan::Obstructed,
            "control cannot place players"
        );
        self.geometry().inspect_err(|e| failure(&self.root, e))?;
        Ok(Ready(self))
    }
    pub fn obstruction_control(mut self) -> Result<Value> {
        ensure!(
            self.id.plan == Plan::Obstructed,
            "not an obstruction control"
        );
        self.geometry().inspect_err(|e| failure(&self.root, e))?;
        self.close()
    }
    fn close(mut self) -> Result<Value> {
        self.perform(Step::stop())
            .inspect_err(|e| failure(&self.root, e))?;
        let root = self.root.clone();
        drop(self);
        archive::seal(&root).inspect_err(|e| failure(&root, e))
    }
}
impl Ready {
    /// Consume the verified server and use its original plan exactly once.
    pub fn place_and_close(mut self) -> Result<Value> {
        for step in Step::placement(&self.0.id) {
            self.0
                .perform(step)
                .inspect_err(|e| failure(&self.0.root, e))?;
        }
        self.0.close()
    }
}

fn failure(root: &Path, error: &eyre::Report) {
    if let Ok(mut file) = File::create_new(root.join("failure.json")) {
        let _ = writeln!(file, "{}", json!({"error":format!("{error:#}")}));
    }
}
