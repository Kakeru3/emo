//! Pre-entry setup and independent checks by the owning parent only.
use super::*;

const DIM: &str = "execute in minecraft:overworld";
pub(super) type Step = (String, String);

fn force() -> Step {
    (
        format!("{DIM} run forceload add 0 0"),
        "Marked chunk [0, 0] in minecraft:overworld to be force loaded".into(),
    )
}
fn poll(id: &str, i: usize) -> Step {
    let token = format!("route_{id}_loaded_{i}");
    (
        format!("{DIM} if loaded 8 199 8 run say {token}"),
        format!("[Server] {token}"),
    )
}
fn geometry(id: &str) -> Vec<Step> {
    let mut out = vec![(
        format!("{DIM} run fill 1 199 1 15 199 15 stone"),
        "Successfully filled 225 block(s)".into(),
    )];
    for (y, block) in [(199, "stone"), (200, "air"), (201, "air")] {
        let token = format!("route_{id}_{y}_{block}");
        out.push((
            format!("{DIM} if block 8 {y} 8 minecraft:{block} run say {token}"),
            format!("[Server] {token}"),
        ));
    }
    out.push((
        format!("{DIM} run setworldspawn 8 200 8"),
        "Set the world spawn point to 8, 200, 8 [0]".into(),
    ));
    out
}
pub(super) fn checks(measured: bool, case: Case) -> Vec<Step> {
    let player = azalea::account::Account::offline(ACTOR).uuid();
    let [a, b, c, d]: [i32; 4] = std::array::from_fn(|i| {
        i32::from_be_bytes(player.as_bytes()[4 * i..4 * i + 4].try_into().unwrap())
    });
    let mut out = vec![];
    for (field, value) in [
        ("Pos", "[8.5d, 200d, 8.5d]".into()),
        ("OnGround", "1b".into()),
        ("Health", "20f".into()),
        ("UUID", format!("[I; {a}, {b}, {c}, {d}]")),
    ] {
        out.push((
            format!("data get entity {ACTOR} {field}"),
            format!("{ACTOR} has the following entity data: {value}"),
        ));
    }
    if case == Case::Setup {
        out.push((format!("give {ACTOR} apple 3"), "Gave 3 ".into()));
    }
    if hungry(measured, case) {
        out.push((
            format!("effect give {ACTOR} minecraft:hunger 3 255 true"),
            "Applied effect ".into(),
        ));
    }
    out
}
pub(super) fn hungry(measured: bool, case: Case) -> bool {
    case == if measured { Case::Full } else { Case::Setup }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Command {
    request: String,
    begin: usize,
    end: usize,
    pub started_ms: u64,
    pub observed_ms: u64,
}
fn response(log: &str, step: &Step) -> usize {
    log.lines()
        .filter(|line| {
            if step.1.starts_with("[Server]") {
                line.ends_with(&step.1)
            } else if step.0.starts_with("give ") || step.0.starts_with("effect ") {
                line.starts_with(&step.1) && line.ends_with(ACTOR)
            } else {
                *line == step.1
            }
        })
        .count()
}

pub(super) struct Console {
    pub server: Owned,
    pub dir: PathBuf,
    pub history: Vec<Command>,
}
impl Console {
    pub fn log(&self) -> Result<String> {
        text(&self.dir.join("server.log"))
    }
    pub fn wait(&mut self, before: usize, needle: &str, seconds: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            self.server.alive()?;
            if self
                .log()?
                .get(before..)
                .is_some_and(|log| log.contains(needle))
            {
                return Ok(());
            }
            ensure!(Instant::now() < end, "missing server output {needle}");
            sleep(Duration::from_millis(15));
        }
    }
    pub fn step(&mut self, step: Step, poll: bool) -> Result<bool> {
        let begin = self.log()?.len();
        self.server.alive()?;
        let started_ms = millis()?;
        let input = self
            .server
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("no server console"))?;
        writeln!(input, "{}", step.0)?;
        input.flush()?;
        let (observed, end) = loop {
            self.server.alive()?;
            let log = self.log()?;
            let body = log.get(begin..).ok_or_else(|| eyre!("log truncated"))?;
            let count = response(body, &step);
            if count == 1 {
                break (true, log.len());
            }
            ensure!(count == 0, "duplicate response");
            let elapsed = millis()?
                .checked_sub(started_ms)
                .ok_or_else(|| eyre!("console clock regression"))?;
            if elapsed >= if poll { 250 } else { 3000 } {
                ensure!(poll, "no acknowledgement for {}", step.0);
                break (false, log.len());
            }
            sleep(Duration::from_millis(12));
        };
        let command = Command {
            request: step.0,
            begin,
            end,
            started_ms,
            observed_ms: millis()?,
        };
        append(&self.dir.join("commands.jsonl"), &command)?;
        self.history.push(command);
        Ok(observed)
    }
    pub fn prepare(&mut self, id: &str) -> Result<usize> {
        self.step(force(), false)?;
        for i in 0..60 {
            if self.step(poll(id, i), true)? {
                for step in geometry(id) {
                    self.step(step, false)?;
                }
                return Ok(i + 1);
            }
        }
        bail!("spawn not loaded")
    }
}

pub(super) struct Transcript {
    steps: Vec<Step>,
    entries: Vec<(usize, usize)>,
}

// Replay the fixed commands and their ordering from the proof alone. The
// original server log is a separate, mandatory check for a physical result.
pub(super) fn transcript(plan: &Plan, world: &World) -> Result<Transcript> {
    ensure!((1..=60).contains(&world.polls), "load deadline");
    let mut expected = vec![force()];
    expected.extend((0..world.polls).map(|i| poll(&plan.boot, i)));
    expected.extend(geometry(&plan.boot));
    let mut entries = vec![];
    let commands = &world.commands;
    for (attempt, case) in world.attempts.iter().zip(plan.cases()) {
        let next = expected.len();
        let batch = checks(plan.measured, case);
        let last = next + batch.len() - 1;
        let begin = commands
            .get(next)
            .ok_or_else(|| eyre!("missing entry proof"))?;
        let end = commands
            .get(last)
            .ok_or_else(|| eyre!("missing identity proof"))?;
        let before = &commands[next - 1];
        ensure!(
            before.observed_ms <= attempt.before.stamp_ms
                && attempt.connected.stamp_ms <= begin.started_ms
                && end.observed_ms <= attempt.commit.durable_ms,
            "entry order"
        );
        entries.push((next, last));
        expected.extend(batch);
    }
    ensure!(expected.len() == commands.len(), "console count");
    let mut prev = (0, world.launched_ms);
    for (i, (step, c)) in expected.iter().zip(commands).enumerate() {
        let poll = (1..=world.polls).contains(&i);
        let missing = poll && i < world.polls;
        let elapsed = c
            .observed_ms
            .checked_sub(c.started_ms)
            .ok_or_else(|| eyre!("console chronology"))?;
        ensure!(
            c.request == step.0
                && c.begin >= prev.0
                && c.begin <= c.end
                && (missing || c.begin < c.end)
                && c.end as u64 <= MAX
                && c.started_ms >= prev.1
                && c.observed_ms <= world.stopping_ms
                && (!missing || elapsed >= 250)
                && elapsed <= if poll { 400 } else { 3200 },
            "console proof {}",
            step.0
        );
        prev = (c.end, c.observed_ms);
    }
    Ok(Transcript {
        steps: expected,
        entries,
    })
}

pub(super) fn replay(plan: &Plan, world: &World, log: &str) -> Result<()> {
    let transcript = transcript(plan, world)?;
    let commands = &world.commands;
    for (next, last) in transcript.entries {
        let begin = &commands[next];
        let end = &commands[last];
        let start = commands[next - 1].end;
        let pre = log
            .get(start..begin.begin)
            .ok_or_else(|| eyre!("entry offsets"))?;
        let to = commands.get(last + 1).map_or(log.len(), |c| c.begin);
        let post = log
            .get(end.end..to)
            .ok_or_else(|| eyre!("departure offsets"))?;
        ensure!(
            pre.matches(&format!("{ACTOR} joined the game")).count() == 1
                && post.matches(&format!("{ACTOR} left the game")).count() == 1,
            "missing join or departure"
        );
    }
    ensure!(
        log.matches(" joined the game").count() == world.attempts.len()
            && log.matches(" left the game").count() == world.attempts.len()
            && log.contains("Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777)")
            && log.contains(&ready(plan.port))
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
            .any(|s| log.contains(s)),
        "server lifecycle"
    );
    for (i, (step, c)) in transcript.steps.iter().zip(commands).enumerate() {
        let missing = i > 0 && i < world.polls;
        let body = log
            .get(c.begin..c.end)
            .ok_or_else(|| eyre!("console offsets"))?;
        ensure!(
            response(body, step) == usize::from(!missing),
            "console proof {}",
            step.0
        );
    }
    Ok(())
}
pub(super) fn ready(port: u16) -> String {
    format!("Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}")
}
