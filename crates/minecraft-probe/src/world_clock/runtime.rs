//! Single-use boot. All polling (including console polling) checks the
//! independent ticker prefix. On error only bounded recovery is attempted.
use super::*;
use native::{Channel, Ledger};
use std::{net::TcpListener, os::unix::net::UnixDatagram, process::Stdio};

const BASE: &str = include_str!("../../fixture/pumpkin.toml");
const BASE_SHA: &str = "8c12f6808ff80b23c44db857c61f63ccd58cf816b7ae24c2d407f9302c668baf";
const NORMALIZED: &str = "b338b0ee1c0820fa42937f8a283c21bda9b101c79eebdd7f2b21804c6091690e";

pub fn config(port: u16) -> Result<String> {
    ensure!(
        port != 0 && hash(BASE.as_bytes()) == BASE_SHA,
        "unregistered server configuration"
    );
    Ok(BASE.replacen("127.0.0.1:25579", &format!("127.0.0.1:{port}"), 1))
}
pub(super) fn effective(dir: &Path, port: u16) -> Result<()> {
    let expanded = text(&dir.join("pumpkin.toml"))?;
    let addr = format!("[networking.java]\nenabled = true\naddress = \"127.0.0.1:{port}\"");
    let normalized = expanded.replacen(
        &addr,
        "[networking.java]\nenabled = true\naddress = \"127.0.0.1:25579\"",
        1,
    );
    ensure!(
        expanded.contains(&addr) && hash(normalized.as_bytes()) == NORMALIZED,
        "effective configuration"
    );
    Ok(())
}
pub(super) fn current(process: &Process, pinned: &File) -> Result<()> {
    let root = PathBuf::from(format!("/proc/{}", process.pid));
    let stat = fs::read_to_string(root.join("stat"))?;
    let fields = stat
        .rsplit_once(')')
        .ok_or_else(|| eyre!("process stat"))?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    let image = fs::metadata(root.join("exe"))?;
    let expected = pinned.metadata()?;
    ensure!(
        fields.len() >= 20
            && !matches!(fields[0], "X" | "Z")
            && fields[1].parse::<u32>()? == process.parent
            && fields[19] == process.start
            && fs::metadata(&root)?.uid() == process.uid
            && (image.dev(), image.ino()) == (expected.dev(), expected.ino()),
        "process or launch image changed"
    );
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub process: Process,
    pub file: save::Key,
    pub socket: Option<u64>,
    pub binding: String,
}
impl Image {
    fn new(
        child: &Owned,
        owner: &Process,
        file: &File,
        image: &str,
        fd: Option<u64>,
        boot: &str,
    ) -> Result<Self> {
        let process = Process::read(child.0.id())?;
        process.child_of(owner, image)?;
        let key = save::key(&file.metadata()?);
        let binding = sha(&(boot, &process, key, fd))?;
        Ok(Self {
            process,
            file: key,
            socket: fd,
            binding,
        })
    }
    fn check(&self, file: &File, fd: i32) -> Result<()> {
        current(&self.process, file)?;
        ensure!(
            self.file == save::key(&file.metadata()?),
            "launch inode or content changed"
        );
        if let Some(inode) = self.socket {
            machine::child_fd(self.process.pid, fd, inode)?;
        }
        let namespaces = |pid: u32| fs::read_link(format!("/proc/{pid}/ns/time"));
        ensure!(
            namespaces(self.process.pid)? == namespaces(std::process::id())?,
            "time namespace"
        );
        Ok(())
    }
    fn audit(&self, owner: &Process, boot: &str, hash: &str, fd: bool) -> Result<()> {
        self.process.child_of(owner, hash)?;
        ensure!(
            self.socket.is_some() == fd
                && self.socket != Some(0)
                && self.binding == sha(&(boot, &self.process, self.file, self.socket))?,
            "launch binding"
        );
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boot {
    pub plan: Plan,
    pub server: Image,
    pub actor: Image,
    pub launch: Stamp,
    pub ready: Sockets,
    pub polls: usize,
    pub player_start: Stamp,
    pub before: Sockets,
    pub permit: Stamp,
    pub connected: Sockets,
    pub checked: Sockets,
    pub ingested: Vec<Stamp>,
    pub actor_exit: Stamp,
    pub separated: Sockets,
    pub stop: Stamp,
    pub exit: Stamp,
    pub eof: bool,
    pub connection: String,
}

pub struct Live<'a> {
    pub dir: PathBuf,
    pub server: Owned,
    player: Option<Owned>,
    channel: Option<Channel>,
    launch: Stamp,
    stopping: bool,
    prior: Option<&'a save::Restore>,
    observed: Option<Ledger>,
    owner: Option<Process>,
    receiving: Option<reception::Arrival>,
}
impl Live<'_> {
    pub fn poll(&mut self) -> Result<()> {
        self.server.alive()?;
        ensure!(
            millis()? <= self.launch.ms + 205000,
            "boot budget reserved for cleanup"
        );
        let mut inspect = |ledger: Option<&Ledger>| -> Result<()> {
            if let Some(receiving) = &mut self.receiving {
                receiving.poll(&self.dir, ledger)?;
                if receiving.exit.is_none() {
                    reception::deadline(
                        receiving.permit,
                        receiving.ingested.first().copied(),
                        Stamp::now()?,
                    )?;
                }
                if let Some(l) = ledger {
                    ensure!(
                        l.accepts
                            .first()
                            .is_none_or(|(at, _)| *at >= receiving.permit.ms),
                        "early native connection"
                    );
                }
            } else if let Some(l) = ledger {
                ensure!(l.accepts.is_empty(), "unregistered early connection");
            }
            Ok(())
        };
        if let (Some(channel), Some(process)) = (&mut self.channel, &self.owner)
            && let Some(l) = channel.drain(process, self.launch.ms, self.prior, false, |l| {
                inspect(Some(l))
            })?
        {
            self.observed = Some(l);
        } else {
            inspect(self.observed.as_ref())?;
        }
        // This runs before the first identity command, before each following
        // command, and while waiting for any response. The actor can finish
        // before the parent is scheduled again.
        if let Some(a) = &mut self.receiving
            && a.exit.is_none()
        {
            let (server, client) = if a.checked.is_none() {
                (
                    text(&self.dir.join("server.log"))?,
                    text(&self.dir.join("actor.log"))?,
                )
            } else {
                (String::new(), String::new())
            };
            let status = self
                .player
                .as_mut()
                .ok_or_else(|| eyre!("lost actor"))?
                .0
                .try_wait()?;
            if status.is_some() {
                // The last write may have raced the poll above. Once the
                // process has exited its ordinary files are settled.
                a.poll(&self.dir, self.observed.as_ref())?;
            }
            let at = Stamp::now()?;
            if let Some(status) = status {
                let exit = reception::Exit {
                    pid: a.pid,
                    code: status.code(),
                    at,
                };
                a.exit = Some(exit);
                write_new(&self.dir.join("actor-exit.json"), &exit)?;
            }
            a.progress(at, &server, &client)?;
            if a.exit.is_some() {
                ensure!(a.ended(&self.dir)?, "truncated actor capture");
            }
        }
        Ok(())
    }
    fn reap(&mut self) -> Result<()> {
        let mut errors = vec![];
        if let Some(c) = self.player.as_mut()
            && let Err(e) = recover(c, "actor", &self.dir, true)
        {
            errors.push(e.to_string());
        }
        let stop_attempted = self.stopping;
        if !stop_attempted && !matches!(self.server.0.try_wait(), Ok(Some(_))) {
            self.stopping = true;
            if let Err(e) = self.write("stop") {
                errors.push(e.to_string());
            }
        }
        if let Err(e) = recover(&mut self.server, "server", &self.dir, stop_attempted) {
            errors.push(e.to_string());
        }
        if let (Some(ch), Some(process)) = (&mut self.channel, &self.owner)
            && !self.dir.join("eof.json").exists()
        {
            let end = ch.poll(process, self.launch.ms, self.prior, true);
            append(
                &self.dir.join("recovery.jsonl"),
                &json!({"observer":end.map(|_|"received_after_failure").map_err(|e|e.to_string())}),
            )?;
        }
        ensure!(errors.is_empty(), "cleanup: {errors:?}");
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn identity_probe(
    dir: &Path,
    server: Owned,
    player: Owned,
    actor: reception::Arrival,
    observed: Option<Ledger>,
) -> Result<()> {
    Live {
        dir: dir.to_owned(),
        server,
        player: Some(player),
        channel: None,
        launch: actor.permit,
        stopping: false,
        prior: None,
        observed,
        owner: None,
        receiving: Some(actor),
    }
    .identity()
}

fn recover(child: &mut Owned, role: &str, dir: &Path, immediate: bool) -> Result<()> {
    if !matches!(child.0.try_wait(), Ok(Some(_))) && (immediate || child.wait(20).is_err()) {
        let _ = child.0.kill();
    }
    let status = child.0.wait()?;
    append(
        &dir.join("reaped.jsonl"),
        &json!({"role":role,"pid":child.0.id(),"code":status.code(),"success":status.success()}),
    )
}

fn socket_snapshot(
    server: &Image,
    file: &File,
    port: u16,
    actor: Option<(&Image, &File)>,
    active: bool,
) -> Result<Sockets> {
    let check = || -> Result<()> {
        server.check(file, 196)?;
        if let Some((a, f)) = actor {
            a.check(f, 197)?;
        }
        Ok(())
    };
    check()?;
    let pid = server.process.pid;
    let actor = actor.map(|(a, _)| a.process.pid);
    let s = if active || actor.is_none() {
        Sockets::read(pid, port, actor)?
    } else {
        Sockets::scan(pid, port, actor)?
    };
    s.validate(pid, port, actor.filter(|_| active))?;
    let tcp = fs::read_to_string("/proc/net/tcp")?;
    for endpoint in &s.rows {
        ensure!(
            tcp.lines().skip(1).any(|l| {
                let words = l.split_whitespace().collect::<Vec<_>>();
                words.len() >= 10
                    && words[1] == endpoint.local
                    && words[2] == endpoint.remote
                    && words[3] == endpoint.state
                    && words[7].parse::<u32>() == Ok(uid())
                    && words[9].parse::<u64>() == Ok(endpoint.inode)
            }),
            "socket uid or generation"
        );
    }
    check()?;
    Ok(s)
}

pub fn image_path(plan: &Plan, root: &Path) -> Result<PathBuf> {
    if plan.measured() {
        Ok(root.join("pumpkin"))
    } else {
        setting("CONTROL")
    }
}
pub fn expected<'a>(plan: &Plan, build: &'a Value) -> Result<&'a str> {
    if plan.measured() {
        build["instrumented_sha256"]
            .as_str()
            .ok_or_else(|| eyre!("instrumented hash"))
    } else {
        Ok(CONTROL)
    }
}

pub fn launch(
    root: &Path,
    r: &Registration,
    build: &Value,
    plan: &Plan,
    listener: TcpListener,
    prior: Option<&save::Restore>,
) -> Result<()> {
    let dir = root.join(&plan.case);
    let cwd = plan.cwd(root);
    mkdir(&dir)?;
    ensure!(
        listener.local_addr()?.port() == plan.port && plan.restore() == prior.is_some(),
        "wrong world launch"
    );
    let server_file = File::open(image_path(plan, root)?)?;
    let probe = File::open(probe_path()?)?;
    let server_sha = expected(plan, build)?;
    ensure!(
        digest(&machine::image(&server_file))? == server_sha
            && digest(&machine::image(&probe))? == r.probe,
        "launch hash"
    );
    if let Some(prior) = prior {
        let tree = save::tree(&cwd)?;
        ensure!(sha(&tree)? == prior.seal, "save changed before reopen");
        write_new(&dir.join("reopen.json"), &tree)?;
        effective(&cwd, plan.port)?;
    } else {
        mkdir(&cwd)?;
        File::create_new(cwd.join("pumpkin.toml"))?.write_all(config(plan.port)?.as_bytes())?;
    }
    let input = text(&cwd.join("pumpkin.toml"))?;
    File::create_new(dir.join("input.toml"))?.write_all(input.as_bytes())?;
    let log = File::create_new(dir.join("server.log"))?;
    let mut command = Owned::command(&machine::image(&server_file), &cwd);
    command
        .stdin(Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log);
    let (channel, end) = if plan.measured() {
        let (ch, end) = Channel::open(&dir)?;
        (Some(ch), Some(end))
    } else {
        (None, None)
    };
    let observer = end.as_ref().map(machine::endpoint_id).transpose()?;
    drop(listener);
    let launch = Stamp::now()?;
    let server = Owned::launch(&mut command, end.as_ref().map(|fd| (fd, 196)))?;
    drop(end);
    let mut live = Live {
        dir: dir.clone(),
        server,
        player: None,
        channel,
        launch,
        stopping: false,
        prior,
        observed: None,
        owner: None,
        receiving: None,
    };
    let result = (|| -> Result<Boot> {
        let server = Image::new(
            &live.server,
            &r.owner,
            &server_file,
            server_sha,
            observer,
            &plan.boot,
        )?;
        server.check(&server_file, 196)?;
        live.owner = Some(server.process.clone());
        write_new(&dir.join("server.json"), &(launch, &server))?;
        live.wait(&console::ready(plan.port), launch.ms + 25000)?;
        while plan.measured() && live.observed.is_none() {
            live.poll()?;
            ensure!(millis()? <= launch.ms + 25000, "ticker never started");
            sleep(Duration::from_millis(10));
        }
        effective(&cwd, plan.port)?;
        console::startup(&cwd, plan.restore())?;
        let ready = socket_snapshot(&server, &server_file, plan.port, None, false)?;
        ensure!(
            ready.stamp_ms <= launch.ms + 25000,
            "late listener snapshot"
        );
        write_new(&dir.join("ready.json"), &ready)?;
        let polls = live.prepare(plan)?;
        let room = dir.join("actor");
        mkdir(&room)?;
        let (parent, gate) = UnixDatagram::pair()?;
        parent.set_write_timeout(Some(Duration::from_millis(500)))?;
        let authority = machine::endpoint_id(&gate)?;
        let trace = dir.join("actor.jsonl");
        let err = dir.join("actor.log");
        let mut cmd = Owned::command(&machine::image(&probe), &room);
        cmd.args(["_world-clock", &plan.port.to_string(), ACTOR])
            .stdout(File::create_new(&trace)?)
            .stderr(File::create_new(&err)?);
        live.poll()?;
        let player_start = Stamp::now()?;
        live.player = Some(Owned::launch(&mut cmd, Some((&gate, 197)))?);
        drop(gate);
        let actor = Image::new(
            live.player.as_ref().ok_or_else(|| eyre!("player"))?,
            &r.owner,
            &probe,
            &r.probe,
            Some(authority),
            &plan.source,
        )?;
        let endpoints = |active| {
            socket_snapshot(
                &server,
                &server_file,
                plan.port,
                Some((&actor, &probe)),
                active,
            )
        };
        let before = endpoints(false)?;
        effective(&cwd, plan.port)?;
        console::startup(&cwd, plan.restore())?;
        write_new(&dir.join("waiting.json"), &(player_start, &actor, &before))?;
        live.poll()?;
        let permit = Stamp::now()?;
        live.receiving = Some(reception::Arrival::new(actor.process.pid, permit));
        ensure!(
            parent.send(&plan.port.to_be_bytes())? == 2,
            "actor launch permission"
        );
        let mut connected = None;
        let mut checked = None;
        let actor_exit = loop {
            live.poll()?;
            let now = millis()?;
            if connected.is_none() && text(&err)?.contains("gateway spawned\n") {
                live.wait(&format!("{ACTOR} joined the game"), now + 3000)?;
                let open = endpoints(true)?;
                let peer = open
                    .validate(server.process.pid, plan.port, Some(actor.process.pid))?
                    .1;
                write_new(&dir.join("joined.json"), &(permit, &open))?;
                live.receiving
                    .as_mut()
                    .ok_or_else(|| eyre!("not permitted"))?
                    .connected = Some((peer, open.stamp_ms));
                live.poll()?;
                connected = Some(open);
            }
            if checked.is_none()
                && live
                    .receiving
                    .as_ref()
                    .is_some_and(reception::Arrival::ready)
            {
                ensure!(connected.is_some(), "premature sample");
                live.identity()?;
                live.poll()?;
                let active = endpoints(true)?;
                let joined = connected.as_ref().ok_or_else(|| eyre!("no connection"))?;
                ensure!(
                    active.rows.iter().all(|s| joined.rows.contains(s)),
                    "active socket changed"
                );
                write_new(&dir.join("checked.json"), &active)?;
                live.receiving
                    .as_mut()
                    .ok_or_else(|| eyre!("not permitted"))?
                    .checked = Some(active.stamp_ms);
                live.poll()?;
                checked = Some(active);
            }
            if let Some(exit) = live.receiving.as_ref().and_then(|a| a.exit) {
                break exit.at;
            }
            sleep(Duration::from_millis(8));
        };
        let connected = connected.ok_or_else(|| eyre!("no connection"))?;
        let checked = checked.ok_or_else(|| eyre!("no actor check"))?;
        live.wait(&format!("{ACTOR} left the game"), actor_exit.ms + 3000)?;
        while live.observed.as_ref().is_some_and(|l| l.leave == 0) {
            live.poll()?;
            ensure!(millis()? <= actor_exit.ms + 3000, "leave evidence missing");
            sleep(Duration::from_millis(10));
        }
        let separated = socket_snapshot(&server, &server_file, plan.port, None, false)?;
        effective(&cwd, plan.port)?;
        live.poll()?;
        let reception = live
            .receiving
            .as_ref()
            .ok_or_else(|| eyre!("no receipts"))?;
        let ingested = reception.ingested.clone();
        reception::cuts(
            &reception.pages,
            &ingested,
            actor.process.pid,
            permit,
            actor_exit,
            live.observed.as_ref(),
        )?;
        let stop = Stamp::now()?;
        live.stopping = true;
        live.write("stop")?;
        live.server.wait(20)?;
        let exit = Stamp::now()?;
        if let Some(ch) = &mut live.channel {
            ch.poll(&server.process, launch.ms, prior, true)?;
            write_new(&dir.join("eof.json"), &server.binding)?;
        }
        let connection = sha(&(plan, &server, &actor, &connected, &checked))?;
        Ok(Boot {
            plan: plan.clone(),
            server,
            actor,
            launch,
            ready,
            polls,
            player_start,
            before,
            permit,
            connected,
            checked,
            ingested,
            actor_exit,
            separated,
            stop,
            exit,
            eof: plan.measured(),
            connection,
        })
    })();
    // Capture the decision boundary before stop or recovery can add events.
    let recorded = if let Err(e) = &result {
        interruption::halt(
            root,
            plan,
            e,
            live.receiving.as_ref(),
            live.channel.as_ref().map_or(0, Channel::count),
            live.stopping,
            live.server.0.id(),
        )
    } else {
        Ok(())
    };
    let reaped = live.reap();
    if let Err(e) = &reaped {
        append(
            &dir.join("cleanup-errors.jsonl"),
            &json!({"at":Stamp::now()?,"cause":format!("{e:#}")}),
        )?;
    }
    recorded?;
    let boot = result?;
    write_new(&dir.join("boot.json"), &boot)?;
    reaped?;
    let sealed = save::seal(&cwd, &dir.join("copy"))?;
    write_new(&dir.join("save.json"), &sealed)?;
    Ok(())
}

// The test build enables Azalea tracing. A clean close may print one INFO line,
// without a kick reason. It is not a substitute for the process or session checks.
fn client_log(stderr: &str) -> bool {
    let Some(rest) = stderr.strip_prefix("gateway spawned\n") else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some((time,body))=rest.strip_prefix("\x1b[2m").and_then(|s|s.split_once(
        "\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mazalea_client::plugins::disconnect\x1b[0m\x1b[2m:\x1b[0m A client "
    )) else{return false};
    let Some((index, generation)) = body
        .strip_suffix(" was disconnected\n")
        .and_then(|s| s.split_once('v'))
    else {
        return false;
    };
    time.ends_with('Z')
        && chrono::DateTime::parse_from_rfc3339(time).is_ok()
        && [index, generation].iter().all(|s| {
            !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u32>().is_ok()
        })
}

impl Boot {
    pub fn check(&self, r: &Registration, build: &Value, plan: &Plan) -> Result<String> {
        ensure!(self.plan == *plan, "unregistered identity or generation");
        self.server.audit(
            &r.owner,
            &plan.boot,
            expected(plan, build)?,
            plan.measured(),
        )?;
        self.actor.audit(&r.owner, &plan.source, &r.probe, true)?;
        let server = self.server.process.pid;
        let actor = self.actor.process.pid;
        ensure!(
            self.eof == plan.measured()
                && self.actor.socket != self.server.socket
                && actor != server
                && self.ingested.len() == 3,
            "observer or actor provenance"
        );
        range(self.launch, self.exit, 240000)?;
        range(self.launch, self.player_start, 240000)?;
        range(self.player_start, self.permit, 18000)?;
        range(self.permit, self.ingested[0], 18000)?;
        reception::deadline(self.permit, Some(self.ingested[0]), self.actor_exit)?;
        range(self.actor_exit, self.stop, 12000)?;
        range(self.stop, self.exit, 20000)?;
        let listener = self.ready.validate(server, plan.port, None)?.0;
        let none = (listener, String::new());
        let (inode, peer) = self.connected.validate(server, plan.port, Some(actor))?;
        ensure!(
            self.before.validate(server, plan.port, None)? == none
                && self.separated.validate(server, plan.port, None)? == none
                && self.checked.validate(server, plan.port, Some(actor))? == (inode, peer.clone())
                && inode == listener
                && self
                    .checked
                    .rows
                    .iter()
                    .all(|s| self.connected.rows.contains(s)),
            "listener or active socket identity"
        );
        ensure!(
            self.launch.ms <= self.ready.stamp_ms
                && self.ready.stamp_ms <= self.launch.ms + 25000
                && self.ready.stamp_ms <= self.player_start.ms
                && (self.player_start.ms..=self.permit.ms).contains(&self.before.stamp_ms)
                && (self.permit.ms..=self.ingested[0].ms).contains(&self.connected.stamp_ms)
                && (self.ingested[0].ms..=self.actor_exit.ms).contains(&self.checked.stamp_ms)
                && (self.actor_exit.ms..=self.stop.ms).contains(&self.separated.stamp_ms),
            "socket custody chronology"
        );
        ensure!(
            self.connection
                == sha(&(
                    plan,
                    &self.server,
                    &self.actor,
                    &self.connected,
                    &self.checked
                ))?,
            "connection generation"
        );
        Ok(peer)
    }
    pub fn originals(&self, dir: &Path) -> Result<Vec<own::Page>> {
        let b = &self.plan;
        let copy = dir.join("copy");
        effective(&copy, b.port)?;
        let input = if b.restore() {
            text(&copy.join("pumpkin.toml"))?
        } else {
            config(b.port)?
        };
        ensure!(
            text(&dir.join("input.toml"))? == input,
            "startup configuration"
        );
        same(&dir.join("server.json"), &(self.launch, &self.server))?;
        same(&dir.join("ready.json"), &self.ready)?;
        same(
            &dir.join("waiting.json"),
            &(self.player_start, &self.actor, &self.before),
        )?;
        same(&dir.join("joined.json"), &(self.permit, &self.connected))?;
        same(&dir.join("checked.json"), &self.checked)?;
        same(
            &dir.join("actor-exit.json"),
            &reception::Exit {
                pid: self.actor.process.pid,
                code: Some(0),
                at: self.actor_exit,
            },
        )?;
        if b.measured() {
            same(&dir.join("eof.json"), &self.server.binding)?;
        } else {
            ensure!(
                !dir.join("observer.jsonl").try_exists()? && !dir.join("eof.json").try_exists()?,
                "control has native evidence"
            );
        }
        ensure!(
            !dir.join("observer-rejected.bin").try_exists()?
                && !dir.join("actor/over-limit.json").try_exists()?
                && !dir.join("cleanup-errors.jsonl").try_exists()?
                && !dir.join("recovery.jsonl").try_exists()?,
            "failed acquisition evidence"
        );
        let reaped: Vec<Value> = rows(&dir.join("reaped.jsonl"))?;
        ensure!(
            reaped
                == [
                    ("actor", self.actor.process.pid),
                    ("server", self.server.process.pid)
                ]
                .map(|(role, pid)| json!({"role":role,"pid":pid,"code":0,"success":true})),
            "child exit status"
        );
        console::check(dir, b, self)?;
        ensure!(
            client_log(&text(&dir.join("actor.log"))?),
            "player close log"
        );
        let input = text(&dir.join("actor.jsonl"))?;
        let lines = input.split_inclusive('\n').collect::<Vec<_>>();
        ensure!(
            input.ends_with('\n')
                && lines.len() == 4
                && unique::decode::<Value>(lines[0].as_bytes())?
                    == json!({"name":"26.3","protocol":777}),
            "Java 26.3/777 status or page count"
        );
        let marks: Vec<(Stamp, String)> = rows(&dir.join("arrivals.jsonl"))?;
        ensure!(
            marks.len() == 3 && self.ingested.len() == 3,
            "missing arrival"
        );
        let mut pages = Vec::new();
        for (i, line) in lines[1..].iter().enumerate() {
            ensure!(
                marks[i] == (self.ingested[i], hash(line.as_bytes())),
                "actor arrival digest"
            );
            pages.push(unique::decode(line.as_bytes())?);
        }
        reception::complete_journal(dir, &pages)?;
        Ok(pages)
    }
}
