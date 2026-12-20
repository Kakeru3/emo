//! 監督だけが扱う事前配置、端点、二人分の数量と保存世界。
//! コマンド列の生成器を実行時と保存ログの再検査で共有する。
use super::*;
use azalea::{account::Account, protocol::simdnbt::owned};
use std::process::Stdio;

const BASE: &str = include_str!("../../fixture/pumpkin.toml");
const DIM: &str = "execute in minecraft:overworld";
fn config(port: u16) -> Result<String> {
    ensure!(
        port >= 1024 && hash(BASE.as_bytes()) == BASE_SHA,
        "unregistered configuration"
    );
    Ok(BASE.replacen("127.0.0.1:25579", &format!("127.0.0.1:{port}"), 1))
}
fn effective(path: &Path, port: u16) -> Result<()> {
    let text = String::from_utf8(raw(&path.join("server/pumpkin.toml"))?)?;
    let addr = format!("[networking.java]\nenabled = true\naddress = \"127.0.0.1:{port}\"");
    ensure!(
        text.contains(&addr)
            && hash(
                text.replacen(
                    &addr,
                    "[networking.java]\nenabled = true\naddress = \"127.0.0.1:25579\"",
                    1
                )
                .as_bytes()
            ) == NORMALIZED
            && raw(&path.join("registered.toml"))? == config(port)?.as_bytes(),
        "effective configuration"
    );
    Ok(())
}
pub(super) fn fixed_server(path: &Path) -> Result<()> {
    let m = path.symlink_metadata()?;
    ensure!(
        path.canonicalize()? == path
            && m.is_file()
            && m.mode() & 0o022 == 0
            && (m.uid() == 0 || m.uid() == unsafe { libc::geteuid() })
            && digest(path)? == SERVER,
        "fixed Pumpkin image"
    );
    Ok(())
}
fn start_line(port: u16) -> String {
    format!("Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}")
}
fn words(name: &str) -> [i32; 4] {
    let id = Account::offline(name).uuid();
    std::array::from_fn(|i| i32::from_be_bytes(id.as_bytes()[4 * i..4 * i + 4].try_into().unwrap()))
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    command: String,
    line: String,
}
impl Step {
    fn new(command: impl Into<String>, line: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            line: line.into(),
        }
    }
    fn check(name: &str, key: &str, value: &str) -> Self {
        Self::new(
            format!("data get entity {name} {key}"),
            format!("{name} has the following entity data: {value}"),
        )
    }
    fn count(&self, log: &str) -> usize {
        log.lines()
            .filter(|l| {
                if self.line.starts_with("[Server]") || self.command.starts_with("clear ") {
                    l.ends_with(&self.line)
                } else {
                    *l == self.line
                }
            })
            .count()
    }
}
fn force() -> Step {
    Step::new(
        format!("{DIM} run forceload add 0 0"),
        "Marked chunk [0, 0] in minecraft:overworld to be force loaded",
    )
}
fn poll(l: &Life, i: usize) -> Step {
    let t = format!("transfer_{}_loaded_{i}", l.boot);
    Step::new(
        format!("{DIM} if loaded 8 199 5 run say {t}"),
        format!("[Server] {t}"),
    )
}
fn geometry(l: &Life) -> Vec<Step> {
    let mut steps = vec![Step::new(
        format!("{DIM} run fill 1 199 1 15 199 15 stone"),
        "Successfully filled 225 block(s)",
    )];
    for x in [5, 9] {
        steps.push(Step::new(
            format!("{DIM} run fill {x} 200 4 {x} 201 6 stone"),
            "Successfully filled 6 block(s)",
        ));
    }
    for (x, z) in [(8, 8), (8, 5), (6, 5), (5, 5), (9, 5)] {
        for y in [199, 200, 201] {
            let kind = if y == 199 || x == 5 || x == 9 {
                "stone"
            } else {
                "air"
            };
            let t = format!("transfer_{}_{x}_{y}_{z}", l.boot);
            steps.push(Step::new(
                format!("{DIM} if block {x} {y} {z} minecraft:{kind} run say {t}"),
                format!("[Server] {t}"),
            ));
        }
    }
    steps.push(Step::new(
        format!("{DIM} run setworldspawn 8 200 8"),
        "Set the world spawn point to 8, 200, 8 [0]",
    ));
    steps
}
fn at_seat(name: &str) -> String {
    format!("[{}.5d, 200d, 5.5d]", if name == ACTOR { 8 } else { 6 })
}
fn inspect(name: &str, position: &str) -> Vec<Step> {
    let [a, b, c, d] = words(name);
    vec![
        Step::check(name, "UUID", &format!("[I; {a}, {b}, {c}, {d}]")),
        Step::check(name, "Pos", position),
        Step::check(name, "OnGround", "1b"),
        Step::check(name, "Health", "20f"),
        Step::check(name, "playerGameType", "0"),
    ]
}
fn placement(name: &str, fresh: bool) -> Vec<Step> {
    let mut steps = vec![];
    if !fresh {
        steps.extend(inspect(name, "[8.5d, 200d, 8.5d]"));
        steps.push(Step::check(name, "Inventory", "[]"));
        let x = if name == ACTOR { 8 } else { 6 };
        steps.push(Step::new(
            format!("tp {name} {x}.5 200 5.5"),
            format!("Teleported {name} to {x}.5, 200, 5.5"),
        ));
    }
    steps.extend(inspect(name, &at_seat(name)));
    steps
}
fn balances(before: bool) -> Vec<Step> {
    let mut steps = vec![];
    if before {
        steps.push(Step::new(
            format!("give {ACTOR} apple 2"),
            format!("Gave 2 [Apple] to {ACTOR}"),
        ));
    }
    for name in [ACTOR, OTHER] {
        steps.extend(inspect(name, &at_seat(name)));
        let count = if before {
            if name == ACTOR { 2 } else { 0 }
        } else {
            1
        };
        let line = if count == 0 {
            format!("No items were found on player {name}")
        } else {
            format!("Found {count} matching item(s) on player {name}")
        };
        steps.push(Step::new(format!("clear {name} minecraft:apple 0"), line));
    }
    steps
}
fn saved(dir: &Path) -> Result<()> {
    let users: Value = unique::decode(&raw(&dir.join("server/data/usercache.json"))?)?;
    let users = users.as_array().ok_or_else(|| eyre!("user cache"))?;
    ensure!(users.len() == 2, "user count");
    for name in [ACTOR, OTHER] {
        let uid = events::uuid(name);
        ensure!(
            users
                .iter()
                .filter(|u| u["name"] == name && u["uuid"] == uid)
                .count()
                == 1,
            "saved player"
        );
        let body = raw(&dir.join(format!("server/world/players/data/{uid}.dat")))?;
        let mut buf = vec![];
        let mut decoder = flate2::bufread::GzDecoder::new(body.as_slice());
        decoder.by_ref().take(1048577).read_to_end(&mut buf)?;
        ensure!(
            buf.len() <= 1048576 && decoder.into_inner().is_empty(),
            "saved NBT length"
        );
        let mut cursor = std::io::Cursor::new(buf.as_slice());
        let owned::Nbt::Some(nbt) = owned::read(&mut cursor)? else {
            bail!("empty saved NBT")
        };
        let items = nbt
            .list("Inventory")
            .and_then(|s| s.compounds())
            .ok_or_else(|| eyre!("saved inventory"))?;
        let mut unique = BTreeSet::new();
        ensure!(
            cursor.position() == buf.len() as u64
                && nbt.iter().all(|(k, _)| unique.insert(k.to_str()))
                && nbt.int_array("UUID") == Some(words(name).as_slice())
                && nbt.float("Health") == Some(20.)
                && nbt.short("DeathTime") == Some(0)
                && nbt.int("playerGameType") == Some(0)
                && nbt.byte("OnGround") == Some(1)
                && nbt.list("Pos").and_then(owned::NbtList::doubles)
                    == Some(events::seat(name == ACTOR).to_vec())
                && items.len() == 1
                && items[0].byte("Slot") == Some(0)
                && items[0].int("count") == Some(1)
                && items[0].string("id").is_some_and(|v| v.to_str() == APPLE)
                && items[0]
                    .compound("components")
                    .is_some_and(|v| v.iter().next().is_none()),
            "saved ordinary player state"
        );
        let mut fields = BTreeSet::new();
        ensure!(
            items[0].iter().all(|(k, _)| fields.insert(k.to_str())),
            "duplicate item field"
        );
    }
    Ok(())
}

fn endpoints(scan: &Sockets, server: u32, port: u16, players: &[u32]) -> Result<u64> {
    ensure!(
        players.len() <= 2
            && scan.rows.len() == 1 + players.len() * 2
            && scan
                .rows
                .iter()
                .map(|s| s.inode)
                .collect::<BTreeSet<_>>()
                .len()
                == scan.rows.len(),
        "endpoint count or inode"
    );
    if players.len() < 2 {
        return Ok(scan.validate(server, port, players.first().copied())?.0);
    }
    let mut peers = BTreeSet::new();
    let mut listener = None;
    for &actor in players {
        let client = scan
            .rows
            .iter()
            .find(|s| s.owner == Some(actor) && s.state == "01")
            .ok_or_else(|| eyre!("missing client"))?;
        let mut view = scan.clone();
        view.rows.retain(|s| {
            s.owner == Some(actor)
                || s.state == "0A"
                || (s.owner == Some(server) && s.remote == client.local)
        });
        let (id, local) = view.validate(server, port, Some(actor))?;
        ensure!(
            peers.insert(local) && listener.is_none_or(|v| v == id),
            "overlapping participant sockets"
        );
        listener = Some(id);
    }
    listener.ok_or_else(|| eyre!("listener"))
}
fn scan(server: u32, port: u16, players: &[u32]) -> Result<Sockets> {
    if players.len() < 2 {
        return Sockets::read(server, port, players.first().copied());
    }
    let mut s = Sockets::scan(server, port, players.first().copied())?;
    if let [_, second] = players {
        let other = Sockets::scan(server, port, Some(*second))?;
        ensure!(
            s.rows.len() == 4
                && other.rows.len() == 4
                && s.rows
                    .iter()
                    .filter(|r| r.owner == Some(server))
                    .all(|r| other.rows.contains(r)),
            "moving server sockets"
        );
        s.rows.push(
            other
                .rows
                .iter()
                .find(|r| r.owner == Some(*second))
                .ok_or_else(|| eyre!("second player socket"))?
                .clone(),
        );
    }
    endpoints(&s, server, port, players)?;
    Ok(s)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Record {
    command: String,
    start: u64,
    end: u64,
    from: usize,
    to: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    at: u64,
    players: Vec<u32>,
    sockets: Sockets,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Transcript {
    server: Process,
    image: (u64, u64),
    started: u64,
    ready: u64,
    polls: usize,
    commands: Vec<Record>,
    checkpoints: Vec<Checkpoint>,
    stop: u64,
    ended: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Survey {
    Synthetic {
        source: String,
        balances: [[i32; 2]; 3],
        saved: [i32; 2],
        mark: String,
    },
    Physical(Transcript),
}
impl Survey {
    pub fn give_start(&self) -> Result<Option<u64>> {
        let Self::Physical(record) = self else {
            return Ok(None);
        };
        let expected = format!("give {ACTOR} apple 2");
        let mut commands = record.commands.iter().filter(|row| row.command == expected);
        let start = commands
            .next()
            .ok_or_else(|| eyre!("missing initial grant"))?
            .start;
        ensure!(
            start > 0 && commands.next().is_none(),
            "invalid initial grant"
        );
        Ok(Some(start))
    }
    pub fn check(&self, mode: Mode) -> Result<()> {
        match (self, mode) {
            (
                Self::Synthetic {
                    source,
                    balances,
                    saved,
                    ..
                },
                Mode::Synthetic,
            ) => {
                ensure!(
                    matches!(source.as_str(), "local_drop" | "external_change")
                        && *balances == [[2, 0], [1, 1], [1, 1]]
                        && *saved == [1, 1],
                    "synthetic balances"
                );
                Ok(())
            }
            (Self::Physical(_), Mode::Physical) => Ok(()),
            _ => bail!("mixed acquisition sources"),
        }
    }
}
pub(super) struct Stage {
    server: Owned,
    port: u16,
    dir: PathBuf,
    record: Transcript,
    actors: Vec<u32>,
}
impl Stage {
    fn log(&self) -> Result<String> {
        Ok(String::from_utf8(raw(&self.dir.join("server.log"))?)?)
    }
    fn wait(&mut self, from: usize, text: &str, secs: u64) -> Result<()> {
        let end = timing::bound(until(now()?, secs * SECONDS)?)?;
        loop {
            self.server.alive()?;
            if self.log()?.get(from..).is_some_and(|v| v.contains(text)) {
                return Ok(());
            }
            ensure!(now()? < end, "server wait for {text}");
            sleep(Duration::from_millis(15))
        }
    }
    fn command(&mut self, s: Step, polling: bool) -> Result<bool> {
        timing::proceed()?;
        self.server.alive()?;
        let from = self.log()?.len();
        let start = now()?;
        let input = self
            .server
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("server input"))?;
        writeln!(input, "{}", s.command)?;
        input.flush()?;
        let deadline = timing::bound(until(start, if polling { 250 * MS } else { 3 * SECONDS })?)?;
        loop {
            self.server.alive()?;
            let output = self.log()?;
            let line = output
                .get(from..)
                .ok_or_else(|| eyre!("server log changed"))?;
            let n = s.count(line);
            let end = now()?;
            ensure!(
                n <= 1 && (end < deadline || (polling && n == 0)),
                "console response {}",
                s.command
            );
            if n == 1 || end >= deadline {
                self.record.commands.push(Record {
                    start,
                    end,
                    command: s.command,
                    from,
                    to: output.len(),
                });
                return Ok(n == 1);
            }
            sleep(Duration::from_millis(8));
        }
    }
    fn commands(&mut self, steps: Vec<Step>) -> Result<()> {
        for step in steps {
            let place = step.command.starts_with("tp ");
            self.command(step, false)?;
            if place {
                sleep(Duration::from_millis(1250))
            }
        }
        Ok(())
    }
    fn checkpoint(&mut self) -> Result<()> {
        timing::proceed()?;
        let id = &self.record.server;
        ensure!(
            self.server.0.id() == id.pid
                && image(id.pid)? == self.record.image
                && Process::read(id.pid)? == *id,
            "server replaced"
        );
        effective(&self.dir, self.port)?;
        let sockets = scan(id.pid, self.port, &self.actors)?;
        let check = Checkpoint {
            at: now()?,
            players: self.actors.clone(),
            sockets,
        };
        if let Some(old) = self.record.checkpoints.last() {
            continuity(old, &check, id.pid, self.port)?;
        }
        self.record.checkpoints.push(check);
        Ok(())
    }
    pub fn start(dir: &Path, l: &Life, owner: &Process, server: &Path, port: u16) -> Result<Self> {
        ensure!(l.mode == Mode::Physical, "physical registration required");
        fixed_server(server)?;
        let exe = File::open(server)?;
        ensure!(digest(&machine::image(&exe))? == SERVER, "launch digest");
        let cwd = dir.join("server");
        mkdir(&cwd)?;
        let cfg = config(port)?;
        save(&dir.join("registered.toml"), cfg.as_bytes())?;
        save(&cwd.join("pumpkin.toml"), cfg.as_bytes())?;
        let log = File::create_new(dir.join("server.log"))?;
        let mut cmd = Owned::command(&machine::image(&exe), &cwd);
        cmd.stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log);
        let started = now()?;
        let owned = Owned::launch(&mut cmd, None)?;
        let pid = owned.0.id();
        let process = Process::read(pid)?;
        process.child_of(owner, SERVER)?;
        let expected = (exe.metadata()?.dev(), exe.metadata()?.ino());
        let record = Transcript {
            server: process,
            image: expected,
            started,
            ready: 0,
            polls: 0,
            commands: vec![],
            checkpoints: vec![],
            stop: 0,
            ended: 0,
        };
        let mut scene = Self {
            server: owned,
            port,
            dir: dir.to_owned(),
            record,
            actors: vec![],
        };
        scene.wait(0, &start_line(port), 25)?;
        scene.record.ready = now()?;
        ensure!(
            scene.record.ready < until(started, 25 * SECONDS)?,
            "startup limit"
        );
        scene.checkpoint()?;
        scene.command(force(), false)?;
        for i in 0..60 {
            if scene.command(poll(l, i), true)? {
                scene.record.polls = i + 1;
                scene.commands(geometry(l))?;
                return Ok(scene);
            }
        }
        bail!("chunk not loaded")
    }
    pub fn join(&mut self, worker: &mut Worker, fresh: bool) -> Result<()> {
        let name = if worker.id.role == Role::Gateway {
            ACTOR
        } else {
            OTHER
        };
        self.checkpoint()?;
        let offset = self.log()?.len();
        let pid = worker.id.process.pid;
        ensure!(
            image(pid)? == worker.id.image && Process::read(pid)? == worker.id.process,
            "game image"
        );
        worker.signal(Signal::Join)?;
        worker.expect(Signal::Joined)?;
        self.wait(offset, &format!("{name} joined the game"), 3)?;
        self.actors.push(pid);
        self.checkpoint()?;
        sleep(Duration::from_millis(1250));
        self.commands(placement(name, fresh))
    }
    pub fn checks(&mut self, initial: bool) -> Result<()> {
        self.commands(balances(initial))?;
        self.checkpoint()
    }
    pub fn departed(&mut self, role: Role, fresh: bool) -> Result<()> {
        let offset = self
            .record
            .commands
            .last()
            .ok_or_else(|| eyre!("exit timing"))?
            .to;
        let name = if role == Role::Gateway { ACTOR } else { OTHER };
        self.wait(offset, &format!("{name} left the game"), 3)?;
        self.actors
            .pop()
            .ok_or_else(|| eyre!("exit without actor"))?;
        self.checkpoint()?;
        if !fresh && self.actors.is_empty() {
            sleep(Duration::from_millis(500))
        }
        Ok(())
    }
    pub fn shutdown(mut self) -> Result<Survey> {
        self.record.stop = now()?;
        writeln!(
            self.server
                .0
                .stdin
                .as_mut()
                .ok_or_else(|| eyre!("shutdown"))?,
            "stop"
        )?;
        self.server.wait(20)?;
        self.record.ended = now()?;
        Ok(Survey::Physical(self.record.clone()))
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if self.record.ended == 0
            && let Err(e) = write_new(
                &self.dir.join("incomplete-stage.json"),
                &json!({"status":"INCOMPLETE","at":now().ok(),"transcript":&self.record}),
            )
        {
            eprintln!("stage journal failed {e:#}");
        }
        if self.server.alive().is_ok() {
            if let Some(input) = &mut self.server.0.stdin {
                let _ = writeln!(input, "stop");
            }
            let _ = self.server.wait(20);
        }
    }
}
fn continuity(prev: &Checkpoint, next: &Checkpoint, server: u32, port: u16) -> Result<()> {
    let a = endpoints(&prev.sockets, server, port, &prev.players)?;
    let b = endpoints(&next.sockets, server, port, &next.players)?;
    ensure!(
        a == b
            && prev.at <= next.at
            && next.sockets.stamp_ms <= next.at / MS
            && (if next.players.len() < prev.players.len() {
                next.sockets
                    .rows
                    .iter()
                    .all(|r| prev.sockets.rows.contains(r))
            } else {
                prev.sockets
                    .rows
                    .iter()
                    .all(|r| next.sockets.rows.contains(r))
            }),
        "changed connection"
    );
    Ok(())
}

// run::session と同じ監督スレッド上の操作だけを一列でたどる。
// 子の送受信記録は別列。親の受信の並びを送信者の完了順とみなさない。
struct Timeline<'a> {
    at: u64,
    server: Option<&'a Transcript>,
    command: usize,
    point: usize,
}
impl Timeline<'_> {
    fn advance(&mut self, at: u64, name: impl std::fmt::Display) -> Result<()> {
        ensure!(self.at <= at, "supervisor order {name}");
        self.at = at;
        Ok(())
    }
    fn checkpoint(&mut self) -> Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let check = server
            .checkpoints
            .get(self.point)
            .ok_or_else(|| eyre!("missing checkpoint"))?;
        // Sockets は探索時刻をミリ秒に切り捨て、監督はその後に ns で記録する。
        ensure!(
            (self.at / MS..=check.at / MS).contains(&check.sockets.stamp_ms),
            "socket interval {}",
            self.point
        );
        let point = self.point;
        self.advance(check.at, format_args!("checkpoint {point}"))?;
        self.point += 1;
        Ok(())
    }
    fn commands(&mut self, count: usize) -> Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        for _ in 0..count {
            let c = server
                .commands
                .get(self.command)
                .ok_or_else(|| eyre!("missing server command"))?;
            self.advance(c.start, "command start")?;
            self.advance(c.end, "command completion")?;
            self.command += 1;
        }
        Ok(())
    }
    fn session(&mut self, s: &run::Session) -> Result<()> {
        use Role::*;
        use Signal::*;
        let mut order = Role::roles(s.fresh);
        ensure!(order.len() == s.workers.len(), "supervisor role count");
        for &role in &order {
            self.advance(s.worker(role)?.id.launched, format_args!("{role:?} launch"))?;
        }
        self.advance(s.authorized, "authorization")?;
        // 起動だけ Role::roles 順。初期確認と回収は BTreeMap 順。
        order.sort();
        let mut pending = s
            .workers
            .iter()
            .map(|(&r, w)| (r, w.signals.iter()))
            .collect::<BTreeMap<_, _>>();
        let mut visit = |t: &mut Self, role: Role, event: Signal| -> Result<()> {
            let row = pending
                .get_mut(&role)
                .and_then(|it| it.next())
                .ok_or_else(|| eyre!("missing supervisor event"))?;
            ensure!(row.event == event, "unexpected supervisor event");
            t.advance(row.at, format_args!("{role:?} {event:?}"))
        };
        for &r in &order {
            visit(self, r, Authorized)?;
        }
        for r in [Receiver, Gateway] {
            self.checkpoint()?;
            visit(self, r, Join)?;
            visit(self, r, Joined)?;
            self.checkpoint()?;
            if self.server.is_some() {
                self.commands(placement(if r == Receiver { OTHER } else { ACTOR }, s.fresh).len())?;
            }
        }
        if self.server.is_some() {
            self.commands(balances(!s.fresh).len())?;
        }
        self.checkpoint()?;
        for r in [Receiver, Gateway] {
            visit(self, r, Inspect)?;
            visit(self, r, Ready)?;
        }
        visit(self, Coordinator, Begin)?;
        if !s.fresh {
            visit(self, Relay, Begin)?;
        }
        visit(self, Receiver, Begin)?;
        if !s.fresh {
            visit(self, Receiver, Ready)?;
        }
        visit(self, Gateway, Begin)?;
        if !s.fresh {
            visit(self, Gateway, Enqueued)?;
            visit(self, Receiver, Observe)?;
        }
        visit(self, Gateway, Complete)?;
        visit(self, Coordinator, Complete)?;
        if !s.fresh {
            visit(self, Relay, Complete)?;
            visit(self, Receiver, Inspect)?;
        }
        visit(self, Receiver, Complete)?;
        if self.server.is_some() {
            self.commands(balances(false).len())?;
        }
        self.checkpoint()?;
        for r in [Gateway, Receiver] {
            visit(self, r, Seal)?;
            visit(self, r, Sealed)?;
        }
        for r in order {
            visit(self, r, Leave)?;
            self.advance(s.worker(r)?.exited, format_args!("{r:?} exit"))?;
            if r.game() {
                self.checkpoint()?;
            }
        }
        ensure!(
            pending.values().all(|it| it.len() == 0),
            "extra supervisor event"
        );
        Ok(())
    }
}

pub(super) fn supervisor(l: &Life, w: &run::World) -> Result<()> {
    let server = match &w.survey {
        Survey::Physical(t) => Some(t),
        Survey::Synthetic { .. } => None,
    };
    let mut line = Timeline {
        at: w.began,
        server,
        command: 0,
        point: 0,
    };
    if let Some(t) = server {
        ensure!((1..=60).contains(&t.polls), "server polls");
        line.advance(t.started, "server start")?;
        line.advance(t.ready, "server ready")?;
        line.checkpoint()?;
        line.commands(1 + t.polls + geometry(l).len())?;
    }
    ensure!(
        !w.sessions[0].fresh && w.sessions[1].fresh,
        "session generation"
    );
    for s in &w.sessions {
        line.session(s)?;
    }
    if let Some(t) = server {
        ensure!(
            line.point == t.checkpoints.len() && line.command == t.commands.len(),
            "extra physical operations"
        );
        line.advance(t.stop, "server stop")?;
        line.advance(t.ended, "server end")?;
    }
    line.advance(w.ended, "world end")
}

impl Transcript {
    fn replay(&self, l: &Life, port: u16, log: &str, sessions: &[run::Session]) -> Result<()> {
        ensure!(
            (1..=60).contains(&self.polls)
                && self.started > 0
                && self.started <= self.ready
                && self.ready < until(self.started, 25 * SECONDS)?
                && self.stop >= self.ready
                && self.ended >= self.stop
                && self.ended < until(self.stop, 20 * SECONDS)?
                && self.ended < until(self.started, 240 * SECONDS)?
                && self.image.1 > 0
                && self.checkpoints.len() == 17
                && sessions.len() == 2,
            "server timeline"
        );
        for w in self.checkpoints.windows(2) {
            continuity(&w[0], &w[1], self.server.pid, port)?;
        }
        ensure!(
            self.checkpoints[0].at >= self.ready
                && self.checkpoints[0].players.is_empty()
                && self.checkpoints[16].at <= self.stop,
            "server launch or exit"
        );
        let mut expected = vec![force()];
        expected.extend((0..self.polls).map(|i| poll(l, i)));
        expected.extend(geometry(l));
        let mut entries = vec![];
        for (n, s) in sessions.iter().enumerate() {
            let cp = &self.checkpoints[1 + n * 8..1 + (n + 1) * 8];
            let mut actors = vec![];
            for (k, role) in [Role::Receiver, Role::Gateway].into_iter().enumerate() {
                let p = s.worker(role)?;
                ensure!(
                    cp[k * 2].players == actors && cp[k * 2].at <= p.time(Signal::Join)?,
                    "before actor join"
                );
                actors.push(p.id.process.pid);
                ensure!(
                    cp[k * 2 + 1].players == actors
                        && cp[k * 2 + 1].at >= p.time(Signal::Joined)?,
                    "after actor join"
                );
                let name = if role == Role::Gateway { ACTOR } else { OTHER };
                let before = self
                    .commands
                    .get(expected.len() - 1)
                    .ok_or_else(|| eyre!("missing preparation"))?;
                let after = self
                    .commands
                    .get(expected.len())
                    .ok_or_else(|| eyre!("missing placement"))?;
                ensure!(
                    before.end <= cp[k * 2].at && cp[k * 2 + 1].at <= after.start,
                    "join before preparation or placement"
                );
                entries.push((expected.len(), name));
                expected.extend(placement(name, n == 1));
            }
            expected.extend(balances(n == 0));
            let begin = self
                .commands
                .get(expected.len() - 1)
                .ok_or_else(|| eyre!("pre balance"))?;
            let post = self
                .commands
                .get(expected.len())
                .ok_or_else(|| eyre!("missing post commands"))?;
            for role in [Role::Receiver, Role::Gateway] {
                let p = s.worker(role)?;
                ensure!(
                    cp[4].at <= p.time(Signal::Inspect)?
                        && p.time(Signal::Complete)? <= post.start
                        && cp[5].at <= p.time(Signal::Seal)?,
                    "balance query outside observation period"
                );
            }
            expected.extend(balances(false));
            let end = self
                .commands
                .get(expected.len() - 1)
                .ok_or_else(|| eyre!("post balance"))?;
            ensure!(
                cp[4].players == actors
                    && cp[5].players == actors
                    && cp[6].players == actors[..1]
                    && cp[7].players.is_empty()
                    && begin.end <= cp[4].at
                    && cp[4].at <= s.worker(Role::Gateway)?.time(Signal::Inspect)?
                    && end.end <= cp[5].at
                    && cp[5].at <= s.worker(Role::Gateway)?.time(Signal::Leave)?
                    && cp[6].at >= s.worker(Role::Gateway)?.exited
                    && cp[6].at <= s.worker(Role::Receiver)?.time(Signal::Leave)?
                    && cp[7].at >= s.worker(Role::Receiver)?.exited,
                "occupied seats"
            );
        }
        ensure!(
            expected.len() == self.commands.len()
                && log.contains("Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777)")
                && log.contains(&start_line(port))
                && log.contains("Completed save!")
                && log.contains("The server has stopped.")
                && ![
                    "panicked at",
                    "Failed to save",
                    " ERROR",
                    " was slain",
                    " died"
                ]
                .iter()
                .any(|s| log.contains(s))
                && log.matches(" joined the game").count() == 4
                && log.matches(" left the game").count() == 4,
            "server transcript"
        );
        let mut prev = (self.ready, 0);
        for (i, (r, s)) in self.commands.iter().zip(expected).enumerate() {
            let elapsed = r
                .end
                .checked_sub(r.start)
                .ok_or_else(|| eyre!("console time"))?;
            let polling = (1..=self.polls).contains(&i);
            let missing = polling && i < self.polls;
            let lines = log.get(r.from..r.to).ok_or_else(|| eyre!("log offsets"))?;
            ensure!(
                r.command == s.command
                    && s.count(lines) == usize::from(!missing)
                    && r.start >= prev.0
                    && r.from >= prev.1
                    && r.end <= self.stop
                    && elapsed < if polling { 300 * MS } else { 3 * SECONDS }
                    && (!polling || missing || elapsed < 250 * MS)
                    && (!missing || elapsed >= 250 * MS),
                "command evidence {}",
                s.command
            );
            prev = (r.end, r.to)
        }
        for (i, (entry, name)) in entries.iter().enumerate() {
            let range = log
                .get(self.commands[*entry - 1].to..self.commands[*entry].from)
                .ok_or_else(|| eyre!("join offsets"))?;
            ensure!(
                range.matches(&format!("{name} joined the game")).count() == 1,
                "join proof"
            );
            if i % 2 == 1 {
                let following = entries
                    .get(i + 1)
                    .map_or(log.len(), |(index, _)| self.commands[*index].from);
                let departures = log
                    .get(self.commands[*entry].to..following)
                    .ok_or_else(|| eyre!("leave offsets"))?;
                for user in [ACTOR, OTHER] {
                    ensure!(
                        departures.matches(&format!("{user} left the game")).count() == 1,
                        "leave proof"
                    );
                }
            }
        }
        Ok(())
    }
    pub fn verify(
        &self,
        dir: &Path,
        l: &Life,
        port: u16,
        owner: &Process,
        sessions: &[run::Session],
    ) -> Result<()> {
        self.server.child_of(owner, SERVER)?;
        effective(dir, port)?;
        self.replay(
            l,
            port,
            &String::from_utf8(raw(&dir.join("server.log"))?)?,
            sessions,
        )?;
        saved(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use machine::Socket;
    fn snapshot(players: &[u32], time: u64) -> Checkpoint {
        let loopback = "0100007F:1234";
        let row = |pid: u32, id: u64, local: &str, remote: &str, state: &str| Socket {
            family: "tcp".into(),
            local: local.into(),
            remote: remote.into(),
            state: state.into(),
            inode: id,
            owner: Some(pid),
        };
        let mut rows = vec![row(5, 1, loopback, "00000000:0000", "0A")];
        for p in players {
            let addr = format!("0100007F:{p:04X}");
            rows.push(row(5, u64::from(*p) * 2, loopback, &addr, "01"));
            rows.push(row(*p, u64::from(*p) * 2 + 1, &addr, loopback, "01"));
        }
        Checkpoint {
            players: players.to_vec(),
            at: time,
            sockets: Sockets {
                rows,
                stamp_ms: time / MS,
            },
        }
    }
    #[test]
    fn private_loss_physical_config_seats_and_endpoints() -> Result<()> {
        assert_eq!(config(25579)?, BASE);
        assert!(config(0).is_err());
        assert_eq!(
            config(0x1234)?.replace("127.0.0.1:4660", "127.0.0.1:25579"),
            BASE
        );
        let l = Life::new(Mode::Physical)?;
        let setup = geometry(&l);
        assert_eq!(setup.len(), 19);
        for (x, z) in [(8, 8), (8, 5), (6, 5)] {
            for (y, block) in [(199, "stone"), (200, "air"), (201, "air")] {
                assert_eq!(
                    setup
                        .iter()
                        .filter(|s| s
                            .command
                            .contains(&format!("if block {x} {y} {z} minecraft:{block} ")))
                        .count(),
                    1
                );
            }
        }
        for x in [5, 9] {
            assert!(
                setup
                    .iter()
                    .any(|s| s.command == format!("{DIM} run fill {x} 200 4 {x} 201 6 stone"))
            );
        }
        for name in [ACTOR, OTHER] {
            assert_eq!(
                placement(name, false)
                    .iter()
                    .filter(|s| s.command.starts_with("tp "))
                    .count(),
                1
            );
            assert!(
                placement(name, true)
                    .iter()
                    .all(|s| s.command.starts_with("data get "))
            );
        }
        let s = snapshot(&[6, 7], 100);
        assert_eq!(endpoints(&s.sockets, 5, 0x1234, &[6, 7])?, 1);
        for i in 0..5 {
            let mut changed = s.sockets.clone();
            changed.rows[i].family = "tcp6".into();
            assert!(endpoints(&changed, 5, 0x1234, &[6, 7]).is_err());
            let mut changed = s.sockets.clone();
            changed.rows[i].owner = Some(8);
            assert!(endpoints(&changed, 5, 0x1234, &[6, 7]).is_err());
            let mut changed = s.sockets.clone();
            changed.rows.remove(i);
            assert!(endpoints(&changed, 5, 0x1234, &[6, 7]).is_err());
        }
        let mut proxy = s.sockets.clone();
        proxy.rows[4].remote = "00000000:1234".into();
        assert!(endpoints(&proxy, 5, 0x1234, &[6, 7]).is_err());
        Ok(())
    }
    #[test]
    fn private_loss_reconstruct_physical_steps_without_server() -> Result<()> {
        use Signal::*;
        let l = Life::new(Mode::Physical)?;
        let port = 0x1234;
        let mut log = format!(
            "Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777)\n{}\n",
            start_line(port)
        );
        let mut t = Transcript {
            server: example()?.me.process,
            image: (1, 2),
            started: 1,
            ready: 2,
            polls: 1,
            commands: vec![],
            checkpoints: vec![snapshot(&[], 3)],
            stop: 28420,
            ended: 28500,
        };
        t.server.pid = 5;
        let step = |t: &mut Transcript, s: Step, log: &mut String| {
            let from = log.len();
            log.push_str(&s.line);
            log.push('\n');
            let index = t.checkpoints.len();
            let shift = if index == 6 || index == 14 { 1200 } else { 0 };
            let end = t.checkpoints.last().unwrap().at + t.commands.len() as u64 + 1 + shift;
            t.commands.push(Record {
                command: s.command,
                start: end,
                end,
                from,
                to: log.len(),
            });
        };
        step(&mut t, force(), &mut log);
        step(&mut t, poll(&l, 0), &mut log);
        for s in geometry(&l) {
            step(&mut t, s, &mut log)
        }
        let mut sessions = vec![];
        for fresh in [false, true] {
            let off = if fresh { 20000 } else { 0 };
            let mut participants = BTreeMap::new();
            let mut players = vec![];
            for (i, (role, name)) in [(Role::Receiver, OTHER), (Role::Gateway, ACTOR)]
                .into_iter()
                .enumerate()
            {
                let pid = 6 + i as u32 + 2 * u32::from(fresh);
                let mut id = example()?.me;
                id.role = role;
                id.launched = off + 100;
                id.process.pid = pid;
                let join = off + (i as u64 + 1) * 1000;
                let gateway = role == Role::Gateway;
                let mut times = vec![
                    (Authorized, off + 300),
                    (Join, join),
                    (Joined, join + 1),
                    (Inspect, off + if gateway { 5010 } else { 5000 }),
                    (Ready, off + if gateway { 5015 } else { 5005 }),
                    (Begin, off + if gateway { 5026 } else { 5024 }),
                ];
                if !fresh {
                    if gateway {
                        times.push((Enqueued, off + 5028));
                    } else {
                        times.extend([
                            (Ready, off + 5025),
                            (Observe, off + 5030),
                            (Inspect, off + 5090),
                        ]);
                    }
                }
                times.extend([
                    (Complete, off + if gateway { 5060 } else { 5100 }),
                    (Seal, off + if gateway { 5600 } else { 5700 }),
                    (Sealed, off + if gateway { 5650 } else { 5750 }),
                    (Leave, off + if gateway { 6000 } else { 7500 }),
                ]);
                let signals = times
                    .into_iter()
                    .map(|(event, at)| SignalAt { event, at })
                    .collect();
                participants.insert(
                    role,
                    run::Participant {
                        id,
                        signals,
                        exited: off + if i == 1 { 7000 } else { 7700 },
                    },
                );
                t.checkpoints.push(snapshot(&players, join - 1));
                players.push(pid);
                t.checkpoints.push(snapshot(&players, join + 2));
                log.push_str(&format!("{name} joined the game\n"));
                for s in placement(name, fresh) {
                    step(&mut t, s, &mut log)
                }
            }
            for s in balances(!fresh) {
                step(&mut t, s, &mut log);
            }
            t.checkpoints.push(snapshot(&players, off + 4000));
            for s in balances(false) {
                step(&mut t, s, &mut log);
            }
            t.checkpoints.push(snapshot(&players, off + 5500));
            t.checkpoints.push(snapshot(&players[..1], off + 7200));
            log.push_str(&format!("{ACTOR} left the game\n{OTHER} left the game\n"));
            t.checkpoints.push(snapshot(&[], off + 8000));
            for role in Role::roles(fresh).into_iter().filter(|r| !r.game()) {
                let mut id = example()?.me;
                id.role = role;
                id.launched = off + 100;
                let relay = role == Role::Relay;
                let signals = [
                    (Authorized, 300),
                    (Begin, if relay { 5022 } else { 5020 }),
                    (Complete, if relay { 5080 } else { 5070 }),
                    (Leave, if relay { 8100 } else { 8300 }),
                ]
                .into_iter()
                .map(|(event, at)| SignalAt {
                    event,
                    at: off + at,
                })
                .collect();
                participants.insert(
                    role,
                    run::Participant {
                        id,
                        signals,
                        exited: off + if relay { 8200 } else { 8400 },
                    },
                );
            }
            sessions.push(run::Session {
                fresh,
                authorized: off + 200,
                workers: participants,
            });
        }
        log.push_str("Completed save!\nThe server has stopped.\n");
        // 手作りの時系列を ms 刻みで作成。サーバーの起動・接続は行わない。
        for time in [&mut t.started, &mut t.ready, &mut t.stop, &mut t.ended] {
            *time *= MS;
        }
        for check in &mut t.checkpoints {
            check.sockets.stamp_ms = check.at;
            check.at *= MS;
        }
        for cmd in &mut t.commands {
            cmd.start *= MS;
            cmd.end *= MS;
        }
        for s in &mut sessions {
            s.authorized *= MS;
            for p in s.workers.values_mut() {
                p.id.launched *= MS;
                p.exited *= MS;
                for event in &mut p.signals {
                    event.at *= MS;
                }
            }
        }
        t.replay(&l, port, &log, &sessions)?;
        let world = run::World {
            began: t.started,
            ended: t.ended,
            sessions: sessions.clone().try_into().unwrap(),
            survey: Survey::Physical(t.clone()),
        };
        supervisor(&l, &world)?;
        for (case, reason) in [
            ("early_server", "supervisor order server start"),
            ("late_server", "supervisor order world end"),
            ("stop_before_exit", "supervisor order server stop"),
            ("early_first_socket", "socket interval 0"),
            ("early_gateway_departure_socket", "socket interval 7"),
            ("command_before_socket", "supervisor order command start"),
        ] {
            let mut altered = t.clone();
            match case {
                "early_server" => altered.started -= 1,
                "late_server" => altered.ended += 1,
                "stop_before_exit" => {
                    altered.stop = sessions[1].worker(Role::Coordinator)?.exited - 1
                }
                "early_first_socket" => altered.checkpoints[0].sockets.stamp_ms = t.ready / MS - 1,
                "early_gateway_departure_socket" => {
                    altered.checkpoints[7].sockets.stamp_ms =
                        sessions[0].worker(Role::Gateway)?.exited / MS - 1
                }
                _ => altered.commands[0].start = t.checkpoints[0].at - 1,
            }
            // 既存のサーバー単独検査は通過し、監督との結合で初めて拒否する。
            altered.replay(&l, port, &log, &sessions)?;
            let mut bad = world.clone();
            bad.survey = Survey::Physical(altered);
            let raw = encode(&bad)?;
            let digest = hash(raw.as_bytes());
            let copy = run::seal(raw.as_bytes(), &digest)?;
            assert_eq!(supervisor(&l, &copy).unwrap_err().to_string(), reason);
            eprintln!("P6 {case} {digest} {reason}");
        }
        let wrong = log.replacen("Found 2 matching", "Found 1 matching", 1);
        assert!(t.replay(&l, port, &wrong, &sessions).is_err());
        let mut bad = t.clone();
        bad.commands.swap(0, 1);
        assert!(bad.replay(&l, port, &log, &sessions).is_err());
        Ok(())
    }
}
