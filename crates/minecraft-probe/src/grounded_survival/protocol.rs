//! The same closed command language drives the live run and the offline verifier.
use super::*;

const DIM: &str = "execute in minecraft:overworld";
pub(super) const LOAD_US: u64 = 15_000_000;
pub(super) const HOLD_US: u64 = 16_000_000;
pub(super) const WAIT_US: u64 = 26_000_000;
const QUERY_US: u64 = 3_000_000;
pub(super) const SETTLE_US: u64 = 1_250_000;

#[derive(Debug)]
pub(super) enum Op {
    Start,
    Status,
    Poll,
    Console,
    Settle,
    Obstruction,
    Join(&'static str),
    Finish,
    Stop,
}

#[derive(Debug)]
pub(super) enum Reply {
    Boot(String),
    Line(String),
    Message(String),
    Tick,
    None,
    Leaves,
    Shutdown,
}

#[derive(Debug)]
pub(super) struct Step {
    pub op: Op,
    pub command: String,
    pub reply: Reply,
    pub limit: u64,
}

impl Step {
    fn console(command: String, reply: Reply) -> Self {
        Self {
            op: Op::Console,
            command,
            reply,
            limit: QUERY_US,
        }
    }

    pub fn startup(port: NonZeroU16) -> [Self; 2] {
        [
            Self {
                op: Op::Start,
                command: "pumpkin".into(),
                reply: Reply::Boot(format!(
                    "Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}"
                )),
                limit: 25_000_000,
            },
            Self {
                op: Op::Status,
                command: format!("status {port}"),
                reply: Reply::None,
                limit: 6_000_000,
            },
        ]
    }

    pub fn force() -> Self {
        Self::console(
            format!("{DIM} run forceload add 0 0"),
            Reply::Line("Marked chunk [0, 0] in minecraft:overworld to be force loaded".into()),
        )
    }

    // Late answers to a previous poll are never evidence for the next one.
    pub fn poll(id: &Identity, seq: usize) -> Self {
        let token = format!("GS_{}_load_{seq}", id.run);
        Self {
            op: Op::Poll,
            command: format!("{DIM} if loaded 8 199 3 run say {token}"),
            reply: Reply::Message(format!("[Server] {token}")),
            limit: 250_000,
        }
    }

    fn cell(id: &Identity, seat: Seat, y: u8, block: &str) -> Self {
        let token = format!("GS_{}_{}_{}_{}", id.run, seat.name, y, block);
        let z = if seat.name == "Entry" { 8 } else { 5 };
        Self::console(
            format!(
                "{DIM} if block {} {y} {z} minecraft:{block} run say {token}",
                seat.x
            ),
            Reply::Message(format!("[Server] {token}")),
        )
    }

    pub fn geometry(id: &Identity) -> Vec<Self> {
        let material = id.plan.material();
        let mut steps = vec![
            Self::console(
                format!("{DIM} if loaded 8 199 3 run time query gametime"),
                Reply::Tick,
            ),
            Self::console(
                format!("{DIM} run fill 1 199 1 15 199 15 {material}"),
                Reply::Line("Successfully filled 225 block(s)".into()),
            ),
        ];
        if id.plan == Plan::Obstructed {
            steps.push(Self::console(
                format!("{DIM} run setblock 8 201 5 oak_log"),
                Reply::Line("Changed the block at 8, 201, 5".into()),
            ));
        }
        for &seat in id.plan.seats() {
            steps.push(Self::cell(id, seat, 199, material));
            steps.push(Self::cell(id, seat, 200, "air"));
            let mut head = Self::cell(id, seat, 201, "air");
            if id.plan == Plan::Obstructed {
                // Require both the missing air acknowledgement and positive proof of oak.
                head.op = Op::Obstruction;
                steps.push(head);
                steps.push(Self::cell(id, seat, 201, "oak_log"));
            } else {
                steps.push(head);
            }
        }
        if id.plan != Plan::Obstructed {
            let entry = Seat {
                name: "Entry",
                x: 8,
            };
            for (y, block) in [(199, material), (200, "air"), (201, "air")] {
                steps.push(Self::cell(id, entry, y, block));
            }
            steps.push(Self::time());
            steps.push(Self::console(
                format!("{DIM} run setworldspawn 8 200 8"),
                Reply::Line("Set the world spawn point to 8, 200, 8 [0]".into()),
            ));
        }
        steps.push(Self::time());
        steps
    }

    fn time() -> Self {
        Self::console("time query gametime".into(), Reply::Tick)
    }

    fn settle() -> Self {
        Self {
            op: Op::Settle,
            ..Self::time()
        }
    }

    fn field(name: &str, field: &str, value: &str) -> Self {
        Self::console(
            format!("data get entity {name} {field}"),
            Reply::Line(format!("{name} has the following entity data: {value}")),
        )
    }

    fn identity(seat: Seat) -> Self {
        let [a, b, c, d] = seat.words();
        Self::field(seat.name, "UUID", &format!("[I; {a}, {b}, {c}, {d}]"))
    }

    fn position(name: &str, x: u8, z: u8) -> Self {
        Self::field(name, "Pos", &format!("[{x}.5d, 200d, {z}.5d]"))
    }

    pub fn placement(id: &Identity) -> Vec<Self> {
        let mut steps = vec![];
        for &Seat { name, x } in id.plan.seats() {
            steps.push(Self {
                op: Op::Join(name),
                command: format!("fixture-hold {} {name}", id.port),
                reply: Reply::Message(format!("{name} joined the game")),
                limit: 10_000_000,
            });
            steps.extend([
                Self::time(),
                Self::position(name, 8, 8),
                Self::identity(Seat { name, x }),
                Self::settle(),
                Self::field(name, "OnGround", "1b"),
                Self::position(name, 8, 8),
            ]);
            steps.push(Self::console(
                format!("tp {name} {x}.5 200 5.5"),
                Reply::Line(format!("Teleported {name} to {x}.5, 200, 5.5")),
            ));
            steps.extend([
                Self::time(),
                Self::position(name, x, 5),
                Self::settle(),
                Self::position(name, x, 5),
                Self::field(name, "OnGround", "1b"),
            ]);
        }
        steps.push(Self::settle());
        for &seat in id.plan.seats() {
            let Seat { name, x } = seat;
            steps.extend([
                Self::time(),
                Self::position(name, x, 5),
                Self::field(name, "OnGround", "1b"),
                Self::field(name, "Health", "20f"),
                Self::field(name, "Inventory", "[]"),
                Self::identity(seat),
                Self::time(),
            ]);
        }
        steps.push(Self {
            op: Op::Finish,
            command: "wait fixture-hold".into(),
            reply: Reply::Leaves,
            limit: WAIT_US,
        });
        steps
    }

    pub fn stop() -> Self {
        Self {
            op: Op::Stop,
            command: "stop".into(),
            reply: Reply::Shutdown,
            limit: 15_000_000,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    pub offsets: Vec<usize>,
    pub tick: Option<u64>,
}

fn relevant(line: &str) -> bool {
    if !line.starts_with("\x1b[2m") {
        return line
            != "pumpkin.toml changed because values were missing. The missing values were filled with default values.";
    }
    [
        "Starting Pumpkin ",
        "Server is now running",
        "The server has stopped.",
        "Completed save!",
        " ERROR",
        "Marked chunk ",
        "Successfully filled ",
        "Changed the block at ",
        "Set the world spawn point",
        "Failed to save world info",
        "[Server]",
        "GS_",
        "The game time is ",
        " joined the game",
        " left the game",
        "Teleported ",
        " has the following entity data:",
        "GroundOne",
        "GroundTwo",
        " died",
        " was slain",
        "disconnecting",
        "Closing connection for",
        "lost connection",
        "panicked at",
        "Unknown or incomplete command",
        "Conditional failed",
    ]
    .iter()
    .any(|needle| line.contains(needle))
}

fn events(log: &str, start: usize, end: usize) -> Result<Vec<(usize, &str)>> {
    let body = log
        .get(start..end)
        .ok_or_else(|| eyre!("invalid log range"))?;
    ensure!(
        (start == 0 || log.as_bytes()[start - 1] == b'\n')
            && (end == 0 || log.as_bytes()[end - 1] == b'\n'),
        "incomplete log line"
    );
    let mut result = vec![];
    let mut off = start;
    for l in body.split_inclusive('\n') {
        let line = &l[..l.len() - 1];
        if relevant(line) {
            result.push((off, line));
        }
        off += l.len();
    }
    Ok(result)
}

pub(super) fn quiet(log: &str, start: usize, end: usize) -> Result<()> {
    ensure!(
        events(log, start, end)?.is_empty(),
        "unbound server response or session change"
    );
    Ok(())
}

fn message(line: &str, body: &str) -> bool {
    line.strip_prefix("\x1b[2m")
        .and_then(|s| s.split_once("\x1b[0m \x1b[32m INFO\x1b[0m "))
        .is_some_and(|(clock, text)| {
            clock.len() == 8
                && chrono::NaiveTime::parse_from_str(clock, "%H:%M:%S").is_ok()
                && text == body
        })
}

pub(super) fn departure(log: &str, start: usize, name: &str) -> Result<Option<usize>> {
    let Some(end) = log.rfind('\n').map(|n| n + 1) else {
        return Ok(None);
    };
    let mut found = None;
    for (offset, line) in events(log, start, end)? {
        if message(line, &format!("{name} left the game")) {
            ensure!(
                found.replace(offset).is_none(),
                "duplicate {name} departure"
            );
        }
    }
    Ok(found)
}

impl Step {
    pub fn response(
        &self,
        log: &str,
        start: usize,
        end: usize,
        seats: &[Seat],
    ) -> Result<Response> {
        let events = events(log, start, end)?;
        let mut tick = None;
        let matches = match (&self.reply, events.as_slice()) {
            (Reply::Boot(bind), [(_, start), (_, ready)]) => {
                message(
                    start,
                    "Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777) | 1.26.70 Bedrock (Protocol 2259)",
                ) && message(ready, bind)
            }
            (Reply::Line(expected), [(_, line)]) => *line == expected,
            (Reply::Message(expected), [(_, line)]) => {
                !matches!(self.op, Op::Obstruction) && message(line, expected)
            }
            (Reply::Tick, [(_, line)]) => {
                tick = line
                    .strip_prefix("The game time is ")
                    .and_then(|s| s.strip_suffix(" tick(s)"))
                    .and_then(|s| s.parse().ok());
                tick.is_some_and(|t| *line == format!("The game time is {t} tick(s)"))
            }
            (Reply::None, []) => true,
            (Reply::Leaves, rows) => {
                rows.len() == seats.len()
                    && seats.iter().all(|s| {
                        rows.iter()
                            .any(|(_, line)| message(line, &format!("{} left the game", s.name)))
                    })
            }
            (Reply::Shutdown, [(_, "Stopping the server"), (_, saved), (_, stopped)]) => {
                message(saved, "Completed save!") && message(stopped, "The server has stopped.")
            }
            (_, []) => matches!(self.op, Op::Poll | Op::Obstruction),
            _ => false,
        };
        ensure!(
            matches,
            "missing or conflicting response for {}: {events:?}",
            self.command
        );
        Ok(Response {
            offsets: events.iter().map(|(offset, _)| *offset).collect(),
            tick,
        })
    }

    pub fn observed(&self, log: &str, start: usize, seats: &[Seat]) -> Result<bool> {
        let Some((complete, _)) = log.rsplit_once('\n') else {
            return Ok(false);
        };
        let end = complete.len() + 1;
        let rows = events(log, start, end)?;
        if rows.is_empty() {
            return Ok(false);
        }
        if matches!(self.reply, Reply::Boot(_)) && rows.len() == 1 {
            return Ok(false);
        }
        if matches!(self.reply, Reply::Leaves) && rows.len() < seats.len() {
            return Ok(false);
        }
        self.response(log, start, end, seats)?;
        Ok(true)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Process {
    pub name: String,
    pub pid: u32,
    pub exit: Option<i32>,
    pub observation: Option<ClientEvent>,
}

// Polling establishes an interval, not an exact transition time. Each client
// has its own three intervals, even though the two log readers run together.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    pub earliest_us: u64,
    pub observed_us: u64,
}

impl Window {
    pub fn check(self, begin: u64, end: u64) -> Result<()> {
        ensure!(
            begin <= self.earliest_us
                && self.earliest_us <= self.observed_us
                && self.observed_us <= end
                && self.observed_us - self.earliest_us <= 250_000,
            "unbounded event observation"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Capture {
    pub stderr_sha256: String,
    pub info_unix_us: Option<i64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) enum ClientEvent {
    Spawn(Window),
    Close {
        left: Window,
        offset: usize,
        exited: Window,
        capture: Capture,
    },
}

impl Identity {
    pub fn unix_us(&self, t: u64) -> Result<i64> {
        self.started_unix_us
            .checked_add(i64::try_from(t)?)
            .ok_or_else(|| eyre!("invalid clock anchor"))
    }

    // Pumpkin uses HH:MM:SS under TZ=UTC0. Require the one-second bucket to intersect
    // the measured interval, allowing 5 ms for clock sampling and log output.
    fn log_second(&self, line: &str, begin: u64, end: u64) -> Result<i64> {
        use chrono::Timelike;
        let stamp = line
            .strip_prefix("\x1b[2m")
            .and_then(|s| s.split_once("\x1b[0m"))
            .ok_or_else(|| eyre!("missing server clock"))?
            .0;
        let seconds =
            chrono::NaiveTime::parse_from_str(stamp, "%H:%M:%S")?.num_seconds_from_midnight();
        ensure!(self.started_unix_us > 0, "invalid host clock");
        let min = self
            .unix_us(begin)?
            .saturating_sub(5_000)
            .div_euclid(1_000_000);
        let max = self
            .unix_us(end)?
            .saturating_add(5_000)
            .div_euclid(1_000_000);
        let actual = min + (i64::from(seconds) - min).rem_euclid(86400);
        ensure!(actual <= max, "server clock outside host window");
        Ok(actual)
    }

    fn completion(
        &self,
        client: &Process,
        launch: u64,
        p: &Process,
        row: &Record,
        log: &str,
    ) -> Result<()> {
        let Some(ClientEvent::Spawn(spawn)) = client.observation else {
            bail!("no spawn window")
        };
        let Some(ClientEvent::Close {
            left,
            offset,
            exited,
            capture,
        }) = &p.observation
        else {
            bail!("no completion window")
        };
        let earliest = spawn.earliest_us + HOLD_US;
        let deadline = launch + WAIT_US;
        for window in [left, exited] {
            window.check(row.started_us, row.finished_us)?;
            ensure!(
                window.observed_us >= earliest && window.observed_us <= deadline,
                "early or delayed completion for {}",
                client.name
            );
        }
        ensure!(
            p.name == client.name
                && p.pid == client.pid
                && p.exit == Some(0)
                && departure(log, row.before, &client.name)? == Some(*offset)
                && row.response.offsets.contains(offset),
            "wrong player departure or exit"
        );
        self.log_second(
            &log[*offset..],
            left.earliest_us.max(earliest),
            left.observed_us,
        )?;
        if let Some(stamp) = capture.info_unix_us {
            ensure!(
                stamp >= self.unix_us(earliest)? && stamp <= self.unix_us(exited.observed_us)?,
                "disconnect INFO outside {} hold/exit window",
                client.name
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub run: String,
    pub command: String,
    pub started_us: u64,
    pub finished_us: u64,
    pub before: usize,
    pub after: usize,
    pub response: Response,
    pub processes: Vec<Process>,
    pub saved_sha256: Option<String>,
}

#[derive(Default)]
pub(super) struct History {
    pub end: usize,
    time: u64,
    tick: Option<u64>,
    first_poll: Option<u64>,
    server_time: Option<i64>,
    pub players: Vec<(Process, u64)>,
    pids: Vec<u32>,
}

impl History {
    pub fn before(&self, start: u64, step: &Step) -> Result<()> {
        ensure!(
            start >= self.time && start - self.time <= 2_000_000 && start < 120_000_000,
            "stale request"
        );
        if matches!(step.op, Op::Settle) {
            ensure!(start - self.time >= SETTLE_US, "settling interval missing");
        }
        Ok(())
    }
    pub fn check(&mut self, id: &Identity, step: &Step, row: &Record, log: &str) -> Result<()> {
        let Record {
            started_us: start,
            finished_us: finish,
            before,
            after,
            ..
        } = *row;
        ensure!(
            row.run == id.run && row.command == step.command,
            "unexpected command, session or order"
        );
        self.before(start, step)?;
        ensure!(
            row.saved_sha256.is_some() == matches!(step.op, Op::Stop),
            "misplaced stopped-world digest"
        );
        ensure!(finish > start && finish <= 120_000_000, "invalid host time");
        let elapsed = finish - start;
        let missing = row.response.offsets.is_empty();
        if matches!(step.op, Op::Obstruction) || matches!(step.op, Op::Poll) && missing {
            ensure!(
                (step.limit..=step.limit + 100_000).contains(&elapsed),
                "invalid negative observation window"
            );
        } else {
            ensure!(elapsed <= step.limit, "response after deadline");
        }
        if matches!(step.op, Op::Poll) {
            ensure!(
                finish - *self.first_poll.get_or_insert(start) <= LOAD_US,
                "destination not loaded within 15s"
            );
        }
        quiet(log, self.end, before)?;
        ensure!(
            row.response == step.response(log, before, after, id.plan.seats())?,
            "response offsets or tick mismatch"
        );
        for &offset in &row.response.offsets {
            if log[offset..].starts_with("\x1b[2m") {
                let second = id.log_second(&log[offset..], start, finish)?;
                ensure!(
                    self.server_time.is_none_or(|previous| second >= previous),
                    "reversed server time"
                );
                self.server_time = Some(second);
            }
        }
        if let Some(tick) = row.response.tick {
            if matches!(step.op, Op::Settle) {
                ensure!(
                    self.tick.is_some_and(|before| tick > before),
                    "server time did not advance"
                );
            }
            ensure!(
                tick >= self.tick.unwrap_or(0) && tick <= finish / 50_000 + 100,
                "invalid game time"
            );
            self.tick = Some(tick);
        }
        let processes = row.processes.as_slice();
        match (&step.op, processes) {
            (Op::Start | Op::Status | Op::Join(_), [p]) => {
                ensure!(
                    p.pid != 0 && !self.pids.contains(&p.pid),
                    "invalid or repeated pid"
                );
                self.pids.push(p.pid);
                match &step.op {
                    Op::Start => ensure!(
                        p.name == "pumpkin"
                            && p.pid == id.server_pid
                            && p.exit.is_none()
                            && p.observation.is_none()
                            && start == 0
                            && before == 0,
                        "server identity"
                    ),
                    Op::Status => {
                        ensure!(
                            p.name == "status" && p.exit == Some(0) && p.observation.is_none(),
                            "status failure"
                        )
                    }
                    Op::Join(name) => {
                        ensure!(p.name == *name && p.exit.is_none(), "client identity");
                        let Some(ClientEvent::Spawn(window)) = p.observation else {
                            bail!("spawn timing missing")
                        };
                        window.check(start, finish)?;
                        self.players.push((p.clone(), start));
                    }
                    _ => unreachable!(),
                }
            }
            (Op::Finish, exits) => {
                ensure!(exits.len() == self.players.len(), "missing client exit");
                for ((client, launched), exit) in self.players.iter().zip(exits) {
                    id.completion(client, *launched, exit, row, log)?;
                }
            }
            (Op::Stop, [p]) => ensure!(
                p.name == "pumpkin"
                    && p.pid == id.server_pid
                    && p.exit == Some(0)
                    && p.observation.is_none(),
                "unclean stop"
            ),
            (Op::Poll | Op::Console | Op::Settle | Op::Obstruction, []) => {}
            _ => bail!("process evidence mismatch"),
        }
        self.time = finish;
        self.end = after;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id() -> Identity {
        Identity {
            run: "1234".into(),
            plan: Plan::Pair,
            port: 25579.try_into().unwrap(),
            server_pid: 2,
            started_unix_us: 57_552_000_000,
            artifacts: Value::Null,
        }
    }
    fn info(body: &str) -> String {
        format!("\x1b[2m15:59:12\x1b[0m \x1b[32m INFO\x1b[0m {body}\n")
    }
    fn record(step: &Step, log: &str) -> Record {
        Record {
            run: id().run,
            command: step.command.clone(),
            before: 0,
            after: log.len(),
            started_us: 1,
            finished_us: 20_000,
            response: step.response(log, 0, log.len(), &SEATS).unwrap(),
            processes: vec![],
            saved_sha256: None,
        }
    }

    #[test]
    fn server_seconds_span_midnight_but_not_another_window() {
        let run = Identity {
            started_unix_us: 86_399_990_000,
            ..id()
        };
        let before = info("test").replace("15:59:12", "23:59:59");
        let after = info("test").replace("15:59:12", "00:00:00");
        assert_eq!(run.log_second(&before, 0, 15_000).unwrap(), 86_399);
        assert_eq!(run.log_second(&after, 0, 15_000).unwrap(), 86_400);
        assert!(run.log_second(&before, 20_000, 31_000).is_err());
        assert!(run.log_second(&after, 0, 1_000).is_err());
    }

    #[test]
    fn each_client_needs_its_own_spawn_leave_exit_and_dated_info() {
        let run = id();
        let log = info("GroundOne left the game").replace("15:59:12", "15:59:29");
        let mut row = record(&Step::time(), "The game time is 7 tick(s)\n");
        row.started_us = 8_000_000;
        row.finished_us = 22_000_000;
        let client = Process {
            name: "GroundOne".into(),
            pid: 9,
            exit: None,
            observation: Some(ClientEvent::Spawn(Window {
                earliest_us: 1_000_000,
                observed_us: 1_010_000,
            })),
        };
        let window = Window {
            earliest_us: 17_006_000,
            observed_us: 17_020_000,
        };
        let close = |left, exited, stamp| Process {
            name: "GroundOne".into(),
            pid: 9,
            exit: Some(0),
            observation: Some(ClientEvent::Close {
                left,
                exited,
                offset: 0,
                capture: Capture {
                    stderr_sha256: String::new(),
                    info_unix_us: Some(stamp),
                },
            }),
        };
        let check = |p: &Process, line: &str| run.completion(&client, 900_000, p, &row, line);
        let time = run.unix_us(17_008_000).unwrap();
        let valid = close(window, window, time);
        check(&valid, &log).unwrap();
        assert!(check(&valid, &log.replace("15:59:29", "15:59:20")).is_err());
        for wrong in [time + 86_400_000_000, time - 3_000_000, time + 3_000_000] {
            assert!(check(&close(window, window, wrong), &log).is_err());
        }
        let early = Window {
            earliest_us: 15_000_000,
            observed_us: 15_010_000,
        };
        assert!(check(&close(window, early, time), &log).is_err());
        assert!(check(&close(early, window, time), &log).is_err());
    }

    #[test]
    fn delayed_load_needs_its_own_fresh_answer() {
        let p = Step::poll(&id(), 0);
        let mut h = History::default();
        let mut missing = record(&p, "");
        missing.finished_us = p.limit + 1;
        h.check(&id(), &p, &missing, "").unwrap();
        let next = Step::poll(&id(), 1);
        let late = info("[Server] GS_1234_load_0");
        assert!(next.response(&late, 0, late.len(), &SEATS).is_err());
        let log = info("[Server] GS_1234_load_1");
        let mut ready = record(&next, &log);
        ready.started_us = missing.finished_us + 1;
        ready.finished_us = ready.started_us + 100;
        h.check(&id(), &next, &ready, &log).unwrap();
        let mut h = History::default();
        for i in 0..60 {
            let step = Step::poll(&id(), i);
            let mut m = record(&step, "");
            m.started_us = i as u64 * 251_000;
            m.finished_us = m.started_us + 250_000;
            assert_eq!(h.check(&id(), &step, &m, "").is_ok(), i < 59);
        }
    }

    #[test]
    fn rejects_stale_wrong_partial_or_duplicate_seat_evidence() {
        let step = Step::cell(&id(), SEATS[0], 199, "glowstone");
        let valid = info("[Server] GS_1234_GroundOne_199_glowstone");
        let r = record(&step, &valid);
        let check = |r: &Record, text: &str| History::default().check(&id(), &step, r, text);
        check(&r, &valid).unwrap();
        for invalid in [
            valid.replace("1234", "4321"),
            valid.replace("GroundOne", "GroundTwo"),
            valid.replace("glowstone", "stone"),
            valid.replace("199", "200"),
            valid.trim_end().into(),
            valid.repeat(2),
            String::new(),
        ] {
            assert!(step.response(&invalid, 0, invalid.len(), &SEATS).is_err());
        }
        for edit in [
            (|r: &mut Record| r.response.offsets[0] += 1) as fn(&mut Record),
            |r| r.before = 1,
            |r| r.before = r.after,
            |r| r.started_us = r.finished_us,
            |r| r.finished_us = QUERY_US + 2,
            |r| r.run = "other".into(),
            |r| r.command.push_str(" extra"),
        ] {
            let mut wrong = r.clone();
            edit(&mut wrong);
            assert!(check(&wrong, &valid).is_err());
        }
    }
    #[test]
    fn establishment_requires_every_seat_entry_and_accepted_spawn() {
        let steps = Step::geometry(&id());
        let last = steps
            .iter()
            .position(|s| s.command.contains("setworldspawn"))
            .unwrap();
        assert_eq!(
            steps[..last]
                .iter()
                .filter(|s| s.command.contains(" if block "))
                .count(),
            9
        );
        let spawn = &steps[last];
        let line = "Set the world spawn point to 8, 200, 8 [0]\n";
        spawn.response(line, 0, line.len(), &SEATS).unwrap();
        for bad in [
            line.repeat(2),
            line.replace("200", "201"),
            format!(
                "{}{line}",
                info("Failed to save world info after /setworldspawn: disk")
            ),
        ] {
            assert!(spawn.response(&bad, 0, bad.len(), &SEATS).is_err());
        }
        let control = Step::geometry(&Identity {
            plan: Plan::Obstructed,
            ..id()
        });
        assert!(!control.iter().any(|s| s.command.contains("setworldspawn")));
        let blocked = control
            .iter()
            .find(|s| matches!(s.op, Op::Obstruction))
            .unwrap();
        let air = info("[Server] GS_1234_GroundOne_201_air");
        assert!(blocked.response(&air, 0, air.len(), &SEATS).is_err());
        let oak = control
            .iter()
            .find(|s| s.command.contains("_201_oak_log"))
            .unwrap();
        assert!(oak.response("", 0, 0, &SEATS).is_err());
    }
    #[test]
    fn stability_needs_elapsed_time_and_tick_progress() {
        let step = Step::settle();
        let log = "The game time is 25 tick(s)\n";
        let mut row = record(&step, log);
        for (start, tick, pass) in [
            (SETTLE_US - 1, 24, false),
            (SETTLE_US, 25, false),
            (SETTLE_US, 26, false),
            (SETTLE_US, 24, true),
        ] {
            row.started_us = start;
            row.finished_us = start + 10;
            let mut h = History {
                tick: Some(tick),
                ..History::default()
            };
            assert_eq!(h.check(&id(), &step, &row, log).is_ok(), pass);
        }
    }
    #[test]
    fn stops_on_position_change_death_or_unexpected_departure() {
        let step = Step::position("GroundOne", 8, 5);
        let line = "GroundOne has the following entity data: [8.5d, 200d, 5.5d]\n";
        step.response(line, 0, line.len(), &SEATS).unwrap();
        for bad in [
            line.replace("200d", "40d"),
            line.replace("GroundOne", "GroundTwo"),
            format!("{}{line}", info("GroundOne fell from a high place")),
            format!("{line}{}", info("GroundTwo left the game")),
        ] {
            assert!(step.response(&bad, 0, bad.len(), &SEATS).is_err());
        }
        let steps = Step::placement(&id());
        let second = steps
            .iter()
            .position(|s| matches!(s.op, Op::Join("GroundTwo")))
            .unwrap();
        assert_eq!(
            steps[second - 1].command,
            "data get entity GroundOne OnGround"
        );
        assert_eq!(
            steps
                .iter()
                .filter(|s| s.command.starts_with("tp "))
                .count(),
            2
        );
        let bad = "GroundOne has the following entity data: 0b\n";
        assert!(
            steps[second - 1]
                .response(bad, 0, bad.len(), &SEATS)
                .is_err()
        );
    }
}
