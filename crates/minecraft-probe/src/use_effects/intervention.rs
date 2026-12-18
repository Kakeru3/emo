//! Parent-only negative controls. A server notification can never open an
//! admission or send a packet through the client.
use super::*;

pub(crate) fn steps(scenario: Scenario, case: Case) -> Vec<console::Step> {
    let amp = match (scenario, case) {
        (Scenario::External, Case::Interrupt) => 3,
        (Scenario::Rival, Case::Use) => 0,
        _ => return vec![],
    };
    let mut out = vec![(
        format!("effect give {ACTOR} minecraft:saturation 1 {amp} true"),
        format!("Applied effect Saturation to {ACTOR}"),
    )];
    if scenario == Scenario::External {
        out.push((
            format!("clear {ACTOR} minecraft:apple 1"),
            format!("Removed 1 item(s) from player {ACTOR}"),
        ));
    }
    out
}

fn local_prefix(start: &AttemptStart, deadline: Instant) -> Result<Vec<Enqueue>> {
    let operations = start.assignment.instructions(&start.pre)?;
    ensure!(
        !operations.is_empty() && operations.len() == start.commit.admissions.len(),
        "intervention without closed admissions"
    );
    loop {
        let raw = text(&start.dir.join("actor.jsonl"))?;
        let lines = raw.lines().collect::<Vec<_>>();
        ensure!(
            lines.len() <= 1 + operations.len(),
            "actor no longer active"
        );
        if raw.ends_with('\n') && lines.len() == 1 + operations.len() {
            ensure!(
                lines[0] == serde_json::to_string(&start.pre)?,
                "changed starting sample"
            );
            let mut local: Vec<Enqueue> = vec![];
            let mut closed = start.commit.durable_ms;
            for ((op, line), bound) in operations
                .iter()
                .zip(&lines[1..])
                .zip(&start.commit.admissions)
            {
                let action: Enqueue = unique::decode(line.as_bytes())?;
                action.check(op)?;
                let issued = action
                    .until_ms
                    .checked_sub(600)
                    .ok_or_else(|| eyre!("missing intervention permit"))?;
                ensure!(
                    bound.id == op.id
                        && closed <= bound.request_ms
                        && bound.request_ms <= bound.permit_ms
                        && bound.permit_ms <= action.admitted_ms
                        && action.finished_ms <= bound.closed_ms
                        && (start.commit.durable_ms..=bound.request_ms).contains(&issued),
                    "unbound intervention"
                );
                if op.release {
                    let first = local.first().ok_or_else(|| eyre!("unpaired release"))?;
                    // 解除待ちは子で始まる。親の先行許可の閉鎖と重なってよい。
                    ensure!(
                        action.e >= first.e
                            && issued
                                .checked_sub(first.finished_ms)
                                .zip(op.release_after_ms)
                                .is_some_and(|(elapsed, delay)| elapsed >= delay),
                        "premature intervention"
                    );
                }
                closed = bound.closed_ms;
                local.push(action);
            }
            return Ok(local);
        }
        ensure!(Instant::now() < deadline, "local action not recorded");
        sleep(Duration::from_millis(2));
    }
}

// Exactly the evidence available *before* a designated intervention. The
// independent replay also checks the remainder, including the actual writes.
pub(super) fn online(
    reader: &Reader,
    start: &AttemptStart,
    prior: usize,
    peer: &str,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(1100);
    let local = local_prefix(start, deadline)?;
    let receive = || -> Result<Value> {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| eyre!("live prefix deadline"))?;
        Ok(reader.queue.recv_timeout(remaining)?)
    };
    for _ in 0..prior {
        let join = receive()?;
        let leave = receive()?;
        ensure!(
            join["kind"] == "join"
                && leave["kind"] == "leave"
                && join["connection"] == leave["connection"]
                && join["uuid"] == start.pre.uuid
                && leave["uuid"] == start.pre.uuid,
            "prior control participant"
        );
    }
    let join = receive()?;
    let connection = join["connection"]
        .as_u64()
        .ok_or_else(|| eyre!("missing live connection"))?;
    let same = |r: &Value| {
        r["connection"] == connection
            && r["uuid"] == start.pre.uuid
            && r["entity"] == start.pre.entity
            && r["peer"] == peer
    };
    ensure!(join["kind"] == "join" && same(&join), "intervention actor");
    let mut order = join["o"]
        .as_u64()
        .ok_or_else(|| eyre!("missing join order"))?;
    let mut rx = 0;
    let mut tick = 0;
    for kind in ["marker", "use", "active", "release", "clear"] {
        let row = receive()?;
        let n = row["o"]
            .as_u64()
            .ok_or_else(|| eyre!("missing live order"))?;
        let age = row["tick"]
            .as_u64()
            .ok_or_else(|| eyre!("missing world age"))?;
        ensure!(
            row["kind"] == kind
                && row["nonce"] == start.assignment.nonce
                && same(&row)
                && n > order
                && age >= tick,
            "wrong intervention prefix"
        );
        order = n;
        tick = age;
        let bound = match kind {
            "marker" => Some(&local[0].events[0]),
            "use" => Some(&local[0].events[1]),
            "release" => Some(&local[1].events[0]),
            _ => None,
        };
        if let Some(ev) = bound {
            let count = row["rx"]
                .as_u64()
                .ok_or_else(|| eyre!("missing live receive"))?;
            ensure!(
                row["body"] == json!(ev.body)
                    && count > rx
                    && (kind != "use" || count - rx == 1)
                    && row["ms"].as_u64().is_some_and(|ms| ms >= ev.stamp_ms),
                "wrong intervention packet"
            );
            rx = count;
        }
        if !matches!(kind, "marker" | "use") {
            ensure!(row["generation"] == 1, "wrong intervention generation");
        }
        if kind == "active" {
            let at = &local[0].at;
            let held = at.hud.main.as_ref().ok_or_else(|| eyre!("no held item"))?;
            ensure!(
                row["hand"] == "main"
                    && row["default"] == true
                    && row["item"] == json!(held.kind)
                    && row["count"] == held.count
                    && row["slot"] == at.selected
                    && row["uid"]
                        .as_i64()
                        .is_some_and(|v| v != 0 && i32::try_from(v).is_ok()),
                "wrong active item"
            );
            if start.assignment.case == Case::Use {
                break;
            }
        }
    }
    ensure!(
        matches!(reader.queue.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "intervention boundary passed"
    );
    reader.alive()
}

pub(crate) fn window(
    world: &World,
    attempt: &Attempt,
    first: &console::Command,
    last: &console::Command,
) -> Result<()> {
    let interrupted = attempt.assignment.case == Case::Interrupt;
    let gate = if interrupted { "clear" } else { "active" };
    let mut opened = None;
    let mut completed = None;
    for d in &world.messages {
        let row: Value = unique::decode(d.body.as_bytes())?;
        if row["nonce"] == attempt.assignment.nonce {
            if row["kind"] == gate {
                ensure!(opened.replace(d.observed_ms).is_none(), "duplicate trigger");
            }
            if row["kind"] == "complete" {
                completed = row["ms"].as_u64();
            }
        }
    }
    let closed = attempt
        .commit
        .admissions
        .last()
        .ok_or_else(|| eyre!("no control permit"))?;
    ensure!(
        opened.is_some_and(|t| t <= first.started_ms)
            && closed.closed_ms <= first.started_ms
            && last.observed_ms <= attempt.end.post.hud.stamp_ms
            && (interrupted || completed.is_some_and(|t| first.started_ms <= t)),
        "intervention chronology"
    );
    Ok(())
}
