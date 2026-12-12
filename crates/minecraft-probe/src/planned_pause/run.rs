use super::*;
use clock::Control;
use database::{Cluster, Snapshot};
use projection::Sample;
use protocol::{Action, Event, Step};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{Receiver, channel};

// Derive both the checked bytes and the exec path from the same open object.
struct Binary(File);
impl Binary {
    fn open(path: PathBuf, expected: &str) -> Result<Self> {
        let binary = Self(File::open(path)?);
        ensure!(digest(binary.path())? == expected, "unregistered binary");
        Ok(binary)
    }
    fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }
}

// The sole producer is the exact child's stdout. Retain all bytes, including late
// lines, independently of what the coordinator admits to the resident.
struct Pipe {
    process: Owned,
    identity: Process,
    started: Stamp,
    rx: Receiver<String>,
    drain: std::thread::JoinHandle<std::io::Result<()>>,
}
impl Pipe {
    fn launch(dir: &Path, name: &str, cmd: &mut Command, started: Stamp) -> Result<Self> {
        let cwd = dir.join(name);
        fs::create_dir(&cwd)?;
        let mut out = File::create_new(dir.join(format!("{name}.jsonl")))?;
        let mut process = Owned::launch(
            cmd.current_dir(&cwd)
                .env("HOME", &cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(File::create_new(dir.join(format!("{name}.stderr")))?),
        )?;
        let identity = Process::read(process.0.id())?;
        let mut src = BufReader::new(process.0.stdout.take().unwrap());
        let (tx, rx) = channel();
        let drain = std::thread::spawn(move || {
            loop {
                let mut line = String::new();
                if src.read_line(&mut line)? == 0 {
                    break;
                }
                out.write_all(line.as_bytes())?;
                let _ = tx.send(line);
            }
            out.sync_all()
        });
        Ok(Self {
            process,
            identity,
            started,
            rx,
            drain,
        })
    }
    fn read(&self, until: u64) -> Result<String> {
        let line = self
            .rx
            .recv_timeout(Duration::from_micros(until.saturating_sub(now()?.mono_us)))?;
        ensure!(line.ends_with('\n'), "partial child line");
        Ok(line)
    }
    fn finish(mut self, until: u64) -> Result<Value> {
        self.process.wait(until)?;
        let exited = now()?;
        self.drain
            .join()
            .map_err(|_| eyre!("pipe capture interrupted"))??;
        ensure!(self.rx.try_recv().is_err(), "unexpected extra output");
        Ok(json!({"exited":exited,"process":self.identity,"status":0}))
    }
}
fn listener(pid: u32, port: u16) -> Result<String> {
    let addr = format!("0100007F:{port:04X}");
    let tcp = fs::read_to_string("/proc/net/tcp")?;
    let mut entries = tcp.lines().filter_map(|s| {
        let cols: Vec<_> = s.split_whitespace().collect();
        (cols.len() > 9 && cols[1] == addr && cols[3] == "0A").then(|| cols[9])
    });
    let inode = entries.next().ok_or_else(|| eyre!("missing listener"))?;
    let target = PathBuf::from(format!("socket:[{inode}]"));
    ensure!(
        entries.next().is_none()
            && fs::read_dir(format!("/proc/{pid}/fd"))?
                .flatten()
                .any(|fd| fs::read_link(fd.path()).is_ok_and(|link| link == target)),
        "foreign socket"
    );
    Ok(inode.into())
}
struct Trial<'a> {
    dir: &'a Path,
    registration: &'a Registration,
    pg: &'a Cluster,
    server: Owned,
    client: Binary,
    identity: Process,
    core: Option<Pipe>,
    player: Option<Pipe>,
    samples: Vec<Sample>,
    prefix: Option<Snapshot>,
    control: Option<Control>,
    events: Vec<Event>,
}
impl Trial<'_> {
    fn log(&self) -> Result<String> {
        Ok(fs::read_to_string(self.dir.join("server.log"))?)
    }
    fn active(&mut self) -> Result<()> {
        self.server.alive()?;
        for p in [&mut self.core, &mut self.player].into_iter().flatten() {
            p.process.alive()?;
        }
        Ok(())
    }
    fn await_reply(&mut self, step: &Step, before: usize, until: u64) -> Result<()> {
        loop {
            self.active()?;
            if step.ready(&self.log()?, before)? {
                break;
            }
            if now()?.mono_us >= until {
                ensure!(step.action == Action::Poll, "server reply timeout");
                break;
            }
            sleep(Duration::from_millis(5));
        }
        Ok(())
    }
    fn action(&mut self, step: &Step, start: Stamp, before: usize) -> Result<Value> {
        let until = start.mono_us + step.limit_ms * 1000;
        let dir = self.dir;
        let r = self.registration;
        let id = &r.id;
        let port = r.port.to_string();
        match step.action {
            Action::Start => {
                self.await_reply(step, before, until)?;
                archive::effective_config(dir, r.port)?;
                save(
                    dir.join("effective.toml"),
                    fs::read(dir.join("server/pumpkin.toml"))?,
                )?;
            }
            Action::Status => {
                let child = Pipe::launch(
                    dir,
                    "status",
                    Command::new(self.client.path())
                        .env_clear()
                        .args(["status", &port]),
                    start,
                )?;
                ensure!(
                    child.read(until)? == "{\"name\":\"26.3\",\"protocol\":777}\n",
                    "wrong server status"
                );
                return child.finish(until);
            }
            Action::Console | Action::Poll => {
                self.server.line(&step.command)?;
                self.await_reply(step, before, until)?;
            }
            Action::Owner(n) => {
                let mut child = Pipe::launch(
                    dir,
                    &format!("core{n}"),
                    Command::new("/proc/self/exe").env_clear().arg("_core"),
                    start,
                )?;
                child.process.line(&canonical(&core::Start {
                    id: id.clone(),
                    epoch: n,
                    dsn: self.pg.dsn.clone(),
                    contracts: env("CONTRACTS")?,
                    contract_sha: string(&r.artifacts["contracts"])?.into(),
                })?)?;
                let ready: Value = serde_json::from_str(&child.read(until)?)?;
                ensure!(
                    ready["ready"] == n && ready["run"] == id.runs[n - 1],
                    "unexpected Core"
                );
                let witness = json!({"process":child.identity,"ready":ready});
                self.core = Some(child);
                return Ok(witness);
            }
            Action::Join(n) => {
                archive::effective_config(dir, r.port)?;
                ensure!(
                    listener(self.identity.pid, r.port)? == self.events[0].listener,
                    "server changed"
                );
                let child = Pipe::launch(
                    dir,
                    &format!("player{n}"),
                    Command::new(self.client.path())
                        .env_clear()
                        .env("EMO_HOME_SCOPE", &id.branch)
                        .env("EMO_HOME_WORLD", &id.world)
                        .args(["_home-audit-read", &port, ACTOR]),
                    start,
                )?;
                let witness = json!({"process":child.identity});
                self.player = Some(child);
                self.await_reply(step, before, until)?;
                let path = dir.join(format!("player{n}.stderr"));
                while fs::read_to_string(&path)? != "gateway spawned\n" {
                    self.active()?;
                    ensure!(now()?.mono_us < until, "no ordinary spawn");
                    sleep(Duration::from_millis(10));
                }
                return Ok(witness);
            }
            Action::Sample(n) => {
                let p = self.player.as_ref().unwrap();
                let login = p.read(until)?;
                let read = p.read(until)?;
                let received = now()?;
                let sample = Sample {
                    child: p.identity.clone(),
                    started: p.started,
                    received,
                    read,
                };
                let obs = sample.observation(id)?;
                ensure!(
                    login == canonical(&json!({"stage":"login_scene","value":obs}))? + "\n",
                    "login_scene and read disagree"
                );
                verify::marker(&obs, n)?;
                let evidence = json!({"received":received,"read_sha":sha(&sample.read),"login_sha":sha(&login)});
                self.samples.push(sample);
                return Ok(evidence);
            }
            Action::Commit(n) => {
                let c = self.core.as_mut().unwrap();
                let sample = &self.samples[n - 1];
                let tick = number(&sample.observation(id)?["frame"]["latest_server_game_tick"])?;
                let begin = self
                    .events
                    .iter()
                    .position(|e| e.step.action == Action::Join(n))
                    .unwrap();
                ensure!(
                    (self.events[begin - 1].tick.unwrap()
                        ..=self.events.last().unwrap().tick.unwrap())
                        .contains(&tick),
                    "unbracketed SetTime"
                );
                c.process.line(&canonical(sample)?)?;
                let ack: Value = serde_json::from_str(&c.read(until)?)?;
                let snap = Snapshot::read(&self.pg.dsn)?;
                core::verify_rows(id, &snap, &self.samples)?;
                if n == 1 {
                    self.prefix = Some(snap.clone());
                } else {
                    ensure!(
                        self.prefix.as_ref() == Some(&snap.prefix()),
                        "changed pause prefix"
                    );
                }
                save(
                    dir.join(format!("revision{}.json", n * 2)),
                    canonical(&snap)?,
                )?;
                return Ok(json!({"ack":ack,"snapshot":snap.fingerprint()?}));
            }
            Action::Leave(_) => {
                let mut p = self.player.take().unwrap();
                p.process.line("done")?;
                ensure!(p.read(until)? == CLOSED, "missing normal closure");
                self.await_reply(step, before, until)?;
                let exit = p.finish(until)?;
                return Ok(exit);
            }
            Action::Exit(n) => {
                let mut c = self.core.take().unwrap();
                c.process.line("\"close\"")?;
                let exit = c.finish(until)?;
                if n == 1 {
                    self.control = Some(Control::pause()?);
                }
                return Ok(exit);
            }
            Action::CheckPrefix => {
                let snap = Snapshot::read(&self.pg.dsn)?;
                ensure!(
                    self.prefix.as_ref() == Some(&snap),
                    "pause changed in absence"
                );
                return Ok(json!({"snapshot":snap.fingerprint()?}));
            }
            Action::Controls => {
                let data = self.control.take().unwrap().resume(true)?;
                save(dir.join("controls.json"), canonical(&data)?)?;
                return Ok(json!({"controls":sha(canonical(&data)?)}));
            }
            Action::Stop => {
                self.server.line("stop")?;
                self.server.wait(until)?;
                return Ok(json!({"status":0}));
            }
        }
        Ok(Value::Null)
    }
    fn execute(mut self, start: Stamp) -> Result<()> {
        let mut history = File::create_new(self.dir.join("history.jsonl"))?;
        let mut commands = File::create_new(self.dir.join("commands"))?;
        let mut loaded = false;
        let mut load_start = None;
        for step in &self.registration.commands {
            if step.action == Action::Poll && loaded {
                continue;
            }
            sleep(Duration::from_millis(step.delay_ms));
            self.active()?;
            ensure!(
                self.identity == Process::read(self.server.0.id())?,
                "server generation changed"
            );
            let before = if step.action == Action::Start {
                0
            } else {
                self.log()?.len()
            };
            let listener_before = if step.action == Action::Stop {
                Some(listener(self.identity.pid, self.registration.port)?)
            } else {
                None
            };
            let started = if step.action == Action::Start {
                start
            } else {
                now()?
            };
            writeln!(commands, "{}", step.command)?;
            commands.sync_data()?;
            let evidence = self
                .action(step, started, before)
                .wrap_err_with(|| step.command.clone())?;
            let log = self.log()?;
            let end = now()?;
            let tick = step.parse(&log, before, log.len())?;
            let listener = match listener_before {
                Some(x) => x,
                None => listener(self.identity.pid, self.registration.port)?,
            };
            let e = Event {
                step: step.clone(),
                start: started,
                end,
                before,
                after: log.len(),
                server: self.identity.clone(),
                listener,
                tick,
                evidence,
            };
            writeln!(history, "{}", canonical(&e)?)?;
            history.sync_data()?;
            ensure!(
                end.since(start)? <= 180_000_000
                    && end.since(started)?
                        <= step.limit_ms * 1000
                            + if step.action == Action::Poll {
                                20_000
                            } else {
                                0
                            },
                "timeout"
            );
            if step.action == Action::Poll {
                let since = *load_start.get_or_insert(started);
                loaded = step.ready(&log, before)?;
                ensure!(end.since(since)? <= 15_000_000, "load exceeded budget");
            } else if load_start.is_some() {
                ensure!(loaded, "unloaded spawn");
            }
            if step.delay_ms > 0 {
                ensure!(
                    tick > self.events.iter().rev().find_map(|e| e.tick),
                    "no world progress"
                );
            }
            if let Some(p) = &self.player {
                ensure!(
                    end.since(p.started)? <= 55_000_000,
                    "player exceeded budget"
                );
            }
            if let Some(prior) = self.events.last() {
                ensure!(prior.listener == e.listener, "changed listener");
                protocol::quiet(&log, prior.after, before)?;
            }
            self.events.push(e);
        }
        protocol::history(self.registration, &self.log()?, &self.events)
    }
}
fn collect(root: &Path, reservation: TcpListener, role: &str) -> Result<()> {
    let dir = root.join("evidence");
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let server = dir.join("server");
    fs::create_dir(&server)?;
    let port = reservation.local_addr()?.port();
    let mut r = Registration {
        id: Identity {
            branch: random()?,
            world: random()?,
            boot: random()?,
            runs: [random()?, random()?],
        },
        role: role.into(),
        port,
        host_boot: fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into(),
        time_namespace: fs::read_link("/proc/self/ns/time")?.display().to_string(),
        commands: vec![],
        artifacts: artifacts(port)?,
    };
    r.commands = protocol::plan(&r);
    r.check()?;
    save(dir.join("registration.json"), canonical(&r)?)?;
    save(dir.join("protocol.md"), PLAN)?;
    save(dir.join("input.toml"), INPUT)?;
    save(dir.join("expanded.toml"), r.config())?;
    save(server.join("pumpkin.toml"), r.config())?;
    let mut pg = Cluster::start(root, false)?;
    save(dir.join("database.json"), canonical(&pg.identity)?)?;
    let log = File::create_new(dir.join("server.log"))?;
    let binary = Binary::open(env("PUMPKIN")?, PUMPKIN)?;
    let client = Binary::open(probe()?, string(&r.artifacts["probe"])?)?;
    drop(reservation);
    let start = now()?;
    let child = Owned::launch(
        Command::new(binary.path())
            .current_dir(&server)
            .env_clear()
            .env("TZ", "UTC0")
            .env("HOME", &server)
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log),
    )?;
    let identity = Process::read(child.0.id())?;
    let trial = Trial {
        dir: &dir,
        registration: &r,
        pg: &pg,
        server: child,
        client,
        identity,
        player: None,
        core: None,
        samples: vec![],
        prefix: None,
        control: None,
        events: vec![],
    };
    let result = trial.execute(start);
    if let Err(e) = result {
        let _ = pg.stop();
        return Err(e);
    }
    let snap = Snapshot::read(&pg.dsn)?;
    ensure!(
        snap == load(dir.join("revision4.json"))?,
        "changed after world shutdown"
    );
    let stopped = pg.stop()?;
    save(dir.join("database-stop.json"), canonical(&stopped)?)?;
    let manifest = archive::manifest(&dir)?;
    save(root.join("receipt.json"), &manifest)?;
    let pin = sha(&manifest);
    println!("retained {} external_sha256={pin}", root.display());
    std::io::stdout().flush()?;
    let status = Command::new("/proc/self/exe")
        .arg("read")
        .arg(root)
        .arg(pin)
        .status()?;
    ensure!(status.success(), "cold read failed");
    Ok(())
}
pub(super) fn acquire(role: &str) -> Result<()> {
    let parent = env("OUTPUT")?;
    ensure!(
        !parent.starts_with(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap()
        ) && !parent.ancestors().any(|d| d.join(".git").exists()),
        "checkout output prohibited"
    );
    let root = parent.join(format!("planned-pause-{role}-{}", random()?));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    println!("one {role} trial {}", root.display());
    let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    collect(&root, reservation, role).inspect_err(|e| {
        let _ = save(root.join("failure.txt"), format!("{e:?}"));
    })
}
