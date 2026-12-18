//! Fixed probes only. All belong to the parent. Preparation finishes before
//! launch authorization. No change to blocks, tickets or spawn on B.
use super::*;

type Step = (String, String);
const OVER: &str = "execute in minecraft:overworld";
fn force() -> Step {
    (
        format!("{OVER} run forceload add 0 0"),
        "Marked chunk [0, 0] in minecraft:overworld to be force loaded".into(),
    )
}
fn poll(id: &str, i: usize) -> Step {
    let token = format!("clock_{id}_loaded_{i}");
    (
        format!("{OVER} if loaded 8 199 8 run say {token}"),
        format!("[Server] {token}"),
    )
}
fn geometry(plan: &Plan) -> Vec<Step> {
    let mut out = vec![];
    if !plan.restore() {
        out.push((
            format!("{OVER} run fill 1 199 1 15 199 15 stone"),
            "Successfully filled 225 block(s)".into(),
        ));
    }
    for (y, block) in [(199, "stone"), (200, "air"), (201, "air")] {
        let token = format!("clock_{}_8_{y}_{block}", plan.boot);
        out.push((
            format!("{OVER} if block 8 {y} 8 minecraft:{block} run say {token}"),
            format!("[Server] {token}"),
        ));
    }
    if !plan.restore() {
        out.push((
            format!("{OVER} run setworldspawn 8 200 8"),
            "Set the world spawn point to 8, 200, 8 [0]".into(),
        ));
    }
    out
}
fn identity() -> Vec<Step> {
    let [a, b, c, d] = words();
    [
        ("Pos", "[8.5d, 200d, 8.5d]".into()),
        ("OnGround", "1b".into()),
        ("Health", "20f".into()),
        ("Inventory", "[]".into()),
        ("UUID", format!("[I; {a}, {b}, {c}, {d}]")),
    ]
    .into_iter()
    .map(|(field, data)| {
        (
            format!("data get entity {ACTOR} {field}"),
            format!("{ACTOR} has the following entity data: {data}"),
        )
    })
    .collect()
}
pub fn ready(port: u16) -> String {
    format!("Server is now running. Connect using port: Java Edition: 127.0.0.1:{port}")
}

const FRESH: &str =
    "[WARN] No level.dat in world, creating a new world with seed 1798626643491924375";
fn warning_ok(line: &str, restore: bool) -> bool {
    let line = line.trim_end();
    if line == FRESH {
        return !restore;
    }
    if line
        == "[WARN] The input is not a TTY; falling back to simple logger and ignoring `use_tty` setting"
    {
        return true;
    }
    let text = line.to_ascii_lowercase();
    ![
        "failed",
        "error",
        "fallback",
        "falling back",
        "has no seed",
        "using defaults",
        "using the default",
        "defaulting",
        "missing",
        "restore",
        "loading",
        "revert",
        "save",
        "corrupt",
        "migration",
        "reset",
        "permission",
        "no level.dat",
    ]
    .iter()
    .any(|word| text.contains(word))
}

pub fn startup(cwd: &Path, restore: bool) -> Result<()> {
    let latest = text(&cwd.join("logs/latest.log"))?;
    ensure!(
        latest.matches(FRESH).count() == usize::from(!restore)
            && latest.lines().all(|l| l.starts_with("[INFO] ")
                || (l.starts_with("[WARN] ") && warning_ok(l, restore))),
        "startup failure or fallback"
    );
    Ok(())
}
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Command {
    request: String,
    begin: usize,
    end: usize,
    started: u64,
    observed: u64,
}
fn response(log: &str, step: &Step) -> usize {
    log.lines()
        .filter(|line| {
            if step.1.starts_with("[Server]") {
                line.ends_with(&step.1)
            } else {
                *line == step.1
            }
        })
        .count()
}

impl runtime::Live<'_> {
    pub fn log(&self) -> Result<String> {
        text(&self.dir.join("server.log"))
    }
    pub fn wait(&mut self, needle: &str, until: u64) -> Result<()> {
        loop {
            self.poll()?;
            ensure!(millis()? <= until, "timeout waiting for {needle}");
            if self.log()?.contains(needle) {
                return Ok(());
            }
            sleep(Duration::from_millis(12));
        }
    }
    pub fn write(&mut self, cmd: &str) -> Result<()> {
        let input = self
            .server
            .0
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("server console lost"))?;
        append(&self.dir.join("commands.jsonl"), &cmd)?;
        writeln!(input, "{cmd}")?;
        input.flush()?;
        Ok(())
    }
    fn step(&mut self, step: Step, is_poll: bool) -> Result<bool> {
        let begin = self.log()?.len();
        self.poll()?;
        let started = millis()?;
        self.write(&step.0)?;
        let (observed, end, found) = loop {
            self.poll()?;
            let log = self.log()?;
            let observed = millis()?;
            let n = response(
                log.get(begin..).ok_or_else(|| eyre!("console truncated"))?,
                &step,
            );
            let elapsed = observed
                .checked_sub(started)
                .ok_or_else(|| eyre!("clock regression"))?;
            ensure!(
                n <= 1 && elapsed <= if is_poll { 350 } else { 3000 },
                "command response {}",
                step.0
            );
            if n == 1 || is_poll && elapsed >= 250 {
                break (observed, log.len(), n == 1);
            }
            sleep(Duration::from_millis(10));
        };
        append(
            &self.dir.join("responses.jsonl"),
            &Command {
                request: step.0,
                begin,
                end,
                started,
                observed,
            },
        )?;
        Ok(found)
    }
    pub fn prepare(&mut self, plan: &Plan) -> Result<usize> {
        if !plan.restore() {
            self.step(force(), false)?;
        }
        let started = millis()?;
        for i in 0..60 {
            let found = self.step(poll(&plan.boot, i), true)?;
            ensure!(millis()? <= started + 15000, "loaded deadline");
            if found {
                for step in geometry(plan) {
                    self.step(step, false)?;
                }
                return Ok(i + 1);
            }
        }
        bail!("unloaded chunk")
    }
    pub fn identity(&mut self) -> Result<()> {
        for step in identity() {
            self.step(step, false)?;
        }
        Ok(())
    }
}

pub(super) fn ordered(run: &runtime::Boot, preparing: bool, started: u64, observed: u64) -> bool {
    started <= observed
        && if preparing {
            run.ready.stamp_ms <= started && observed <= run.player_start.ms
        } else {
            run.ingested.first().is_some_and(|at| started >= at.ms)
                && started >= run.connected.stamp_ms
                && observed <= run.checked.stamp_ms
        }
}
pub fn check(dir: &Path, plan: &Plan, run: &runtime::Boot) -> Result<()> {
    let log = text(&dir.join("server.log"))?;
    let server = text(&dir.join("copy/logs/latest.log"))?;
    let mut tagged = log
        .lines()
        .filter(|s| s.starts_with("\x1b[2m"))
        .map(|s| {
            if let Some((_, body)) = s.split_once("\x1b[0m \x1b[32m INFO\x1b[0m ") {
                format!("[INFO] {body}")
            } else if let Some((_, body)) = s.split_once("\x1b[0m \x1b[33m WARN\x1b[0m ") {
                format!("[WARN] {body}")
            } else {
                "invalid level".into()
            }
        })
        .collect::<Vec<_>>();
    tagged.sort_unstable();
    let mut persisted = server.lines().collect::<Vec<_>>();
    persisted.sort_unstable();
    startup(&dir.join("copy"), plan.restore())?;
    ensure!(
        server.ends_with('\n')
            && tagged == persisted
            && ![
                "panicked at",
                "Failed to save",
                " ERROR",
                " was slain",
                " died",
                "emo-clock-fault="
            ]
            .iter()
            .any(|s| log.contains(s)),
        "save failure or fallback"
    );
    let mut tail = log.as_str();
    for token in [
        "Starting Pumpkin 0.2.2+26.3-26.70 Java Minecraft (Protocol 777)",
        &ready(plan.port),
        &format!("{ACTOR} joined the game"),
        &format!("{ACTOR} left the game"),
        "Completed save!",
        "The server has stopped.",
    ] {
        ensure!(log.matches(token).count() == 1, "server log {token}");
        tail = tail
            .split_once(token)
            .ok_or_else(|| eyre!("log order {token}"))?
            .1;
    }
    ensure!(
        log.matches(" joined the game").count() == 1 && log.matches(" left the game").count() == 1,
        "extra player"
    );
    let history: Vec<Command> = rows(&dir.join("responses.jsonl"))?;
    let commands: Vec<String> = rows(&dir.join("commands.jsonl"))?;
    let count = run.polls;
    ensure!((1..=60).contains(&count), "poll count");
    let mut expected = vec![];
    if !plan.restore() {
        expected.push(force());
    }
    let offset = expected.len();
    expected.extend((0..count).map(|i| poll(&plan.boot, i)));
    expected.extend(geometry(plan));
    let checks = expected.len();
    expected.extend(identity());
    ensure!(
        history.len() == expected.len()
            && commands.len() == history.len() + 1
            && commands.last().is_some_and(|cmd| cmd == "stop"),
        "command count"
    );
    let mut prev = (0, run.ready.stamp_ms);
    for (i, (step, h)) in expected.iter().zip(&history).enumerate() {
        let body = log
            .get(h.begin..h.end)
            .ok_or_else(|| eyre!("response offsets"))?;
        let poll = (offset..offset + count).contains(&i);
        let missing = poll && i + 1 < offset + count;
        let elapsed = h
            .observed
            .checked_sub(h.started)
            .ok_or_else(|| eyre!("response regression"))?;
        ensure!(
            commands[i] == step.0
                && h.request == step.0
                && response(body, step) == usize::from(!missing)
                && prev.0 <= h.begin
                && prev.1 <= h.started
                && (!missing || elapsed >= 250)
                && elapsed <= if poll { 350 } else { 3000 }
                && ordered(run, i < checks, h.started, h.observed),
            "console replay {}",
            step.0
        );
        prev = (h.end, h.observed);
    }
    ensure!(
        history[offset + count - 1].observed - history[offset].started <= 15000
            && log[history[checks - 1].end..history[checks].begin]
                .contains(&format!("{ACTOR} joined the game"))
            && log[prev.0..].contains(&format!("{ACTOR} left the game")),
        "join or load boundary"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_and_fresh_world_warnings_are_distinct() {
        assert!(warning_ok(FRESH, false));
        assert!(!warning_ok(FRESH, true));
        for warning in [
            "[WARN] world_gen_settings.dat has no seed",
            "[WARN] Failed to load player",
            "[WARN] Missing chunk_tickets.dat",
            "[WARN] Falling back to a new world",
            "[WARN] No palette data! Defaulting...",
        ] {
            assert!(!warning_ok(warning, true));
        }
        assert!(warning_ok(
            "[WARN] The input is not a TTY; falling back to simple logger and ignoring `use_tty` setting",
            true
        ));
    }
}
