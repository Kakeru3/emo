//! A closed request sequence used before login, during acquisition and in cold replay.
use super::*;
const DIM: &str = "execute in minecraft:overworld";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Action {
    Start,
    Status,
    Console,
    Poll,
    Owner(usize),
    Join(usize),
    Sample(usize),
    Commit(usize),
    Leave(usize),
    Exit(usize),
    CheckPrefix,
    Controls,
    Stop,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Reply {
    Boot(String),
    Message(String),
    Line(String),
    Tick,
    Quiet,
    Shutdown,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub action: Action,
    pub command: String,
    pub limit_ms: u64,
    pub delay_ms: u64,
    reply: Reply,
}
impl Step {
    fn new(action: Action, command: impl Into<String>, reply: Reply, limit_ms: u64) -> Self {
        Self {
            action,
            command: command.into(),
            reply,
            limit_ms,
            delay_ms: 0,
        }
    }
    fn line(command: impl Into<String>, reply: impl Into<String>) -> Self {
        Self::new(Action::Console, command, Reply::Line(reply.into()), 3000)
    }
    fn tick() -> Self {
        Self::new(Action::Console, "time query gametime", Reply::Tick, 3000)
    }
    fn wait(mut self, ms: u64) -> Self {
        self.delay_ms = ms;
        self
    }
    fn field(field: &str, value: &str) -> Self {
        Self::line(
            format!("data get entity {ACTOR} {field}"),
            format!("{ACTOR} has the following entity data: {value}"),
        )
    }
    fn block(r: &Registration, tag: &str, y: u32, z: u32, material: &str) -> Self {
        let token = format!("C12_{}_{tag}_{y}_{z}_{material}", r.id.boot);
        Self::new(
            Action::Console,
            format!("{DIM} if block 8 {y} {z} minecraft:{material} run say {token}"),
            Reply::Message(format!("[Server] {token}")),
            3000,
        )
    }
    fn set(material: &str) -> Self {
        Self::line(
            format!("{DIM} run setblock 8 201 11 {material}"),
            "Changed the block at 8, 201, 11",
        )
    }
}
pub(super) fn plan(r: &Registration) -> Vec<Step> {
    use Action::*;
    let port = r.port;
    let mut steps = vec![
        Step::new(
            Start,
            "pumpkin",
            Reply::Boot(format!(
                "Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}"
            )),
            25000,
        ),
        Step::new(Status, format!("status {port}"), Reply::Quiet, 6000),
        Step::line(
            format!("{DIM} run forceload add 0 0"),
            "Marked chunk [0, 0] in minecraft:overworld to be force loaded",
        ),
    ];
    for n in 0..60 {
        let token = format!("C12_{}_load_{n}", r.id.boot);
        steps.push(Step::new(
            Poll,
            format!("{DIM} if loaded 8 199 3 run say {token}"),
            Reply::Message(format!("[Server] {token}")),
            250,
        ));
    }
    steps.extend([
        Step::new(
            Console,
            format!("{DIM} if loaded 8 199 3 run time query gametime"),
            Reply::Tick,
            3000,
        ),
        Step::line(
            format!("{DIM} run fill 1 199 1 15 199 15 stone"),
            "Successfully filled 225 block(s)",
        ),
        Step::block(r, "entry", 199, 8, "stone"),
        Step::block(r, "entry", 200, 8, "air"),
        Step::block(r, "entry", 201, 8, "air"),
        Step::set("glowstone"),
        Step::block(r, "front", 201, 9, "air"),
        Step::block(r, "front", 201, 10, "air"),
        Step::block(r, "front", 201, 11, "glowstone"),
        Step::tick(),
        Step::line(
            format!("{DIM} run setworldspawn 8 200 8"),
            "Set the world spawn point to 8, 200, 8 [0]",
        ),
        Step::tick(),
    ]);
    for n in 1..=2 {
        let [a, b, c, d] = words();
        let uuid = format!("[I; {a}, {b}, {c}, {d}]");
        steps.extend([
            Step::new(Owner(n), "_core", Reply::Quiet, 10000),
            Step::tick(),
            Step::new(
                Join(n),
                format!("_home-audit-read {port} {ACTOR}"),
                Reply::Message(format!("{ACTOR} joined the game")),
                10000,
            ),
            Step::tick(),
            Step::field("Pos", "[8.5d, 200d, 8.5d]"),
            Step::field("UUID", &uuid),
            Step::tick().wait(1250),
            Step::field("Pos", "[8.5d, 200d, 8.5d]"),
            Step::field("OnGround", "1b"),
            Step::field("Health", "20f"),
            Step::field("Inventory", "[]"),
            Step::field("UUID", &uuid),
            Step::new(Sample(n), "receive login_scene + read", Reply::Quiet, 10000),
            Step::tick(),
            Step::new(
                Commit(n),
                "deliver read and verify durable revisions",
                Reply::Quiet,
                20000,
            ),
            Step::new(
                Leave(n),
                "done",
                Reply::Message(format!("{ACTOR} left the game")),
                6000,
            ),
            Step::new(Exit(n), "close", Reply::Quiet, 3000),
        ]);
        if n == 1 {
            steps.extend([
                Step::tick(),
                Step::block(r, "absent", 201, 11, "glowstone"),
                Step::set("sea_lantern"),
                Step::block(r, "absent", 201, 11, "sea_lantern"),
                Step::tick().wait(2000),
                Step::new(CheckPrefix, "read unchanged pause", Reply::Quiet, 3000),
                Step::new(Controls, "resume synthetic controls", Reply::Quiet, 4000),
            ]);
        }
    }
    steps.push(Step::new(Stop, "stop", Reply::Shutdown, 15000));
    steps
}

// As in the grounded Survival fixture, bind complete lines to the command's log interval.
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
        "C12_",
        "The game time is ",
        " joined the game",
        " left the game",
        "Teleported ",
        " has the following entity data:",
        ACTOR,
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

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    pub step: Step,
    pub start: Stamp,
    pub end: Stamp,
    pub before: usize,
    pub after: usize,
    pub server: Process,
    pub listener: String,
    pub tick: Option<u64>,
    pub evidence: Value,
}
impl Step {
    pub fn ready(&self, log: &str, start: usize) -> Result<bool> {
        let end = log.rfind('\n').map_or(0, |p| p + 1);
        let rows = events(log, start, end)?;
        Ok(rows.len() >= if self.action == Action::Start { 2 } else { 1 })
    }
    pub fn parse(&self, log: &str, start: usize, end: usize) -> Result<Option<u64>> {
        let rows = events(log, start, end)?;
        let mut tick = None;
        let ok = match (&self.reply, rows.as_slice()) {
            (Reply::Boot(bind), [(_, start), (_, ready)]) => {
                message(
                    start,
                    "Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777) | 1.26.70 Bedrock (Protocol 2259)",
                ) && message(ready, bind)
            }
            (Reply::Message(expected), [(_, line)]) => message(line, expected),
            (Reply::Line(expected), [(_, line)]) => *line == expected,
            (Reply::Tick, [(_, line)]) => {
                tick = line
                    .strip_prefix("The game time is ")
                    .and_then(|t| t.strip_suffix(" tick(s)"))
                    .and_then(|v| v.parse().ok());
                tick.is_some_and(|t| *line == format!("The game time is {t} tick(s)"))
            }
            (Reply::Shutdown, [(_, "Stopping the server"), (_, saved), (_, stopped)]) => {
                message(saved, "Completed save!") && message(stopped, "The server has stopped.")
            }
            (Reply::Quiet, []) => true,
            (_, []) if self.action == Action::Poll => true,
            _ => false,
        };
        ensure!(ok, "missing or conflicting reply for {}", self.command);
        Ok(tick)
    }
}
pub(super) fn history(r: &Registration, log: &str, events_in: &[Event]) -> Result<()> {
    let first = events_in.first().ok_or_else(|| eyre!("empty history"))?;
    ensure!(
        first.server.pid > 0
            && first.server.start_ticks > 0
            && !first.listener.is_empty()
            && first.before == 0,
        "missing server identity"
    );
    let mut end = first.start;
    let mut last = 0;
    let mut clock = 0;
    let mut load = None;
    let mut loaded = false;
    let mut stream = events_in.iter();
    for step in &r.commands {
        if loaded && step.action == Action::Poll {
            continue;
        }
        let e = stream
            .next()
            .ok_or_else(|| eyre!("missing registered operation"))?;
        ensure!(
            e.step == *step && first.server == e.server && first.listener == e.listener,
            "wrong order or server change"
        );
        quiet(log, last, e.before)?;
        ensure!(
            e.start.since(end)? >= step.delay_ms * 1000
                && e.end.since(e.start)?
                    <= step.limit_ms * 1000
                        + if step.action == Action::Poll {
                            20_000
                        } else {
                            0
                        },
            "operation outside budget"
        );
        ensure!(step.parse(log, e.before, e.after)? == e.tick, "forged tick");
        if step.action == Action::Poll {
            let started = *load.get_or_insert(e.start);
            loaded = !events(log, e.before, e.after)?.is_empty();
            ensure!(
                e.end.since(started)? <= 15_000_000 && (loaded || e.end.since(e.start)? >= 250_000),
                "invalid load window"
            );
        } else if load.is_some() {
            ensure!(loaded, "world never loaded");
        }
        if let Some(t) = e.tick {
            ensure!(t >= clock, "world time reversed");
            if step.delay_ms > 0 {
                ensure!(t > clock, "world did not advance");
            }
            clock = t;
        }
        end = e.end;
        last = e.after;
    }
    ensure!(
        stream.next().is_none() && last == log.len() && end.since(first.start)? <= 180_000_000,
        "unregistered continuation or duration"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_partial_and_duplicate_responses() {
        let t = Step::tick();
        let l = "The game time is 28 tick(s)\n";
        assert_eq!(t.parse(l, 0, l.len()).unwrap(), Some(28));
        assert!(t.parse(l, 0, l.len() - 1).is_err());
        assert!(t.parse(l, l.len(), l.len()).is_err());
        assert!(t.parse(&l.repeat(2), 0, l.len() * 2).is_err());
    }
}
