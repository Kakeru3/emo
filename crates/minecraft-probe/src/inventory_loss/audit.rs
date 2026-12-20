//! 読取側はゲーム原列から本人入力、全状態、輸送数を作り直す。
//! 確定済みの行、子が報告した結果、実験の条件のどれからも成功を推定しない。
use super::*;
use database::{Coordinator, Rows, Verify};
use events::{Packet, State, Tx};
use memory::{Closed, Permission, Resolution, Snapshot};
use run::{Acquisition, Archives, Assignment, Evidence, Session, World};

fn signals(role: Role, fresh: bool) -> Vec<Signal> {
    use Signal::*;
    let mut list = vec![Authorized];
    if role.game() {
        list.extend([Join, Joined, Inspect, Ready]);
    }
    list.push(Begin);
    if !fresh {
        match role {
            Role::Gateway => list.push(Enqueued),
            Role::Receiver => list.extend([Ready, Observe, Inspect]),
            _ => {}
        }
    }
    list.push(Complete);
    if role.game() {
        list.extend([Seal, Sealed]);
    }
    list.push(Leave);
    list
}

#[derive(Default)]
struct Custody {
    process: BTreeSet<(u32, String)>,
    nonces: BTreeSet<String>,
    fds: BTreeSet<u64>,
    recordings: BTreeSet<(u64, u64)>,
    socket: Option<i32>,
    expected: BTreeSet<PathBuf>,
}
impl Custody {
    fn session(
        &mut self,
        e: &Evidence,
        a: &Assignment,
        s: &Session,
        after: u64,
        until_time: u64,
    ) -> Result<u64> {
        let path = run::dir(&e.plan.target, a, s.fresh);
        machine::private(&path)?;
        let participants = path.join("participants.json");
        let admission = path.join("admission.json");
        let admitted: BTreeMap<Role, Admit> = read(&admission)?;
        ensure!(
            admitted.len() == s.workers.len()
                && s.workers.len() == Role::roles(s.fresh).len()
                && read::<Session>(&participants)? == *s,
            "participant roster"
        );
        self.expected.extend([participants, admission]);
        let mut exited = 0;
        for role in Role::roles(s.fresh) {
            let w = s.worker(role)?;
            w.id.check(&e.owner, e.plan.inode, s.fresh)?;
            let p = &w.id.process;
            ensure!(
                self.process.insert((p.pid, p.start.clone()))
                    && self.nonces.insert(w.id.nonce.clone())
                    && self.fds.insert(w.id.admin)
                    && self.recordings.insert(w.id.recording)
                    && self.fds.insert(w.id.supervisor)
                    && w.id.links.values().all(|n| *n > 0 && self.fds.insert(*n)),
                "reused participant or endpoint"
            );
            let entry = admitted
                .get(&role)
                .ok_or_else(|| eyre!("missing admission"))?;
            if let Some(fd) = entry.postgres_fd {
                ensure!(
                    fd >= 3 && self.socket.is_none_or(|v| v == fd),
                    "unregistered PG endpoint"
                );
                self.socket = Some(fd);
            }
            ensure!(
                w.id.role == role
                    && entry.me == w.id
                    && entry.owner == e.owner
                    && entry.gateway == s.worker(Role::Gateway)?.id
                    && entry.life == a.life
                    && entry.fresh == s.fresh
                    && entry.port == if role.game() { a.port } else { None }
                    && entry.intercept == (role == Role::Relay).then_some(a.intercept)
                    && entry.postgres_fd.is_some() == (role == Role::Coordinator),
                "wrong role or shared controls"
            );
            ensure!(
                w.id.launched >= after
                    && s.authorized >= w.id.launched
                    && w.exited <= until_time
                    && w.signals
                        .iter()
                        .map(|r| r.event.clone())
                        .collect::<Vec<_>>()
                        == signals(role, s.fresh)
                    && w.signals
                        .iter()
                        .all(|r| r.at >= s.authorized && r.at <= w.exited)
                    && w.signals.windows(2).all(|pair| pair[0].at <= pair[1].at)
                    && w.exited < until(w.time(Signal::Leave)?, 12 * SECONDS)?,
                "child lifecycle"
            );
            exited = exited.max(w.exited);
            self.expected.insert(path.join(format!("{role:?}.log")));
            self.expected.insert(path.join(format!("{role:?}.events")));
            self.expected.insert(path.join(format!("{role:?}.json")));
        }
        Ok(exited)
    }
    fn files(mut self, e: &Evidence) -> Result<()> {
        let root = &e.plan.target;
        for name in [
            "initdb.log",
            "postgres.log",
            "registration.json",
            "database.json",
            "rows.json",
        ] {
            self.expected.insert(root.join(name));
        }
        for name in e.files.keys() {
            let path = root.join(name);
            if self.expected.remove(&path) {
                continue;
            }
            ensure!(
                e.plan.mode == Mode::Physical
                    && e.plan.assignments.iter().any(|a| {
                        let dir = root.join(&a.life.world);
                        path.starts_with(dir.join("server"))
                            || path == dir.join("registered.toml")
                            || path == dir.join("server.log")
                    }),
                "unregistered original"
            );
        }
        ensure!(self.expected.is_empty(), "missing original");
        Ok(())
    }
}

fn game(l: &Life, log: &GameLog, actor: bool, fresh: bool, give: Option<u64>) -> Result<State> {
    ensure!(l.mode == log.source, "mixed game archive");
    let initial = if fresh {
        1
    } else if actor {
        2
    } else {
        0
    };
    log.prepared.check(l, actor, fresh, initial)?;
    log.pre.check(l, actor, fresh, initial)?;
    log.prepared.recheck(&log.pre)?;
    let n = log.post.count()?;
    ensure!(n == 1 || (!fresh && actor && n == 2), "unexpected balance");
    log.post.check(l, actor, fresh, n)?;
    ensure!(
        !log.rx.is_empty() && log.rx.len() <= 8192,
        "game receive count"
    );
    let mut samples = vec![&log.prepared, &log.pre];
    if actor && !fresh {
        let [tx] = log.tx.as_slice() else {
            bail!("ordinary send count")
        };
        let at = log
            .enqueue
            .as_ref()
            .ok_or_else(|| eyre!("missing execution boundary"))?;
        log.pre.recheck(at)?;
        ensure!(
            tx.packet == events::q_packet()?
                && tx.high == at.high
                && tx.at >= at.at
                && tx.ecs == at.body.ecs,
            "send observer packet or endpoint"
        );
        samples.push(at);
    } else {
        ensure!(
            log.tx.is_empty() && log.enqueue.is_none() && log.response.is_none(),
            "unauthorized operation"
        );
    }
    log.post.recheck(&log.final_sample)?;
    samples.extend([&log.post, &log.final_sample]);
    ensure!(
        samples
            .windows(2)
            .all(|a| a[0].at <= a[1].at && a[0].high <= a[1].high)
            && log.final_sample.high <= log.rx.len() as u64
            && log
                .finish
                .as_ref()
                .map_or(log.final_sample.high, |end| end.received)
                == log.rx.len() as u64,
        "observation bounds"
    );
    let boundary = log.enqueue.as_ref().unwrap_or(&log.pre);
    let mut state = State::default();
    let mut changes = vec![];
    let mut last_count = initial;
    for (index, row) in log.rx.iter().enumerate() {
        state.sealed = row.seq > log.final_sample.high;
        let packet = row.packet.incoming()?;
        let took = state.apply(row, &packet, actor)?;
        if row.seq == log.pre.high {
            state.preflight(actor, fresh, give)?;
        }
        if row.seq == log.prepared.high && l.mode == Mode::Physical {
            ensure!(
                state.absolute_position && state.seat_chunk,
                "missing physical position or chunk"
            );
        }
        if took && actor {
            let emission = log
                .response
                .as_ref()
                .ok_or_else(|| eyre!("missing response"))?;
            ensure!(
                emission.trigger == *row
                    && log
                        .rx
                        .get(index + 1)
                        .is_none_or(|next| emission.result.end <= next.at),
                "response trigger"
            );
        }
        for s in samples.iter().filter(|s| s.high == row.seq) {
            ensure!(
                state.observation(l, actor, fresh, s.body.clone(), s.at)? == **s
                    && log.rx.get(index + 1).is_none_or(|next| next.at >= s.at),
                "invented display, revision or late event"
            );
        }
        if row.seq > log.pre.high {
            let slot = state.slots.get(36).ok_or_else(|| eyre!("missing hand"))?;
            if slot.quantity != last_count {
                ensure!(
                    !fresh
                        && row.seq > boundary.high
                        && slot.changed == row.seq
                        && slot.quantity == 1
                        && changes.is_empty(),
                    "unregistered inventory change"
                );
                changes.push(row.seq);
                last_count = slot.quantity;
            }
        }
    }
    ensure!(
        last_count == n
            && changes.len() == usize::from(n != initial)
            && log.post.slots[36].changed
                == changes
                    .first()
                    .copied()
                    .unwrap_or(log.pre.slots[36].changed),
        "old or repeated slot update"
    );
    if fresh {
        ensure!(
            state.spawn == 0 && state.take == 0,
            "fresh session contains action"
        );
    } else {
        ensure!(
            state.spawn > boundary.high
                && state.contents > state.spawn
                && state.take > state.contents
                && state.take <= log.post.high,
            "item order or missing take"
        );
        if actor {
            ensure!(log.response.is_some(), "unissued result");
        }
    }
    if l.mode == Mode::Synthetic {
        let mut expected = events::synthetic_pre(actor, fresh);
        if !fresh {
            expected.extend(events::synthetic_post(actor));
        }
        ensure!(expected.len() == log.rx.len(), "synthetic sequence length");
        for (p, r) in expected.iter().zip(&log.rx) {
            ensure!(Packet::from(p)? == r.packet, "wrong synthetic source");
        }
    }
    Ok(state)
}

fn finish(session: &Session, role: Role, log: &GameLog, state: &State) -> Result<()> {
    if log.source == Mode::Synthetic {
        ensure!(
            log.finish.is_none()
                && log.maintenance.is_empty()
                && log.rx.len() as u64 == log.final_sample.high,
            "fabricated physical departure"
        );
        return Ok(());
    }
    let end = log
        .finish
        .as_ref()
        .ok_or_else(|| eyre!("incomplete physical exit"))?;
    let p = session.worker(role)?;
    let join = p.time(Signal::Join)?;
    // フラグ設定は準備標本と別の World 取得。行順と排他は journal で復元。
    let ready = p.time(Signal::Ready)?;
    let leave = p.time(Signal::Leave)?;
    let first_leave = session.worker(Role::Gateway)?.time(Signal::Leave)?;
    ensure!(
        leave <= end.requested
            && end.requested <= end.disconnected
            && end.disconnected < until(end.requested, 3 * SECONDS)?
            && end.disconnected <= end.stopped
            && end.stopped <= p.exited
            && end.stopped < until(end.disconnected, 3 * SECONDS)?
            && end.errors == 0
            && end.reason.is_none()
            && end.received == state.seq
            && end.received == log.rx.len() as u64
            && state.stamp <= end.disconnected
            && end.actions == log.tx.len()
            && end.maintenance == log.maintenance.len()
            && (1..=8192).contains(&end.maintenance),
        "incomplete game termination"
    );
    for t in [
        state.peer_untracked,
        state.peer_removed,
        state.peer_unlisted,
    ]
    .into_iter()
    .flatten()
    {
        ensure!(
            role == Role::Receiver
                && t >= first_leave
                && t >= log.final_sample.at
                && t <= end.disconnected,
            "unexpected participant exit"
        );
    }
    let mut last = join;
    let mut high = 0;
    for t in &log.maintenance {
        let packet = t.packet.outgoing()?;
        ensure!(
            t.ecs == log.pre.body.ecs
                && last <= t.at
                && t.at <= end.disconnected
                && high <= t.high
                && t.high <= state.seq
                && (t.high == 0 || log.rx[t.high as usize - 1].at <= t.at)
                && log.rx.get(t.high as usize).is_none_or(|row| row.at >= t.at)
                && events::maintenance(&packet, t.at <= ready),
            "unauthorized maintenance or late action"
        );
        last = t.at;
        high = t.high;
    }
    Ok(())
}

fn match_pair(
    sender: &GameLog,
    other: &GameLog,
    first: &State,
    second: &State,
    q: &Tx,
) -> Result<()> {
    ensure!(
        first.peer == second.actor
            && second.peer == first.actor
            && second.actor == first.picked
            && first.picked == second.picked
            && first.item == second.item
            && first.item.is_some()
            && first.actor != second.actor
            && sender.pre.login != other.pre.login,
        "participant or item disagreement"
    );
    let spawn = |log: &GameLog, index: u64| -> Result<u64> {
        let i = usize::try_from(index)?
            .checked_sub(1)
            .ok_or_else(|| eyre!("missing spawn"))?;
        Ok(log.rx.get(i).ok_or_else(|| eyre!("spawn sequence"))?.at)
    };
    ensure!(
        other.pre.at <= q.at
            && spawn(sender, first.spawn)? >= q.at
            && spawn(other, second.spawn)? >= q.at
            && spawn(other, second.take)? < until(q.at, 12 * SECONDS)?,
        "spawn or pickup timing"
    );
    Ok(())
}
fn link<'a>(
    session: &Session,
    role: Role,
    rows: &'a [Wire],
    link: Link,
    order: &[bool],
) -> Result<Vec<&'a Wire>> {
    let w = session.worker(role)?;
    let found = rows.iter().filter(|r| r.link == link).collect::<Vec<_>>();
    ensure!(found.len() == order.len(), "link count {role:?} {link:?}");
    let mut prev = w.time(Signal::Begin)?;
    for (row, &send) in found.iter().zip(order) {
        ensure!(
            row.inode > 0
                && w.id.links.get(&link) == Some(&row.inode)
                && row.send == send
                && row.count == row.raw.len()
                && (1..=FRAME).contains(&row.count)
                && row.begin >= prev
                && row.end >= row.begin
                && row.end <= w.time(Signal::Complete)?,
            "wire endpoint, count or time"
        );
        prev = row.end;
    }
    Ok(found)
}
fn crossing(a: &Wire, b: &Wire) -> Result<()> {
    ensure!(
        a.send
            && !b.send
            && a.link == b.link
            && a.inode != b.inode
            && a.raw == b.raw
            // recv の開始は poll がこのフレームを通知した後。送信完了は
            // 受信と並行するので、送信開始だけを下限とする。
            && a.begin <= b.begin,
        "wire changed or reversed"
    );
    Ok(())
}
fn payload(row: &Wire, t: &impl Serialize) -> Result<()> {
    ensure!(row.raw == encode(t)?, "unexpected payload or side channel");
    Ok(())
}
fn scope_rows(s: &Session, role: Role, rows: &[Wire]) -> Result<()> {
    let names = role.links(s.fresh);
    ensure!(
        rows.iter().all(|w| names.contains(&w.link))
            && rows.windows(2).all(|pair| pair[0].link <= pair[1].link),
        "unexpected alternate route"
    );
    Ok(())
}
fn observation_route(s: &Session, g: &GameLog, c: &Coordinator) -> Result<Vec<Wire>> {
    scope_rows(s, Role::Gateway, &g.deliveries)?;
    scope_rows(s, Role::Coordinator, &c.wires)?;
    let mut observations = vec![&g.pre];
    if !s.fresh {
        observations.push(&g.post);
    }
    let send = link(
        s,
        Role::Gateway,
        &g.deliveries,
        Link::Own,
        &vec![true; observations.len()],
    )?;
    let recv = link(
        s,
        Role::Coordinator,
        &c.wires,
        Link::Own,
        &vec![false; observations.len()],
    )?;
    for ((a, b), obs) in send.iter().zip(&recv).zip(observations) {
        crossing(a, b)?;
        payload(a, obs)?;
        ensure!(a.begin >= obs.at, "observation order");
    }
    Ok(recv.into_iter().cloned().collect())
}

fn control(l: &Life, s: &Session, g: &GameLog, c: &Coordinator, q: &Tx) -> Result<Closed> {
    let send = link(
        s,
        Role::Coordinator,
        &c.wires,
        Link::Control,
        &[true, false],
    )?;
    let recv = link(
        s,
        Role::Gateway,
        &g.deliveries,
        Link::Control,
        &[false, true],
    )?;
    crossing(send[0], recv[0])?;
    crossing(recv[1], send[1])?;
    let grant: Permission = send[0].value()?;
    let actor = &s.worker(Role::Gateway)?.id;
    let op: Intent = decode(grant.payload.as_bytes())?;
    let at = g
        .enqueue
        .as_ref()
        .ok_or_else(|| eyre!("missing boundary"))?;
    grant.check(l, actor, &g.pre, at, q.at)?;
    let ack: Closed = send[1].value()?;
    let closed = c.closed.ok_or_else(|| eyre!("guard not closed"))?;
    ensure!(
        grant.committed == c.applied[0].end
            && grant.granted <= send[0].begin
            && recv[0].end <= at.at
            && ack.gateway == actor.nonce
            && ack.high == at.high
            && ack.message == op.life.message
            && ack.q == q.at
            && ack.finished >= q.at
            && ack.finished <= recv[1].begin
            && send[1].end < until(grant.granted, 750 * MS)?
            && send[1].end <= closed
            && closed < until(grant.granted, 750 * MS)?,
        "admission/ACK chronology"
    );
    Ok(ack)
}

fn route(a: &Assignment, s: &Session, m: &Archives, q: &Tx, ack: Closed) -> Result<Resolution> {
    let g = &m.first;
    let c = &m.coordinator;
    let r = &m.relay;
    let start = link(
        s,
        Role::Gateway,
        &g.deliveries,
        Link::In,
        &[true, true, true],
    )?;
    ensure!(
        r.input.len() == 3 && r.output.len() == if a.intercept { 2 } else { 3 },
        "relay counts"
    );
    let input = link(s, Role::Relay, &r.input, Link::In, &[false, false, false])?;
    let output = link(
        s,
        Role::Relay,
        &r.output,
        Link::Out,
        &vec![true; r.output.len()],
    )?;
    let end = link(
        s,
        Role::Coordinator,
        &c.wires,
        Link::Out,
        &vec![false; r.output.len()],
    )?;
    for (send, recv) in start.iter().zip(&input).chain(output.iter().zip(&end)) {
        crossing(send, recv)?;
    }
    let deadline = until(q.at, 12 * SECONDS)?;
    let last = output.len() - 1;
    payload(start[0], &Pulse::Before)?;
    payload(output[0], &Pulse::Before)?;
    payload(start[2], &Pulse::After)?;
    payload(output[last], &Pulse::After)?;
    ensure!(
        input[0].end <= output[0].begin
            && end[0].end
                <= c.applied[0]
                    .inputs
                    .first()
                    .ok_or_else(|| eyre!("pre journal"))?
                    .started
            && start[2].begin >= deadline
            && input[2].end <= output[last].begin
            && end[last].end < until(deadline, 3 * SECONDS)?,
        "route life checks"
    );
    let emission = g
        .response
        .as_ref()
        .ok_or_else(|| eyre!("missing response"))?;
    let answer: Response = start[1].value()?;
    answer.check(&a.life, &s.worker(Role::Gateway)?.id, start[1].begin)?;
    ensure!(
        emission.result == *start[1]
            && answer.processed == emission.trigger.at
            && answer.q == q.at
            && start[1].begin < until(emission.trigger.at, 250 * MS)?
            && start[1].end < deadline
            && input[1].end <= r.disposition
            && r.disposition < deadline
            && r.disposition <= input[2].begin,
        "emission or disposition"
    );
    let resolution = c
        .resolution
        .as_ref()
        .ok_or_else(|| eyre!("missing cutoff"))?;
    ensure!(
        resolution.cut.observed <= end[last].begin && resolution.cut.observed >= deadline,
        "self cutoff"
    );
    let received = if a.intercept {
        ensure!(
            r.discarded.as_ref() == Some(&input[1].raw),
            "wrong discarded frame"
        );
        None
    } else {
        ensure!(
            c.closed.is_some_and(|closed| closed <= end[1].begin),
            "result before closure"
        );
        ensure!(
            r.discarded.is_none()
                && output[1].raw == input[1].raw
                && output[1].begin >= r.disposition
                && output[1].end < deadline
                && end[1].end < deadline,
            "late or changed response"
        );
        Some(end[1].value()?)
    };
    let rebuilt = Resolution::inspect(
        &a.life,
        &s.worker(Role::Gateway)?.id,
        ack,
        received,
        resolution.cut.clone(),
    )?;
    ensure!(rebuilt == *resolution, "arrival ignored or fabricated");
    Ok(rebuilt)
}

fn state_proof(a: &Assignment, w: &World, m: &Archives) -> Result<(Versions, Response)> {
    let l = &a.life;
    w.survey.check(l.mode)?;
    let [first, second] = &w.sessions;
    let c = &m.coordinator;
    let recovered = &m.resumed;
    ensure!(
        !first.fresh
            && second.fresh
            && c.applied.len() == 2
            && recovered.applied.len() == 1
            && c.claims == ["Claimed", "AlreadyClaimed"]
            && recovered.claims == ["Fenced", "PriorEpoch"]
            && recovered.closed.is_none()
            && recovered.resolution.is_none()
            && m.partner.deliveries.is_empty()
            && m.other_return.deliveries.is_empty(),
        "role history or leaks"
    );
    let sender = game(l, &m.first, true, false, w.survey.give_start()?)?;
    let receiver = game(l, &m.partner, false, false, None)?;
    let fresh = game(l, &m.returned, true, true, None)?;
    let other = game(l, &m.other_return, false, true, None)?;
    ensure!(
        fresh.actor == other.peer
            && fresh.peer == other.actor
            && m.returned.pre.count()? + m.other_return.pre.count()? == 2,
        "return participants"
    );
    let q = &m.first.tx[0];
    match_pair(&m.first, &m.partner, &sender, &receiver, q)?;
    let obs = observation_route(first, &m.first, c)?;
    let current = observation_route(second, &m.returned, recovered)?;
    let ack = control(l, first, &m.first, c, q)?;
    let resolution = route(a, first, m, q, ack)?;
    let first_input = |applied: &database::Applied| -> Result<u64> {
        Ok(applied
            .inputs
            .first()
            .ok_or_else(|| eyre!("no input"))?
            .started)
    };
    let journal = first_input(&c.applied[0])?;
    let adoption = first_input(&c.applied[1])?;
    ensure!(
        c.acquired >= first.worker(Role::Coordinator)?.time(Signal::Begin)?
            && c.acquired <= journal
            && obs[0].end <= journal
            && obs[1].end <= adoption
            && resolution.cut.observed <= adoption
            && m.partner.post.at >= resolution.cut.deadline
            && c.applied[1].end <= first.worker(Role::Coordinator)?.time(Signal::Complete)?
            && recovered.acquired > first.worker(Role::Gateway)?.exited
            && recovered.acquired >= second.worker(Role::Coordinator)?.time(Signal::Begin)?
            && recovered.acquired <= first_input(&recovered.applied[0])?
            && current[0].end <= first_input(&recovered.applied[0])?
            && recovered.applied[0].end
                <= second.worker(Role::Coordinator)?.time(Signal::Complete)?,
        "commit or restart order"
    );
    for (session, log, role, state) in [
        (first, &m.first, Role::Gateway, &sender),
        (first, &m.partner, Role::Receiver, &receiver),
        (second, &m.returned, Role::Gateway, &fresh),
        (second, &m.other_return, Role::Receiver, &other),
    ] {
        let p = session.worker(role)?;
        finish(session, role, log, state)?;
        ensure!(
            log.prepared.at >= p.time(Signal::Inspect)?
                && log.prepared.at <= p.time(Signal::Ready)?
                && log.pre.at >= p.time(Signal::Begin)?
                && log.post.at <= p.time(Signal::Complete)?
                && p.time(Signal::Seal)? <= log.final_sample.at
                && log.final_sample.at <= p.time(Signal::Sealed)?
                && log
                    .rx
                    .iter()
                    .all(|r| r.at >= p.time(Signal::Join).unwrap_or(u64::MAX) && r.at <= p.exited),
            "actor observation outside connection"
        );
    }
    let versions = participant_only(
        l,
        &first.worker(Role::Gateway)?.id,
        &m.first.pre,
        &m.first.post,
        &m.returned.pre,
        &resolution,
    )?;
    let mut rejected = versions[1].0.refusals()?;
    ensure!(rejected == c.refusals, "initial duplicate controls");
    rejected.extend(versions[2].0.refusals()?);
    ensure!(rejected == recovered.refusals, "return duplicate controls");
    let raw = m
        .first
        .response
        .as_ref()
        .ok_or_else(|| eyre!("no emission"))?
        .result
        .value()?;
    Ok((versions, raw))
}
fn participant_only(
    l: &Life,
    g: &Identity,
    pre: &Observation,
    post: &Observation,
    current: &Observation,
    r: &Resolution,
) -> Result<Versions> {
    let dispatch = Snapshot::first(l, g, pre.clone())?;
    let result = dispatch.0.clone().result(r.clone(), post.clone())?;
    let resumed = result.0.clone().resume(current.clone())?;
    Ok(vec![dispatch, result, resumed])
}

// 二世界の後の合成履歴も同じ単調時計で記録した範囲だけを照合する。
// 重複配送と隔離の個々の時刻や PG の UTC から時点を推定しない。
fn history_window(after: u64, history: &database::Replay, stopped: u64) -> Result<()> {
    let a = &history.initial;
    let [input] = a.inputs.as_slice() else {
        bail!("history input count")
    };
    ensure!(
        after <= input.started
            && input.started <= input.ack
            && input.ack <= a.begin
            && a.begin <= a.end
            && a.end <= stopped,
        "history outside collection"
    );
    Ok(())
}

fn chronology(e: &Evidence) -> Result<()> {
    let mut last = e.gathered;
    for (a, w) in e.plan.assignments.iter().zip(&e.worlds) {
        ensure!(
            w.began >= last
                && w.ended >= w.began
                && w.ended < until(w.began, 240 * SECONDS)?
                && w.ended <= e.stopped,
            "world chronology"
        );
        stage::supervisor(&a.life, w)?;
        last = w.ended;
    }
    if let Some(history) = &e.history {
        history_window(last, history, e.stopped)?;
    }
    Ok(())
}

pub(super) fn evaluate(e: &Evidence, rows: &Rows, counterexamples: bool) -> Result<Value> {
    let root = &e.plan.target;
    database::check_pg(&e.pg, &e.owner)?;
    ensure!(
        e.pg.bin == e.plan.bin
            && e.owner.exe == e.plan.program
            && e.owner.uid == e.plan.uid
            && e.owner.boot == e.plan.boot
            && e.worlds.len() == 2
            && e.gathered > 0
            && e.stopped < until(e.gathered, 900 * SECONDS)?
            && read::<(run::Plan, Process, u64)>(&root.join("registration.json"))?
                == (e.plan.clone(), e.owner.clone(), e.gathered)
            && read::<database::Identity>(&root.join("database.json"))? == e.pg,
        "registration or database"
    );
    chronology(e)?;
    let mut custody = Custody::default();
    let mut verifier = Verify::new(rows.clone())?;
    let mut delivered = None;
    let mut reports = vec![];
    for (index, (a, w)) in e.plan.assignments.iter().zip(&e.worlds).enumerate() {
        let path = root.join(&a.life.world);
        machine::private(&path)?;
        ensure!(
            read::<World>(&path.join("world.json"))? == *w,
            "world chronology"
        );
        custody.expected.insert(path.join("world.json"));
        let end = custody.session(e, a, &w.sessions[0], w.began, w.ended)?;
        custody.session(e, a, &w.sessions[1], end, w.ended)?;
        if let stage::Survey::Physical(data) = &w.survey {
            data.verify(
                &path,
                &a.life,
                a.port.ok_or_else(|| eyre!("port"))?,
                &e.owner,
                &w.sessions,
            )?;
        }
        let m = run::archives(e, index, counterexamples)?;
        let (states, reply) = state_proof(a, w, &m)?;
        for ((state, entries), commit) in states
            .iter()
            .zip(m.coordinator.applied.iter().chain(&m.resumed.applied))
        {
            verifier.state(&a.life, state, entries, commit)?;
        }
        verifier.execution(
            &a.life,
            &w.sessions[0].worker(Role::Gateway)?.id.process,
            states[0]
                .0
                .reserved
                .as_ref()
                .ok_or_else(|| eyre!("missing reservation"))?,
        )?;
        if !a.intercept {
            delivered = Some(reply.clone());
        }
        if counterexamples {
            negative(a, w, &m, &states)?;
        }
        let ledger = states[2].0.core.ledger();
        reports.push(json!({"world":a.life.world,"q":m.first.tx.len(),"emissions":usize::from(m.first.response.is_some()),
            "ingress":m.relay.input.len()-2,"discard":usize::from(m.relay.discarded.is_some()),"egress":m.relay.output.len()-2,
            "received":usize::from(states[1].0.resolution.as_ref().and_then(|r|r.reply.as_ref()).is_some()),
            "deadline":until(reply.q,12*SECONDS)?,"processed":reply.processed,"disposition":m.relay.disposition,
            "sender":[m.first.pre.count()?,m.first.post.count()?,m.returned.pre.count()?],
            "recipient":[m.partner.pre.count()?,m.partner.post.count()?,m.other_return.pre.count()?],
            "records":ledger.record_journal().len(),"updates":ledger.weight_journal().len(),
            "credit":ledger.state().total_unique_credited_outcomes,"applied_axes":ledger.state().axis_evidence_counts,
            "reason":states[1].0.resolution.as_ref().map(|r|&r.reason),"next":states[2].0.next,
            "missing":"Q to item creation and debit not uniquely linked","status":"UNKNOWN","resources_reconciled":false}));
    }
    custody.files(e)?;
    match (&e.plan.acquisition, &e.history) {
        (Acquisition::Synthetic { history }, Some(r)) => verifier.history(
            history,
            r,
            &delivered.ok_or_else(|| eyre!("normal delivery"))?,
        )?,
        (Acquisition::Physical { .. }, None) => {}
        _ => bail!("wrong control registration"),
    }
    verifier.finish()?;
    if counterexamples {
        chronology_cases(e)?;
    }
    Ok(Value::Array(reports))
}
fn check_order_rejection(
    name: &str,
    expected: &str,
    digest: &str,
    trial: Result<()>,
) -> Result<()> {
    let Err(error) = trial else {
        bail!("order control accepted {name}")
    };
    ensure!(
        error.to_string() == expected,
        "wrong order rejection for {name}: {error}"
    );
    eprintln!("P6 {name} {digest} {error}");
    Ok(())
}

fn parent_cases(w: &World, mut check: impl FnMut(&str, &str, World) -> Result<()>) -> Result<()> {
    use Role::*;
    use Signal::*;
    for (name, expected, index, event, n, prior, bound) in [
        (
            "observe_before_enqueued",
            "supervisor order Receiver Observe",
            0,
            Observe,
            0,
            Gateway,
            Some(Enqueued),
        ),
        (
            "inspect_before_relay",
            "supervisor order Receiver Inspect",
            0,
            Inspect,
            1,
            Relay,
            Some(Complete),
        ),
        (
            "leave_before_exit",
            "supervisor order Receiver Leave",
            0,
            Leave,
            0,
            Gateway,
            None,
        ),
        (
            "return_leave_before_exit",
            "supervisor order Receiver Leave",
            1,
            Leave,
            0,
            Gateway,
            None,
        ),
    ] {
        let mut copy = w.clone();
        let s = &mut copy.sessions[index];
        let earlier = s.worker(prior)?;
        let cut = if let Some(b) = &bound {
            earlier.time(b.clone())?
        } else {
            earlier.exited
        };
        let receiver = s
            .workers
            .get_mut(&Receiver)
            .ok_or_else(|| eyre!("missing Receiver"))?;
        let k = receiver
            .signals
            .iter()
            .enumerate()
            .filter(|(_, row)| row.event == event)
            .nth(n)
            .map(|(i, _)| i)
            .ok_or_else(|| eyre!("missing signal"))?;
        if receiver.signals[k - 1].at < cut {
            receiver.signals[k].at = cut - 1;
        } else {
            // 親時計の同値で一つ前の行を越せない場合は、他方の完了を遅らせる。
            let later = until(receiver.signals[k].at, 1)?;
            let p = s
                .workers
                .get_mut(&prior)
                .ok_or_else(|| eyre!("prior worker"))?;
            if let Some(signal) = bound {
                for row in p.signals.iter_mut().skip_while(|r| r.event != signal) {
                    row.at = row.at.max(later);
                }
            }
            p.exited = p.exited.max(later);
        }
        ensure!(
            s.workers.values().all(|child| child
                .signals
                .windows(2)
                .all(|pair| pair[0].at <= pair[1].at)),
            "control changed worker order"
        );
        check(name, expected, copy)?;
    }
    Ok(())
}
fn history_cases(
    after: u64,
    r: &database::Replay,
    stopped: u64,
    mut check: impl FnMut(&str, database::Replay) -> Result<()>,
) -> Result<()> {
    history_window(after, r, stopped)?;
    let mut early = r.clone();
    early.initial.inputs[0].started = after
        .checked_sub(1)
        .ok_or_else(|| eyre!("history boundary"))?;
    check("history_before_world_end", early)?;
    let mut late = r.clone();
    late.initial.end = until(stopped, 1)?;
    check("history_after_stop", late)
}

// 合成対の冷再読でのみ、監督記録の改変を同じ参加者一覧、世界原本、
// ファイル目録、終端の複製へ反映する。再封印した原文を読み直して比較する。
fn chronology_cases(e: &Evidence) -> Result<()> {
    ensure!(e.plan.mode == Mode::Synthetic, "physical order controls");
    let check = |name: &str, expected: &str, mut copy: Evidence| -> Result<()> {
        let mut duplicates = BTreeMap::new();
        for (world, a) in copy.worlds.iter().zip(&copy.plan.assignments) {
            let mut rows = vec![(format!("{}/world.json", a.life.world), encode(world)?)];
            for (s, login) in world.sessions.iter().zip(&a.life.login) {
                rows.push((
                    format!("{}/{login}/participants.json", a.life.world),
                    encode(s)?,
                ));
            }
            for (key, content) in rows {
                let entry = copy
                    .files
                    .get_mut(&key)
                    .ok_or_else(|| eyre!("order control file"))?;
                *entry = (content.len() as u64, hash(content.as_bytes()));
                duplicates.insert(key, content);
            }
        }
        let raw = encode(&copy)?;
        let digest = hash(raw.as_bytes());
        let copy: Evidence = run::seal(raw.as_bytes(), &digest)?;
        ensure!(copy != *e, "unmodified order control");
        for (world, a) in copy.worlds.iter().zip(&copy.plan.assignments) {
            let read = |key: String| -> Result<&[u8]> {
                let bytes = duplicates[&key].as_bytes();
                ensure!(
                    copy.files[&key] == (bytes.len() as u64, hash(bytes)),
                    "order file mismatch"
                );
                Ok(bytes)
            };
            ensure!(
                decode::<World>(read(format!("{}/world.json", a.life.world))?)? == *world,
                "order world copy"
            );
            for (s, login) in world.sessions.iter().zip(&a.life.login) {
                ensure!(
                    decode::<Session>(read(format!(
                        "{}/{login}/participants.json",
                        a.life.world
                    ))?)?
                        == *s,
                    "order session copy"
                );
            }
        }
        check_order_rejection(name, expected, &digest, chronology(&copy))
    };
    for (i, w) in e.worlds.iter().enumerate() {
        parent_cases(w, |name, expected, world| {
            let mut copy = e.clone();
            copy.worlds[i] = world;
            check(name, expected, copy)
        })?;
    }
    let history = e.history.as_ref().ok_or_else(|| eyre!("missing history"))?;
    history_cases(e.worlds[1].ended, history, e.stopped, |name, r| {
        let mut copy = e.clone();
        copy.history = Some(r);
        check(name, "history outside collection", copy)
    })
}

type Versions = Vec<(Snapshot, Vec<memory::Entry>)>;
// 各対照は不変原本のメモリ上の別コピー。外側を再計算した後に当該検査へ到達する。
fn negative(a: &Assignment, w: &World, m: &Archives, versions: &Versions) -> Result<()> {
    ensure!(
        a.life.mode == Mode::Synthetic,
        "counterexample on physical data"
    );
    let original = encode(m)?;
    let key = hash(original.as_bytes());
    ensure!(
        run::seal::<Archives>(original.as_bytes(), "wrong").is_err(),
        "digest mismatch accepted"
    );
    let mut checked = 0;
    let mut reject =
        |name: &str, change: fn(&mut Archives) -> Result<()>, expected: &str| -> Result<()> {
            let mut altered = m.clone();
            change(&mut altered)?;
            let raw = encode(&altered)?;
            let digest = hash(raw.as_bytes());
            ensure!(digest != key, "unchanged control {name}");
            let copy: Archives = run::seal(raw.as_bytes(), &digest)?;
            let Err(why) = state_proof(a, w, &copy) else {
                bail!("forged evidence accepted {name}")
            };
            ensure!(
                why.to_string().contains(expected),
                "wrong rejection for {name}, expected {expected}, got {why}"
            );
            eprintln!("P6 {name} {digest} {why}");
            checked += 1;
            Ok(())
        };
    macro_rules! invalid {
        ($name:expr,$why:expr,$id:ident,$body:expr) => {{
            reject(
                $name,
                |$id| {
                    $body;
                    Ok(())
                },
                $why,
            )?;
        }};
    }
    invalid!(
        "mixed_game_archive",
        "mixed game archive",
        x,
        x.first.source = Mode::Physical
    );
    invalid!("zero_q_same_balance", "send count", x, x.first.tx.clear());
    invalid!(
        "two_q_same_balance",
        "send count",
        x,
        x.first.tx.push(x.first.tx[0].clone())
    );
    invalid!("wrong_sender", "send observer", x, x.first.tx[0].ecs ^= 1);
    invalid!("drop_all", "send observer", x, {
        let mut q = events::q();
        q.action = azalea::protocol::packets::game::s_player_action::Action::DropAllItems;
        x.first.tx[0].packet = Packet::from(&events::Outgoing::PlayerAction(q))?;
    });
    invalid!(
        "unrelated_input",
        "send observer",
        x,
        x.first.tx[0].packet.id ^= 1
    );
    invalid!(
        "before_E",
        "opportunity reversed",
        x,
        x.first.enqueue.as_mut().unwrap().high = 193
    );
    invalid!(
        "missing_actor_response",
        "missing response",
        x,
        x.first.response = None
    );
    invalid!(
        "early_response",
        "response trigger",
        x,
        x.first.response.as_mut().unwrap().trigger = x.first.rx[195].clone()
    );
    invalid!(
        "missing_transport",
        "link count",
        x,
        x.first.deliveries.retain(|r| r.link != Link::In)
    );
    invalid!(
        "duplicate_issue",
        "link count",
        x,
        x.first
            .deliveries
            .push(x.first.deliveries.last().unwrap().clone())
    );
    invalid!(
        "missing_ack",
        "link count",
        x,
        x.first
            .deliveries
            .retain(|r| r.link != Link::Control || !r.send)
    );
    invalid!(
        "duplicate_ingress",
        "relay counts",
        x,
        x.relay.input.push(x.relay.input[1].clone())
    );
    invalid!(
        "duplicate_egress",
        "relay counts",
        x,
        x.relay.output.push(x.relay.output[1].clone())
    );
    invalid!(
        "no_close",
        "guard not closed",
        x,
        x.coordinator.closed = None
    );
    invalid!(
        "disposition_at_D",
        "emission or disposition",
        x,
        x.relay.disposition = x.first.tx[0].at + 12 * SECONDS
    );
    invalid!("changed_ingress", "wire changed", x, {
        let row = &mut x.relay.input[1];
        row.raw.push(' ');
        row.count += 1;
    });
    invalid!(
        "wrong_credential",
        "wire endpoint",
        x,
        x.relay.input[1].inode ^= 1
    );
    invalid!(
        "cut_short",
        "self cutoff",
        x,
        x.coordinator.resolution.as_mut().unwrap().cut.observed = x.first.tx[0].at
    );
    invalid!("missing_pulse", "relay counts", x, x.relay.input.pop());
    invalid!("response_over_observation", "link count", x, {
        let row = x.first.response.as_ref().unwrap().result.clone();
        let mut leak = x
            .coordinator
            .wires
            .iter()
            .find(|r| r.link == Link::Own)
            .unwrap()
            .clone();
        leak.raw = row.raw;
        leak.count = row.count;
        let i = x
            .coordinator
            .wires
            .iter()
            .position(|r| r.link == Link::Own)
            .unwrap();
        x.coordinator.wires.insert(i, leak);
    });
    invalid!("missing_slot", "menu size", x, x.first.pre.slots.pop());
    invalid!(
        "duplicate_slot",
        "slot provenance",
        x,
        x.first.pre.slots[8].slot_id = 7
    );
    invalid!(
        "unverified_component",
        "slot provenance",
        x,
        x.first.pre.slots[36].component_digest = Some("foreign".into())
    );
    invalid!(
        "wrong_revision",
        "identity or inventory",
        x,
        x.first.pre.revision += 1
    );
    invalid!(
        "wrong_layout",
        "observation provenance",
        x,
        x.first.pre.layout = "foreign".into()
    );
    invalid!(
        "foreign_return",
        "observation provenance",
        x,
        x.returned.pre.owner = OTHER.into()
    );
    invalid!(
        "old_login",
        "observation provenance",
        x,
        x.returned.pre.login = x.first.pre.login.clone()
    );
    invalid!("missing_rx", "observation bounds", x, x.first.rx.remove(1));
    invalid!("sequence_gap", "game sequence", x, x.first.rx[1].seq += 1);
    invalid!("reverse_time", "game sequence", x, x.partner.rx[1].at = 0);
    invalid!("wrong_take_item", "take without", x, {
        let packet = &mut x.first.rx[196].packet;
        let mut p = packet.incoming()?;
        let events::Incoming::TakeItemEntity(v) = &mut p else {
            bail!("fixture take")
        };
        v.item_id += 1;
        *packet = Packet::from(&p)?;
    });
    invalid!("different_collector", "take without", x, {
        let packet = &mut x.partner.rx[196].packet;
        let mut p = packet.incoming()?;
        let events::Incoming::TakeItemEntity(v) = &mut p else {
            bail!("fixture take")
        };
        v.player_id.0 += 1;
        *packet = Packet::from(&p)?;
    });
    invalid!(
        "wrong_other_balance",
        "unexpected balance",
        x,
        x.partner.post.slots[36].quantity = 2
    );
    invalid!(
        "unregistered_reconnect_send",
        "unauthorized operation",
        x,
        x.returned.tx.push(x.first.tx[0].clone())
    );
    invalid!(
        "missing_alias_check",
        "return duplicate",
        x,
        x.resumed.refusals.pop()
    );
    if a.intercept {
        invalid!(
            "side_channel_delivery",
            "arrival ignored",
            x,
            x.coordinator.resolution.as_mut().unwrap().reply = Some(x.relay.input[1].value()?)
        );
        invalid!(
            "discarded_wrong_frame",
            "wrong discarded",
            x,
            x.relay.discarded = None
        );
    } else {
        invalid!(
            "ignored_actual_arrival",
            "arrival ignored",
            x,
            x.coordinator.resolution.as_mut().unwrap().reply = None
        );
        invalid!(
            "discarded_after_receipt",
            "late or changed",
            x,
            x.relay.discarded = Some(x.relay.input[1].raw.clone())
        );
        invalid!("late_delivery", "late or changed", x, {
            let mut output = x
                .coordinator
                .wires
                .iter_mut()
                .filter(|r| r.link == Link::Out);
            output.nth(1).unwrap().end = x.first.tx[0].at + 12 * SECONDS;
        });
    }
    ensure!(checked >= 35, "incomplete controls");
    let mut different = w.clone();
    let stage::Survey::Synthetic { source, mark, .. } = &mut different.survey else {
        bail!("source")
    };
    *source = "external_change".into();
    mark.push_str(".audit_only");
    ensure!(
        state_proof(a, &different, m)?.0 == *versions,
        "audit marker changed participant"
    );
    let stage::Survey::Synthetic { balances, .. } = &mut different.survey else {
        bail!("source")
    };
    balances[1][1] = 2;
    ensure!(
        state_proof(a, &different, m).is_err(),
        "audit disagreement accepted"
    );
    let mut hidden = m.clone();
    hidden.partner.post.slots[36].quantity = 2;
    let projection = participant_only(
        &a.life,
        &w.sessions[0].worker(Role::Gateway)?.id,
        &hidden.first.pre,
        &hidden.first.post,
        &hidden.returned.pre,
        hidden.coordinator.resolution.as_ref().unwrap(),
    )?;
    ensure!(
        projection == *versions && state_proof(a, w, &hidden).is_err(),
        "private receiver reached participant"
    );
    eprintln!("P5 isolated origin and audit markers, P6 {checked} re-sealed invalid copies");
    Ok(())
}

#[cfg(test)]
#[path = "audit_cases.rs"]
mod tests;
